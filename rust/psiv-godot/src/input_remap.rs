//! InputMap synchronization, live rebinding, and controller glyph detection.

use godot::classes::{
    Input, InputEvent, InputEventJoypadButton, InputEventJoypadMotion, InputEventKey, InputMap, Os,
};
use godot::global::{JoyAxis, JoyButton, Key};
use godot::obj::{EngineEnum, Singleton};
use godot::prelude::*;
use psiv_data::settings::{
    ActionBinding, ControllerGlyphs, InputSettings, JoyAxisBinding, KNOWN_INPUT_ACTIONS,
    default_action_bindings,
};

const ACTION_DEADZONE: f32 = 0.2;

/// Converts `input.deadzone_pct` (`5..=60`) into a Godot `InputMap` deadzone
/// float, keeping [`ACTION_DEADZONE`] (`0.2`) under `verification_neutral`.
pub(crate) fn action_deadzone(input: &InputSettings, verification_neutral: bool) -> f32 {
    if verification_neutral {
        ACTION_DEADZONE
    } else {
        f32::from(input.deadzone_pct.clamp(5, 60)) / 100.0
    }
}

/// Synchronizes Godot's `InputMap` from `settings.input`.
///
/// When `verification_neutral` is true, existing retail/test actions defined in
/// `project.godot` are left untouched and only the new `psiv_turbo` /
/// `psiv_options` actions are registered with defaults so `is_action_pressed`
/// never emits missing-action errors.
pub(crate) fn sync_input_map(input: &InputSettings, verification_neutral: bool) {
    let mut map = InputMap::singleton();
    let defaults = default_action_bindings();
    for &action in KNOWN_INPUT_ACTIONS {
        if verification_neutral && !matches!(action, "psiv_turbo" | "psiv_options") {
            continue;
        }
        let binding = if verification_neutral {
            defaults.get(action)
        } else {
            input.bindings.get(action).or_else(|| defaults.get(action))
        };
        let Some(binding) = binding else {
            continue;
        };
        let deadzone = action_deadzone(input, verification_neutral);
        if !map.has_action(action) {
            map.add_action_ex(action).deadzone(deadzone).done();
        } else {
            map.action_set_deadzone(action, deadzone);
            map.action_erase_events(action);
        }
        for key_name in &binding.keys {
            if let Some(key) = resolve_key(key_name) {
                let mut ev = InputEventKey::new_gd();
                ev.set_physical_keycode(key);
                map.action_add_event(action, &ev.upcast::<InputEvent>());
            }
        }
        for &btn_idx in &binding.joy_buttons {
            if let Some(btn) = JoyButton::try_from_ord(i32::from(btn_idx)) {
                let mut ev = InputEventJoypadButton::new_gd();
                ev.set_button_index(btn);
                map.action_add_event(action, &ev.upcast::<InputEvent>());
            }
        }
        for axis_bind in &binding.joy_axes {
            if let Some(axis) = JoyAxis::try_from_ord(i32::from(axis_bind.axis)) {
                let mut ev = InputEventJoypadMotion::new_gd();
                ev.set_axis(axis);
                ev.set_axis_value(if axis_bind.positive { 1.0 } else { -1.0 });
                map.action_add_event(action, &ev.upcast::<InputEvent>());
            }
        }
    }
}

/// Converts a canonical key name (used in `settings.json`) to a Godot `Key`.
pub(crate) fn key_from_name(name: &str) -> Option<Key> {
    let trimmed = name.trim();
    if trimmed.len() == 1 {
        let ch = trimmed.as_bytes()[0].to_ascii_uppercase();
        if ch.is_ascii_uppercase() || ch.is_ascii_digit() {
            return Key::try_from_ord(i32::from(ch));
        }
    }
    Some(match trimmed {
        "Up" => Key::UP,
        "Down" => Key::DOWN,
        "Left" => Key::LEFT,
        "Right" => Key::RIGHT,
        "Enter" | "Return" => Key::ENTER,
        "Space" => Key::SPACE,
        "Escape" | "Esc" => Key::ESCAPE,
        "Tab" => Key::TAB,
        "BackSpace" | "Backspace" => Key::BACKSPACE,
        "QuoteLeft" | "Backquote" | "`" => Key::QUOTELEFT,
        "Minus" => Key::MINUS,
        "Equal" => Key::EQUAL,
        "BracketLeft" => Key::BRACKETLEFT,
        "BracketRight" => Key::BRACKETRIGHT,
        "Semicolon" => Key::SEMICOLON,
        "Apostrophe" => Key::APOSTROPHE,
        "Comma" => Key::COMMA,
        "Period" => Key::PERIOD,
        "Slash" => Key::SLASH,
        "BackSlash" | "Backslash" => Key::BACKSLASH,
        "Shift" => Key::SHIFT,
        "Ctrl" => Key::CTRL,
        "Alt" => Key::ALT,
        "F1" => Key::F1,
        "F2" => Key::F2,
        "F3" => Key::F3,
        "F4" => Key::F4,
        "F5" => Key::F5,
        "F6" => Key::F6,
        "F7" => Key::F7,
        "F8" => Key::F8,
        "F9" => Key::F9,
        "F10" => Key::F10,
        "F11" => Key::F11,
        "F12" => Key::F12,
        _ => return None,
    })
}

