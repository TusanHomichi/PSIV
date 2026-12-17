//! The input policy reads the same stage and camp views used to draw the
//! active windows. A decision never advances the simulation.

mod abilities;
mod chest;
mod healing;
#[cfg(test)]
mod tests;
mod travel;

use super::CampFixture;
use crate::session_host::PsivSessionResource;
use abilities::{Commands, Trial};
use chest::{Chest, Reward};
use healing::Healing;
use psiv_campaign::battle::{toward, toward_strip};
use psiv_core::CharId;
use psiv_runtime::{BattleView, Button, CampPage, CampView, MenuPage, MenuView, Runtime};
use serde_json::{Value, json};
use travel::{Journey, Way};

#[derive(Debug, PartialEq)]
pub(super) enum Action {
    Wait,
    Press(Button),
    Record(String, u8),
    // Observe before the press, including during window growth. The
    // runtime decides whether the cursor can move on this tick.
    RecordAndPress(String, Button),
    Finish,
}

fn choose(current: usize, target: usize) -> Action {
    Action::Press(toward(current, target))
}

fn choose_ability(camp: &CampView, id: u8, kind: &str) -> Result<Action, String> {
    let row = camp
        .ability_options
        .iter()
        .position(|a| a.id == id)
        .ok_or_else(|| format!("missing {kind} {id}"))?;
    Ok(choose(camp.ability_selection, row))
}

fn confirming(view: &BattleView) -> bool {
    view.finishing
        || view.message == "Victory!"
        || view.message.ends_with("LV increased!")
        || view.message.contains(" learned ")
}

fn attack(view: &BattleView) -> Action {
    if confirming(view) {
        return Action::Press(Button::Speak);
    }
    if !view.ready {
        return Action::Wait;
    }
    // Return a remembered five-column command strip to ATTACK.
    if let Some(MenuView::Commands(menu)) = &view.menu
        && menu.page == MenuPage::Actions
    {
        return Action::Press(toward_strip(menu.cursor, 0));
    }
    Action::Press(Button::Speak)
}

enum Phase {
    Battle,
    Status(usize),
    Close,
    Save,
    Done,
}

enum Objective {
    Progression(Vec<String>),
    Status { seen: bool },
    Abilities(Commands),
    Field(Field),
}

enum Field {
    Travel(Journey),
    Chest(Chest),
    Healing(Healing),
}

impl Field {
    fn next(&mut self, rt: &Runtime, camp: Option<&CampView>) -> Result<Option<Action>, String> {
        match self {
            Self::Travel(journey) => journey.next(rt, camp),
            Self::Chest(chest) => chest.next(rt, camp),
            Self::Healing(healing) => healing.next(camp),
        }
    }
}

pub(super) struct Script {
    objective: Objective,
    phase: Phase,
    saw_battle: bool,
    destination: usize,
}

impl Script {
    pub(super) fn new(fixture: CampFixture, rt: &Runtime) -> Result<Self, String> {
        let objective = match fixture {
            CampFixture::Progression => Objective::Progression(Vec::new()),
            CampFixture::Status => Objective::Status { seen: false },
            CampFixture::Rimit => Objective::Abilities(Commands::new(Trial::Rimit, rt)?),
            CampFixture::BattleRecovery => {
                Objective::Abilities(Commands::new(Trial::Recovery, rt)?)
            }
            CampFixture::DeathAbilities => Objective::Abilities(Commands::new(Trial::Death, rt)?),
            CampFixture::Travel => Objective::Field(Field::Travel(Journey::new(Way::Techniques))),
            CampFixture::Pipes => Objective::Field(Field::Travel(Journey::new(Way::Pipes))),
            CampFixture::CampAbilities => Objective::Field(Field::Healing(Healing::default())),
            CampFixture::Chest => Objective::Field(Field::Chest(Chest::new(Reward::Normal))),
            CampFixture::ChestWhite => Objective::Field(Field::Chest(Chest::new(Reward::White))),
            CampFixture::ChestMeseta => Objective::Field(Field::Chest(Chest::new(Reward::Meseta))),
            CampFixture::ChestFull => Objective::Field(Field::Chest(Chest::new(Reward::Full))),
        };
        Ok(Self::start(objective, fixture.destination()))
    }

    fn start(objective: Objective, destination: usize) -> Self {
        Self {
            objective,
            phase: Phase::Battle,
            saw_battle: false,
            destination,
        }
    }

    pub(super) fn describe(&self, details: &mut Value) {
        match &self.objective {
            Objective::Progression(learned) => details["learned"] = json!(learned),
            Objective::Status { .. } | Objective::Field(_) => {}
            Objective::Abilities(commands) => commands.describe(details),
        }
    }

