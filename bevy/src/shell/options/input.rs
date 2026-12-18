//! Input handling, live settings commit, and row actions for `OptionsOverlay`.

use bevy::input::mouse::MouseScrollUnit;
use bevy::prelude::*;
use psiv_data::settings::{MONITOR_INDEX_RANGE, PlayerSettings};
use psiv_shell::options_model::{
    AudioPreviewKind, OptionsTab, RowControl, RowEffect, activate_row, audio_preview_for_row,
    reset_one, reset_tab, rows_for_tab, start_rebind,
};
use psiv_shell::options_nav::StickAxisState;
use psiv_shell::options_rebind::{RebindListenState, clear_secondary_slot};
use psiv_shell::sfx::UiChime;

use super::{
    OPTIONS_ROW_SCROLL_STEP_PX, OptionsInputQueries, OptionsState, StatusTone, rebind, tab_hint,
};
use crate::shell::nav::{PromptAction, gamepad_button_prompt_action};
use crate::shell::pause_drawer::{ShellInputCommon, ShellState};
use crate::shell::toast::ToastTone;
use crate::windowed::SettingsState;

fn poll_primary_stick(
    gamepads: &Query<&Gamepad>,
    stick: &mut StickAxisState,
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

fn held_direction(neg: bool, pos: bool, edge: Option<i8>) -> i8 {
    match (neg, pos) {
        (true, false) => -1,
        (false, true) => 1,
        (false, false) => 0,
        (true, true) => edge.unwrap_or(0),
    }
}

fn close_options(shell: &mut ShellState, options: &mut OptionsState) {
    let instant = shell.settings().graphics.reduce_flashes;
    options.close(instant);
    shell.close_options();
    options.queue_chime(UiChime::Cancel);
}

pub(super) fn commit_settings(
    shell: &mut ShellState,
    options: &mut OptionsState,
    settings_state: &mut Option<&mut SettingsState>,
    updated: PlayerSettings,
) -> bool {
    let sanitized = updated.sanitized();
    if let Some(store) = settings_state.as_deref_mut() {
        let err = store.replace_game(sanitized).err();
        let live = store.settings().clone();
        shell.set_settings(live.clone());
        options.sync_from_settings(&live);
        if let Some(msg) = err {
            options.set_status(StatusTone::Error, msg.clone());
            options.queue_toast(ToastTone::Warning, "Settings Not Saved", &msg);
            return false;
        }
        true
    } else {
        shell.set_settings(sanitized.clone());
        options.sync_from_settings(&sanitized);
        true
    }
}

fn switch_tab(shell: &ShellState, options: &mut OptionsState, next_tab: OptionsTab) {
    if next_tab == options.nav.tab() {
        return;
    }
    options.queue_chime(UiChime::Move);
    options.listening_rebind = None;
    options.rebind_axis_latched = [false; 12];
    options.rebind_latch_seeded = false;
    options.repeater.clear();
    let count = rows_for_tab(shell.settings(), next_tab, options.monitor_count).len();
    options.nav.select_tab(next_tab, count);
    options.scroll_y = 0.0;
    options.scroll_to_focused = true;
    options.set_rect_target(
        options.last_viewport,
        shell.settings().graphics.reduce_flashes,
    );
    if let Some(hint) = tab_hint(next_tab, shell.settings()) {
        options.set_status(StatusTone::Info, hint);
    } else {
        options.clear_status();
    }
    options.last_tab = next_tab;
    options.dirty_layout = true;
    options.dirty_values = true;
}

fn apply_row_action(
    gamepads: &Query<&Gamepad>,
    shell: &mut ShellState,
    options: &mut OptionsState,
    settings_state: &mut Option<&mut SettingsState>,
    row: usize,
    delta: i32,
    from_repeat: bool,
) {
    let tab = options.nav.tab();
    let rows = rows_for_tab(shell.settings(), tab, options.monitor_count);
    let Some(spec) = rows.get(row) else {
        return;
    };
    if matches!(spec.control, RowControl::Binding { .. }) {
        if delta != 0 {
            if options.nav.step_binding_slot(delta) {
                options.dirty_values = true;
            }
            return;
        }
        if !from_repeat && let Some(effect) = start_rebind(tab, row, options.nav.binding_slot()) {
            apply_row_effect(gamepads, shell, options, effect);
        }
        return;
    }
    if from_repeat
        && matches!(
            spec.control,
            RowControl::Toggle(_) | RowControl::ActionTrigger
        )
    {
        return;
    }
    let mut updated = shell.settings().clone();
    if let Some(effect) = activate_row(&mut updated, tab, row, delta, options.monitor_count) {
        if commit_settings(shell, options, settings_state, updated) {
            apply_row_effect(gamepads, shell, options, effect);
            let chime = match audio_preview_for_row(tab, row) {
                Some(AudioPreviewKind::Fm) => UiChime::FmPreview,
                Some(AudioPreviewKind::Psg) => UiChime::PsgPreview,
                None if delta != 0 => UiChime::Move,
                None => UiChime::Confirm,
            };
            options.queue_chime(chime);
        } else {
            options.dirty_values = true;
            if matches!(effect, RowEffect::PresetApplied(_)) {
                options.dirty_layout = true;
            }
        }
    }
}

fn apply_row_effect(
    gamepads: &Query<&Gamepad>,
    shell: &mut ShellState,
    options: &mut OptionsState,
    effect: RowEffect,
) {
    options.dirty_values = true;
    match effect {
        RowEffect::PresetApplied(preset) => {
            options.dirty_layout = true;
            let detail = format!("Applied {} preset.", preset.label());
            options.set_status(StatusTone::Info, detail.clone());
            options.queue_toast(ToastTone::Info, "Preset Applied", &detail);
        }
        RowEffect::StartRebind { action, slot } => {
            let listen = RebindListenState::new(action, slot);
            options.set_status(
                StatusTone::Prompt,
                listen.listening_prompt(shell.settings().input.controller_glyphs),
            );
            options.listening_rebind = Some(listen);
            rebind::seed_axis_latches(gamepads, options);
            options.repeater.clear();
            options.queue_chime(UiChime::Confirm);
        }
        RowEffect::GraphicsChanged
        | RowEffect::WindowLayoutChanged
        | RowEffect::VsyncChanged
        | RowEffect::AudioChanged
        | RowEffect::GameplayChanged
        | RowEffect::InputChanged => {}
    }
}

/// Processes keyboard, gamepad, stick, wheel, and pointer input while the
/// Options overlay sits atop [`ShellNavStack`](crate::shell::nav::ShellNavStack).
pub(in crate::shell) fn handle_open_options_input(
    common: &mut ShellInputCommon<'_, '_>,
    ui: &OptionsInputQueries<'_, '_>,
    shell: &mut ShellState,
    options: &mut OptionsState,
    mut settings_state: Option<&mut SettingsState>,
    options_toggle: bool,
    monitor_count: u8,
) {
    let clamped_monitors = monitor_count.clamp(1, *MONITOR_INDEX_RANGE.end() + 1);
    if options.monitor_count != clamped_monitors {
        options.monitor_count = clamped_monitors;
        options.dirty_values = true;
    }

    let pointer_moved = common.cursor_moved.read().count() > 0;
    let wheel_scroll_y: f32 = common
        .mouse_wheel
        .read()
        .map(|ev| match ev.unit {
            MouseScrollUnit::Line => -ev.y * OPTIONS_ROW_SCROLL_STEP_PX,
            MouseScrollUnit::Pixel => -ev.y,
        })
        .sum();
    if wheel_scroll_y.abs() > f32::EPSILON {
        options.scroll_y = (options.scroll_y + wheel_scroll_y).max(0.0);
    }

    rebind::update_deadzone_meter(&common.gamepads, options);
    let stick_edges = poll_primary_stick(&common.gamepads, &mut options.stick);

    if options.is_listening() {
        rebind::handle_listening_rebind(common, shell, options, &mut settings_state);
        return;
    }

    let dt = common.time.delta_secs();
    if options.rebind_cooldown_s > 0.0 {
        options.rebind_cooldown_s = (options.rebind_cooldown_s - dt).max(0.0);
        return;
    }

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
        || options_toggle
        || (left_clicked && ui.close_buttons.iter().any(|c| c.cursor_over()));
    let mut reset_row = common.keys.just_pressed(KeyCode::KeyR);
    let mut clear_secondary =
        common.keys.just_pressed(KeyCode::Backspace) || common.keys.just_pressed(KeyCode::Delete);
    let mut prev_tab = common.keys.just_pressed(KeyCode::PageUp)
        || (common.keys.just_pressed(KeyCode::Tab)
            && (common.keys.pressed(KeyCode::ShiftLeft)
                || common.keys.pressed(KeyCode::ShiftRight)));
    let mut next_tab = common.keys.just_pressed(KeyCode::PageDown)
        || (common.keys.just_pressed(KeyCode::Tab)
            && !common.keys.pressed(KeyCode::ShiftLeft)
            && !common.keys.pressed(KeyCode::ShiftRight));

    for gp in &common.gamepads {
        if gp.just_pressed(GamepadButton::Start) {
            cancel = true;
        }
        if gp.just_pressed(GamepadButton::LeftTrigger) {
            prev_tab = true;
        }
        if gp.just_pressed(GamepadButton::RightTrigger) {
            next_tab = true;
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
                    Some(PromptAction::Reset) => reset_row = true,
                    Some(PromptAction::Clear) => clear_secondary = true,
                    _ => {}
                }
            }
        }
    }

    if cancel {
        close_options(shell, options);
        return;
    }

    if left_clicked {
        for (tab_btn, cursor) in &ui.tab_buttons {
            if cursor.cursor_over() {
                switch_tab(shell, options, tab_btn.0);
                return;
            }
        }
        if ui.reset_tab_buttons.iter().any(|c| c.cursor_over()) {
            let mut updated = shell.settings().clone();
            let tab = options.nav.tab();
            let _ = reset_tab(&mut updated, tab);
            options.dirty_layout = true;
            options.dirty_values = true;
            if commit_settings(shell, options, &mut settings_state, updated) {
                options.set_status(
                    StatusTone::Info,
                    format!("Reset {} tab to defaults.", tab.label()),
                );
                options.queue_chime(UiChime::Confirm);
            }
            return;
        }
        for (step_btn, cursor) in &ui.step_buttons {
            if cursor.cursor_over() {
                let count =
                    rows_for_tab(shell.settings(), options.nav.tab(), options.monitor_count).len();
                options.nav.set_focused_row(step_btn.row, count);
                apply_row_action(
                    &common.gamepads,
                    shell,
                    options,
                    &mut settings_state,
                    step_btn.row,
                    step_btn.delta,
                    false,
                );
                return;
            }
        }
        for (slot_btn, cursor) in &ui.slot_buttons {
            if cursor.cursor_over() {
                let count =
                    rows_for_tab(shell.settings(), options.nav.tab(), options.monitor_count).len();
                options.nav.set_focused_row(slot_btn.row, count);
                options.nav.set_binding_slot(slot_btn.slot);
                apply_row_action(
                    &common.gamepads,
                    shell,
                    options,
                    &mut settings_state,
                    slot_btn.row,
                    0,
                    false,
                );
                return;
            }
        }
        for (row_btn, cursor) in &ui.row_buttons {
            if cursor.cursor_over() {
                let count =
                    rows_for_tab(shell.settings(), options.nav.tab(), options.monitor_count).len();
                options.nav.set_focused_row(row_btn.0, count);
                options.dirty_values = true;
                if let Some(row) =
                    rows_for_tab(shell.settings(), options.nav.tab(), options.monitor_count)
                        .get(row_btn.0)
                    && matches!(
                        row.control,
                        RowControl::Toggle(_)
                            | RowControl::ActionTrigger
                            | RowControl::Binding { .. }
                    )
                {
                    apply_row_action(
                        &common.gamepads,
                        shell,
                        options,
                        &mut settings_state,
                        row_btn.0,
                        0,
                        false,
                    );
                }
                return;
            }
        }
    }

    if pointer_moved {
        let mut hovered_row = None;
        for (row_btn, cursor) in &ui.row_buttons {
            if cursor.cursor_over() {
                hovered_row = Some(row_btn.0);
                break;
            }
        }
        if let Some(row) = hovered_row {
            let count =
                rows_for_tab(shell.settings(), options.nav.tab(), options.monitor_count).len();
            if options.nav.focused_row() != row {
                options.nav.set_focused_row(row, count);
                options.dirty_values = true;
            }
            for (slot_btn, cursor) in &ui.slot_buttons {
                if slot_btn.row == row
                    && cursor.cursor_over()
                    && options.nav.binding_slot() != slot_btn.slot
                {
                    options.nav.set_binding_slot(slot_btn.slot);
                    options.dirty_values = true;
                    break;
                }
            }
        }
    }

    if prev_tab && !next_tab {
        switch_tab(shell, options, options.nav.tab().prev());
        return;
    }
    if next_tab && !prev_tab {
        switch_tab(shell, options, options.nav.tab().next());
        return;
    }

    let up_edge = common.keys.just_pressed(KeyCode::ArrowUp)
        || common.keys.just_pressed(KeyCode::KeyW)
        || common
            .gamepads
            .iter()
            .any(|gp| gp.just_pressed(GamepadButton::DPadUp));
    let down_edge = common.keys.just_pressed(KeyCode::ArrowDown)
        || common.keys.just_pressed(KeyCode::KeyS)
        || common
            .gamepads
            .iter()
            .any(|gp| gp.just_pressed(GamepadButton::DPadDown));
    let left_edge = common.keys.just_pressed(KeyCode::ArrowLeft)
        || common.keys.just_pressed(KeyCode::KeyA)
        || common
            .gamepads
            .iter()
            .any(|gp| gp.just_pressed(GamepadButton::DPadLeft));
    let right_edge = common.keys.just_pressed(KeyCode::ArrowRight)
        || common.keys.just_pressed(KeyCode::KeyD)
        || common
            .gamepads
            .iter()
            .any(|gp| gp.just_pressed(GamepadButton::DPadRight));

    let (stick_dx, stick_dy) = stick_edges;

    let vert_edge = if up_edge || stick_dy == Some(-1) {
        Some(-1)
    } else if down_edge || stick_dy == Some(1) {
        Some(1)
    } else {
        None
    };
    let horiz_edge = if left_edge || stick_dx == Some(-1) {
        Some(-1)
    } else if right_edge || stick_dx == Some(1) {
        Some(1)
    } else {
        None
    };

    let any_up = common.keys.pressed(KeyCode::ArrowUp)
        || common.keys.pressed(KeyCode::KeyW)
        || common
            .gamepads
            .iter()
            .any(|gp| gp.pressed(GamepadButton::DPadUp))
        || common
            .gamepads
            .iter()
            .any(|gp| -gp.get(GamepadAxis::LeftStickY).unwrap_or(0.0) <= -StickAxisState::ENGAGE);
    let any_down = common.keys.pressed(KeyCode::ArrowDown)
        || common.keys.pressed(KeyCode::KeyS)
        || common
            .gamepads
            .iter()
            .any(|gp| gp.pressed(GamepadButton::DPadDown))
        || common
            .gamepads
            .iter()
            .any(|gp| -gp.get(GamepadAxis::LeftStickY).unwrap_or(0.0) >= StickAxisState::ENGAGE);
    let any_left = common.keys.pressed(KeyCode::ArrowLeft)
        || common.keys.pressed(KeyCode::KeyA)
        || common
            .gamepads
            .iter()
            .any(|gp| gp.pressed(GamepadButton::DPadLeft))
        || common
            .gamepads
            .iter()
            .any(|gp| gp.get(GamepadAxis::LeftStickX).unwrap_or(0.0) <= -StickAxisState::ENGAGE);
    let any_right = common.keys.pressed(KeyCode::ArrowRight)
        || common.keys.pressed(KeyCode::KeyD)
        || common
            .gamepads
            .iter()
            .any(|gp| gp.pressed(GamepadButton::DPadRight))
        || common
            .gamepads
            .iter()
            .any(|gp| gp.get(GamepadAxis::LeftStickX).unwrap_or(0.0) >= StickAxisState::ENGAGE);

    options
        .repeater
        .set_vertical(held_direction(any_up, any_down, vert_edge));
    options
        .repeater
        .set_horizontal(held_direction(any_left, any_right, horiz_edge));

    let tab = options.nav.tab();
    let row_count = rows_for_tab(shell.settings(), tab, options.monitor_count).len();
    if let Some(dir) = vert_edge
        && options.nav.move_vertical(i32::from(dir), row_count, true)
    {
        options.dirty_values = true;
        options.scroll_to_focused = true;
        options.queue_chime(UiChime::Move);
    }
    if let Some(dir) = horiz_edge {
        let focused = options.nav.focused_row();
        apply_row_action(
            &common.gamepads,
            shell,
            options,
            &mut settings_state,
            focused,
            i32::from(dir),
            false,
        );
    }

    if vert_edge.is_none() && horiz_edge.is_none() {
        let focused = options.nav.focused_row();
        let rows = rows_for_tab(shell.settings(), tab, options.monitor_count);
        let accel = matches!(
            rows.get(focused).map(|r| r.control),
            Some(RowControl::Slider { .. })
        );
        let (dy, dx) = options.repeater.tick(dt, accel);
        if dy != 0 {
            let step = dy.signum();
            for _ in 0..dy.abs() {
                if options.nav.move_vertical(step, row_count, false) {
                    options.dirty_values = true;
                    options.scroll_to_focused = true;
                }
            }
        }
        if dx != 0 {
            let step = dx.signum();
            for _ in 0..dx.abs() {
                apply_row_action(
                    &common.gamepads,
                    shell,
                    options,
                    &mut settings_state,
                    focused,
                    step,
                    true,
                );
            }
        }
    }

    let focused = options.nav.focused_row();
    if confirm {
        apply_row_action(
            &common.gamepads,
            shell,
            options,
            &mut settings_state,
            focused,
            0,
            false,
        );
    } else if reset_row {
        let mut updated = shell.settings().clone();
        if let Some(effect) = reset_one(&mut updated, tab, focused) {
            options.dirty_values = true;
            if commit_settings(shell, options, &mut settings_state, updated) {
                options.set_status(StatusTone::Info, "Restored default for selected option.");
                apply_row_effect(&common.gamepads, shell, options, effect);
                options.queue_chime(UiChime::Confirm);
            } else if matches!(effect, RowEffect::PresetApplied(_)) {
                options.dirty_layout = true;
            }
        }
    } else if clear_secondary {
        let rows = rows_for_tab(shell.settings(), tab, options.monitor_count);
        if let Some(RowControl::Binding { action }) = rows.get(focused).map(|r| r.control) {
            let mut updated = shell.settings().clone();
            if clear_secondary_slot(&mut updated.input.bindings, action) {
                options.dirty_layout = true;
                options.dirty_values = true;
                if commit_settings(shell, options, &mut settings_state, updated) {
                    options.set_status(
                        StatusTone::Info,
                        format!(
                            "Cleared Secondary binding for {}.",
                            psiv_shell::options_model::action_display_name(action)
                        ),
                    );
                    options.queue_chime(UiChime::Confirm);
                }
            } else {
                options.set_status(StatusTone::Info, "No Secondary binding to clear.");
                options.dirty_values = true;
            }
        }
    }
}
