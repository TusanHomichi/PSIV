//! Pure checks of the battle presentation's retail tables.

use std::collections::BTreeSet;
use std::path::PathBuf;

use psiv_data::Role;
use psiv_data::color::cram_rgb;
use psiv_runtime::{MenuView, SkillSlotView};

use super::chrome::{DAMAGE_INDICES, WindowRect, damage_cells, damage_words_drawn};
use super::layout::message_rect;
use super::options;
use super::ui::{
    COMMAND_CURSOR_CELLS, COMMAND_RECT, COMMAND_TEXT_RECT, LONG_TRANSIENT_MESSAGE_RECT,
    MOUNTED_COMMAND_RECT, TRANSIENT_MESSAGE_RECT, VICTORY_RECT, WIDE_MESSAGE_RECT,
};
use super::vehicle_panel::{PANEL_ROW, READOUT_COLUMN, READOUT_ROW};
use super::vehicle_ui::{
    CURSOR_COLUMN, Cell, ENTRY_ROWS, NAME_COLUMN, SEED_CURSOR, SKILL_NAMES, SLASH_COLUMN,
    USES_COLUMN, WINDOW_COLUMN, WINDOW_HEIGHT, WINDOW_ROW, WINDOW_WIDTH, Word, cells, skill_name,
    uses_word,
};
use super::window_lines::{CursorWords, FrameWords, WindowLines, frame_word, recolor_rgba};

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

/// A window as `Battle_VehOpenSkills` opens it on row 0: only that row
/// visited.
const FRESH: [bool; 2] = [true, false];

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
    let cells = cells(&land_rover(), 0, FRESH, false);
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
            let cells = cells(&slots, 0, FRESH, false);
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
        let cells = cells(
            &[slot(1, current, 9), slot(2, 9 - current, 9)],
            0,
            FRESH,
            false,
        );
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
/// and digit; one with uses takes `$E000` (line 3). The cursor is always on
/// line 3.
#[test]
fn a_spent_vehicle_skill_dims_to_line_two() {
    let cells = cells(&[slot(1, 0, 8), slot(2, 4, 8)], 0, FRESH, true);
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

/// Both entries carry a cursor word, on line 3. The selected one blinks
/// `Battle_UpdateRedCursor`'s `$E197`/`$E196`, whatever its uses; a row the
/// cursor has stood on since the window opened takes `$E196`, and one it has
/// not reached keeps the `$E6E7` `Battle_VehOpenSkills` seeded it with,
/// whichever side of the cursor it is on. Negative: drawing rows above the
/// cursor `$E196` and rows below it the seed gives row 1 the seed after row
/// 0, row 1, row 0, and row 0 `$E196` in a window reopened on row 1.
#[test]
fn the_vehicle_skill_cursor_blinks_the_mounted_words_over_the_seed() {
    let cursor_words = |slots: &[SkillSlotView], cursor, visited, red| {
        let cells = cells(slots, cursor, visited, red);
        ENTRY_ROWS.map(|row| at(&cells, CURSOR_COLUMN, row).map(|cell| (cell.word, cell.line)))
    };
    let red = Some((Word::Window(0x197), 3));
    let blue = Some((Word::Window(0x196), 3));
    let seed = Some((Word::Window(0x6E7), 3));
    let both = [true, true];
    assert_eq!(SEED_CURSOR, 0x6E7);
    assert_eq!(cursor_words(&land_rover(), 0, FRESH, true), [red, seed]);
    assert_eq!(cursor_words(&land_rover(), 0, FRESH, false), [blue, seed]);
    assert_eq!(cursor_words(&land_rover(), 1, both, true), [blue, red]);
    assert_eq!(cursor_words(&land_rover(), 1, both, false), [blue, blue]);
    assert_eq!(
        cursor_words(&land_rover(), 0, both, true),
        [red, blue],
        "row 0, row 1, row 0: row 1 has been visited"
    );
    assert_eq!(
        cursor_words(&land_rover(), 1, [false, true], true),
        [seed, red],
        "reopened on row 1: row 0 is seeded again"
    );
    let spent = [slot(1, 0, 8), slot(2, 0, 8)];
    assert_eq!(cursor_words(&spent, 1, both, true), [blue, red]);
}

/// `Battle_SetupWindow` (`ps4.asm:311176`) frames with `$E198`/`$E199`/
/// `$E19A` while mounted, each role in the flips `Battle_SetupWindow2`
/// gives it; the interior is `$E680` either way.
#[test]
fn a_mounted_window_frames_with_the_vehicle_words_in_retail_flips() {
    let mounted = [
        (Role::CornerTopLeft, 0xE198),
        (Role::EdgeTop, 0xE199),
        (Role::CornerTopRight, 0xE998),
        (Role::EdgeLeft, 0xE19A),
        (Role::Fill, 0xE680),
        (Role::EdgeRight, 0xE99A),
        (Role::CornerBottomLeft, 0xF198),
        (Role::EdgeBottom, 0xF199),
        (Role::CornerBottomRight, 0xF998),
    ];
    for (role, word) in mounted {
        assert_eq!(frame_word(role, FrameWords::MOUNTED), word, "{role:?}");
        // Priority and line 3, as on foot.
        assert_eq!(frame_word(role, FrameWords::ON_FOOT) & 0xE000, 0xE000);
    }
    assert_eq!(
        frame_word(Role::CornerBottomRight, FrameWords::ON_FOOT),
        0xFEE9
    );
    assert_eq!(frame_word(Role::EdgeRight, FrameWords::ON_FOOT), 0xEEF3);
}

/// The local runtime pack, or `None` (and a note) without one.
fn local_pack() -> Option<PathBuf> {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let pack = std::env::var_os("PSIV_RUNTIME_PACK")
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join("runtime-pack"));
    if pack.exists() {
        Some(pack)
    } else {
        eprintln!("runtime pack not present at {}; skipping", pack.display());
        None
    }
}

