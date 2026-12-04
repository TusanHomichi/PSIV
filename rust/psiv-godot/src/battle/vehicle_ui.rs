//! Retail vehicle skill window: its name table and its plane cells.
//!
//! `Battle_VehOpenSkills` (`ps4.asm:7386-7457`) builds the window in a
//! scratch plane at `$FFFF0000` and copies it out, so every cell below is a
//! scratch-plane address read as the battle plane's (64 cells, `$80` bytes,
//! a row): `$FFFF050C` is row 10, column 6, the same cell as `$FFFF850C`,
//! which `Battle_VehSkills` blinks.
//!
//! It draws, as every mounted window does, with the mounted chrome:
//! `Battle_SetupWindow`'s vehicle frame and `Battle_UpdateRedCursor`'s
//! `$E197`/`$E196` cursor ([`CursorWords::MOUNTED`]), over the main options
//! the routine leaves open under it.

use godot::prelude::godot_error;
use psiv_runtime::SkillSlotView;

use super::chrome::{BattleChrome, Quad, WindowRect};
use super::command_window::entry_line;
use super::layout::tile_dest;
use super::window_lines::CursorWords;

/// `VehicleAttackNames`, `ps4.asm:321193-321201`.
///
/// The name table is presentation: the runtime counts the record's slots
/// (`SkillSlotView { id, current, max }`) and this module prints the id the
/// cartridge's own table names.
pub(super) const SKILL_NAMES: [&str; 8] = [
    "CLUSTER", "GRAVITN", "TH.GRID", "X-BURST", "NAPALM", "NOTHING", "N-SPHER", "NOTHING",
];

/// The name `VehicleAttackNames` gives skill `id` (one-based; zero reads
/// the first entry, as before), or `None` past the table's end.
pub(super) fn skill_name(id: u8) -> Option<&'static str> {
    SKILL_NAMES.get(usize::from(id.saturating_sub(1))).copied()
}

/// The window's first plane column and row, and its size in cells:
/// `Battle_CreateWindow` opens the `moveq #$E, d1` by `moveq #5, d2` window
/// at `$FFFF848A` (`ps4.asm:7452-7456`).
pub(super) const WINDOW_COLUMN: i32 = 5;
pub(super) const WINDOW_ROW: i32 = 9;
pub(super) const WINDOW_WIDTH: i32 = 14;
pub(super) const WINDOW_HEIGHT: i32 = 5;
/// The plane rows of the two entries, `$FFFF050C` and `$FFFF060C`: one
/// column, an entry every second row. The routine finds exactly two skills
/// in the mask (`$62(a2)`) and draws no more.
pub(super) const ENTRY_ROWS: [i32; 2] = [10, 12];
/// The cursor cell, `$050C`/`$060C`: `move.w #$E6E7, (a1)`.
pub(super) const CURSOR_COLUMN: i32 = 6;
/// The word `Battle_VehOpenSkills` seeds each cursor cell with: the on-foot
/// blue cursor, `$E6E7` (US ROM `$50FC`, `$5146`), not the mounted one.
pub(super) const SEED_CURSOR: u16 = 0x6E7;
/// The name's first cell, two on (`addq.w #4, a1`): `$0510`/`$0610`. The
/// longest `VehicleAttackNames` entry, seven letters, ends at column 14.
pub(super) const NAME_COLUMN: i32 = 8;
/// The separator cell, `$0520`/`$0620`: window word [`SLASH_WORD`].
pub(super) const SLASH_COLUMN: i32 = 16;
/// The uses cell, `$0522`/`$0622`: one digit, the record's current uses
/// (`$6A(a2)`/`$6C(a2)`, `ps4.asm:7406`, `7429`); the maximum is not drawn.
pub(super) const USES_COLUMN: i32 = 17;
/// `move.w #$6FF, d4`.
pub(super) const SLASH_WORD: u16 = 0x6FF;

/// What one cell of the window's content holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Word {
    /// A window-art pattern ([`BattleChrome::window_word_on`]).
    Window(u16),
    /// A menu-font pattern ([`BattleChrome::font_word_on`]).
    Font(u16),
    /// A name letter, through the window charset.
    Glyph(char),
}

/// One plane cell the window writes over its frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Cell {
    pub(super) column: i32,
    pub(super) row: i32,
    /// The CRAM line of the plane word.
    pub(super) line: usize,
    pub(super) word: Word,
}

