//! Letting the game run: the controller that waits for a scene, a message box,
//! a chest or a battle to be over, and the one that turns the party.
//!
//! [`Driver::settle`] is what every other controller calls before it decides
//! anything, because a warp, a step or a talk can start something that owns the
//! frames for a while. It presses only what a player presses: Speak to turn a
//! finished page, nothing to wait out a scene, and whatever the battle driver
//! presses to fight.

use psiv_core::Direction;
use psiv_runtime::{Button, CampPage};

use crate::driver::{Driver, dir_pad};
use crate::halt::{Halt, HaltKind, Res};
use crate::menu::{find_named, listing};
use crate::route::NameOrId;

/// Consecutive quiet frames that count as "the game has handed control back".
///
/// A trigger enters its scene a frame or two after the landing that fired it,
/// so one quiet frame proves nothing.
const QUIET_FRAMES: u32 = 3;

/// What stopped a [`Driver::settle`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Settled {
    /// The party is in the field, at rest, with nothing open.
    Idle,
    /// A yes/no prompt is up and ready for an answer.
    Choice,
    /// The ship's destination menu is open.
    Menu,
    /// `Cutscene_Ending` waits at its final Start gate (`SceneOp::WaitForStart`):
    /// the end of the route. The scene stays active, and nothing a later
    /// objective presses walks the party.
    EndingGate,
}

impl Driver {
    /// Plays frames until the game hands control back.
    ///
    /// Battles are fought with the current policy; finished pages are turned
    /// with Speak; chest results are acknowledged. A yes/no prompt returns
    /// [`Settled::Choice`] when `stop_at_choice` and is a halt otherwise: no
    /// objective answered it.
    ///
    /// # Errors
    ///
    /// A halt from a frame, or [`HaltKind::UnexpectedState`] for a window the
    /// route did not ask for (a shop, the camp, a full pack, a field notice,
    /// an unanswered prompt).
    pub fn settle(&mut self, stop_at_choice: bool) -> Res<Settled> {
        self.settle_at(stop_at_choice, false)
    }

    /// [`Driver::settle`], which also stops at the ship's destination menu
    /// when `stop_at_menu` (a scene on arrival opens it, as
    /// `Cutscene_FindingAirCastle` does at the Dezo spaceport): the menu is the
    /// next objective's to answer.
    ///
    /// # Errors
    ///
    /// As [`Driver::settle`].
    pub fn settle_at(&mut self, stop_at_choice: bool, stop_at_menu: bool) -> Res<Settled> {
        self.settle_with(stop_at_choice, stop_at_menu, &[])
    }

    /// [`Driver::settle_at`], allowing a chest's full-pack discard prompt
    /// (`CampPage::LootItems` when `!loot.battle_drop`) to discard the first
    /// held item from `chest_expendables` through ordinary pad input.
    ///
    /// When `chest_expendables` is empty, a full-pack chest halts unchanged.
    /// Full-pack battle drops are always declined and never discard from the
    /// pack.
    pub(crate) fn settle_with(
        &mut self,
        stop_at_choice: bool,
        stop_at_menu: bool,
        chest_expendables: &[NameOrId],
    ) -> Res<Settled> {
        let mut quiet = 0;
        loop {
            if self.session().battle_active() {
                self.fight()?;
                quiet = 0;
                continue;
            }
            if let Some(camp) = self.session().camp_view() {
                match camp.page {
                    CampPage::LootMessage => {
                        let message = camp.message.clone();
                        self.decide(format!("chest: {}", message.replace('\n', " / ")));
                        self.tap(Button::Speak)?;
                    }
                    CampPage::LootItems => {
                        if self.runtime().loot_state().is_some_and(|l| l.battle_drop) {
                            let message = camp.message.clone();
                            self.decide(format!(
                                "battle drop full pack (declining): {}",
                                message.replace('\n', " / ")
                            ));
                            self.tap(Button::Cancel)?;
                        } else {
                            self.discard_for_chest(chest_expendables)?;
                        }
                    }
                    CampPage::LootReturnConfirm => {
                        if self.runtime().loot_state().is_some_and(|l| l.battle_drop) {
                            if camp.confirm_selection != 0 {
                                self.tap(Button::Up)?;
                            }
                            self.tap(Button::Speak)?;
                        } else {
                            return Err(Halt::new(
                                HaltKind::UnexpectedState,
                                "the camp window (LootReturnConfirm) is open and no objective asked",
                            ));
                        }
                    }
                    other => {
                        return Err(Halt::new(
                            HaltKind::UnexpectedState,
                            format!("the camp window ({other:?}) is open and no objective asked"),
                        ));
                    }
                }
                quiet = 0;
                continue;
            }
            if self.session().shop_view().is_some() {
                return Err(Halt::new(
                    HaltKind::UnexpectedState,
                    "a shop window is open and no objective asked",
                ));
            }
            if self.session().destination_view().is_some() {
                if stop_at_menu {
                    return Ok(Settled::Menu);
                }
                return Err(Halt::new(
                    HaltKind::UnexpectedState,
                    "the ship's destination menu is open and no objective asked",
                ));
            }
            // A fallen or perished notice (`UpdateFieldStatus`): the session
            // opens its window at the top of the next frame
            // (`Session::serve_field_notice`), and the window is a message the
            // dialogue branch below reads and dismisses, as a player does
            // (`ps4.asm:117104-117105`). A perished notice then ends the game.
            if let Some(notice) = self.runtime().field_notice()
                && self.runtime().dialogue_view().is_none()
            {
                self.decide(format!("field notice: {notice:?}"));
                self.tick(psiv_runtime::Pad::NEUTRAL)?;
                quiet = 0;
                continue;
            }
            if let Some(view) = self.runtime().dialogue_view() {
                quiet = 0;
                if let Some(choice) = view.choice {
                    if !choice.ready {
                        self.tick(psiv_runtime::Pad::NEUTRAL)?;
                    } else if stop_at_choice {
                        return Ok(Settled::Choice);
                    } else {
                        return Err(Halt::new(
                            HaltKind::UnexpectedState,
                            "a yes/no prompt opened and the route does not answer it here",
                        ));
                    }
                } else if view.dismissable {
                    self.tap(Button::Speak)?;
                } else {
                    self.tick(psiv_runtime::Pad::NEUTRAL)?;
                }
                continue;
            }
            let busy = {
                let runtime = self.runtime();
                runtime.scene_active()
                    || runtime.battle_entering()
                    || crate::driver::is_stepping(runtime)
                    || runtime.loot_state().is_some()
            };
            if busy && self.at_ending_gate() && self.runtime().scene_active() {
                return Ok(Settled::EndingGate);
            }
            if busy {
                quiet = 0;
                self.tick(psiv_runtime::Pad::NEUTRAL)?;
                continue;
            }
            quiet += 1;
            if quiet >= QUIET_FRAMES {
                // A battle just ended: the party is cured through the camp
                // before anything else walks it into the next one.
                if self.take_recovery_due() && self.recover()? {
                    quiet = 0;
                    continue;
                }
                return Ok(Settled::Idle);
            }
            self.tick(psiv_runtime::Pad::NEUTRAL)?;
        }
    }

