//! PSIV keyboard-to-`Pad` mapping matching `godot/project.godot` and
//! `rust/psiv-godot/src/input.rs`, with zero extra ticks or latches.

mod bindings;

pub use bindings::{
    InputBindings, gamepad_button_from_index, gamepad_button_to_index, key_code_to_name,
    key_codes_from_name,
};

use bevy::prelude::{ButtonInput, KeyCode};
use psiv_runtime::{Button, Pad};

/// Canonical keyboard bindings for the eight cartridge joypad buttons.
///
/// Mirrors `godot/project.godot`:
/// - `ui_up`: ArrowUp / W
/// - `ui_down`: ArrowDown / S
/// - `ui_left`: ArrowLeft / A
/// - `ui_right`: ArrowRight / D
/// - `ui_cancel`: Escape / X (`Button::Cancel`)
/// - `ui_accept`: Enter / Space / Z (`Button::Speak`)
/// - `psiv_camp`: C (`Button::Camp`)
/// - `psiv_start`: Tab (`Button::Start`)
pub const BINDINGS: &[(KeyCode, Button)] = &[
    (KeyCode::ArrowUp, Button::Up),
    (KeyCode::KeyW, Button::Up),
    (KeyCode::ArrowDown, Button::Down),
    (KeyCode::KeyS, Button::Down),
    (KeyCode::ArrowLeft, Button::Left),
    (KeyCode::KeyA, Button::Left),
    (KeyCode::ArrowRight, Button::Right),
    (KeyCode::KeyD, Button::Right),
    (KeyCode::Escape, Button::Cancel),
    (KeyCode::KeyX, Button::Cancel),
    (KeyCode::Enter, Button::Speak),
    (KeyCode::Space, Button::Speak),
    (KeyCode::KeyZ, Button::Speak),
    (KeyCode::KeyC, Button::Camp),
    (KeyCode::Tab, Button::Start),
];

/// Primary key for each cartridge button, used by test drivers to emit real
/// `KeyboardInput` edges through Bevy's keyboard system.
#[must_use]
pub const fn primary_key(button: Button) -> KeyCode {
    match button {
        Button::Up => KeyCode::ArrowUp,
        Button::Down => KeyCode::ArrowDown,
        Button::Left => KeyCode::ArrowLeft,
        Button::Right => KeyCode::ArrowRight,
        Button::Cancel => KeyCode::Escape,
        Button::Speak => KeyCode::Enter,
        Button::Camp => KeyCode::KeyC,
        Button::Start => KeyCode::Tab,
    }
}

/// Converts a `Pad` byte into its primary `KeyCode` list for driving Bevy via
/// ordinary keyboard edges.
#[must_use]
pub fn keys_for_pad(pad: Pad) -> Vec<KeyCode> {
    Button::ALL
        .into_iter()
        .filter(|&button| pad.held(button))
        .map(primary_key)
        .collect()
}

/// Reads the live 8-bit `Pad` from Bevy's `ButtonInput<KeyCode>` on the same
/// tick `keyboard_input_system` ran in `PreUpdate` (or `FastStep`).
#[must_use]
pub fn pad_from_keys(keys: &ButtonInput<KeyCode>) -> Pad {
    let mut pad = Pad::NEUTRAL;
    for &(code, button) in BINDINGS {
        if keys.pressed(code) {
            pad = pad.with(button);
        }
    }
    pad
}

#[cfg(test)]
mod tests {
    use super::*;
    use psiv_core::Input;

    #[test]
    fn roundtrips_every_button_bit_and_preserves_opposing_dpad_cancellation() {
        for button in Button::ALL {
            let mut input = ButtonInput::<KeyCode>::default();
            input.press(primary_key(button));
            let pad = pad_from_keys(&input);
            assert_eq!(pad, Pad::new(button));
            assert_eq!(keys_for_pad(pad), vec![primary_key(button)]);
        }

        // Opposing directions cancel in Pad::field_input (retail rule).
        let mut opposing = ButtonInput::<KeyCode>::default();
        opposing.press(KeyCode::ArrowLeft);
        opposing.press(KeyCode::ArrowRight);
        let pad = pad_from_keys(&opposing);
        assert!(pad.held(Button::Left) && pad.held(Button::Right));
        assert_eq!(pad.field_input(), Input::Neutral);
    }

    #[test]
    fn alternate_keys_map_to_the_same_cartridge_bits() {
        let mut input = ButtonInput::<KeyCode>::default();
        input.press(KeyCode::KeyW);
        input.press(KeyCode::KeyZ);
        input.press(KeyCode::KeyX);
        let pad = pad_from_keys(&input);
        assert_eq!(pad, Pad::of(&[Button::Up, Button::Speak, Button::Cancel]));
    }
}
