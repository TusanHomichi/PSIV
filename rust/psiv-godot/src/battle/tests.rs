//! Pure checks of the battle presentation's retail tables.

use std::collections::BTreeSet;

use psiv_runtime::SkillSlotView;

use super::chrome::{damage_cells, damage_words_drawn};
use super::vehicle_ui::{
    CURSOR_COLUMN, Cell, ENTRY_ROWS, NAME_COLUMN, SKILL_NAMES, SLASH_COLUMN, USES_COLUMN,
    WINDOW_COLUMN, WINDOW_HEIGHT, WINDOW_ROW, WINDOW_WIDTH, Word, cells, skill_name, uses_word,
};

/// Every word a damage number draws is one the chrome builds: a digit whose
/// patterns were missing fell back to plain text for the whole number
/// (3, 4, 7 and 8 draw `$5EB`-`$5ED` and `$5F0`-`$5F2`, `loc_25EC`).
#[test]
fn every_damage_number_draws_from_a_built_word() {
    let built = damage_words_drawn();
    for amount in 0..=1000 {
        for word in damage_cells(amount) {
            assert!(
                built.contains(&word),
                "{amount} draws {word:x?}, which the chrome never builds"
            );
        }
    }
    // The build reads, and checks the inks of, every pattern of the damage
    // half, `$5E4`-`$5F2`; the healing half (ink index 11) is not the damage
    // window's.
    let patterns: BTreeSet<u16> = built.iter().map(|&(pattern, _, _)| pattern).collect();
    assert_eq!(patterns, (0x5e4..=0x5f2).collect::<BTreeSet<u16>>());
}

/// A skill id past `VehicleAttackNames` names nothing instead of panicking
/// the frame; the table's own ids keep their names.
#[test]
fn a_vehicle_skill_id_past_the_table_names_nothing() {
    for (index, name) in SKILL_NAMES.iter().enumerate() {
        let id = u8::try_from(index + 1).unwrap();
        assert_eq!(skill_name(id), Some(*name));
    }
    assert_eq!(skill_name(0), Some(SKILL_NAMES[0]));
    let past = u8::try_from(SKILL_NAMES.len() + 1).unwrap();
    assert_eq!(skill_name(past), None);
    assert_eq!(skill_name(u8::MAX), None);
}

/// The plane cell (column, row) of a `Battle_VehOpenSkills` address: the
/// scratch plane at `$FFFF0000` and the battle plane at `$FFFF8000` both run
/// `$80` bytes, 64 cells, a row.
fn plane_cell(address: u32) -> (i32, i32) {
    let offset = (address & 0x0FFF) as i32;
    ((offset % 0x80) / 2, offset / 0x80)
}

fn slot(id: u8, current: u8, max: u8) -> SkillSlotView {
    SkillSlotView { id, current, max }
}

/// The LAND ROVER's two skills: `VehicleData`'s mask `$03`, eight uses each.
fn land_rover() -> [SkillSlotView; 2] {
    [slot(1, 8, 8), slot(2, 8, 8)]
}

fn at(cells: &[Cell], column: i32, row: i32) -> Option<Cell> {
    let mut found = cells
        .iter()
        .filter(|cell| (cell.column, cell.row) == (column, row));
    let cell = found.next().copied();
    assert!(found.next().is_none(), "two cells at ({column}, {row})");
    cell
}

/// The window opens where `Battle_CreateWindow` puts it: the 14x5 window at
/// `$FFFF848A` (`ps4.asm:7452-7456`), not the main options' cell.
#[test]
fn the_vehicle_skill_window_opens_at_its_retail_plane_cell() {
    assert_eq!((WINDOW_COLUMN, WINDOW_ROW), plane_cell(0xFFFF_848A));
    assert_eq!((WINDOW_WIDTH, WINDOW_HEIGHT), (0xE, 5));
}

