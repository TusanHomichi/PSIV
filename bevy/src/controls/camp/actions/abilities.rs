//! Three command-menu recordings that finish with the same Camp SAVE.
//! A round starts at the first visible character strip. The recording takes
//! its screenshot on the following draw, even when that first input moves
//! the cursor. We observe the effects and resources the runtime reports.

use psiv_campaign::battle::{toward, toward_list_row, toward_strip};
use psiv_core::{CharId, battle::status};
use psiv_runtime::{
    BattleView, Button, CampView, CommandMenuView, MenuPage, MenuView, Runtime, TargetKind,
};
use serde_json::{Value, json};

use super::{Action, confirming};

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Trial {
    Rimit,
    Recovery,
    Death,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Order {
    Attack,
    Tech(u8, Option<u8>),
    Crash,
}

// Actor 8 is Raja. Target ids are one-based fighter slots in this party,
// not character ids. RIMIT and BROSE do not choose a single ally.
const RECOVERY: [(u8, u8, &str); 4] = [
    (34, 2, "ANTI"),
    (35, 2, "RIMPA"),
    (36, 3, "REVER"),
    (37, 3, "REGEN"),
];

pub(super) struct Commands {
    trial: Trial,
    money: u32,
    tp: u16,
    casts: Vec<u8>,
    saw_sleep: bool,
    saw_crash: bool,
    saw_brose: bool,
    rounds: usize,
    crashes: usize,
    current: Option<Order>,
}

impl Commands {
    pub(super) fn new(trial: Trial, rt: &Runtime) -> Result<Self, String> {
        let party = rt.game().party();
        let wanted = match trial {
            Trial::Rimit => &[8, 0, 2, 4, 3][..],
            Trial::Recovery => &[8, 0, 2][..],
            Trial::Death => &[4][..],
        };
        if !party
            .iter()
            .flatten()
            .copied()
            .eq(wanted.iter().copied().map(CharId))
        {
            return Err("unexpected party for the battle recording".into());
        }
        let actor = rt
            .game()
            .roster()
            .get(CharId(wanted[0]))
            .ok_or("missing caster")?;
        Ok(Self {
            trial,
            money: rt.game().money(),
            tp: actor.curr_tp,
            casts: Vec::new(),
            saw_sleep: false,
            saw_crash: false,
            saw_brose: false,
            rounds: 0,
            crashes: 0,
            current: None,
        })
    }

    pub(super) fn describe(&self, details: &mut Value) {
        if self.trial == Trial::Death {
            details["submitted_rounds"] = json!(self.rounds);
            details["crash_commands"] = json!(self.crashes);
        } else {
            details["casts"] = json!(self.casts);
        }
    }

    fn submitted(&mut self) {
        if let Some(choice) = self.current.take() {
            self.rounds += 1;
            if choice == Order::Crash {
                self.crashes += 1;
            }
        }
    }

    fn plan(&self, menu: &CommandMenuView) -> Result<Order, String> {
        match self.trial {
            Trial::Rimit if self.rounds == 0 => Ok(Order::Tech(23, None)),
            Trial::Recovery if self.rounds < RECOVERY.len() => {
                let (tech, target, _) = RECOVERY[self.rounds];
                // At the next command window after REVER, Hahn is alive
                // but still sealed. Battle_LastMessage runs only on exit.
                if self.rounds == 3
                    && !menu
                        .party
                        .iter()
                        .any(|m| m.fighter == 3 && m.hp > 0 && m.status == status::TECH_SEALED)
                {
                    return Err("REVER did not restore Hahn while retaining his seal".into());
                }
                Ok(Order::Tech(tech, Some(target)))
            }
            Trial::Death if self.rounds == 1 => Ok(Order::Tech(17, None)),
            Trial::Death
                if self.rounds == 0 || menu.skills.iter().any(|s| s.id == 34 && s.available) =>
            {
                Ok(Order::Crash)
            }
            _ => Ok(Order::Attack),
        }
    }

    // Only the first presentation of a cast is a checkpoint. Do not pause
    // on CRASH or BROSE. Their driver continues through the result message.
    fn notice(&mut self, message: &str) -> Option<(&'static str, u8)> {
        if self.trial == Trial::Death {
            if message.ends_with(": CRASH") && !self.saw_crash {
                self.saw_crash = true;
                return Some(("crash", 0));
            }
            if message.ends_with(": BROSE") && !self.saw_brose {
                self.saw_brose = true;
                return Some(("brose", 0));
            }
        } else if self.trial == Trial::Rimit {
            if message.ends_with(" asleep!") && !self.saw_sleep {
                self.saw_sleep = true;
                return Some(("enemy-asleep", 15));
            }
            if message.ends_with(": RIMIT") && self.casts.is_empty() {
                self.casts.push(23);
                return Some(("rimit", 15));
            }
        } else if let Some((id, _, name)) = RECOVERY.get(self.casts.len())
            && message
                .rsplit_once(": ")
                .is_some_and(|(_, shown)| shown == *name)
        {
            self.casts.push(*id);
            return Some((name, 15));
        }
        None
    }

    pub(super) fn battle(&mut self, view: &BattleView) -> Result<Action, String> {
        let mut label = match self.notice(&view.message) {
            Some((name, 0)) => Some(name.to_string()),
            Some((name, pause)) => return Ok(Action::Record(name.to_ascii_lowercase(), pause)),
            None => None,
        };
        let menu = match &view.menu {
            Some(MenuView::Commands(menu)) => Some(menu.as_ref()),
            _ => None,
        };
        if menu.is_none() || confirming(view) {
            self.submitted();
        }
        let key = if confirming(view) {
            Some(Button::Speak)
        } else if !view.ready {
            None
        } else if let Some(menu) = menu {
            let order = match self.current {
                Some(order) => order,
                None => {
                    if label.is_some() {
                        return Err("cast and command menu share an observation".into());
                    }
                    label = Some(format!("round-{:02}", self.rounds + 1));
                    let order = self.plan(menu)?;
                    self.current = Some(order);
                    order
                }
            };
            Some(command_button(menu, order)?)
        } else {
            Some(Button::Speak)
        };
        Ok(match (label, key) {
            (Some(label), Some(key)) => Action::RecordAndPress(label, key),
            (Some(label), None) => Action::Record(label, 0),
            (None, Some(key)) => Action::Press(key),
            (None, None) => Action::Wait,
        })
    }

    pub(super) fn after_victory(
        &mut self,
        rt: &Runtime,
        camp: &CampView,
    ) -> Result<Action, String> {
        self.submitted();
        if self.money.checked_add(6) != Some(rt.game().money()) {
            return Err("wrong victory reward for formation 8A".into());
        }
        let party = &camp.snapshot.party;
        let member = |id| {
            party
                .iter()
                .find(|m| m.id == id)
                .ok_or_else(|| format!("missing party member {id}"))
        };
        let checkpoint = match self.trial {
            Trial::Rimit => {
                if !self.saw_sleep
                    || self.casts != [23]
                    || self.tp.checked_sub(10) != Some(member(8)?.current_tp)
                {
                    return Err("missing RIMIT, enemy sleep or paid TP".into());
                }
                "after-RIMIT-victory"
            }
            Trial::Recovery => {
                let hahn = member(2)?;
                // Battle_LastMessage clears the seal before field control
                // returns (US $445E, andi.b #$E7,$16(a0)).
                if self.casts != RECOVERY.map(|(id, _, _)| id)
                    || self.tp.checked_sub(55) != Some(member(8)?.current_tp)
                    || member(0)?.status != 0
                    || hahn.current_hp == 0
                    || hahn.status != 0
                {
                    return Err("recovery, paid TP or battle exit status mismatch".into());
                }
                "recovered-party"
            }
            Trial::Death => {
                let gryz = rt.game().roster().get(CharId(4)).ok_or("missing Gryz")?;
                if !self.saw_crash
                    || !self.saw_brose
                    || party.len() != 1
                    || member(4)?.current_tp != 4
                    || gryz.skills[0] != 34
                    || self.crashes == 0
                    || 7usize.checked_sub(self.crashes)
                        != Some(usize::from(gryz.curr_skill_uses[0]))
                {
                    return Err("CRASH, BROSE or spent resources mismatch".into());
                }
                "spent-uses"
            }
        };
        Ok(Action::Record(checkpoint.into(), 20))
    }
}

fn command_button(menu: &CommandMenuView, order: Order) -> Result<Button, String> {
    let character = menu
        .character
        .ok_or("missing character on the command strip")?;
    let own_turn = match order {
        Order::Crash | Order::Tech(17, _) => {
            if character != 4 {
                return Err("only Gryz can issue this fixture's CRASH or BROSE".into());
            }
            true
        }
        Order::Tech(..) => character == 8,
        Order::Attack => true,
    };
    let cursor = menu.cursor;
    Ok(match (menu.page, order) {
        (MenuPage::Actions, _) => {
            let column = match order {
                Order::Attack => 0,
                Order::Crash => 2,
                Order::Tech(..) if own_turn => 1,
                Order::Tech(..) => 4,
            };
            toward_strip(cursor, column)
        }
        (MenuPage::Skills, Order::Crash) => {
            let wanted = menu
                .skills
                .iter()
                .position(|s| s.id == 34 && s.available)
                .ok_or("CRASH unavailable")?;
            toward_list_row(cursor, wanted)
        }
        (MenuPage::Techniques, Order::Tech(id, _)) if own_turn => {
            let wanted = menu
                .techniques
                .iter()
                .position(|t| t.id == id && t.available)
                .ok_or_else(|| format!("technique {id} unavailable"))?;
            toward_list_row(cursor, wanted)
        }
        (MenuPage::Targets(TargetKind::Technique(selected)), Order::Tech(id, Some(target)))
            if own_turn && selected == id =>
        {
            let wanted = menu
                .targets
                .iter()
                .position(|id| *id == target)
                .ok_or("missing recovery target")?;
            toward(cursor, wanted)
        }
        (MenuPage::Targets(_), Order::Tech(23, _)) if own_turn => {
            return Err("unexpected RIMIT target selection".into());
        }
        (MenuPage::Targets(_), Order::Tech(17, _)) => {
            return Err("unexpected BROSE target selection".into());
        }
        (MenuPage::Targets(TargetKind::Skill(34)), Order::Crash)
        | (MenuPage::Targets(TargetKind::Attack), Order::Attack) => Button::Speak,
        _ => return Err("unexpected command menu during ability recording".into()),
    })
}
