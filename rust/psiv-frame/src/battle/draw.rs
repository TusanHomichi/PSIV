//! One frame of plane-A composition from the runtime's view.
//!
//! Lifted out of the former single-file battle UI module (commit 25701a1). Every window
//! rectangle, tile pattern and text origin here is a decoded oracle placement
//! (`docs/battle/BATTLE_GEOMETRY.md`, `oracle/layouts/*.json`); what the
//! windows *say* now comes from the runtime's `BattleView`.

use super::geometry::*;
use super::layout::{DEFAULT_TRANSIENT_COLUMN, draw_status, message_rect, tile_dest};
use super::{Composer, command_window, layout, menu_draw, options, vehicle_panel, vehicle_ui};
use crate::Rect;
use psiv_runtime::{BattleView, MenuView, MessageKind};
use std::collections::BTreeMap;

pub(super) fn compose(
    out: &mut Composer,
    view: &BattleView,
    mounted: bool,
    enemy_positions: &BTreeMap<u8, u8>,
) {
    let mut cursor = None;
    let cell = out.layout.cell;
    // The strip's plane cells, or the panel's, are up from the battle's
    // first full upload.
    let plane_drawn = view.opening_name_width != Some(0);
    // The panel is plane cells under every window that opens over it.
    if plane_drawn && mounted {
        out.panel();
    }
    // The enemy name window is up for the main options and for every
    // per-character window opened from them.
    if let Some(width) = view.opening_name_width.filter(|width| *width < 12) {
        let offset = i32::from(((12 - width) & !1) / 2);
        let rect = Rect {
            x: ENEMY_NAME_RECT.x + offset * cell,
            width: i32::from(width) * cell,
            ..ENEMY_NAME_RECT
        };
        // Tape 45's first upload reaches the VDP during scanout: the
        // first two rows and the next tile row's first scanline still
        // show the old plane. The following (lag) frame has all rows.
        if view.opening_first_upload {
            out.uploading_frame(rect, &[0, 1, 8]);
        } else {
            out.frame(rect);
        }
    } else if (view.opening_name_width.is_some() || options::names_enemy(view.menu.as_ref()))
        && out.frame(ENEMY_NAME_RECT)
    {
        let name = first_visible_enemy(view).unwrap_or("");
        out.text(name, ENEMY_NAME_TEXT_RECT);
    }
    // The main options whole, first: OPTIN goes from
    // `Battle_VehMainOptions` straight to routine `$36` (`ps4.asm:2036`)
    // without closing them, so the mounted skill window draws over them.
    if let Some((cursor, red)) = options::whole(view.menu.as_ref(), view.cursor, view.cursor_red) {
        options::draw(out, mounted, cursor, red);
    }
    match view.menu.as_ref() {
        // The main options opening or closing: an empty window centred on
        // the whole one, at its plane cell (`$FFFF8286`, row 4 column 3),
        // two cells wider or narrower a frame.
        Some(MenuView::Top {
            width: Some(width),
            full_width,
            ..
        }) => {
            if *width > 0 {
                out.frame(options::growing_rect(mounted, *width, *full_width, cell));
            }
        }
        Some(MenuView::Top { .. }) => {}
        // A window still opening: the strip under a list stays, the
        // opening window is an empty box, and no cursor shows (the list
        // routines clear the strip's cursor object as they open,
        // `clr.w (a4)`, `ps4.asm:2339`).
        Some(MenuView::Commands(commands)) if commands.growing.is_some() => {
            command_window::draw_strip(out, commands);
            command_window::draw_growing(out, commands);
        }
        Some(MenuView::Commands(commands)) if commands.strip.is_some() => {
            command_window::draw_strip(out, commands);
            if commands.list.is_some() {
                command_window::draw_list(out, commands, view.cursor_red);
            } else {
                cursor = Some(commands);
            }
        }
        Some(MenuView::Commands(commands)) => menu_draw::draw(out, commands),
        Some(MenuView::Macros { cursor, slots }) => {
            // `Battle_OpenMacroLetters` (5x17 at col 4, row 4) +
            // `Battle_OpenMacroChar` (17x11 at col 10, row 9).
            let letters_rect = Rect {
                x: 4 * cell,
                y: 4 * cell,
                width: 5 * cell,
                height: 17 * cell,
            };
            out.frame(letters_rect);
            for (row, slot) in slots.iter().enumerate() {
                let y = 5 + row as i32 * 2;
                let pattern = if row == *cursor && view.cursor_red {
                    0x6e8
                } else {
                    0x6e7
                };
                out.window_word(pattern, tile_dest(5, y));
                let line = match slot.state {
                    psiv_runtime::MacroSlotState::Ready => 3,
                    psiv_runtime::MacroSlotState::Partial => 1,
                    psiv_runtime::MacroSlotState::Empty => 2,
                };
                let label = slot.letter.to_string();
                out.text_on(
                    line,
                    &label,
                    Rect {
                        x: 7 * cell,
                        y: y * cell,
                        width: cell,
                        height: cell,
                    },
                );
            }
            let detail_rect = Rect {
                x: 10 * cell,
                y: 9 * cell,
                width: 17 * cell,
                height: 11 * cell,
            };
            out.frame(detail_rect);
            if let Some(selected) = slots.get(*cursor) {
                for (idx, entry) in selected.entries.iter().enumerate() {
                    let y = (10 + idx as i32 * 2) * cell;
                    let line = if entry.available { 3 } else { 2 };
                    let text = format!("{:<4} {}", entry.character_name, entry.command_label);
                    out.text_on(
                        line,
                        &text,
                        Rect {
                            x: 11 * cell,
                            y,
                            width: 15 * cell,
                            height: cell,
                        },
                    );
                }
            }
        }
        Some(MenuView::VehicleSkills {
            slots,
            cursor,
            visited,
        }) => {
            vehicle_ui::draw(out, slots, *cursor, *visited, view.cursor_red);
        }
        None => {}
    }
    if let Some(width) = view.opening_transient_width.filter(|width| *width > 0) {
        let whole = message_rect(LONG_TRANSIENT_MESSAGE_RECT, mounted);
        let rect = Rect {
            x: whole.x + i32::from((18 - width) & !1) * cell / 2,
            width: i32::from(width) * cell,
            ..whole
        };
        if out.frame(rect) && width == 18 {
            out.text(&view.message, inset(rect, cell));
        }
    }
    match view.message_kind {
        MessageKind::Transient | MessageKind::Wide if !view.message.is_empty() => {
            let rect = match view.message_kind {
                MessageKind::Transient if view.message == "DEFENSE" => Rect {
                    x: transient_column(view) * cell,
                    ..TRANSIENT_MESSAGE_RECT
                },
                MessageKind::Transient => LONG_TRANSIENT_MESSAGE_RECT,
                _ => WIDE_MESSAGE_RECT,
            };
            let rect = message_rect(rect, mounted);
            if out.frame(rect) {
                out.text(&view.message, inset(rect, cell));
            }
        }
        MessageKind::Victory => {
            out.victory(
                message_rect(VICTORY_RECT, mounted),
                message_rect(VICTORY_TEXT_RECT, mounted),
                None,
            );
        }
        MessageKind::VictoryRewards => {
            out.victory(
                message_rect(VICTORY_RECT, mounted),
                message_rect(VICTORY_TEXT_RECT, mounted),
                Some((view.reward_each, view.reward_meseta)),
            );
        }
        MessageKind::None | MessageKind::Transient | MessageKind::Wide => {}
    }
    // `Battle_DrawCommandIcons` rewrites the strip, or with
    // `Vehicle_Index` set the panel's HP readout, over the windows.
    if plane_drawn {
        match (mounted, view.vehicle_hp) {
            (false, _) => draw_status(out, view),
            (true, Some(hp)) => vehicle_panel::draw_readout(out, hp),
            (true, None) => {}
        }
    }
    if let Some(damage) = view.damage
        && let Some(column) = damage_column(enemy_positions, damage.target)
    {
        // §4: enemy damage is row 5, party damage row 18; each block is 5x2.
        let rect = Rect {
            x: column * BATTLE_CELL_PIXELS,
            y: if damage.target.side() == psiv_core::battle::Side::Enemy {
                ENEMY_DAMAGE_Y
            } else {
                PARTY_DAMAGE_Y
            },
            width: DAMAGE_WIDTH,
            height: DAMAGE_HEIGHT,
        };
        out.damage(damage.amount, rect);
    }
    // The cursor sprite's priority bit puts it above every plane cell.
    if let Some(menu) = cursor {
        command_window::strip_cursor(out, menu);
    }
}

/// The name window shows the first enemy the story still shows, in the order
/// the sprite nodes were built.
fn first_visible_enemy(view: &BattleView) -> Option<&str> {
    view.enemies
        .iter()
        .find(|enemy| enemy.visible)
        .map(|enemy| enemy.name.as_ref())
}

/// The transient line's column: the default unless the beat named a fighter —
/// the column table is a screen placement, so it stays here.
fn transient_column(view: &BattleView) -> i32 {
    view.transient
        .map_or(DEFAULT_TRANSIENT_COLUMN, layout::transient_column)
}

fn inset(rect: Rect, amount: i32) -> Rect {
    Rect::new(
        rect.x + amount,
        rect.y + amount,
        (rect.width - amount * 2).max(0),
        (rect.height - amount * 2).max(0),
    )
}
