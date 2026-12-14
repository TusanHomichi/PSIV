//! The battle command menu: who answers, what they may choose, and the
//! `RoundOrders` the round runs with.
//!
//! Ported from the Godot crate's battle command and input modules (commit
//! 25701a1), because the cartridge decides this in `BattleRoutines2`
//! (`ps4.asm:1138`) and the shell was making game decisions it could not own:
//! eligible actors, the TP/weapon/item-reservation enable rules,
//! target lists, the Defend default and the per-slot order vector.
//!
//! # The cartridge's buttons
//!
//! `RunBattleRoutines2` (`ps4.asm:1123`) sets `d5 = Joypad_Pressed` once per
//! battle frame and every menu routine tests it:
//!
//! | window | accept | cancel | cursor |
//! | --- | --- | --- | --- |
//! | main options, `Battle_MainOptions` (`ps4.asm:1916`) | `ButtonSpeak\|ButtonCamp` (`ps4.asm:1926`) | none | Up/Down, wrapping (`Battle_UpdateRedCursor2`, `ps4.asm:1572`) |
//! | character command, `Battle_CharCommand` (`ps4.asm:2192`) | `ButtonSpeak\|ButtonCamp` (`ps4.asm:2210`) | `ButtonCancel` (`ps4.asm:2206`) | Left/Right, wrapping (`Battle_UpdateCursor`, `ps4.asm:70646`, `d1=4`) |
//! | technique/skill/item windows, `Battle_TechWindow` (`ps4.asm:2593`) and twins | `ButtonSpeak\|ButtonCamp` (`ps4.asm:2614`) | `ButtonCancel` (`ps4.asm:2610`) | Up/Down inside a four-row page (`Battle_UpdateRedCursor2`), Left/Right flip pages |
//! | mounted skills, `Battle_VehSkills` (`ps4.asm:7461`) | `ButtonSpeak\|ButtonCamp` (`ps4.asm:7468`) | `ButtonCancel` (`ps4.asm:7466`) | Up/Down over two rows, wrapping (`Battle_UpdateRedCursor`, `ps4.asm:1567`, `d1=1`) |
//!
//! The per-character strip and the three list windows follow the cartridge's
//! direction tests (decoded in `docs/battle/BATTLE_COMMAND_UI.md`). Only the
//! target pages keep the port's own one-list mapping, because the cartridge
//! picks targets with a sprite cursor over the fighters.
//!
//! # What an empty row does
//!
//! `Battle_TechCommand` (`ps4.asm:2326`), `Battle_SkillCommand`
//! (`ps4.asm:2345`) and `Battle_ItemCommand` (`ps4.asm:2364`) each return
//! without changing the routine when their list is empty, and
//! `Battle_AttackCommand` (`ps4.asm:2235`) falls out at `loc_1682` when
//! neither hand holds a weapon. This port keeps the row-level rule it has
//! always had — a disabled row ignores the accept — and leaves the unarmed
//! attack to the engine's own `TurnSkipped::Unarmed`, which the cartridge
//! reaches through the same command path.

use psiv_core::battle::{Command, RoundOrders, Side, Stats};

use crate::Runtime;
use crate::pad::{Button, Pad};
use crate::session::cursor::{SFX_MOVING_CURSOR, SFX_SELECTION};

use super::view::{MenuView, SkillSlotView};

/// The mounted skill window's rows: `Battle_VehOpenSkills` (`ps4.asm:7386`)
/// draws the mask's first two skills, one a row, and `Battle_VehSkills`
/// (`ps4.asm:7461`) wraps its cursor at `d1 = 1`. The shell owns the display
/// names; the runtime only counts the rows.
const VEHICLE_SKILL_ROWS: usize = 2;

mod commands;
pub(crate) mod macros;
#[cfg(test)]
mod vehicle_tests;
pub(crate) mod window_phase;

pub(crate) use commands::CommandsMenu;
pub use commands::CursorMemory;
pub(crate) use macros::MacroWindow;

/// What a main-options accept chose.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TopChoice {
    /// Nothing this frame.
    Nothing,
    /// COMD: open the per-character command window.
    Commands,
    /// MACR: open the battle macro selector (`Battle_OpenMacroLetters`).
    Macros,
    /// OPTIN: open the mounted surface's skill window.
    VehicleSkills,
    /// COMD on a mounted surface (its ATTAC row): everybody attacks.
    AttackAll,
    /// RUN.
    Run,
}

/// The main options window's width in cells, the `d1` its window calls take:
/// `moveq #8, d1` (`ps4.asm:1904`), and 9 for the mounted one
/// (`ps4.asm:2027`).
pub(crate) const fn top_width(vehicle: bool) -> u8 {
    if vehicle { 9 } else { 8 }
}

