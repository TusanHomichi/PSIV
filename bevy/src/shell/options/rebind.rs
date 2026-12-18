//! Rebind input capture, timeout countdown, and live Controls deadzone meter.

use bevy::prelude::*;
use psiv_data::settings::JoyAxisBinding;
use psiv_shell::options_model::OptionsTab;
use psiv_shell::options_rebind::{CapturedInput, apply_rebind_with_swap, stick_magnitude};
use psiv_shell::sfx::UiChime;

use super::input::commit_settings;
use super::{OptionsState, StatusTone};
use crate::keymap::{gamepad_button_to_index, key_code_to_name};
use crate::shell::pause_drawer::{ShellInputCommon, ShellState};
use crate::windowed::SettingsState;

const AXIS_CAPTURE_THRESHOLD: f32 = 0.65;
const AXIS_RELEASE_THRESHOLD: f32 = 0.35;

/// Updates the live Controls stick deadzone meter from all connected gamepads.
pub(super) fn update_deadzone_meter(gamepads: &Query<&Gamepad>, options: &mut OptionsState) {
    let mut mag = 0.0_f32;
    let mut connected = false;
    for gp in gamepads {
        connected = true;
        let lx = gp.get(GamepadAxis::LeftStickX).unwrap_or(0.0);
        let ly = -gp.get(GamepadAxis::LeftStickY).unwrap_or(0.0);
        mag = mag.max(stick_magnitude(lx, ly));
    }
    if options.gamepad_connected != connected || (options.deadzone_stick_mag - mag).abs() > 0.005 {
        options.gamepad_connected = connected;
        options.deadzone_stick_mag = mag;
        if options.nav.tab() == OptionsTab::Controls {
            options.dirty_values = true;
        }
    }
}

fn axis_candidates(gp: &Gamepad, axis: u8) -> [Option<f32>; 2] {
    match axis {
        0 => [gp.get(GamepadAxis::LeftStickX), None],
        1 => [gp.get(GamepadAxis::LeftStickY).map(|v| -v), None],
        2 => [gp.get(GamepadAxis::RightStickX), None],
        3 => [gp.get(GamepadAxis::RightStickY).map(|v| -v), None],
        // Check both trigger representations so `Some(0.0)` on `*Trigger2` never masks `*Z`.
        4 => [
            gp.get(GamepadButton::LeftTrigger2),
            gp.get(GamepadAxis::LeftZ),
        ],
        5 => [
            gp.get(GamepadButton::RightTrigger2),
            gp.get(GamepadAxis::RightZ),
        ],
        _ => [None, None],
    }
}

fn direction_deflected(
    gamepads: &Query<&Gamepad>,
    axis: u8,
    positive: bool,
    threshold: f32,
) -> bool {
    gamepads.iter().any(|gp| {
        axis_candidates(gp, axis).into_iter().flatten().any(|v| {
            if positive {
                v >= threshold
            } else if axis < 4 {
                v <= -threshold
            } else {
                // Triggers only capture positive deflection so resting negative
                // raw trigger values (`-1.0`) never fire.
                false
            }
        })
    })
}

/// Snapshots any axis directions already deflected above [`AXIS_CAPTURE_THRESHOLD`]
/// when entering rebind listening mode so held triggers/sticks must release first.
pub(super) fn seed_axis_latches(gamepads: &Query<&Gamepad>, options: &mut OptionsState) {
    options.rebind_axis_latched = [false; 12];
    for axis in 0_u8..6 {
        for positive in [false, true] {
            if positive || axis < 4 {
                let idx = usize::from(axis) * 2 + usize::from(positive);
                options.rebind_axis_latched[idx] =
                    direction_deflected(gamepads, axis, positive, AXIS_CAPTURE_THRESHOLD);
            }
        }
    }
    options.rebind_latch_seeded = true;
}