/// On foot the battle frame is the window art it was before: each of
/// `Battle_SetupWindow`'s on-foot words names the strip cell and flips
/// `dialogue/window.json` gives that role. A missing pack skips.
#[test]
fn the_on_foot_battle_frame_is_the_window_strip_cells_the_roles_name() {
    let Some(pack) = local_pack() else { return };
    let text = std::fs::read_to_string(pack.join("dialogue/window.json")).expect("window.json");
    let window: serde_json::Value = serde_json::from_str(&text).expect("window.json parses");
    for role in Role::ALL {
        let tile = &window["roles"][role.as_str()];
        let word = frame_word(role, FrameWords::ON_FOOT);
        let pattern = i64::from(word & 0x07FF);
        assert_eq!(tile["vram_tile"].as_i64(), Some(pattern), "{role:?}");
        assert_eq!(tile["x"].as_i64(), Some((pattern - 0x680) * 8), "{role:?}");
        assert_eq!(tile["y"].as_i64(), Some(0), "{role:?}");
        assert_eq!(
            tile["flip_h"].as_bool(),
            Some(word & 0x0800 != 0),
            "{role:?}"
        );
        assert_eq!(
            tile["flip_v"].as_bool(),
            Some(word & 0x1000 != 0),
            "{role:?}"
        );
    }
}

/// The two red-cursor pairs: `Battle_UpdateRedCursor2`'s on foot,
/// `Battle_UpdateRedCursor`'s (`ps4.asm:1567`) mounted.
#[test]
fn the_mounted_cursor_blinks_e197_and_e196() {
    assert_eq!(
        CursorWords::of(true),
        CursorWords {
            red: 0x197,
            blue: 0x196
        }
    );
    assert_eq!(
        CursorWords::of(false),
        CursorWords {
            red: 0x6E8,
            blue: 0x6E7
        }
    );
}

