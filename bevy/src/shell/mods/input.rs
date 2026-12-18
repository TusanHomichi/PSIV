//! Keyboard, mouse, wheel, and gamepad input handling for the Installed Mods
//! modal overlay and the Title Screen mod HUD.

use bevy::input::mouse::MouseScrollUnit;
use bevy::prelude::*;
use psiv_runtime::TitlePhase;

use super::{MODS_ROW_SCROLL_STEP_PX, ModsInputQueries, ModsState};
use crate::shell::nav::{PromptAction, gamepad_button_prompt_action};
use crate::shell::pause_drawer::{ShellInputCommon, ShellState};

fn poll_primary_stick(
    gamepads: &Query<&Gamepad>,
    stick: &mut psiv_shell::options_nav::StickAxisState,
) -> (Option<i8>, Option<i8>) {
    let Some((lx, ly)) = gamepads
        .iter()
        .map(|gp| {
            (
                gp.get(GamepadAxis::LeftStickX).unwrap_or(0.0),
                -gp.get(GamepadAxis::LeftStickY).unwrap_or(0.0),
            )
        })
        .max_by(|(ax, ay), (bx, by)| (ax * ax + ay * ay).total_cmp(&(bx * bx + by * by)))
    else {
        stick.clear();
        return (None, None);
    };
    stick.update(lx, ly)
}

fn close_mods(shell: &mut ShellState, mods: &mut ModsState) {
    let instant = shell.settings().graphics.reduce_flashes;
    mods.close(instant);
    shell.close_mods();
}

/// Processes Title Screen `Mods` HUD button, save-profile `OK` dismiss button,
/// and the `M` hotkey while no overlay is open. Returns `true` when consumed.
pub(in crate::shell) fn handle_title_mods_hud_input(
    common: &mut ShellInputCommon<'_, '_>,
    ui: &ModsInputQueries<'_, '_>,
    shell: &mut ShellState,
    mods: &mut ModsState,
    title_phase: Option<TitlePhase>,
    viewport: Vec2,
) -> bool {
    let vis = mods.hud_visibility(title_phase);
    let left_clicked = common
        .mouse
        .as_deref()
        .is_some_and(|m| m.just_pressed(MouseButton::Left));

    if vis.show_save_notice
        && left_clicked
        && ui.notice_dismiss_buttons.iter().any(|c| c.cursor_over())
    {
        mods.dismiss_save_notice();
        return true;
    }

    if vis.show_mods_button
        && (common.keys.just_pressed(KeyCode::KeyM)
            || (left_clicked && ui.hud_buttons.iter().any(|c| c.cursor_over())))
    {
        let settings = shell.settings().clone();
        shell.open_mods();
        mods.open(
            viewport,
            settings.graphics.ui_scale_pct,
            settings.input.controller_glyphs,
            settings.graphics.reduce_flashes,
        );
        return true;
    }

    false
}

