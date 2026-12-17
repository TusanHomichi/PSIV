//! Observe an adjacent chest with normal field and menu input. The full
//! inventory fixture must first give the item back, then reopen the chest.

#[cfg(test)]
mod tests;

use super::{Action, choose};
use psiv_core::{Cell, Flag, GameState, MapId};
use psiv_runtime::{Button, CampPage, CampView, Runtime};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Reward {
    Normal,
    White,
    Meseta,
    Full,
}

impl Reward {
    fn location(self) -> (MapId, Cell, Flag) {
        match self {
            Self::Normal => (MapId(0x47), Cell::new(17, 18), Flag::chest(32)),
            Self::White => (MapId(0xa6), Cell::new(46, 18), Flag::chest(38)),
            Self::Meseta => (MapId(0x47), Cell::new(40, 17), Flag::chest(31)),
            Self::Full => (MapId(0x4a), Cell::new(40, 33), Flag::chest(8)),
        }
    }

    fn initial_items(self) -> [u8; 40] {
        match self {
            Self::Normal | Self::White => [0; 40],
            Self::Meseta => [125; 40],
            Self::Full => {
                let mut bag = [125; 40];
                bag[0] = 57;
                bag[2] = 126;
                bag
            }
        }
    }
}

enum Step {
    Face,
    Open,
    Grant,
    Reopen,
    AlreadyOpen,
    Protect,
    OfferReturn,
    Return,
    Returned,
    Discard,
    Received,
    Scene,
    LastItem,
    Save,
}

pub(super) struct Chest {
    reward: Reward,
    step: Step,
    money: u32,
}

impl Chest {
    pub(super) fn new(reward: Reward) -> Self {
        Self {
            reward,
            step: Step::Face,
            money: 0,
        }
    }

    fn check(&self, game: &GameState, granted: bool) -> Result<(), String> {
        let mut items = self.reward.initial_items();
        let mut money = self.money;
        if granted {
            match self.reward {
                Reward::Normal => items[0] = 125,
                Reward::White => items[0] = 129,
                Reward::Meseta => money = money.checked_add(100).ok_or("meseta overflow")?,
                Reward::Full => {
                    // Selecting the eighth entry removes the first matching copy.
                    items[1] = 126;
                    items[2] = 125;
                    items[39] = 141;
                }
            }
        }
        let (_, _, flag) = self.reward.location();
        if game.is_set(flag) != granted
            || *game.inventory().slots() != items
            || game.money() != money
        {
            return Err("chest flag, inventory or money differs".into());
        }
        Ok(())
    }

    pub(super) fn next(
        &mut self,
        rt: &Runtime,
        camp: Option<&CampView>,
    ) -> Result<Option<Action>, String> {
        let game = rt.game();
        let page = camp.map(|c| c.page);
        let action = match self.step {
            Step::Face => {
                let (map, cell, _) = self.reward.location();
                if (rt.map_id(), rt.state().cell()) != (map, cell)
                    || camp.is_some()
                    || (self.reward == Reward::Full && game.is_set(Flag::event(0x32)))
                {
                    return Err("expected the closed chest fixture".into());
                }
                self.money = game.money();
                self.check(game, false)?;
                self.step = Step::Open;
                Action::RecordAndPress("closed".into(), Button::Up)
            }
            Step::Open => {
                self.step = Step::Grant;
                Action::Press(Button::Speak)
            }
            Step::Grant if page == Some(CampPage::LootMessage) => {
                self.check(game, self.reward != Reward::Full)?;
                self.step = if self.reward == Reward::Full {
                    Step::Protect
                } else {
                    Step::Reopen
                };
                Action::Record("opened".into(), 20)
            }
            Step::Reopen => {
                if camp.is_none() {
                    self.step = Step::AlreadyOpen;
                }
                Action::Press(Button::Speak)
            }
            Step::AlreadyOpen if camp.is_some() => {
                if !camp.is_some_and(|c| {
                    c.page == CampPage::LootMessage && c.message == "It is already open."
                }) {
                    return Err("expected the already-open chest message".into());
                }
                self.check(game, true)?;
                self.step = Step::Save;
                Action::RecordAndPress("reopened".into(), Button::Speak)
            }
            Step::Protect | Step::Discard => {
                self.check(game, false)?;
                self.swap(camp.ok_or("lost the full-pack prompt")?)?
            }
            Step::OfferReturn => match page {
                Some(CampPage::LootItems) => Action::Press(Button::Cancel),
                Some(CampPage::LootReturnConfirm) => {
                    if !camp.is_some_and(|c| c.confirm_selection == 1) {
                        return Err("return did not default to NO".into());
                    }
                    self.step = Step::Return;
                    Action::RecordAndPress("return-default-no".into(), Button::Up)
                }
                _ => Action::Wait,
            },
            Step::Return => {
                if !camp.is_some_and(|c| {
                    c.page == CampPage::LootReturnConfirm && c.confirm_selection == 0
                }) {
                    return Err("could not select YES to return the item".into());
                }
                self.step = Step::Returned;
                Action::Press(Button::Speak)
            }
            Step::Returned if camp.is_none() => {
                self.check(game, false)?;
                self.step = Step::Discard;
                Action::RecordAndPress("returned-closed".into(), Button::Speak)
            }
            Step::Received if page == Some(CampPage::LootMessage) => {
                self.check(game, true)?;
                self.step = Step::Scene;
                Action::RecordAndPress("alshline-procured".into(), Button::Speak)
            }
            Step::Scene if game.is_set(Flag::event(0x32)) => {
                self.check(game, true)?;
                self.step = Step::LastItem;
                Action::Record("alshline-scene-completed".into(), 0)
            }
            Step::LastItem => match camp {
                None => Action::Press(Button::Camp),
                Some(c) if c.page == CampPage::Root => choose(c.root_selection, 0),
                Some(c) if c.page == CampPage::ItemList && c.item_selection == 39 => {
                    self.check(game, true)?;
                    self.step = Step::Save;
                    Action::RecordAndPress("last-inventory-slot-visible".into(), Button::Cancel)
                }
                Some(c) if c.page == CampPage::ItemList => choose(c.item_selection, 39),
                _ => Action::Wait,
            },
            Step::Save => {
                self.check(game, true)?;
                return Ok(None);
            }
            _ => Action::Wait,
        };
        Ok(Some(action))
    }

    fn swap(&mut self, camp: &CampView) -> Result<Action, String> {
        let protect = matches!(self.step, Step::Protect);
        let item = if protect { 0 } else { 7 };
        Ok(match camp.page {
            CampPage::LootMessage => Action::Press(Button::Speak),
            CampPage::LootItems => choose(camp.item_selection, item),
            CampPage::LootDiscardConfirm if camp.item_selection == item => {
                if !protect && camp.confirm_selection == 0 {
                    self.step = Step::Received;
                }
                choose(camp.confirm_selection, 0)
            }
            CampPage::LootBlocked if protect => {
                self.step = Step::OfferReturn;
                Action::RecordAndPress("necessary-item-protected".into(), Button::Cancel)
            }
            _ => return Err("unexpected full-pack choice".into()),
        })
    }
}