/// The mounted main options are `Battle_VehOpenMainOptions`' 9x7 window at
/// `$FFFF8286` (`ps4.asm:1972`), each row seeded `$E196` and the selected
/// one blinking `$E197`; on foot they stay the 8x7 window and `$6E8`/`$6E7`.
#[test]
fn the_mounted_main_options_are_nine_by_seven_with_vehicle_cursors() {
    let cells = |rect: super::chrome::WindowRect| {
        ((rect.x / 8.0, rect.y / 8.0), (rect.w / 8.0, rect.h / 8.0))
    };
    let (origin, _) = cells(options::rect(true));
    assert_eq!(origin, {
        let (column, row) = plane_cell(0xFFFF_8286);
        (column as f32, row as f32)
    });
    assert_eq!(cells(options::rect(true)).1, (9.0, 7.0));
    assert_eq!(cells(options::rect(false)), cells(COMMAND_RECT));
    assert_eq!(cells(options::rect(false)).1, (8.0, 7.0));
    assert_eq!(cells(MOUNTED_COMMAND_RECT), cells(options::rect(true)));
    // `$FFFF8308`, `$8408`, `$8508`: the cursor cells, mounted or not.
    assert_eq!(
        COMMAND_CURSOR_CELLS,
        [0x8308, 0x8408, 0x8508].map(|offset| plane_cell(0xFFFF_0000 + offset))
    );
    assert_eq!(options::cursor_words(true, 0, true), [0x197, 0x196, 0x196]);
    assert_eq!(options::cursor_words(true, 2, true), [0x196, 0x196, 0x197]);
    assert_eq!(options::cursor_words(true, 1, false), [0x196; 3]);
    assert_eq!(options::cursor_words(false, 1, true), [0x6E7, 0x6E8, 0x6E7]);
    assert_eq!(options::labels(true), "ATTAC\nOPTIN\nRUN");
    // Each window's labels end at or before its right edge column, which
    // `ATTAC` and `OPTIN` reach only in the mounted ninth column.
    let fits = |mounted: bool, labels: &str| {
        let rect = options::rect(mounted);
        let text_column = (COMMAND_TEXT_RECT.x / 8.0) as usize;
        let right_edge = ((rect.x + rect.w) / 8.0) as usize - 1;
        let longest = labels.lines().map(str::len).max().unwrap();
        text_column + longest <= right_edge
    };
    assert!(fits(true, options::labels(true)));
    assert!(fits(false, options::labels(false)));
    assert!(
        !fits(false, options::labels(true)),
        "ATTAC needs the ninth column"
    );
}

/// Choosing OPTIN leaves the main options open under the skill window, so
/// the skill window draws over them: OPTIN's cursor red (the frame accept
/// was pressed on, `ps4.asm:2036`), the others `$E196`. The skill window
/// covers rows 9-11 of them but not the RUN cursor's cell left of it.
#[test]
fn the_mounted_main_options_stay_under_the_skill_window() {
    let skills = MenuView::VehicleSkills {
        slots: land_rover().to_vec(),
        cursor: 1,
        visited: [true, true],
    };
    // OPTIN is the main options' second row; the blink does not reach it.
    for blink in [false, true] {
        assert_eq!(options::whole(Some(&skills), 1, blink), Some((1, true)));
    }
    assert_eq!(options::cursor_words(true, 1, true), [0x196, 0x197, 0x196]);
    let (column, row) = (
        (options::rect(true).x / 8.0) as i32,
        (options::rect(true).y / 8.0) as i32,
    );
    let options_rows = row..row + 7;
    let skill_rows = WINDOW_ROW..WINDOW_ROW + WINDOW_HEIGHT;
    let skill_columns = WINDOW_COLUMN..WINDOW_COLUMN + WINDOW_WIDTH;
    assert!(options_rows.clone().any(|row| skill_rows.contains(&row)));
    assert!((column..column + 9).any(|column| skill_columns.contains(&column)));
    let (run_column, run_row) = COMMAND_CURSOR_CELLS[2];
    assert!(skill_rows.contains(&run_row) && !skill_columns.contains(&run_column));
}