/// Each entry writes its cursor, name, separator and uses into the scratch
/// plane cells the routine names, one entry below the other.
#[test]
fn each_vehicle_skill_entry_writes_its_retail_cells() {
    let cells = cells(&land_rover(), 0, false);
    for (row_base, row) in [(0x0500_u32, ENTRY_ROWS[0]), (0x0600, ENTRY_ROWS[1])] {
        let cursor = plane_cell(0xFFFF_0000 + row_base + 0x0C);
        let name = plane_cell(0xFFFF_0000 + row_base + 0x10);
        let slash = plane_cell(0xFFFF_0000 + row_base + 0x20);
        let uses = plane_cell(0xFFFF_0000 + row_base + 0x22);
        assert_eq!(cursor, (CURSOR_COLUMN, row));
        assert_eq!(name, (NAME_COLUMN, row));
        assert_eq!(slash, (SLASH_COLUMN, row));
        assert_eq!(uses, (USES_COLUMN, row));
        for (column, row) in [cursor, name, slash, uses] {
            assert!(at(&cells, column, row).is_some(), "({column}, {row}) empty");
        }
    }
    // One column of two rows, `$100` bytes apart: no second column.
    assert_eq!(ENTRY_ROWS, [10, 12]);
    assert!(cells.iter().all(|cell| ENTRY_ROWS.contains(&cell.row)));
}

/// Every `VehicleAttackNames` entry prints whole, from its first cell, in
/// glyphs the menu font has (no `?` stand-in), and stops before the cell the
/// routine leaves blank ahead of the separator.
#[test]
fn every_vehicle_skill_name_prints_whole_in_retail_glyphs() {
    let glyphs = crate::menu_font::retail_glyphs();
    for (index, name) in SKILL_NAMES.iter().enumerate() {
        let id = u8::try_from(index + 1).unwrap();
        for (entry, row) in ENTRY_ROWS.into_iter().enumerate() {
            let mut slots = land_rover();
            slots[entry] = slot(id, 3, 8);
            let cells = cells(&slots, 0, false);
            let printed: String = (NAME_COLUMN..SLASH_COLUMN)
                .map_while(|column| match at(&cells, column, row)?.word {
                    Word::Glyph(letter) => Some(letter),
                    _ => None,
                })
                .collect();
            assert_eq!(printed, *name, "id {id} in entry {entry}");
            assert!(NAME_COLUMN + i32::try_from(name.len()).unwrap() < SLASH_COLUMN);
            assert!(at(&cells, SLASH_COLUMN - 1, row).is_none());
            for letter in name.chars() {
                assert!(
                    glyphs.contains_key(&letter),
                    "{name}: no glyph for {letter:?}"
                );
            }
        }
    }
    for name in ["CLUSTER", "GRAVITN", "TH.GRID", "X-BURST", "N-SPHER"] {
        assert_eq!(name.len(), 7);
        assert!(SKILL_NAMES.contains(&name));
    }
}

/// The separator is window word `$6FF` and the uses one font digit,
/// `$7DA` plus the *current* uses; the maximum is never drawn.
#[test]
fn a_vehicle_skill_entry_shows_a_slash_tile_and_one_current_uses_digit() {
    for current in 0..=9_u8 {
        let cells = cells(&[slot(1, current, 9), slot(2, 9 - current, 9)], 0, false);
        for (row, uses) in [(ENTRY_ROWS[0], current), (ENTRY_ROWS[1], 9 - current)] {
            assert_eq!(
                at(&cells, SLASH_COLUMN, row).map(|cell| cell.word),
                Some(Word::Window(0x6FF))
            );
            assert_eq!(
                at(&cells, USES_COLUMN, row).map(|cell| cell.word),
                Some(Word::Font(0x7DA + u16::from(uses)))
            );
            assert!(at(&cells, USES_COLUMN + 1, row).is_none());
        }
    }
    // `add.b d2, d4`: the count adds to the low byte only.
    assert_eq!(uses_word(10), 0x7E4);
    assert_eq!(uses_word(0x26), 0x700);
    assert_eq!(uses_word(u8::MAX), 0x7D9);
}

