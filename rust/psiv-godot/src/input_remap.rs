//! InputMap synchronization, live rebinding, and controller glyph detection.

use std::sync::atomic::{AtomicBool, Ordering};

use godot::classes::{
    Input, InputEvent, InputEventJoypadButton, InputEventJoypadMotion, InputEventKey, InputMap, Os,
};
use godot::global::{JoyAxis, JoyButton, Key};
use godot::obj::{EngineEnum, Singleton};
use godot::prelude::*;
use psiv_data::settings::{
    ControllerGlyphs, DEADZONE_PCT_RANGE, InputSettings, KNOWN_INPUT_ACTIONS,
    default_action_bindings,
};

const ACTION_DEADZONE: f32 = 0.2;

const NAMED_KEYS: &[(&str, Key)] = &[
    ("Up", Key::UP),
    ("Down", Key::DOWN),
    ("Left", Key::LEFT),
    ("Right", Key::RIGHT),
    ("Enter", Key::ENTER),
    ("Space", Key::SPACE),
    ("Escape", Key::ESCAPE),
    ("Tab", Key::TAB),
    ("BackSpace", Key::BACKSPACE),
    ("QuoteLeft", Key::QUOTELEFT),
    ("Minus", Key::MINUS),
    ("Equal", Key::EQUAL),
    ("BracketLeft", Key::BRACKETLEFT),
    ("BracketRight", Key::BRACKETRIGHT),
    ("Semicolon", Key::SEMICOLON),
    ("Apostrophe", Key::APOSTROPHE),
    ("Comma", Key::COMMA),
    ("Period", Key::PERIOD),
    ("Slash", Key::SLASH),
    ("BackSlash", Key::BACKSLASH),
    ("Shift", Key::SHIFT),
    ("Ctrl", Key::CTRL),
    ("Alt", Key::ALT),
    ("F1", Key::F1),
    ("F2", Key::F2),
    ("F3", Key::F3),
    ("F4", Key::F4),
    ("F5", Key::F5),
    ("F6", Key::F6),
    ("F7", Key::F7),
    ("F8", Key::F8),
    ("F9", Key::F9),
    ("F10", Key::F10),
    ("F11", Key::F11),
    ("F12", Key::F12),
];

const KEY_ALIASES: &[(&str, Key)] = &[
    ("Return", Key::ENTER),
    ("Esc", Key::ESCAPE),
    ("Backspace", Key::BACKSPACE),
    ("Backquote", Key::QUOTELEFT),
    ("`", Key::QUOTELEFT),
    ("Backslash", Key::BACKSLASH),
];