/// Processes keyboard, mouse, scroll wheel, and gamepad input while the
/// Installed Mods overlay sits atop [`ShellNavStack`](crate::shell::nav::ShellNavStack).
pub(in crate::shell) fn handle_open_mods_input(
    common: &mut ShellInputCommon<'_, '_>,
    ui: &ModsInputQueries<'_, '_>,
    shell: &mut ShellState,
    mods: &mut ModsState,
) {
    let pointer_moved = common.cursor_moved.read().count() > 0;
    let wheel_scroll_y: f32 = common
        .mouse_wheel
        .read()
        .map(|ev| match ev.unit {
            MouseScrollUnit::Line => -ev.y * MODS_ROW_SCROLL_STEP_PX,
            MouseScrollUnit::Pixel => -ev.y,
        })
        .sum();
    if wheel_scroll_y.abs() > f32::EPSILON {
        mods.scroll_y = (mods.scroll_y + wheel_scroll_y).max(0.0);
    }

    let (stick_dx, stick_dy) = poll_primary_stick(&common.gamepads, &mut mods.stick);
    let left_clicked = common
        .mouse
        .as_deref()
        .is_some_and(|m| m.just_pressed(MouseButton::Left));
    let glyphs = shell.settings().input.controller_glyphs;

    let mut confirm = common.keys.just_pressed(KeyCode::Enter)
        || common.keys.just_pressed(KeyCode::NumpadEnter)
        || common.keys.just_pressed(KeyCode::Space)
        || common.keys.just_pressed(KeyCode::KeyZ);
    let mut cancel = common.keys.just_pressed(KeyCode::Escape)
        || common.keys.just_pressed(KeyCode::KeyX)
        || common.keys.just_pressed(KeyCode::KeyM)
        || (left_clicked && ui.close_buttons.iter().any(|c| c.cursor_over()));
    let mut apply_reload = common.keys.just_pressed(KeyCode::KeyR);

    let up_edge = common.keys.just_pressed(KeyCode::ArrowUp)
        || common.keys.just_pressed(KeyCode::KeyW)
        || common
            .gamepads
            .iter()
            .any(|gp| gp.just_pressed(GamepadButton::DPadUp))
        || stick_dy == Some(-1);
    let down_edge = common.keys.just_pressed(KeyCode::ArrowDown)
        || common.keys.just_pressed(KeyCode::KeyS)
        || common
            .gamepads
            .iter()
            .any(|gp| gp.just_pressed(GamepadButton::DPadDown))
        || stick_dy == Some(1);
    let left_edge = common.keys.just_pressed(KeyCode::ArrowLeft)
        || common.keys.just_pressed(KeyCode::KeyA)
        || common.gamepads.iter().any(|gp| {
            gp.just_pressed(GamepadButton::DPadLeft) || gp.just_pressed(GamepadButton::LeftTrigger)
        })
        || stick_dx == Some(-1);
    let right_edge = common.keys.just_pressed(KeyCode::ArrowRight)
        || common.keys.just_pressed(KeyCode::KeyD)
        || common.gamepads.iter().any(|gp| {
            gp.just_pressed(GamepadButton::DPadRight)
                || gp.just_pressed(GamepadButton::RightTrigger)
        })
        || stick_dx == Some(1);

    for gp in &common.gamepads {
        if gp.just_pressed(GamepadButton::Start) {
            apply_reload = true;
        }
        for btn in [
            GamepadButton::South,
            GamepadButton::East,
            GamepadButton::North,
            GamepadButton::West,
        ] {
            if gp.just_pressed(btn) {
                match gamepad_button_prompt_action(glyphs, btn) {
                    Some(PromptAction::Confirm) => confirm = true,
                    Some(PromptAction::Cancel) => cancel = true,
                    Some(PromptAction::Reset) => apply_reload = true,
                    _ => {}
                }
            }
        }
    }

    if cancel {
        close_mods(shell, mods);
        return;
    }

    let (can_rescan, can_suggest, can_reload) =
        mods.cached_view().map_or((false, false, false), |v| {
            (v.can_rescan, v.can_suggest, v.can_reload)
        });

    if left_clicked {
        if can_rescan && ui.rescan_buttons.iter().any(|c| c.cursor_over()) {
            mods.rescan();
            return;
        }
        if can_suggest && ui.suggest_buttons.iter().any(|c| c.cursor_over()) {
            mods.apply_suggestion();
            return;
        }
        if can_reload && ui.reload_buttons.iter().any(|c| c.cursor_over()) {
            mods.request_apply_and_reload();
            return;
        }
        for (btn, cursor) in &ui.move_buttons {
            if cursor.cursor_over() {
                mods.select_row(btn.row);
                mods.move_row(btn.row, btn.delta);
                return;
            }
        }
        for (btn, cursor) in &ui.toggle_buttons {
            if cursor.cursor_over() {
                mods.select_row(btn.row);
                mods.toggle_row(btn.row, btn.target_enabled);
                return;
            }
        }
        for (card, cursor) in &ui.row_cards {
            if cursor.cursor_over() {
                mods.select_row(card.0);
                return;
            }
        }
    }

    if pointer_moved {
        for (card, cursor) in &ui.row_cards {
            if cursor.cursor_over() {
                mods.select_row(card.0);
                break;
            }
        }
    }

    let vert_delta = match (up_edge, down_edge) {
        (true, false) => -1,
        (false, true) => 1,
        _ => 0,
    };
    if vert_delta != 0 {
        mods.move_selection(vert_delta);
    }

    let horiz_delta = match (left_edge, right_edge) {
        (true, false) => -1,
        (false, true) => 1,
        _ => 0,
    };
    if horiz_delta != 0
        && let Some(row_idx) = mods.selected_index()
    {
        mods.move_row(row_idx, horiz_delta);
    }

    if confirm
        && let Some(row_idx) = mods.selected_index()
        && let Some(next_enabled) = mods
            .cached_view()
            .and_then(|v| v.rows.get(row_idx))
            .and_then(|r| r.toggle)
    {
        mods.toggle_row(row_idx, next_enabled);
        return;
    }

    if apply_reload && can_reload {
        mods.request_apply_and_reload();
    }
}