    pub(super) fn decide(&mut self, host: &PsivSessionResource) -> Result<Action, String> {
        let session = host.session();
        let rt = session.runtime();
        let presenter = host.presenter();
        let transition = presenter.display().transition().is_some();
        if session.title().is_some() || rt.game_over() {
            return Err("camp fixture was defeated or returned to the title".into());
        }
        if let Objective::Field(field) = &mut self.objective {
            if presenter.battle_active() {
                return Err("unexpected battle during the field fixture".into());
            }
            if rt.scene_active() || rt.dialogue_open() || transition {
                return Ok(Action::Wait);
            }
            if let Some(action) = field.next(rt, session.camp_view())? {
                return Ok(action);
            }
            if !matches!(self.phase, Phase::Done) {
                self.phase = Phase::Save;
            }
        } else if presenter.battle_active() {
            if !matches!(self.phase, Phase::Battle) {
                return Err("unexpected second battle".into());
            }
            self.saw_battle = true;
            if matches!(self.objective, Objective::Status { .. }) && transition {
                return Ok(Action::Wait);
            }
            return match presenter.stage().view() {
                Some(view) => self.battle(view),
                None => Ok(Action::Wait),
            };
        } else if !self.saw_battle || rt.scene_active() || rt.dialogue_open() || transition {
            return Ok(Action::Wait);
        }
        let Some(camp) = session.camp_view() else {
            return Ok(Action::Press(Button::Camp));
        };
        match self.phase {
            Phase::Battle => self.check_reward(rt, camp),
            Phase::Status(index) => self.status(camp, index),
            Phase::Close if camp.page == CampPage::Root => {
                self.phase = Phase::Save;
                Ok(Action::Wait)
            }
            Phase::Close => Ok(Action::Press(Button::Cancel)),
            Phase::Save => self.save(camp),
            Phase::Done => Ok(Action::Finish),
        }
    }

    fn battle(&mut self, view: &BattleView) -> Result<Action, String> {
        match &mut self.objective {
            Objective::Abilities(commands) => return commands.battle(view),
            Objective::Progression(learned)
                if view.message.contains(" learned ") && !learned.contains(&view.message) =>
            {
                learned.push(view.message.clone());
                return Ok(Action::Record(format!("learned-{:02}", learned.len()), 20));
            }
            Objective::Status { seen } if view.ready && !*seen => {
                if let Some(MenuView::Commands(menu)) = &view.menu {
                    if menu.party.len() != 5 {
                        return Err("five battle members missing".into());
                    }
                    *seen = true;
                    return Ok(Action::Record("five-party-battle".into(), 30));
                }
            }
            _ => {}
        }
        Ok(attack(view))
    }

    fn check_reward(&mut self, rt: &Runtime, camp: &CampView) -> Result<Action, String> {
        match &mut self.objective {
            Objective::Field(_) => Err("a field fixture cannot earn a battle reward".into()),
            Objective::Abilities(commands) => {
                let action = commands.after_victory(rt, camp)?;
                self.phase = Phase::Save;
                Ok(action)
            }
            Objective::Progression(learned) => {
                for (id, level, ability, text) in [
                    (0, 4, 7, "Chaz learned TSU!"),
                    (2, 3, 4, "Hahn learned WAT!"),
                ] {
                    if !learned.iter().any(|message| message == text) {
                        return Err(format!(
                            "missing learned-ability message for character {id}"
                        ));
                    }
                    if !rt.game().party().contains(&Some(CharId(id))) {
                        return Err(format!("missing party member {id}"));
                    }
                    let stats = rt
                        .game()
                        .roster()
                        .get(CharId(id))
                        .ok_or("missing roster record")?;
                    if stats.level != level
                        || !stats.techniques.contains(&ability)
                        || stats.curr_skill_uses[0] != 1
                    {
                        return Err(format!(
                            "level, technique or spent skill use wrong for {id}"
                        ));
                    }
                }
                self.phase = Phase::Save;
                Ok(Action::Record("earned-abilities".into(), 0))
            }
            Objective::Status { seen } => {
                let party = &camp.snapshot.party;
                if !*seen
                    || !party.iter().map(|m| m.id).eq([8, 0, 2, 4, 3])
                    || !party
                        .iter()
                        .any(|m| m.current_hp >= 100 || m.current_tp >= 100)
                {
                    return Err(
                        "expected the reordered five-person party and a three-digit value".into(),
                    );
                }
                self.phase = Phase::Status(0);
                Ok(Action::Record("three-digit-summary".into(), 30))
            }
        }
    }

    fn status(&mut self, camp: &CampView, index: usize) -> Result<Action, String> {
        Ok(match camp.page {
            CampPage::Root => choose(camp.root_selection, 4),
            CampPage::State => choose(camp.state_selection, 0),
            CampPage::Status if index == 5 => {
                self.phase = Phase::Close;
                Action::Wait
            }
            CampPage::Status if camp.status_selection != index => Action::Press(Button::Down),
            CampPage::Status => {
                let member = camp
                    .snapshot
                    .party
                    .get(index)
                    .ok_or("missing STATUS member")?;
                if member.profession.is_empty()
                    || member.profession == "UNKNOWN"
                    || member.name.is_empty()
                    || !member.name.bytes().all(|b| b.is_ascii_alphanumeric())
                {
                    return Err(format!(
                        "missing profession or invalid STATUS name at {index}"
                    ));
                }
                self.phase = Phase::Status(index + 1);
                Action::Record(format!("status-{}", member.name), 30)
            }
            _ => Action::Wait,
        })
    }

    fn save(&mut self, camp: &CampView) -> Result<Action, String> {
        Ok(match camp.page {
            CampPage::Root => choose(camp.root_selection, 4),
            CampPage::State => choose(camp.state_selection, 2),
            CampPage::SaveSlots => choose(camp.save_selection, self.destination),
            CampPage::SaveResult => {
                if camp.message != "FILE SAVED" {
                    return Err("Camp did not confirm FILE SAVED".into());
                }
                self.phase = Phase::Done;
                Action::Record("saved".into(), 30)
            }
            _ => Action::Wait,
        })
    }
}
