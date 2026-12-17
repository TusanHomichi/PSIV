//! Observe a cancelled cast, RES on Chaz, and Demi's RECOVER. Keep the
//! original pauses between the pre-input state and the next key edge.

#[cfg(test)]
mod tests;

use super::{Action, choose, choose_ability};
use psiv_runtime::{Button, CampCharacter, CampPage, CampView};

const RES: u8 = 24;
const RECOVER: u8 = 42;

#[derive(Default)]
enum Step {
    #[default]
    Start,
    Target,
    Cancel,
    Heal,
    Close,
    Repair,
    Return,
    Save,
}

#[derive(Default)]
pub(super) struct Healing {
    step: Step,
    party: Vec<CampCharacter>,
}

impl Healing {
    pub(super) fn next(&mut self, camp: Option<&CampView>) -> Result<Option<Action>, String> {
        let Some(camp) = camp else {
            return Ok(Some(Action::Press(Button::Camp)));
        };
        let party = &camp.snapshot.party;
        let action = match self.step {
            Step::Start => {
                if !party.iter().map(|member| member.id).eq([0, 2, 6])
                    || party[0].current_hp >= party[0].max_hp
                    || party[2].current_hp != 0
                    || party[2].status & 0x40 == 0
                {
                    return Err("expected damaged Chaz, Hahn and a broken Demi".into());
                }
                self.party.clone_from(party);
                self.step = Step::Target;
                Action::Wait
            }
            Step::Target | Step::Heal => match camp.page {
                CampPage::Root => choose(camp.root_selection, 1),
                CampPage::AbilityCharacters => choose(camp.ability_character_selection, 0),
                CampPage::AbilityList => choose_ability(camp, RES, "technique")?,
                CampPage::AbilityTarget if matches!(self.step, Step::Target) => {
                    self.step = Step::Cancel;
                    Action::Record("target-before-cancel".into(), 15)
                }
                CampPage::AbilityTarget => choose(camp.target_selection, 0),
                CampPage::AbilityResult if matches!(self.step, Step::Heal) => {
                    let caster = party.first().filter(|m| m.id == 0).ok_or("missing Chaz")?;
                    if caster.current_tp.checked_add(3) != Some(self.party[0].current_tp)
                        || caster.current_hp <= self.party[0].current_hp
                    {
                        return Err("RES did not heal Chaz for exactly 3 TP".into());
                    }
                    self.step = Step::Close;
                    Action::Record("res-used".into(), 15)
                }
                _ => Action::Wait,
            },
            Step::Cancel => match camp.page {
                CampPage::AbilityTarget => Action::Press(Button::Cancel),
                CampPage::AbilityList => {
                    if *party != self.party {
                        return Err("cancelling RES changed the party".into());
                    }
                    self.step = Step::Heal;
                    Action::Record("cancelled".into(), 15)
                }
                _ => Action::Wait,
            },
            Step::Close | Step::Return => {
                if camp.page != CampPage::Root {
                    Action::Press(Button::Cancel)
                } else {
                    self.step = if matches!(self.step, Step::Close) {
                        Step::Repair
                    } else {
                        Step::Save
                    };
                    Action::Wait
                }
            }
            Step::Repair => match camp.page {
                CampPage::Root => choose(camp.root_selection, 2),
                CampPage::AbilityCharacters => choose(camp.ability_character_selection, 2),
                CampPage::AbilityList => {
                    if !camp
                        .ability_options
                        .first()
                        .is_some_and(|a| a.id == RECOVER && a.remaining == 3)
                    {
                        return Err("expected RECOVER with three uses".into());
                    }
                    choose_ability(camp, RECOVER, "skill")?
                }
                CampPage::AbilityResult => {
                    if !party
                        .get(2)
                        .is_some_and(|m| m.id == 6 && m.current_hp > 0 && m.status & 0x40 == 0)
                        || !camp
                            .ability_options
                            .first()
                            .is_some_and(|a| a.id == RECOVER && a.remaining == 2)
                    {
                        return Err("RECOVER did not repair Demi for one use".into());
                    }
                    self.step = Step::Return;
                    Action::Record("recover-used".into(), 15)
                }
                _ => Action::Wait,
            },
            Step::Save => return Ok(None),
        };
        Ok(Some(action))
    }
}