/// An entry with no uses left takes `$C000` (line 2) on its name, separator
/// and digit; one with uses takes `$E000` (line 3). The cursor is always
/// `$E6E7`/`$E6E8`, line 3.
#[test]
fn a_spent_vehicle_skill_dims_to_line_two() {
    let cells = cells(&[slot(1, 0, 8), slot(2, 4, 8)], 0, true);
    for (row, line) in [(ENTRY_ROWS[0], 2), (ENTRY_ROWS[1], 3)] {
        for cell in cells.iter().filter(|cell| cell.row == row) {
            let expected = if cell.column == CURSOR_COLUMN {
                3
            } else {
                line
            };
            assert_eq!(cell.line, expected, "{cell:?}");
        }
        assert!(cells.iter().filter(|cell| cell.row == row).count() > 3);
    }
}

/// Both entries carry a cursor word; the selected one is red only while the
/// blink is on, whatever its uses.
#[test]
fn the_vehicle_skill_cursor_blinks_on_the_selected_entry() {
    let cursor_words = |slots: &[SkillSlotView], cursor, red| {
        let cells = cells(slots, cursor, red);
        ENTRY_ROWS.map(|row| at(&cells, CURSOR_COLUMN, row).map(|cell| (cell.word, cell.line)))
    };
    let red = Some((Word::Window(0x6E8), 3));
    let blue = Some((Word::Window(0x6E7), 3));
    assert_eq!(cursor_words(&land_rover(), 0, true), [red, blue]);
    assert_eq!(cursor_words(&land_rover(), 1, true), [blue, red]);
    assert_eq!(cursor_words(&land_rover(), 0, false), [blue, blue]);
    assert_eq!(cursor_words(&land_rover(), 1, false), [blue, blue]);
    let spent = [slot(1, 0, 8), slot(2, 0, 8)];
    assert_eq!(cursor_words(&spent, 1, true), [blue, red]);
}

/// No two cells share a plane cell, and every one sits inside the frame
/// (columns 6..=17, rows 10..=12); a slot past the two rows is not drawn.
#[test]
fn vehicle_skill_cells_stay_inside_the_frame_without_overlap() {
    let mut slots = Vec::new();
    for id in 1..=8 {
        slots.push(slot(id, id % 3, 8));
    }
    for cursor in 0..slots.len() {
        for red in [false, true] {
            let cells = cells(&slots, cursor, red);
            let mut seen = BTreeSet::new();
            for cell in &cells {
                assert!(seen.insert((cell.column, cell.row)), "{cell:?} overlaps");
                assert!(
                    (WINDOW_COLUMN + 1..WINDOW_COLUMN + WINDOW_WIDTH - 1).contains(&cell.column),
                    "{cell:?}"
                );
                assert!(
                    (WINDOW_ROW + 1..WINDOW_ROW + WINDOW_HEIGHT - 1).contains(&cell.row),
                    "{cell:?}"
                );
            }
            // Two rows: cursor, 7 letters, separator and digit each.
            assert_eq!(cells.len(), 2 * (1 + 7 + 2));
        }
    }
}

/// An id past `VehicleAttackNames` leaves its name cells empty but keeps the
/// entry's cursor, separator and uses.
#[test]
fn a_vehicle_skill_id_past_the_table_draws_no_name() {
    let cells = cells(&[slot(9, 2, 8), slot(2, 8, 8)], 0, true);
    let row = ENTRY_ROWS[0];
    assert!(
        cells
            .iter()
            .all(|cell| cell.row != row || !matches!(cell.word, Word::Glyph(_)))
    );
    for column in [CURSOR_COLUMN, SLASH_COLUMN, USES_COLUMN] {
        assert!(at(&cells, column, row).is_some(), "column {column}");
    }
}
