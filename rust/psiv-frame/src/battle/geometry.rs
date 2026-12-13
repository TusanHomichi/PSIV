//! Pixel positions decoded from the battle layout captures.
use crate::Rect;
use psiv_core::battle::FighterId;
use std::collections::BTreeMap;

/// Plane B in the prepared battle, before the screen crops it
/// (`docs/battle/BATTLE_GEOMETRY.md`, §1).
pub const BACKGROUND: Rect = Rect::new(0, 0, 512, 192);

/// Plane cells are 8x8 pixels, per `docs/battle/BATTLE_GEOMETRY.md` §1.
pub const BATTLE_CELL_PIXELS: i32 = 8;

/// Party columns in fighter-id order. The retail layout is center-out, so the
/// visible order is slot 4, 2, 1, 3, 5. These are the §3 table verbatim.
pub const PARTY_COLUMNS: [i32; 5] = [17, 11, 23, 5, 29];
/// Party art starts at plane row 15 / screen y120, and is 6x6 cells (§3).
pub const PARTY_ROW_Y: i32 = 120;

/// §4 places enemy damage three columns left of the enemy's position byte.
const ENEMY_DAMAGE_COLUMN_OFFSET: i32 = 3;
pub(super) const ENEMY_DAMAGE_Y: i32 = 40;
pub(super) const PARTY_DAMAGE_Y: i32 = 144;
pub(super) const DAMAGE_WIDTH: i32 = 40;
pub(super) const DAMAGE_HEIGHT: i32 = 16;

/// `oracle/layouts/battle_command_idle.json`: `planes.plane_a.chrome_rectangles`
/// entry `kind=enemy_name_window`, `pixel_rect`.
pub(super) const ENEMY_NAME_RECT: Rect = Rect {
    x: 16,
    y: 8,
    width: 96,
    height: 24,
};
/// `oracle/layouts/battle_command_idle.json`: `planes.plane_a.text_runs` run
/// `text=ZORAN BULT`, cell `(3,2)`, pixel `(24,16)`. The same interior origin
/// is used for the runtime enemy name in every command-idle/return capture.
pub(super) const ENEMY_NAME_TEXT_RECT: Rect = Rect {
    x: 24,
    y: 16,
    width: 80,
    height: 8,
};

/// `oracle/layouts/battle_command_idle.json`: `planes.plane_a.chrome_rectangles`
/// entry `kind=command_window`, `pixel_rect`.
pub(super) const COMMAND_RECT: Rect = Rect {
    x: 24,
    y: 40,
    width: 64,
    height: 56,
};
/// The mounted main options: `Battle_VehOpenMainOptions` (`ps4.asm:1972`)
/// opens a `moveq #9, d1` by `moveq #7, d2` window at `$FFFF8286`, the cell
/// of [`COMMAND_RECT`], one cell wider for `ATTAC` and `OPTIN`.
pub(super) const MOUNTED_COMMAND_RECT: Rect = Rect {
    width: 72,
    ..COMMAND_RECT
};
/// `oracle/layouts/battle_command_idle.json`: `planes.plane_a.text_runs` runs
/// `COMD`, `MACR`, and `RUN`, beginning at cell `(6,6)` / pixel `(48,48)`;
/// the decoded line pitch is 16 pixels. The mounted labels start at the same
/// cell: `Battle_VehOpenMainOptions` writes `$E196` at `$FFFF0308` and the
/// label four bytes on.
pub(super) const COMMAND_TEXT_RECT: Rect = Rect {
    x: 48,
    y: 48,
    width: 40,
    height: 48,
};

/// `oracle/layouts/battle_victory.json`: `planes.plane_a.chrome_rectangles`
/// entry `kind=victory_window`, `pixel_rect`.
pub(super) const VICTORY_RECT: Rect = Rect {
    x: 80,
    y: 128,
    width: 160,
    height: 40,
};
/// `oracle/layouts/battle_victory.json`: `planes.plane_a.text_runs` run
/// `Victory!`, cell `(11,17)` / pixel `(88,136)`.
pub(super) const VICTORY_TEXT_RECT: Rect = Rect {
    x: 88,
    y: 136,
    width: 144,
    height: 8,
};

/// Non-capture narration uses the decoded transient/wide placements; attack
/// and effect captures have no message rectangle.
pub(super) const TRANSIENT_MESSAGE_RECT: Rect = Rect {
    x: 88,
    y: 144,
    width: 96,
    height: 24,
};
pub(super) const LONG_TRANSIENT_MESSAGE_RECT: Rect = Rect {
    x: 88,
    y: 144,
    width: 144,
    height: 24,
};
pub(super) const WIDE_MESSAGE_RECT: Rect = Rect {
    x: 80,
    y: 128,
    width: 160,
    height: 40,
};

/// `oracle/layouts/battle_command_idle.json`: `planes.plane_a.chrome_rectangles`
/// entry `kind=status_strip`, `pixel_rect`.
pub(super) const STATUS_RECT: Rect = Rect {
    x: 16,
    y: 168,
    width: 288,
    height: 48,
};
/// `oracle/layouts/battle_command_idle.json`: `planes.plane_a.chrome_rectangles`
/// `status_strip.interior` begins at cell `(3,22)` and the decoded tile runs
/// place pane starts at cells 2, 9, 16, 23, and 30 (56-pixel pitch).
pub(super) const STATUS_PANE_START_CELLS: [i32; 5] = [2, 9, 16, 23, 30];
pub(super) const STATUS_NAME_Y: i32 = 176;
pub(super) const STATUS_HP_Y: i32 = 192;
pub(super) const STATUS_TP_Y: i32 = 200;

/// `oracle/layouts/battle_command_idle.json`: selected/disabled command cursor
/// tile runs at row 6/8/10, local command cell x=1 (screen x=32).
pub(super) const COMMAND_CURSOR_CELLS: [(i32, i32); 3] = [(4, 6), (4, 8), (4, 10)];
/// `oracle/layouts/battle_command_idle.json`: separator special cells at
/// global columns 9,16,23,30, rows 21..26, with patterns 0x6f4/0x6f5 and the
/// bottom vertical flip. These holes belong to one status window, not five.
pub(super) const STATUS_SEPARATOR_COLUMNS: [i32; 4] = [9, 16, 23, 30];

/// Converts the formation position byte and the art record's half-width into
/// a top-left pixel. The position byte is the body's centre anchor; the
/// rendered body is `2 * half_width_cells` wide.
pub fn enemy_sprite_origin(position: u8, half_width_cells: u16, height_cells: u16) -> (i32, i32) {
    let column = i32::from(position & 0x7F);
    (
        (column - i32::from(half_width_cells)) * 8,
        (15 - i32::from(height_cells)) * 8,
    )
}

pub(super) fn damage_column(enemy_positions: &BTreeMap<u8, u8>, target: FighterId) -> Option<i32> {
    if target.side() == psiv_core::battle::Side::Enemy {
        return enemy_positions
            .get(&target.get())
            .map(|position| i32::from(position & 0x7f) - ENEMY_DAMAGE_COLUMN_OFFSET);
    }
    PARTY_COLUMNS
        .get(target.get().checked_sub(1)? as usize)
        .copied()
}
