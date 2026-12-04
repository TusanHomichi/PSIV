//! The main options window, `COMD`/`MACR`/`RUN` on foot and `ATTAC`/`OPTIN`/
//! `RUN` mounted, and which menus keep the enemy name window up above it.

use psiv_runtime::MenuView;

use super::chrome::{BattleChrome, Quad, WindowRect};
use super::layout::tile_dest;
use super::ui::{COMMAND_CURSOR_CELLS, COMMAND_RECT, COMMAND_TEXT_RECT, MOUNTED_COMMAND_RECT};
use super::window_lines::CursorWords;

/// The window whole: `Battle_OpenMainOptions`' 8x7 on foot,
/// `Battle_VehOpenMainOptions`' 9x7 mounted, both at `$FFFF8286`.
pub(super) const fn rect(mounted: bool) -> WindowRect {
    if mounted {
        MOUNTED_COMMAND_RECT
    } else {
        COMMAND_RECT
    }
}

/// The rows' labels: `loc_27E6E8` on foot, `loc_27E75E` mounted.
pub(super) const fn labels(mounted: bool) -> &'static str {
    if mounted {
        "ATTAC\nOPTIN\nRUN"
    } else {
        "COMD\nMACR\nRUN"
    }
}

/// The cursor word on each row. On foot every row's label string starts
/// with `$67` (`$E6E7`); mounted, `Battle_VehOpenMainOptions` writes `$E196`
/// before each label (`ps4.asm:1972`). The selected row blinks red.
pub(super) const fn cursor_words(mounted: bool, cursor: usize, red: bool) -> [u16; 3] {
    let words = CursorWords::of(mounted);
    [
        words.word(cursor == 0, red),
        words.word(cursor == 1, red),
        words.word(cursor == 2, red),
    ]
}

/// The window while it grows open or closes: `width` cells of the whole
/// window's `full_width`, centred on it (`Battle_CreateWindow` adds
/// `(d1 - width) & ~1` bytes to `$FFFF8286`), `cell` pixels a cell.
pub(super) fn growing_rect(mounted: bool, width: u8, full_width: u8, cell: f32) -> WindowRect {
    let whole = rect(mounted);
    let offset = f32::from((full_width.saturating_sub(width) & !1) / 2);
    WindowRect {
        x: whole.x + offset * cell,
        w: f32::from(width) * cell,
        ..whole
    }
}

/// Whether the window is up whole this frame, and if so its selected row
/// and whether that row's cursor shows red. On the main options the cursor
/// blinks (`blink_red`). Under the mounted skill window it is the row OPTIN
/// was chosen on, `top_cursor`, red: `Battle_UpdateRedCursor` writes the red
/// word on the frame accept is pressed (`ps4.asm:1567`) and nothing redraws
/// the window until `Battle_VehExitSkills` (`ps4.asm:7485`). `None` while it
/// grows or closes and under every other window.
pub(super) fn whole(
    menu: Option<&MenuView>,
    top_cursor: usize,
    blink_red: bool,
) -> Option<(usize, bool)> {
    match menu? {
        MenuView::Top {
            width: None,
            cursor,
            ..
        } => Some((*cursor, blink_red)),
        MenuView::VehicleSkills { .. } => Some((top_cursor, true)),
        MenuView::Top { width: Some(_), .. } | MenuView::Commands(_) | MenuView::Macros { .. } => {
            None
        }
    }
}

/// Draws the window whole, its labels and its cursor words.
pub(super) fn draw(
    chrome: &BattleChrome,
    mounted: bool,
    cursor: usize,
    red: bool,
    quads: &mut Vec<Quad>,
) {
    if let Some(frame) = chrome.frame(rect(mounted)) {
        quads.extend(frame);
        quads.extend(chrome.text_with_pitch(labels(mounted), COMMAND_TEXT_RECT, 16.0));
    }
    for ((column, row), word) in COMMAND_CURSOR_CELLS
        .into_iter()
        .zip(cursor_words(mounted, cursor, red))
    {
        quads.extend(chrome.window_word(word, tile_dest(column, row)));
    }
}

/// Whether `menu` keeps the enemy name window up. It opens with the battle
/// (the enemy group's `EnemyGroup_SetupNames`, mounted or not) and is erased
/// only as the round's commands are set, so it stays over the main options,
/// every per-character window and the mounted skill window.
pub(super) const fn names_enemy(menu: Option<&MenuView>) -> bool {
    matches!(
        menu,
        Some(MenuView::Top { .. } | MenuView::Commands(_) | MenuView::VehicleSkills { .. })
    )
}