fn capture_gamepad_axis(
    gamepads: &Query<&Gamepad>,
    options: &mut OptionsState,
) -> Option<CapturedInput> {
    if !options.rebind_latch_seeded {
        seed_axis_latches(gamepads, options);
    }

    for axis in 0_u8..6 {
        for positive in [false, true] {
            if !positive && axis >= 4 {
                continue;
            }
            let idx = usize::from(axis) * 2 + usize::from(positive);
            if options.rebind_axis_latched[idx] {
                if !direction_deflected(gamepads, axis, positive, AXIS_RELEASE_THRESHOLD) {
                    options.rebind_axis_latched[idx] = false;
                }
                continue;
            }
            if direction_deflected(gamepads, axis, positive, AXIS_CAPTURE_THRESHOLD) {
                return Some(CapturedInput::JoyAxis(JoyAxisBinding { axis, positive }));
            }
        }
    }
    None
}

/// Captures the next key, controller button, or axis deflect when listening
/// for a rebind, handles Escape/Home cancellation, and advances the timeout.
pub(super) fn handle_listening_rebind(
    common: &ShellInputCommon<'_, '_>,
    shell: &mut ShellState,
    options: &mut OptionsState,
    settings_state: &mut Option<&mut SettingsState>,
) {
    let dt = common.time.delta_secs();
    if common.keys.just_pressed(KeyCode::Escape)
        || common
            .gamepads
            .iter()
            .any(|gp| gp.just_pressed(GamepadButton::Mode))
    {
        options.listening_rebind = None;
        options.rebind_latch_seeded = false;
        options.rebind_axis_latched = [false; 12];
        options.rebind_cooldown_s = 0.15;
        options.set_status(StatusTone::Info, "Rebind cancelled.");
        options.queue_chime(UiChime::Cancel);
        options.dirty_values = true;
        return;
    }

    let mut captured = common
        .keys
        .get_just_pressed()
        .find_map(|&code| key_code_to_name(code).map(|tok| CapturedInput::Key(tok.to_owned())));
    if captured.is_none() {
        captured = common.gamepads.iter().find_map(|gp| {
            gp.get_just_pressed()
                .find_map(|&btn| gamepad_button_to_index(btn).map(CapturedInput::JoyButton))
        });
    }
    if captured.is_none() {
        captured = capture_gamepad_axis(&common.gamepads, options);
    }

    if let Some(tok) = captured {
        let Some(listen) = options.listening_rebind.take() else {
            return;
        };
        options.rebind_latch_seeded = false;
        options.rebind_axis_latched = [false; 12];
        let mut updated = shell.settings().clone();
        let outcome = apply_rebind_with_swap(
            &mut updated.input.bindings,
            &listen.action,
            listen.slot,
            tok,
            updated.input.controller_glyphs,
        );
        options.rebind_cooldown_s = 0.15;
        options.dirty_layout = true;
        options.dirty_values = true;
        if commit_settings(shell, options, settings_state, updated) {
            options.set_status(StatusTone::Info, outcome.status_text);
            options.queue_chime(UiChime::Confirm);
        }
        return;
    }

    let glyphs = shell.settings().input.controller_glyphs;
    let mut expired = false;
    let mut updated_prompt = None;
    if let Some(listen) = options.listening_rebind.as_mut() {
        let prev = listen.remaining_secs_ceil();
        if listen.tick(dt) {
            expired = true;
        } else if listen.remaining_secs_ceil() != prev {
            updated_prompt = Some(listen.listening_prompt(glyphs));
        }
    }
    if expired {
        options.listening_rebind = None;
        options.rebind_latch_seeded = false;
        options.rebind_axis_latched = [false; 12];
        options.rebind_cooldown_s = 0.15;
        options.set_status(StatusTone::Error, "Rebind timed out.");
        options.queue_chime(UiChime::Cancel);
        options.dirty_values = true;
    } else if let Some(prompt) = updated_prompt {
        options.set_status(StatusTone::Prompt, prompt);
        options.dirty_values = true;
    }
}
