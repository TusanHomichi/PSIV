//! One frame of plane-A composition from the runtime's view.
//!
//! Lifted out of the former single-file battle UI module (commit 25701a1). Every window
//! rectangle, tile pattern and text origin here is a decoded oracle placement
//! (`docs/battle/BATTLE_GEOMETRY.md`, `oracle/layouts/*.json`); what the
//! windows *say* now comes from the runtime's `BattleView`.

use godot::prelude::*;

use psiv_runtime::{BattleView, MenuView, MessageKind};

use super::{
    BATTLE_CELL_PIXELS, BattleScreen, DAMAGE_HEIGHT, DAMAGE_WIDTH, ENEMY_DAMAGE_Y, ENEMY_NAME_RECT,
    ENEMY_NAME_TEXT_RECT, LONG_TRANSIENT_MESSAGE_RECT, PARTY_DAMAGE_Y, TRANSIENT_MESSAGE_RECT,
    VICTORY_RECT, VICTORY_TEXT_RECT, WIDE_MESSAGE_RECT,
};
use crate::battle::chrome::WindowRect;
use crate::battle::layout::{
    DEFAULT_TRANSIENT_COLUMN, append_status_quads, message_rect, tile_dest,
};
use crate::battle::{command_window, layout, menu_draw, options, vehicle_panel, vehicle_ui};