/// The uses digit's font word: `move.w #$7DA, d4` then `add.b d2, d4`, a
/// byte add, so a count past 37 wraps inside the `$700` page as retail's does.
pub(super) fn uses_word(current: u8) -> u16 {
    0x700 | u16::from(0xDA_u8.wrapping_add(current))
}

/// The cells `Battle_VehOpenSkills` and `Battle_VehSkills` leave over the
/// frame, entry by entry.
///
/// Both rows carry a cursor: the open routine seeds each with
/// [`SEED_CURSOR`]. `Battle_VehSkills` blinks the selected row between
/// `$E197` and `$E196` (`red`), and `Battle_UpdateRedCursor` writes `$E196`
/// to a row the cursor leaves (`ps4.asm:1567`), so a row keeps the seed until
/// the cursor first reaches it. The view carries no cursor history (#863):
/// the window opens on the first entry, so a row before the cursor has been
/// left and a row after it not yet reached, retail's word on every path but
/// the one the source notes record.
/// The name, separator and uses take `$E000` (line 3), or `$C000` (line 2)
/// when no uses are left (`ps4.asm:7405-7408`); `Battle_VehSkills` refuses
/// that entry by reading the `$C000` word back (`ps4.asm:7472-7474`). An id
/// past `VehicleAttackNames` leaves its name cells empty.
pub(super) fn cells(slots: &[SkillSlotView], cursor: usize, red: bool) -> Vec<Cell> {
    let mut cells = Vec::new();
    for (index, (slot, row)) in slots.iter().zip(ENTRY_ROWS).enumerate() {
        let cursor_word = match index.cmp(&cursor) {
            std::cmp::Ordering::Equal => CursorWords::MOUNTED.word(true, red),
            std::cmp::Ordering::Less => CursorWords::MOUNTED.blue,
            std::cmp::Ordering::Greater => SEED_CURSOR,
        };
        cells.push(Cell {
            column: CURSOR_COLUMN,
            row,
            line: 3,
            word: Word::Window(cursor_word),
        });
        let line = entry_line(slot.current > 0);
        let name = skill_name(slot.id).unwrap_or_default();
        cells.extend(
            name.chars()
                .zip(NAME_COLUMN..)
                .map(|(letter, column)| Cell {
                    column,
                    row,
                    line,
                    word: Word::Glyph(letter),
                }),
        );
        cells.push(Cell {
            column: SLASH_COLUMN,
            row,
            line,
            word: Word::Window(SLASH_WORD),
        });
        cells.push(Cell {
            column: USES_COLUMN,
            row,
            line,
            word: Word::Font(uses_word(slot.current)),
        });
    }
    cells
}

/// Draws the window and its [`cells`].
pub(super) fn draw(
    chrome: &BattleChrome,
    slots: &[SkillSlotView],
    cursor: usize,
    red: bool,
    quads: &mut Vec<Quad>,
) {
    let cell = chrome.cell;
    let Some(frame) = chrome.frame(WindowRect {
        x: WINDOW_COLUMN as f32 * cell,
        y: WINDOW_ROW as f32 * cell,
        w: WINDOW_WIDTH as f32 * cell,
        h: WINDOW_HEIGHT as f32 * cell,
    }) else {
        return;
    };
    quads.extend(frame);
    for slot in slots.iter().take(ENTRY_ROWS.len()) {
        if skill_name(slot.id).is_none() {
            godot_error!(
                "vehicle skill id {} has no VehicleAttackNames entry",
                slot.id
            );
        }
    }
    for Cell {
        column,
        row,
        line,
        word,
    } in cells(slots, cursor, red)
    {
        let dest = tile_dest(column, row);
        match word {
            Word::Window(pattern) => quads.extend(chrome.window_word_on(line, pattern, dest)),
            Word::Font(pattern) => quads.extend(chrome.font_word_on(line, pattern, dest)),
            Word::Glyph(letter) => quads.extend(chrome.text_on(
                line,
                letter.encode_utf8(&mut [0; 4]),
                WindowRect {
                    x: dest.position.x,
                    y: dest.position.y,
                    w: dest.size.x,
                    h: dest.size.y,
                },
            )),
        }
    }
}