/// Reads one frame of the main options.
///
/// `Battle_MainOptions` (`ps4.asm:1916`): Up/Down move `Battle_Main_Option_Index`
/// with the wrap `Battle_UpdateRedCursor2` implements, `ButtonSpeak|ButtonCamp`
/// accept, and there is no cancel at all — a player must choose a row. The
/// mounted surface's window is the same one with different rows
/// (`Battle_VehMainOptions`, `ps4.asm:2036`): ATTAC, OPTIN, RUN.
pub(crate) fn top_input(cursor: &mut usize, vehicle: bool, previous: Pad, pad: Pad) -> TopChoice {
    const ROWS: usize = 3;
    if pad.is_pressed(previous, Button::Up) {
        *cursor = (*cursor + ROWS - 1) % ROWS;
    }
    if pad.is_pressed(previous, Button::Down) {
        *cursor = (*cursor + 1) % ROWS;
    }
    if !accept_pressed(previous, pad) {
        return TopChoice::Nothing;
    }
    match (*cursor, vehicle) {
        (0, false) => TopChoice::Commands,
        (1, false) => TopChoice::Macros,
        (0, true) => TopChoice::AttackAll,
        (1, true) => TopChoice::VehicleSkills,
        (2, _) => TopChoice::Run,
        _ => TopChoice::Nothing,
    }
}

/// The sound a battle window's frame writes: `$F3` when a pick took
/// (`Battle_MainOptions` `ps4.asm:1928`, `Battle_VehMainOptions` `:2043`,
/// the command strip's `:2260`-`:2369`, the lists' `:2629`, `:2970`, `:3385`,
/// the target pickers' `:1235`, `:1375`, `Battle_MacroWindows` `:7324`,
/// `Battle_VehSkills` `:7476`), else `$F2` when the cursor stepped
/// (`Battle_UpdateRedCursor2`, `Battle_UpdateCursor`). Cancel writes none.
pub(crate) const fn window_sound(stepped: bool, picked: bool) -> Option<u8> {
    if picked {
        Some(SFX_SELECTION)
    } else if stepped {
        Some(SFX_MOVING_CURSOR)
    } else {
        None
    }
}

/// The accept rule every battle window shares:
/// `ButtonSpeak|ButtonCamp` (`ps4.asm:1926`, `2210`, `2614`, `7465`).
pub(crate) fn accept_pressed(previous: Pad, pad: Pad) -> bool {
    pad.is_pressed(previous, Button::Speak) || pad.is_pressed(previous, Button::Camp)
}

/// The confirm rule the post-battle pages share:
/// `ButtonCancel|ButtonSpeak|ButtonCamp` (`ps4.asm:4706`, `6351`).
///
/// Retail's own "any face button continues" rule for the victory, results and
/// last-message windows. The shell's beat playback used to test `ui_accept`
/// alone; the cartridge accepts B as well.
pub(crate) fn confirm_pressed(previous: Pad, pad: Pad) -> bool {
    accept_pressed(previous, pad) || pad.is_pressed(previous, Button::Cancel)
}

/// The cursor step this port's one-list windows take from a press edge.
///
/// Shared with the per-character window ([`commands`]) so both windows step the
/// same way.
pub(super) fn list_step(previous: Pad, pad: Pad) -> isize {
    let mut delta = 0;
    if pad.is_pressed(previous, Button::Up) || pad.is_pressed(previous, Button::Left) {
        delta -= 1;
    }
    if pad.is_pressed(previous, Button::Down) || pad.is_pressed(previous, Button::Right) {
        delta += 1;
    }
    delta
}

/// The mounted surface's skill window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct VehicleWindow {
    /// The selected slot.
    cursor: usize,
    /// The rows the cursor has been on since the window opened.
    ///
    /// `Battle_VehOpenSkills` (`ps4.asm:7386`) seeds both rows' cursor cells
    /// with `$E6E7`, and `Battle_UpdateRedCursor` (`ps4.asm:1567`) writes
    /// `$E196` to the selected row's cell every frame before it steps, so a
    /// row keeps the seed only until the cursor first stands on it, and the
    /// window's next opening seeds both again.
    visited: [bool; VEHICLE_SKILL_ROWS],
}

impl VehicleWindow {
    /// The window as `Battle_VehOpenSkills` opens it, on `row`: the row
    /// `Battle_VehSkills` keeps in `Battle_Char_Comd_Index`
    /// ([`CursorMemory::vehicle_skill_row`]).
    pub(crate) fn open(row: usize) -> VehicleWindow {
        let cursor = row.min(VEHICLE_SKILL_ROWS - 1);
        let mut visited = [false; VEHICLE_SKILL_ROWS];
        visited[cursor] = true;
        VehicleWindow { cursor, visited }
    }