/// Builds this frame's quads and paints them.
pub(super) fn compose(screen: &mut BattleScreen) {
    let mut quads = Vec::new();
    let mut sprites = Vec::new();
    let mounted = screen.vehicle_index.is_some();
    // Every window `Battle_SetupWindow` frames takes the mounted art while
    // `Vehicle_Index` is set, and the machine's panel (`loc_740E`) stands
    // where the party bodies and status strip go on foot.
    let windows = match screen.vehicle_index {
        Some(vehicle) => screen.mounted_chromes.get(&vehicle),
        None => screen.chrome.as_ref(),
    };
    let panel = screen
        .vehicle_index
        .and_then(|vehicle| screen.vehicle_panels.get(&vehicle));
    if let (Some(chrome), Some(view)) = (windows, screen.view.as_ref()) {
        let cell = chrome.cell;
        // The strip's plane cells, or the panel's, are up from the battle's
        // first full upload.
        let plane_drawn = view.opening_name_width != Some(0);
        // The panel is plane cells under every window that opens over it.
        if plane_drawn && let Some(panel) = panel {
            quads.push(panel.quad());
        }
        // The enemy name window is up for the main options and for every
        // per-character window opened from them.
        if let Some(width) = view.opening_name_width.filter(|width| *width < 12) {
            let offset = f32::from(((12 - width) & !1) / 2);
            let rect = WindowRect {
                x: ENEMY_NAME_RECT.x + offset * cell,
                w: f32::from(width) * cell,
                ..ENEMY_NAME_RECT
            };
            // Tape 45's first upload reaches the VDP during scanout: the
            // first two rows and the next tile row's first scanline still
            // show the old plane. The following (lag) frame has all rows.
            let frame = if view.opening_first_upload {
                chrome.uploading_frame(rect, &[0, 1, 8])
            } else {
                chrome.frame(rect)
            };
            if let Some(frame) = frame {
                quads.extend(frame);
            }
        } else if (view.opening_name_width.is_some() || options::names_enemy(view.menu.as_ref()))
            && let Some(frame) = chrome.frame(ENEMY_NAME_RECT)
        {
            quads.extend(frame);
            let name = first_visible_enemy(view).map_or("", String::as_str);
            quads.extend(chrome.text(name, ENEMY_NAME_TEXT_RECT));
        }
        // The main options whole, first: OPTIN goes from
        // `Battle_VehMainOptions` straight to routine `$36` (`ps4.asm:2036`)
        // without closing them, so the mounted skill window draws over them.
        if let Some((cursor, red)) =
            options::whole(view.menu.as_ref(), view.cursor, view.cursor_red)
        {
            options::draw(chrome, mounted, cursor, red, &mut quads);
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
                if *width > 0
                    && let Some(frame) =
                        chrome.frame(options::growing_rect(mounted, *width, *full_width, cell))
                {
                    quads.extend(frame);
                }
            }
            Some(MenuView::Top { .. }) => {}
            // A window still opening: the strip under a list stays, the
            // opening window is an empty box, and no cursor shows (the list
            // routines clear the strip's cursor object as they open,
            // `clr.w (a4)`, `ps4.asm:2339`).
            Some(MenuView::Commands(commands)) if commands.growing.is_some() => {
                command_window::draw_strip(chrome, &mut screen.tiles, commands, &mut quads);
                command_window::draw_growing(chrome, commands, &mut quads);
            }
            Some(MenuView::Commands(commands)) if commands.strip.is_some() => {
                command_window::draw_strip(chrome, &mut screen.tiles, commands, &mut quads);
                if commands.list.is_some() {
                    command_window::draw_list(chrome, commands, view.cursor_red, &mut quads);
                } else {
                    sprites = command_window::strip_cursor(&mut screen.tiles, commands);
                }
            }
            Some(MenuView::Commands(commands)) => menu_draw::draw(chrome, commands, &mut quads),
            Some(MenuView::Macros { cursor, slots }) => {
                // `Battle_OpenMacroLetters` (5x17 at col 4, row 4) +
                // `Battle_OpenMacroChar` (17x11 at col 10, row 9).
                let letters_rect = WindowRect {
                    x: 4.0 * cell,
                    y: 4.0 * cell,
                    w: 5.0 * cell,
                    h: 17.0 * cell,
                };
                if let Some(frame) = chrome.frame(letters_rect) {
                    quads.extend(frame);
                }
                for (row, slot) in slots.iter().enumerate() {
                    let y = 5 + row as i32 * 2;
                    let pattern = if row == *cursor && view.cursor_red {
                        0x6e8
                    } else {
                        0x6e7
                    };
                    if let Some(quad) = chrome.window_word(pattern, tile_dest(5, y)) {
                        quads.push(quad);
                    }
                    let line = match slot.state {
                        psiv_runtime::MacroSlotState::Ready => 3,
                        psiv_runtime::MacroSlotState::Partial => 1,
                        psiv_runtime::MacroSlotState::Empty => 2,
                    };
                    let label = slot.letter.to_string();
                    quads.extend(chrome.text_on(
                        line,
                        &label,
                        WindowRect {
                            x: 7.0 * cell,
                            y: y as f32 * cell,
                            w: cell,
                            h: cell,
                        },
                    ));
                }
                let detail_rect = WindowRect {
                    x: 10.0 * cell,
                    y: 9.0 * cell,
                    w: 17.0 * cell,
                    h: 11.0 * cell,
                };
                if let Some(frame) = chrome.frame(detail_rect) {
                    quads.extend(frame);
                }
                if let Some(selected) = slots.get(*cursor) {
                    for (idx, entry) in selected.entries.iter().enumerate() {
                        let y = (10 + idx as i32 * 2) as f32 * cell;
                        let line = if entry.available { 3 } else { 2 };
                        let text = format!("{:<4} {}", entry.character_name, entry.command_label);
                        quads.extend(chrome.text_on(
                            line,
                            &text,
                            WindowRect {
                                x: 11.0 * cell,
                                y,
                                w: 15.0 * cell,
                                h: cell,
                            },
                        ));
                    }
                }
            }
            Some(MenuView::VehicleSkills {
                slots,
                cursor,
                visited,
            }) => {
                vehicle_ui::draw(
                    chrome,
                    slots,
                    *cursor,
                    *visited,
                    view.cursor_red,
                    &mut quads,
                );
            }
            None => {}
        }
        if let Some(width) = view.opening_transient_width.filter(|width| *width > 0) {
            let whole = message_rect(LONG_TRANSIENT_MESSAGE_RECT, mounted);
            let rect = WindowRect {
                x: whole.x + f32::from((18 - width) & !1) * cell / 2.0,
                w: f32::from(width) * cell,
                ..whole
            };
            if let Some(frame) = chrome.frame(rect) {
                quads.extend(frame);
                if width == 18 {
                    quads.extend(chrome.text(&view.message, rect.inset(cell)));
                }
            }
        }
        match view.message_kind {
            MessageKind::Transient | MessageKind::Wide if !view.message.is_empty() => {
                let rect = match view.message_kind {
                    MessageKind::Transient if view.message == "DEFENSE" => WindowRect {
                        x: transient_column(view) as f32 * cell,
                        ..TRANSIENT_MESSAGE_RECT
                    },
                    MessageKind::Transient => LONG_TRANSIENT_MESSAGE_RECT,
                    _ => WIDE_MESSAGE_RECT,
                };
                let rect = message_rect(rect, mounted);
                if let Some(frame) = chrome.frame(rect) {
                    quads.extend(frame);
                    quads.extend(chrome.text(&view.message, rect.inset(cell)));
                }
            }
            MessageKind::Victory => {
                quads.extend(chrome.victory_quads(
                    message_rect(VICTORY_RECT, mounted),
                    message_rect(VICTORY_TEXT_RECT, mounted),
                    None,
                ));
            }
            MessageKind::VictoryRewards => {
                quads.extend(chrome.victory_quads(
                    message_rect(VICTORY_RECT, mounted),
                    message_rect(VICTORY_TEXT_RECT, mounted),
                    Some((view.reward_each, view.reward_meseta)),
                ));
            }
            MessageKind::None | MessageKind::Transient | MessageKind::Wide => {}
        }
        // `Battle_DrawCommandIcons` rewrites the strip, or with
        // `Vehicle_Index` set the panel's HP readout, over the windows.
        if plane_drawn {
            match (mounted, view.vehicle_hp) {
                (false, _) => append_status_quads(chrome, &mut screen.tiles, view, &mut quads),
                (true, Some(hp)) => vehicle_panel::draw_readout(chrome, hp, &mut quads),
                (true, None) => {}
            }
        }
        if let Some(damage) = view.damage
            && let Some(column) = screen.damage_column(damage.target)
        {
            // §4: enemy damage is row 5, party damage row 18; each block is 5x2.
            let rect = WindowRect {
                x: column as f32 * BATTLE_CELL_PIXELS as f32,
                y: if damage.target.side() == psiv_core::battle::Side::Enemy {
                    ENEMY_DAMAGE_Y
                } else {
                    PARTY_DAMAGE_Y
                },
                w: DAMAGE_WIDTH,
                h: DAMAGE_HEIGHT,
            };
            quads.extend(chrome.damage_quads(damage.amount, rect));
        }
    }
    // Sprites after the planes: the cursor's priority bit puts it above them.
    for quad in quads.into_iter().chain(sprites) {
        screen
            .base_mut()
            .draw_texture_rect_region(&quad.texture, quad.dest, quad.src);
    }
}

/// The name window shows the first enemy the story still shows, in the order
/// the sprite nodes were built.
fn first_visible_enemy(view: &BattleView) -> Option<&String> {
    view.enemies
        .iter()
        .find(|enemy| enemy.visible)
        .map(|enemy| &enemy.name)
}

/// The transient line's column: the default unless the beat named a fighter —
/// the column table is a screen placement, so it stays here.
fn transient_column(view: &BattleView) -> i32 {
    view.transient
        .map_or(DEFAULT_TRANSIENT_COLUMN, layout::transient_column)
}