/// The main options draw whole with their own blink, and under no window
/// but the mounted skill window; while they grow or close they are an empty
/// box centred on the whole window, nine cells mounted.
#[test]
fn the_main_options_draw_whole_only_on_their_own_or_under_the_skill_window() {
    let top = |width| MenuView::Top {
        cursor: 2,
        width,
        full_width: 9,
    };
    assert_eq!(options::whole(Some(&top(None)), 2, true), Some((2, true)));
    assert_eq!(options::whole(Some(&top(None)), 2, false), Some((2, false)));
    assert_eq!(options::whole(Some(&top(Some(5))), 2, true), None);
    let macros = MenuView::Macros {
        cursor: 0,
        slots: Vec::new(),
    };
    assert_eq!(options::whole(Some(&macros), 1, true), None);
    assert_eq!(options::whole(None, 1, true), None);

    let growing = options::growing_rect(true, 5, 9, 8.0);
    let whole = options::rect(true);
    assert_eq!((growing.y, growing.h), (whole.y, whole.h));
    assert_eq!(
        growing.x,
        whole.x + 16.0,
        "two cells in: (9 - 5) & !1 bytes"
    );
    assert_eq!(growing.w, 40.0);
    assert_eq!(options::growing_rect(false, 8, 8, 8.0), COMMAND_RECT);
}

/// The enemy name window opens with every battle, mounted or not
/// (`EnemyGroup_SetupNames`), and stays over the mounted skill window as it
/// does over the main options and per-character windows.
#[test]
fn the_enemy_name_window_stays_over_the_mounted_skill_window() {
    let skills = MenuView::VehicleSkills {
        slots: land_rover().to_vec(),
        cursor: 0,
        visited: FRESH,
    };
    assert!(options::names_enemy(Some(&skills)));
    let top = MenuView::Top {
        cursor: 0,
        width: None,
        full_width: 9,
    };
    assert!(options::names_enemy(Some(&top)));
    let macros = MenuView::Macros {
        cursor: 0,
        slots: Vec::new(),
    };
    assert!(!options::names_enemy(Some(&macros)));
    assert!(!options::names_enemy(None));
}

/// The lines a mounted battle draws its windows with: all of line 3 is the
/// vehicle's (`loc_76A4` plus 30 bytes an index), line 2 takes `loc_7634`'s
/// `$0460`/`$08A0`, and lines 0-1 keep the on-foot fill and ink.
#[test]
fn a_mounted_battle_recolours_lines_two_and_three() {
    let on_foot = WindowLines::on_foot(0x0600, [0x02CE, 0x0CC4, 0x062E]);
    for line in 0..4 {
        assert_eq!(on_foot.word(line, 14), Some(0x0600), "line {line} fill");
    }
    assert_eq!(
        [0, 1, 2, 3].map(|line| on_foot.word(line, 15)),
        [Some(0x02CE), Some(0x0CC4), Some(0x062E), Some(0x0EEE)]
    );
    assert_eq!(on_foot.word(3, 2), None, "the dialogue colour");
    let rover = vehicle_line_3();
    let mounted = on_foot.mounted(rover, 0x0460, 0x08A0);
    for (index, word) in rover.into_iter().enumerate() {
        assert_eq!(mounted.word(3, index + 1), Some(word));
    }
    assert_eq!(
        (mounted.word(2, 14), mounted.word(2, 15)),
        (Some(0x0460), Some(0x08A0))
    );
    for line in 0..2 {
        assert_eq!(mounted.word(line, 14), on_foot.word(line, 14));
        assert_eq!(mounted.word(line, 15), on_foot.word(line, 15));
    }
}

/// A stand-in for the dialogue palette the window and font PNGs bake
/// (`Pal_Init_Line_3`): distinct made-up colours, index 0 sharing index 1's
/// as black does there, and the two the chrome remaps, the fill `$0620` at
/// index 14 and white at 15.
fn dialogue() -> [[u8; 3]; 16] {
    let mut colors: [[u8; 3]; 16] = std::array::from_fn(|index| {
        let value = u8::try_from(index * 10).unwrap();
        [value, value + 1, value + 2]
    });
    colors[0] = colors[1];
    colors[14] = cram_rgb(0x0620);
    colors[15] = cram_rgb(0x0EEE);
    colors
}