/// Converts a Godot `Key` back into the canonical key name stored in `settings.json`.
pub(crate) fn key_to_name(key: Key) -> Option<String> {
    let known = match key {
        Key::UP => Some("Up"),
        Key::DOWN => Some("Down"),
        Key::LEFT => Some("Left"),
        Key::RIGHT => Some("Right"),
        Key::ENTER | Key::KP_ENTER => Some("Enter"),
        Key::SPACE => Some("Space"),
        Key::ESCAPE => Some("Escape"),
        Key::TAB => Some("Tab"),
        Key::BACKSPACE => Some("BackSpace"),
        Key::QUOTELEFT => Some("QuoteLeft"),
        Key::MINUS => Some("Minus"),
        Key::EQUAL => Some("Equal"),
        Key::BRACKETLEFT => Some("BracketLeft"),
        Key::BRACKETRIGHT => Some("BracketRight"),
        Key::SEMICOLON => Some("Semicolon"),
        Key::APOSTROPHE => Some("Apostrophe"),
        Key::COMMA => Some("Comma"),
        Key::PERIOD => Some("Period"),
        Key::SLASH => Some("Slash"),
        Key::BACKSLASH => Some("BackSlash"),
        Key::SHIFT => Some("Shift"),
        Key::CTRL => Some("Ctrl"),
        Key::ALT => Some("Alt"),
        Key::F1 => Some("F1"),
        Key::F2 => Some("F2"),
        Key::F3 => Some("F3"),
        Key::F4 => Some("F4"),
        Key::F5 => Some("F5"),
        Key::F6 => Some("F6"),
        Key::F7 => Some("F7"),
        Key::F8 => Some("F8"),
        Key::F9 => Some("F9"),
        Key::F10 => Some("F10"),
        Key::F11 => Some("F11"),
        Key::F12 => Some("F12"),
        _ => None,
    };
    if let Some(s) = known {
        return Some((*s).to_owned());
    }
    let ord = key.ord();
    if (b'A' as i32..=b'Z' as i32).contains(&ord) || (b'0' as i32..=b'9' as i32).contains(&ord) {
        return Some(char::from(ord as u8).to_string());
    }
    None
}

fn resolve_key(name: &str) -> Option<Key> {
    if let Some(key) = key_from_name(name) {
        return Some(key);
    }
    let key = Os::singleton().find_keycode_from_string(name);
    (key != Key::NONE && key != Key::UNKNOWN).then_some(key)
}

pub(crate) fn detect_controller_family(joy_name: &str) -> ControllerGlyphs {
    let lower = joy_name.to_ascii_lowercase();
    if lower.contains("playstation")
        || lower.contains("dualsense")
        || lower.contains("dualshock")
        || lower.contains("sony")
        || lower.contains("ps4")
        || lower.contains("ps5")
    {
        ControllerGlyphs::PlayStation
    } else if lower.contains("nintendo")
        || lower.contains("switch")
        || lower.contains("pro controller")
        || lower.contains("joy-con")
    {
        ControllerGlyphs::Nintendo
    } else {
        ControllerGlyphs::Xbox
    }
}

pub(crate) fn active_controller_glyphs(configured: ControllerGlyphs) -> ControllerGlyphs {
    if configured != ControllerGlyphs::Auto {
        return configured;
    }
    let input = Input::singleton();
    let pads = input.get_connected_joypads();
    if !pads.is_empty() {
        let device = pads.at(0) as i32;
        let name = input.get_joy_name(device).to_string();
        return detect_controller_family(&name);
    }
    ControllerGlyphs::Xbox
}

/// Applies a newly captured key or joypad press into `settings.input.bindings`.
pub(crate) fn assign_primary_key(binding: &mut ActionBinding, key_name: String) {
    binding.keys.retain(|k| !k.eq_ignore_ascii_case(&key_name));
    binding.keys.insert(0, key_name);
}

pub(crate) fn assign_primary_joy_button(binding: &mut ActionBinding, button: u8) {
    binding.joy_buttons.retain(|&b| b != button);
    binding.joy_buttons.insert(0, button);
}

pub(crate) fn assign_primary_joy_axis(binding: &mut ActionBinding, axis: u8, positive: bool) {
    binding
        .joy_axes
        .retain(|a| !(a.axis == axis && a.positive == positive));
    binding
        .joy_axes
        .insert(0, JoyAxisBinding { axis, positive });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_keys_round_trip_without_godot_runtime() {
        let defaults = default_action_bindings();
        for (action, binding) in &defaults {
            assert!(!binding.keys.is_empty(), "{action}");
            for key_name in &binding.keys {
                let key = key_from_name(key_name)
                    .unwrap_or_else(|| panic!("unmapped default key `{key_name}` on {action}"));
                let round = key_to_name(key).expect("key_to_name");
                assert_eq!(key_from_name(&round), Some(key));
            }
        }
    }

    #[test]
    fn controller_family_detection_matches_hardware_names() {
        assert_eq!(
            detect_controller_family("DualSense Wireless Controller"),
            ControllerGlyphs::PlayStation
        );
        assert_eq!(
            detect_controller_family("Nintendo Switch Pro Controller"),
            ControllerGlyphs::Nintendo
        );
        assert_eq!(
            detect_controller_family("Xbox Series X Controller"),
            ControllerGlyphs::Xbox
        );
        let _ = active_controller_glyphs;
    }

    #[test]
    fn action_deadzone_respects_setting_bounds_and_neutral_override() {
        let mut input = InputSettings {
            deadzone_pct: 35,
            ..InputSettings::default()
        };
        assert!((action_deadzone(&input, false) - 0.35).abs() < 1e-6);
        assert!((action_deadzone(&input, true) - ACTION_DEADZONE).abs() < 1e-6);

        input.deadzone_pct = 0;
        assert!((action_deadzone(&input, false) - 0.05).abs() < 1e-6);

        input.deadzone_pct = 90;
        assert!((action_deadzone(&input, false) - 0.60).abs() < 1e-6);
    }
}