    /// Turns the party to face `direction` without stepping.
    ///
    /// Pressing a direction at a walkable cell would walk, so a face toward
    /// open ground is refused rather than risked.
    ///
    /// # Errors
    ///
    /// [`HaltKind::UnexpectedState`] when the faced cell is walkable or the
    /// party did not turn; a halt from a frame.
    pub fn face(&mut self, direction: Direction) -> Res {
        self.settle(false)?;
        let runtime = self.runtime();
        if runtime.state().facing() == direction {
            return Ok(());
        }
        let cell = runtime.state().cell();
        let ahead = runtime.map().neighbor(cell, direction);
        if ahead.is_some_and(|c| runtime.map().is_walkable(c)) {
            return Err(Halt::new(
                HaltKind::UnexpectedState,
                format!(
                    "cannot turn {direction:?} at ({},{}) without stepping: the cell ahead is open",
                    cell.x, cell.y
                ),
            ));
        }
        self.tick(dir_pad(direction))?;
        self.neutral(2)?;
        let after = self.runtime().state();
        if after.facing() != direction || after.cell() != cell {
            return Err(Halt::new(
                HaltKind::Stuck,
                format!("pressing {direction:?} did not turn the party in place"),
            ));
        }
        Ok(())
    }

    /// Discards the first route-listed expendable held in the pack through the
    /// cartridge's full-pack chest prompt (`LootItems` -> `LootDiscardConfirm`).
    fn discard_for_chest(&mut self, expendables: &[NameOrId]) -> Res {
        let (row, rows, picked_name) = {
            let camp = self.session().camp_view().ok_or_else(|| {
                Halt::new(HaltKind::UnexpectedState, "the loot window is not open")
            })?;
            if expendables.is_empty() {
                return Err(Halt::new(
                    HaltKind::UnexpectedState,
                    format!("a chest found a full item pack: {}", camp.message),
                ));
            }
            let pack = &camp.snapshot.inventory;
            let row = expendables
                .iter()
                .find_map(|key| find_named(pack, key, |i| i.name.as_str(), |i| u32::from(i.id)))
                .ok_or_else(|| {
                    let allowed = expendables
                        .iter()
                        .map(ToString::to_string)
                        .collect::<Vec<_>>()
                        .join(", ");
                    Halt::new(
                        HaltKind::UnexpectedState,
                        format!(
                            "a chest found a full item pack and none of the route's expendables \
                             ({allowed}) are held; it holds: {}",
                            listing(pack, |i| i.name.as_str())
                        ),
                    )
                })?;
            (row, pack.len(), pack[row].name.clone())
        };
        self.cursor_to(
            "chest discard",
            |d| d.session().camp_view().map(|v| v.item_selection),
            row,
            Some(rows),
        )?;
        self.tap(Button::Speak)?;
        let confirm = self.session().camp_view().ok_or_else(|| {
            Halt::new(
                HaltKind::UnexpectedState,
                "the loot window closed before confirming discard",
            )
        })?;
        if confirm.page != CampPage::LootDiscardConfirm {
            return Err(Halt::new(
                HaltKind::UnexpectedState,
                format!(
                    "chest discard landed on {:?}, expected LootDiscardConfirm",
                    confirm.page
                ),
            ));
        }
        if confirm.confirm_selection != 0 {
            self.tap(Button::Up)?;
        }
        self.tap(Button::Speak)?;
        let after = self.session().camp_view().ok_or_else(|| {
            Halt::new(
                HaltKind::UnexpectedState,
                "the loot window closed before reporting discard",
            )
        })?;
        let message = after.message.replace('\n', " / ");
        match after.page {
            CampPage::LootMessage => {
                self.decide(format!("chest discard {picked_name}: {message}"));
                Ok(())
            }
            CampPage::LootBlocked => Err(Halt::new(
                HaltKind::UnexpectedState,
                format!("chest discard refused for {picked_name}: {message}"),
            )),
            other => Err(Halt::new(
                HaltKind::UnexpectedState,
                format!("chest discard landed on unexpected camp page {other:?}: {message}"),
            )),
        }
    }
}