/// A stand-in vehicle line 3, indices 1-15: made-up words, ending with the
/// mounted fill `$0460` and the white every vehicle's line ends with.
fn vehicle_line_3() -> [u16; 15] {
    [
        0x0002, 0x0004, 0x0006, 0x0008, 0x000A, 0x000C, 0x000E, 0x0020, 0x0040, 0x0060, 0x0080,
        0x00A0, 0x00C0, 0x0460, 0x0EEE,
    ]
}

/// On foot the recolour is the two remaps the chrome always made: the
/// dialogue fill `$0620` to the battle's `$0600` on every line, and white to
/// each line's ink. Mounted, line 3 also takes the vehicle's colours for the
/// frame's index 2 and every other index it draws.
#[test]
fn the_on_foot_recolour_only_moves_the_fill_and_the_ink() {
    let dialogue = dialogue();
    let on_foot = WindowLines::on_foot(0x0600, [0x02CE, 0x0CC4, 0x062E]);
    let blue = cram_rgb(0x0600);
    assert_eq!(
        on_foot.recolor_table(&dialogue, 3).unwrap(),
        vec![(dialogue[14], blue)]
    );
    assert_eq!(
        on_foot.recolor_table(&dialogue, 1).unwrap(),
        vec![(dialogue[14], blue), (dialogue[15], cram_rgb(0x0CC4))]
    );
    let rover = vehicle_line_3();
    let mounted = on_foot.mounted(rover, 0x0460, 0x08A0);
    let table = mounted.recolor_table(&dialogue, 3).unwrap();
    assert!(table.contains(&(dialogue[2], cram_rgb(rover[1]))));
    assert!(table.contains(&(dialogue[14], cram_rgb(0x0460))));
    assert_eq!(mounted.color(&dialogue, 3, 15), dialogue[15]);
    // Two drawn indices baking one colour cannot be told apart.
    let mut ambiguous = dialogue;
    ambiguous[5] = ambiguous[9];
    assert!(on_foot.recolor_table(&ambiguous, 3).is_none());
}

/// The pack's dialogue palette bakes one colour per drawn index, so every
/// line's recolour is defined and the chrome builds, on foot and mounted. A
/// missing pack skips.
#[test]
fn the_pack_dialogue_palette_recolours_every_line() {
    let Some(pack) = local_pack() else { return };
    let text = std::fs::read_to_string(pack.join("dialogue/window.json")).expect("window.json");
    let window: serde_json::Value = serde_json::from_str(&text).expect("window.json parses");
    let colors: Vec<[u8; 3]> =
        serde_json::from_value(window["palette"]["colors"].clone()).expect("palette colours");
    let dialogue: [[u8; 3]; 16] = colors.try_into().expect("sixteen colours");
    let on_foot = WindowLines::on_foot(0x0600, [0x02CE, 0x0CC4, 0x062E]);
    let mounted = on_foot.mounted(vehicle_line_3(), 0x0460, 0x08A0);
    for line in 0..4 {
        assert!(
            on_foot.recolor_table(&dialogue, line).is_some(),
            "line {line}"
        );
        assert!(
            mounted.recolor_table(&dialogue, line).is_some(),
            "line {line}"
        );
    }
}

/// A recolour is one pass: a pixel already recoloured is not recoloured
/// again by a later entry, and a transparent pixel is left alone.
#[test]
fn a_recolour_never_chains_and_skips_transparent_pixels() {
    let (a, b, c) = ([1, 2, 3], [4, 5, 6], [7, 8, 9]);
    let mut bytes = vec![1, 2, 3, 255, 4, 5, 6, 255, 1, 2, 3, 0];
    recolor_rgba(&mut bytes, &[(a, b), (b, c)]);
    assert_eq!(bytes, vec![4, 5, 6, 255, 7, 8, 9, 255, 1, 2, 3, 0]);
}