    /// The selected row, which the battle keeps for the next opening.
    pub(crate) const fn cursor(&self) -> usize {
        self.cursor
    }

    /// Reads one frame of the mounted skill window: the orders an accept
    /// gave, and the sound the frame writes.
    pub(crate) fn input(
        &mut self,
        runtime: &Runtime,
        previous: Pad,
        pad: Pad,
    ) -> (Option<RoundOrders>, Option<u8>) {
        self.input_over(&vehicle_slots(runtime), previous, pad)
    }

    /// [`Self::input`] over the window's rows.
    ///
    /// `Battle_VehSkills` (`ps4.asm:7461`) steps one column of two rows with
    /// `Battle_UpdateRedCursor` (`ps4.asm:1567`, `d1 = 1`): Up, else Down,
    /// each writing `$F2` and wrapping past either end; Left and Right do
    /// nothing. The accept then reads the row the step left
    /// (`ps4.asm:7470`), refuses one whose uses are spent (its `$C000` word,
    /// `ps4.asm:7472-7474`) and writes `$F3` for one it takes
    /// (`ps4.asm:7476`).
    fn input_over(
        &mut self,
        slots: &[SkillSlotView],
        previous: Pad,
        pad: Pad,
    ) -> (Option<RoundOrders>, Option<u8>) {
        let rows = slots.len().clamp(1, VEHICLE_SKILL_ROWS);
        let stepped = if pad.is_pressed(previous, Button::Up) {
            self.cursor = (self.cursor + rows - 1) % rows;
            true
        } else if pad.is_pressed(previous, Button::Down) {
            self.cursor = (self.cursor + 1) % rows;
            true
        } else {
            false
        };
        self.visited[self.cursor] = true;
        let orders = slots
            .get(self.cursor)
            .filter(|slot| accept_pressed(previous, pad) && slot.current > 0)
            .map(|slot| RoundOrders::Commands(vec![Command::VehicleSkill(slot.id)]));
        let sound = window_sound(stepped, orders.is_some());
        (orders, sound)
    }

    /// What the window draws.
    pub(crate) fn view(self, runtime: &Runtime) -> MenuView {
        let slots = vehicle_slots(runtime);
        MenuView::VehicleSkills {
            cursor: self.cursor.min(slots.len().saturating_sub(1)),
            visited: self.visited,
            slots,
        }
    }

    /// Zero-allocation identity check against a previously produced
    /// [`MenuView::VehicleSkills`].
    pub(crate) fn matches_view(
        self,
        cursor: usize,
        visited: [bool; VEHICLE_SKILL_ROWS],
        slots: &[SkillSlotView],
    ) -> bool {
        cursor == self.cursor.min(slots.len().saturating_sub(1)) && visited == self.visited
    }
}

/// The mounted record's skill rows, read live from the battle roster.
///
/// This is the S3 fidelity fix the brief names: the shell kept its own copy of
/// the mounted record's skills and subtracted a use when the window closed
/// (the Godot crate's battle input module before commit 25701a1,
/// `self.vehicle_skills[...].current -= 1`),
/// while the engine subtracts the use from the battle record the moment the
/// command resolves (`psiv-core/src/battle/engine.rs`, `Command::VehicleSkill`).
/// Reading the roster means the window shows the record, and the absorbed
/// record carries the count back into game state at battle end.
pub(crate) fn vehicle_slots(runtime: &Runtime) -> Vec<SkillSlotView> {
    runtime
        .battle_roster()
        .and_then(|roster| roster.side(Side::Party).next())
        .map_or_else(Vec::new, |fighter| vehicle_rows(&fighter.stats))
}

/// The rows `Battle_VehOpenSkills` (`ps4.asm:7386`) draws from a mounted
/// fighter: the mask's first two skills, each with the uses of its **use
/// slot**, `$6A(a2)` for the first (`ps4.asm:7406`) and `$6C(a2)` for the
/// second (`ps4.asm:7429`). The battle member lists its ids in that order
/// (`psiv_core::vehicle::battle_member_with_hp`), so an id's place in
/// `skills` is the slot whose uses it shows.
fn vehicle_rows(stats: &Stats) -> Vec<SkillSlotView> {
    stats
        .skills
        .iter()
        .copied()
        .enumerate()
        .filter(|(_, id)| *id != 0)
        .take(VEHICLE_SKILL_ROWS)
        .map(|(slot, id)| SkillSlotView {
            id,
            current: stats.curr_skill_uses[slot],
            max: stats.max_skill_uses[slot],
        })
        .collect()
}