/// Converts `input.deadzone_pct` (`5..=60`) into a Godot `InputMap` deadzone
/// float, keeping [`ACTION_DEADZONE`] (`0.2`) under `verification_neutral`.
pub(crate) fn action_deadzone(input: &InputSettings, verification_neutral: bool) -> f32 {
    if verification_neutral {
        ACTION_DEADZONE
    } else {
        let clamped = input
            .deadzone_pct
            .clamp(*DEADZONE_PCT_RANGE.start(), *DEADZONE_PCT_RANGE.end());
        f32::from(clamped) / 100.0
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
    NAMED_KEYS
        .iter()
        .chain(KEY_ALIASES)
        .find_map(|&(label, key)| (label == trimmed).then_some(key))
}

/// Converts a Godot `Key` back into the canonical key name stored in `settings.json`.
pub(crate) fn key_to_name(key: Key) -> Option<String> {
    let key = if key == Key::KP_ENTER {
        Key::ENTER
    } else {
        key
    };
    if let Some(name) = NAMED_KEYS
        .iter()
        .find_map(|&(label, k)| (k == key).then_some(label))
    {
        return Some(name.to_owned());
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

static LAST_INPUT_WAS_JOYPAD: AtomicBool = AtomicBool::new(false);

/// Records that the player's most recent UI/game input came from a keyboard.
pub(crate) fn record_keyboard_input() {
    LAST_INPUT_WAS_JOYPAD.store(false, Ordering::Relaxed);
}

/// Records that the player's most recent UI/game input came from a joypad.
pub(crate) fn record_joypad_input() {
    LAST_INPUT_WAS_JOYPAD.store(true, Ordering::Relaxed);
}

/// Returns whether the most recently recorded input came from a joypad.
pub(crate) fn last_input_was_joypad() -> bool {
    LAST_INPUT_WAS_JOYPAD.load(Ordering::Relaxed)
}

/// Returns true when `joy_name` matches a known PC handheld with physical Xbox
/// ABXY face buttons (Steam Deck, Valve Steam Virtual Gamepad, ROG Ally, Legion Go).
pub(crate) fn is_handheld_abxy_controller(joy_name: &str) -> bool {
    let lower = joy_name.to_ascii_lowercase();
    lower.contains("steam deck")
        || lower.contains("steam virtual gamepad")
        || lower.contains("valve")
        || lower.contains("rog ally")
        || lower.contains("legion go")
}

pub(crate) fn detect_controller_family(joy_name: &str) -> ControllerGlyphs {
    if is_handheld_abxy_controller(joy_name) {
        return ControllerGlyphs::Xbox;
    }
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

/// Pure resolver for active button/key prompt glyphs from user configuration,
/// connected joypad name, and most-recent input device.
pub(crate) fn resolve_auto_glyphs(
    configured: ControllerGlyphs,
    connected_pad_name: Option<&str>,
    last_input_was_joypad: bool,
) -> ControllerGlyphs {
    if configured != ControllerGlyphs::Auto {
        return configured;
    }
    match connected_pad_name {
        Some(name) if last_input_was_joypad => detect_controller_family(name),
        _ => ControllerGlyphs::Keyboard,
    }
}

pub(crate) fn active_controller_glyphs(configured: ControllerGlyphs) -> ControllerGlyphs {
    if configured != ControllerGlyphs::Auto {
        return configured;
    }
    let input = Input::singleton();
    let pads = input.get_connected_joypads();
    let connected_name = (!pads.is_empty()).then(|| {
        let device = pads.at(0) as i32;
        input.get_joy_name(device).to_string()
    });
    resolve_auto_glyphs(
        configured,
        connected_name.as_deref(),
        last_input_was_joypad(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    use psiv_data::settings::{
        ActionBinding, BindingSlot, ControlLayoutPreset, JoyAxisBinding, action_bindings_for_preset,
    };

    #[test]
    fn default_keys_round_trip_without_godot_runtime() {
        for preset in [ControlLayoutPreset::Modern, ControlLayoutPreset::GenesisAbc] {
            let defaults = action_bindings_for_preset(preset);
            for (action, binding) in &defaults {
                assert!(!binding.keys.is_empty(), "{preset:?}:{action}");
                for key_name in &binding.keys {
                    let key = key_from_name(key_name).unwrap_or_else(|| {
                        panic!("unmapped default key `{key_name}` on {preset:?}:{action}")
                    });
                    let round = key_to_name(key).expect("key_to_name");
                    assert_eq!(key_from_name(&round), Some(key));
                }
            }
        }
        assert!(!default_action_bindings().is_empty());
    }

    #[test]
    fn controller_family_detection_matches_hardware_and_handheld_names() {
        assert_eq!(
            detect_controller_family("DualSense Wireless Controller"),
            ControllerGlyphs::PlayStation
        );
        assert_eq!(
            detect_controller_family("Sony Interactive Entertainment DualShock 4"),
            ControllerGlyphs::PlayStation
        );
        assert_eq!(
            detect_controller_family("Nintendo Switch Pro Controller"),
            ControllerGlyphs::Nintendo
        );
        assert_eq!(
            detect_controller_family("Joy-Con (L/R)"),
            ControllerGlyphs::Nintendo
        );
        assert_eq!(
            detect_controller_family("Xbox Series X Controller"),
            ControllerGlyphs::Xbox
        );
        for handheld in [
            "Steam Deck",
            "Valve Software Steam Deck Controller",
            "Steam Virtual Gamepad",
            "ASUS ROG Ally Controller",
            "Lenovo Legion Go",
        ] {
            assert!(
                is_handheld_abxy_controller(handheld),
                "expected handheld recognition for `{handheld}`"
            );
            assert_eq!(
                detect_controller_family(handheld),
                ControllerGlyphs::Xbox,
                "{handheld}"
            );
        }
        assert!(!is_handheld_abxy_controller(
            "DualSense Wireless Controller"
        ));
        assert!(!is_handheld_abxy_controller(
            "Nintendo Switch Pro Controller"
        ));
        let _ = active_controller_glyphs;
    }

    #[test]
    fn resolve_auto_glyphs_handles_zero_pads_last_device_handhelds_and_overrides() {
        // Zero connected pads always fall back to Keyboard.
        assert_eq!(
            resolve_auto_glyphs(ControllerGlyphs::Auto, None, false),
            ControllerGlyphs::Keyboard
        );
        assert_eq!(
            resolve_auto_glyphs(ControllerGlyphs::Auto, None, true),
            ControllerGlyphs::Keyboard
        );

        // Connected pad with keyboard as last input stays on Keyboard.
        assert_eq!(
            resolve_auto_glyphs(
                ControllerGlyphs::Auto,
                Some("DualSense Wireless Controller"),
                false
            ),
            ControllerGlyphs::Keyboard
        );
        assert_eq!(
            resolve_auto_glyphs(ControllerGlyphs::Auto, Some("Steam Deck"), false),
            ControllerGlyphs::Keyboard
        );

        // Connected pad with joypad as last input switches to detected family.
        assert_eq!(
            resolve_auto_glyphs(
                ControllerGlyphs::Auto,
                Some("DualSense Wireless Controller"),
                true
            ),
            ControllerGlyphs::PlayStation
        );
        assert_eq!(
            resolve_auto_glyphs(
                ControllerGlyphs::Auto,
                Some("Nintendo Switch Pro Controller"),
                true
            ),
            ControllerGlyphs::Nintendo
        );
        assert_eq!(
            resolve_auto_glyphs(ControllerGlyphs::Auto, Some("Steam Deck"), true),
            ControllerGlyphs::Xbox
        );

        // Explicit user overrides always win over Auto detection.
        for explicit in [
            ControllerGlyphs::Keyboard,
            ControllerGlyphs::Xbox,
            ControllerGlyphs::PlayStation,
            ControllerGlyphs::Nintendo,
        ] {
            assert_eq!(resolve_auto_glyphs(explicit, None, false), explicit);
            assert_eq!(
                resolve_auto_glyphs(explicit, Some("DualSense Wireless Controller"), true),
                explicit
            );
        }

        // Atomic last-device tracker round-trips cleanly.
        record_joypad_input();
        assert!(last_input_was_joypad());
        record_keyboard_input();
        assert!(!last_input_was_joypad());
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

    #[test]
    fn key_aliases_kp_enter_and_primary_promotion_keep_canonical_names() {
        for (alias, expected) in [
            ("Return", Key::ENTER),
            ("Esc", Key::ESCAPE),
            ("Backspace", Key::BACKSPACE),
            ("Backquote", Key::QUOTELEFT),
            ("`", Key::QUOTELEFT),
            ("Backslash", Key::BACKSLASH),
        ] {
            assert_eq!(key_from_name(alias), Some(expected), "{alias}");
        }
        assert_eq!(key_to_name(Key::KP_ENTER), Some("Enter".to_owned()));

        let mut binding = ActionBinding {
            keys: vec!["Z".to_owned(), "Return".to_owned()],
            joy_buttons: vec![1, 2],
            joy_axes: vec![JoyAxisBinding {
                axis: 0,
                positive: false,
            }],
        };
        binding.set_key_in_slot(BindingSlot::Primary, "return".to_owned());
        assert_eq!(binding.keys, vec!["return", "Z"]);

        binding.set_joy_button_in_slot(BindingSlot::Primary, 2);
        assert_eq!(binding.joy_buttons, vec![2, 1]);

        binding.set_joy_axis_in_slot(BindingSlot::Secondary, 0, true);
        binding.set_joy_axis_in_slot(BindingSlot::Primary, 0, false);
        assert_eq!(
            binding.joy_axes,
            vec![
                JoyAxisBinding {
                    axis: 0,
                    positive: false
                },
                JoyAxisBinding {
                    axis: 0,
                    positive: true
                },
            ]
        );
    }
}