/// Every pixel of the mounted window tiles is an index a mounted line 3
/// sets, so none draws in a dialogue colour; and the damage digits, drawn on
/// line 3 too, take the mounted fill. A missing pack skips.
#[test]
fn the_mounted_tiles_draw_only_indices_the_vehicle_line_sets() {
    let Some(pack) = local_pack() else { return };
    let art = psiv_data::CommandUiArt::load(&pack).expect("the local pack's command art loads");
    let rover = vehicle_line_3();
    let mounted =
        WindowLines::on_foot(0x0600, [0x02CE, 0x0CC4, 0x062E]).mounted(rover, 0x0460, 0x08A0);
    for pattern in 0x196..=0x19E {
        let rows = art.mounted_tile(pattern).expect("a mounted tile");
        for index in rows.iter().flatten() {
            assert!(
                *index == 0 || mounted.word(3, usize::from(*index)).is_some(),
                "${pattern:X} draws index {index}"
            );
        }
    }
    let red = art.mounted_tile(0x197).unwrap();
    let blue = art.mounted_tile(0x196).unwrap();
    let draws = |rows: &[[u8; 8]; 8], index: u8| rows.iter().flatten().any(|&i| i == index);
    assert!(draws(&red, 15) && !draws(&blue, 15), "red fills white");
    assert!(draws(&blue, 14), "blue shows the fill");
    assert_eq!(mounted.color(&dialogue(), 3, 14), cram_rgb(0x0460));
    assert!(
        DAMAGE_INDICES
            .iter()
            .all(|index| mounted.word(3, usize::from(*index)).is_some())
    );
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
        for (red, visited) in [false, true].into_iter().zip([FRESH, [true, true]]) {
            let cells = cells(&slots, cursor, visited, red);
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
    let cells = cells(&[slot(9, 2, 8), slot(2, 8, 8)], 0, FRESH, true);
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

/// With `Vehicle_Index` set the narration windows open six rows up, clear of
/// the machine's panel from row 15 and its readout on row 19: the wide and
/// victory window at `$FFFF8514` for `$FFFF8814` (`loc_4542`,
/// `ps4.asm:6443`), the transient ones at `$FFFF8616` for `$FFFF8916`
/// (`loc_4848`, `ps4.asm:6659`). On foot they stay. Negative: the on-foot
/// rows put the wide window over the readout's row.
#[test]
fn mounted_narration_windows_open_above_the_panel() {
    let origin = |rect: WindowRect| ((rect.x / 8.0) as i32, (rect.y / 8.0) as i32);
    for wide in [WIDE_MESSAGE_RECT, VICTORY_RECT] {
        assert_eq!(origin(wide), plane_cell(0xFFFF_8814));
        assert_eq!(origin(message_rect(wide, false)), plane_cell(0xFFFF_8814));
        assert_eq!(origin(message_rect(wide, true)), plane_cell(0xFFFF_8514));
    }
    for transient in [TRANSIENT_MESSAGE_RECT, LONG_TRANSIENT_MESSAGE_RECT] {
        assert_eq!(origin(transient), plane_cell(0xFFFF_8916));
        assert_eq!(
            origin(message_rect(transient, true)),
            plane_cell(0xFFFF_8616)
        );
    }
    let rows = |rect: WindowRect| {
        let (_, top) = origin(rect);
        top..top + (rect.h / 8.0) as i32
    };
    for rect in [
        WIDE_MESSAGE_RECT,
        VICTORY_RECT,
        TRANSIENT_MESSAGE_RECT,
        LONG_TRANSIENT_MESSAGE_RECT,
    ] {
        assert!(rows(message_rect(rect, true)).end <= PANEL_ROW, "{rect:?}");
    }
    let (wide_column, _) = origin(WIDE_MESSAGE_RECT);
    assert!(rows(WIDE_MESSAGE_RECT).contains(&READOUT_ROW));
    assert!(
        READOUT_COLUMN + 6 > wide_column,
        "the readout reaches column 11"
    );
}
