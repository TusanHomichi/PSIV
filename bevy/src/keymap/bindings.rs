//! Configurable keyboard and gamepad action bindings from [`InputSettings`].
//!
//! Translates `psiv_data::settings::InputSettings` (keyboard token strings,
//! Godot `JoyButton` indices, and Godot `JoyAxis` directional bindings with
//! `deadzone_pct`) into live Bevy `KeyCode`, `GamepadButton`, and `GamepadAxis`
//! checks producing the same 8-bit `Pad` (plus `psiv_turbo`).

use bevy::prelude::{ButtonInput, Gamepad, GamepadAxis, GamepadButton, KeyCode, Resource};
use psiv_data::settings::{ActionBinding, DEADZONE_PCT_RANGE, InputSettings, JoyAxisBinding};
use psiv_runtime::{Button, Pad};

const BUTTON_ACTIONS: &[(&str, Button)] = &[
    ("ui_up", Button::Up),
    ("ui_down", Button::Down),
    ("ui_left", Button::Left),
    ("ui_right", Button::Right),
    ("ui_accept", Button::Speak),
    ("ui_cancel", Button::Cancel),
    ("psiv_camp", Button::Camp),
    ("psiv_start", Button::Start),
];

const TURBO_ACTION: &str = "psiv_turbo";
const OPTIONS_ACTION: &str = "psiv_options";

#[derive(Debug, Clone, Default)]
struct ResolvedAction {
    keys: Vec<KeyCode>,
    gamepad_buttons: Vec<GamepadButton>,
    joy_axes: Vec<JoyAxisBinding>,
}

impl ResolvedAction {
    fn from_binding(binding: &ActionBinding) -> Self {
        let mut keys = Vec::new();
        for key_name in &binding.keys {
            keys.extend_from_slice(key_codes_from_name(key_name));
        }
        let gamepad_buttons = binding
            .joy_buttons
            .iter()
            .filter_map(|&idx| gamepad_button_from_index(idx))
            .collect();
        Self {
            keys,
            gamepad_buttons,
            joy_axes: binding.joy_axes.clone(),
        }
    }

    fn is_key_active(&self, keys: &ButtonInput<KeyCode>) -> bool {
        self.keys.iter().any(|&code| keys.pressed(code))
    }

    fn is_key_just_pressed(&self, keys: &ButtonInput<KeyCode>) -> bool {
        self.keys.iter().any(|&code| keys.just_pressed(code))
    }

    fn is_gamepad_active(&self, gamepad: &Gamepad, deadzone: f32) -> bool {
        self.gamepad_buttons
            .iter()
            .any(|&button| gamepad.pressed(button))
            || self
                .joy_axes
                .iter()
                .any(|axis| joy_axis_active(gamepad, axis, deadzone))
    }

    fn is_gamepad_just_pressed(&self, gamepad: &Gamepad) -> bool {
        self.gamepad_buttons
            .iter()
            .any(|&button| gamepad.just_pressed(button))
    }
}

/// Active keyboard and gamepad bindings resolved from [`InputSettings`].
#[derive(Resource, Debug, Clone)]
pub struct InputBindings {
    buttons: [(Button, ResolvedAction); 8],
    turbo: ResolvedAction,
    options: ResolvedAction,
    deadzone: f32,
}

impl Default for InputBindings {
    fn default() -> Self {
        Self::from_settings(&InputSettings::default())
    }
}

impl InputBindings {
    /// Resolves keyboard tokens, `JoyButton` indices, `JoyAxis` directions, and
    /// `deadzone_pct` from `settings`, filling only missing action keys via
    /// [`InputSettings::sanitized`] while keeping explicitly empty bindings
    /// unbound.
    #[must_use]
    pub fn from_settings(settings: &InputSettings) -> Self {
        let sanitized = settings.sanitized();
        let clamped_pct = sanitized
            .deadzone_pct
            .clamp(*DEADZONE_PCT_RANGE.start(), *DEADZONE_PCT_RANGE.end());
        let deadzone = f32::from(clamped_pct) / 100.0;

        let resolve = |action: &str| {
            sanitized
                .bindings
                .get(action)
                .map(ResolvedAction::from_binding)
                .unwrap_or_default()
        };

        let mut iter = BUTTON_ACTIONS
            .iter()
            .map(|&(action, button)| (button, resolve(action)));
        let buttons = std::array::from_fn(|_| iter.next().expect("8 cartridge button mappings"));
        let turbo = resolve(TURBO_ACTION);
        let options = resolve(OPTIONS_ACTION);

        Self {
            buttons,
            turbo,
            options,
            deadzone,
        }
    }

    /// Configured radial/axis deadzone normalized to `0.05..=0.60`.
    #[must_use]
    pub const fn deadzone(&self) -> f32 {
        self.deadzone
    }

    /// Reads the live 8-bit [`Pad`] across keyboard keys and all connected gamepads.
    #[must_use]
    pub fn read_pad<'a>(
        &self,
        keys: &ButtonInput<KeyCode>,
        gamepads: impl IntoIterator<Item = &'a Gamepad>,
    ) -> Pad {
        let mut pad = Pad::NEUTRAL;
        for (button, action) in &self.buttons {
            if action.is_key_active(keys) {
                pad = pad.with(*button);
            }
        }
        for gamepad in gamepads {
            for (button, action) in &self.buttons {
                if !pad.held(*button) && action.is_gamepad_active(gamepad, self.deadzone) {
                    pad = pad.with(*button);
                }
            }
        }
        pad
    }

    /// Returns `true` when `psiv_turbo` is held on keyboard or any connected gamepad.
    #[must_use]
    pub fn turbo_held<'a>(
        &self,
        keys: &ButtonInput<KeyCode>,
        gamepads: impl IntoIterator<Item = &'a Gamepad>,
    ) -> bool {
        self.turbo.is_key_active(keys)
            || gamepads
                .into_iter()
                .any(|gamepad| self.turbo.is_gamepad_active(gamepad, self.deadzone))
    }

    /// Returns `true` on the tick `psiv_options` is newly pressed on keyboard or
    /// any connected gamepad button.
    #[must_use]
    pub fn options_just_pressed<'a>(
        &self,
        keys: &ButtonInput<KeyCode>,
        gamepads: impl IntoIterator<Item = &'a Gamepad>,
    ) -> bool {
        self.options.is_key_just_pressed(keys)
            || gamepads
                .into_iter()
                .any(|gamepad| self.options.is_gamepad_just_pressed(gamepad))
    }

    /// Returns `true` while any gamepad axis bound to `psiv_options` exceeds `deadzone`.
    #[must_use]
    pub fn options_axis_active<'a>(&self, gamepads: impl IntoIterator<Item = &'a Gamepad>) -> bool {
        gamepads.into_iter().any(|gamepad| {
            self.options
                .joy_axes
                .iter()
                .any(|axis| joy_axis_active(gamepad, axis, self.deadzone))
        })
    }

    /// Returns `true` on the tick `psiv_options` is newly triggered via keyboard,
    /// gamepad button, or a rising-edge deflection on a bound gamepad axis.
    #[must_use]
    pub fn options_triggered<'a>(
        &self,
        keys: &ButtonInput<KeyCode>,
        gamepads: impl IntoIterator<Item = &'a Gamepad>,
        prev_axis_active: &mut bool,
    ) -> bool {
        let mut button_or_key = self.options.is_key_just_pressed(keys);
        let mut axis_now = false;
        for gamepad in gamepads {
            if !button_or_key && self.options.is_gamepad_just_pressed(gamepad) {
                button_or_key = true;
            }
            if !axis_now
                && self
                    .options
                    .joy_axes
                    .iter()
                    .any(|axis| joy_axis_active(gamepad, axis, self.deadzone))
            {
                axis_now = true;
            }
        }
        let axis_edge = axis_now && !*prev_axis_active;
        *prev_axis_active = axis_now;
        button_or_key || axis_edge
    }
}

/// Maps a canonical keyboard token name (`settings.input.bindings.*.keys`,
/// matching `rust/psiv-godot/src/input_remap.rs`) to Bevy [`KeyCode`] values.
#[must_use]
pub fn key_codes_from_name(name: &str) -> &'static [KeyCode] {
    let trimmed = name.trim();
    if trimmed.len() == 1 {
        let byte = trimmed.as_bytes()[0];
        if byte == b'`' {
            return &[KeyCode::Backquote];
        }
        return match byte.to_ascii_uppercase() {
            b'A' => &[KeyCode::KeyA],
            b'B' => &[KeyCode::KeyB],
            b'C' => &[KeyCode::KeyC],
            b'D' => &[KeyCode::KeyD],
            b'E' => &[KeyCode::KeyE],
            b'F' => &[KeyCode::KeyF],
            b'G' => &[KeyCode::KeyG],
            b'H' => &[KeyCode::KeyH],
            b'I' => &[KeyCode::KeyI],
            b'J' => &[KeyCode::KeyJ],
            b'K' => &[KeyCode::KeyK],
            b'L' => &[KeyCode::KeyL],
            b'M' => &[KeyCode::KeyM],
            b'N' => &[KeyCode::KeyN],
            b'O' => &[KeyCode::KeyO],
            b'P' => &[KeyCode::KeyP],
            b'Q' => &[KeyCode::KeyQ],
            b'R' => &[KeyCode::KeyR],
            b'S' => &[KeyCode::KeyS],
            b'T' => &[KeyCode::KeyT],
            b'U' => &[KeyCode::KeyU],
            b'V' => &[KeyCode::KeyV],
            b'W' => &[KeyCode::KeyW],
            b'X' => &[KeyCode::KeyX],
            b'Y' => &[KeyCode::KeyY],
            b'Z' => &[KeyCode::KeyZ],
            b'0' => &[KeyCode::Digit0],
            b'1' => &[KeyCode::Digit1],
            b'2' => &[KeyCode::Digit2],
            b'3' => &[KeyCode::Digit3],
            b'4' => &[KeyCode::Digit4],
            b'5' => &[KeyCode::Digit5],
            b'6' => &[KeyCode::Digit6],
            b'7' => &[KeyCode::Digit7],
            b'8' => &[KeyCode::Digit8],
            b'9' => &[KeyCode::Digit9],
            _ => &[],
        };
    }

    match trimmed {
        "Up" => &[KeyCode::ArrowUp],
        "Down" => &[KeyCode::ArrowDown],
        "Left" => &[KeyCode::ArrowLeft],
        "Right" => &[KeyCode::ArrowRight],
        "Enter" | "Return" => &[KeyCode::Enter, KeyCode::NumpadEnter],
        "Space" => &[KeyCode::Space],
        "Escape" | "Esc" => &[KeyCode::Escape],
        "Tab" => &[KeyCode::Tab],
        "BackSpace" | "Backspace" => &[KeyCode::Backspace],
        "QuoteLeft" | "Backquote" => &[KeyCode::Backquote],
        "Minus" => &[KeyCode::Minus],
        "Equal" => &[KeyCode::Equal],
        "BracketLeft" => &[KeyCode::BracketLeft],
        "BracketRight" => &[KeyCode::BracketRight],
        "Semicolon" => &[KeyCode::Semicolon],
        "Apostrophe" => &[KeyCode::Quote],
        "Comma" => &[KeyCode::Comma],
        "Period" => &[KeyCode::Period],
        "Slash" => &[KeyCode::Slash],
        "BackSlash" | "Backslash" => &[KeyCode::Backslash],
        "Shift" => &[KeyCode::ShiftLeft, KeyCode::ShiftRight],
        "Ctrl" => &[KeyCode::ControlLeft, KeyCode::ControlRight],
        "Alt" => &[KeyCode::AltLeft, KeyCode::AltRight],
        "F1" => &[KeyCode::F1],
        "F2" => &[KeyCode::F2],
        "F3" => &[KeyCode::F3],
        "F4" => &[KeyCode::F4],
        "F5" => &[KeyCode::F5],
        "F6" => &[KeyCode::F6],
        "F7" => &[KeyCode::F7],
        "F8" => &[KeyCode::F8],
        "F9" => &[KeyCode::F9],
        "F10" => &[KeyCode::F10],
        "F11" => &[KeyCode::F11],
        "F12" => &[KeyCode::F12],
        _ => &[],
    }
}

/// Converts a Bevy [`KeyCode`] back into its canonical `settings.json` token
/// name (matching `rust/psiv-godot/src/input_remap.rs`).
#[must_use]
pub const fn key_code_to_name(code: KeyCode) -> Option<&'static str> {
    match code {
        KeyCode::KeyA => Some("A"),
        KeyCode::KeyB => Some("B"),
        KeyCode::KeyC => Some("C"),
        KeyCode::KeyD => Some("D"),
        KeyCode::KeyE => Some("E"),
        KeyCode::KeyF => Some("F"),
        KeyCode::KeyG => Some("G"),
        KeyCode::KeyH => Some("H"),
        KeyCode::KeyI => Some("I"),
        KeyCode::KeyJ => Some("J"),
        KeyCode::KeyK => Some("K"),
        KeyCode::KeyL => Some("L"),
        KeyCode::KeyM => Some("M"),
        KeyCode::KeyN => Some("N"),
        KeyCode::KeyO => Some("O"),
        KeyCode::KeyP => Some("P"),
        KeyCode::KeyQ => Some("Q"),
        KeyCode::KeyR => Some("R"),
        KeyCode::KeyS => Some("S"),
        KeyCode::KeyT => Some("T"),
        KeyCode::KeyU => Some("U"),
        KeyCode::KeyV => Some("V"),
        KeyCode::KeyW => Some("W"),
        KeyCode::KeyX => Some("X"),
        KeyCode::KeyY => Some("Y"),
        KeyCode::KeyZ => Some("Z"),
        KeyCode::Digit0 => Some("0"),
        KeyCode::Digit1 => Some("1"),
        KeyCode::Digit2 => Some("2"),
        KeyCode::Digit3 => Some("3"),
        KeyCode::Digit4 => Some("4"),
        KeyCode::Digit5 => Some("5"),
        KeyCode::Digit6 => Some("6"),
        KeyCode::Digit7 => Some("7"),
        KeyCode::Digit8 => Some("8"),
        KeyCode::Digit9 => Some("9"),
        KeyCode::ArrowUp => Some("Up"),
        KeyCode::ArrowDown => Some("Down"),
        KeyCode::ArrowLeft => Some("Left"),
        KeyCode::ArrowRight => Some("Right"),
        KeyCode::Enter | KeyCode::NumpadEnter => Some("Enter"),
        KeyCode::Space => Some("Space"),
        KeyCode::Escape => Some("Escape"),
        KeyCode::Tab => Some("Tab"),
        KeyCode::Backspace => Some("BackSpace"),
        KeyCode::Backquote => Some("QuoteLeft"),
        KeyCode::Minus => Some("Minus"),
        KeyCode::Equal => Some("Equal"),
        KeyCode::BracketLeft => Some("BracketLeft"),
        KeyCode::BracketRight => Some("BracketRight"),
        KeyCode::Semicolon => Some("Semicolon"),
        KeyCode::Quote => Some("Apostrophe"),
        KeyCode::Comma => Some("Comma"),
        KeyCode::Period => Some("Period"),
        KeyCode::Slash => Some("Slash"),
        KeyCode::Backslash => Some("BackSlash"),
        KeyCode::ShiftLeft | KeyCode::ShiftRight => Some("Shift"),
        KeyCode::ControlLeft | KeyCode::ControlRight => Some("Ctrl"),
        KeyCode::AltLeft | KeyCode::AltRight => Some("Alt"),
        KeyCode::F1 => Some("F1"),
        KeyCode::F2 => Some("F2"),
        KeyCode::F3 => Some("F3"),
        KeyCode::F4 => Some("F4"),
        KeyCode::F5 => Some("F5"),
        KeyCode::F6 => Some("F6"),
        KeyCode::F7 => Some("F7"),
        KeyCode::F8 => Some("F8"),
        KeyCode::F9 => Some("F9"),
        KeyCode::F10 => Some("F10"),
        KeyCode::F11 => Some("F11"),
        KeyCode::F12 => Some("F12"),
        _ => None,
    }
}

/// Maps a Godot `JoyButton` ordinal (`0..=14`) stored in `settings.json` to
/// Bevy's [`GamepadButton`].
#[must_use]
pub const fn gamepad_button_from_index(idx: u8) -> Option<GamepadButton> {
    match idx {
        0 => Some(GamepadButton::South),
        1 => Some(GamepadButton::East),
        2 => Some(GamepadButton::West),
        3 => Some(GamepadButton::North),
        4 => Some(GamepadButton::Select),
        5 => Some(GamepadButton::Mode),
        6 => Some(GamepadButton::Start),
        7 => Some(GamepadButton::LeftThumb),
        8 => Some(GamepadButton::RightThumb),
        9 => Some(GamepadButton::LeftTrigger),
        10 => Some(GamepadButton::RightTrigger),
        11 => Some(GamepadButton::DPadUp),
        12 => Some(GamepadButton::DPadDown),
        13 => Some(GamepadButton::DPadLeft),
        14 => Some(GamepadButton::DPadRight),
        _ => None,
    }
}

/// Converts a Bevy [`GamepadButton`] back into its canonical `settings.json`
/// `JoyButton` ordinal (`0..=14`).
#[must_use]
pub const fn gamepad_button_to_index(button: GamepadButton) -> Option<u8> {
    match button {
        GamepadButton::South => Some(0),
        GamepadButton::East => Some(1),
        GamepadButton::West => Some(2),
        GamepadButton::North => Some(3),
        GamepadButton::Select => Some(4),
        GamepadButton::Mode => Some(5),
        GamepadButton::Start => Some(6),
        GamepadButton::LeftThumb => Some(7),
        GamepadButton::RightThumb => Some(8),
        GamepadButton::LeftTrigger => Some(9),
        GamepadButton::RightTrigger => Some(10),
        GamepadButton::DPadUp => Some(11),
        GamepadButton::DPadDown => Some(12),
        GamepadButton::DPadLeft => Some(13),
        GamepadButton::DPadRight => Some(14),
        _ => None,
    }
}

fn axis_value_active(value: f32, positive: bool, deadzone: f32) -> bool {
    if positive {
        value > deadzone
    } else {
        value < -deadzone
    }
}

fn joy_axis_active(gamepad: &Gamepad, axis: &JoyAxisBinding, deadzone: f32) -> bool {
    match axis.axis {
        0 => gamepad
            .get(GamepadAxis::LeftStickX)
            .is_some_and(|v| axis_value_active(v, axis.positive, deadzone)),
        // Bevy/gilrs Y+ is Up while Godot `JoyAxis::LEFT_Y` / `RIGHT_Y` Y- is Up.
        1 => gamepad
            .get(GamepadAxis::LeftStickY)
            .is_some_and(|v| axis_value_active(-v, axis.positive, deadzone)),
        2 => gamepad
            .get(GamepadAxis::RightStickX)
            .is_some_and(|v| axis_value_active(v, axis.positive, deadzone)),
        3 => gamepad
            .get(GamepadAxis::RightStickY)
            .is_some_and(|v| axis_value_active(-v, axis.positive, deadzone)),
        // Check both trigger representations so Some(0.0) on *Trigger2 never masks *Z.
        4 => [
            gamepad.get(GamepadButton::LeftTrigger2),
            gamepad.get(GamepadAxis::LeftZ),
        ]
        .into_iter()
        .flatten()
        .any(|v| axis_value_active(v, axis.positive, deadzone)),
        5 => [
            gamepad.get(GamepadButton::RightTrigger2),
            gamepad.get(GamepadAxis::RightZ),
        ]
        .into_iter()
        .flatten()
        .any(|v| axis_value_active(v, axis.positive, deadzone)),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::input::InputPlugin;
    use bevy::input::gamepad::{
        GamepadConnection, GamepadConnectionEvent, RawGamepadAxisChangedEvent,
        RawGamepadButtonChangedEvent, RawGamepadEvent,
    };
    use bevy::prelude::{App, Entity, Messages};
    use psiv_core::Input;
    use psiv_data::settings::ControlLayoutPreset;

    fn gamepad_app() -> (App, Entity) {
        let mut app = App::new();
        app.add_plugins(InputPlugin);
        let entity = app.world_mut().spawn_empty().id();
        app.world_mut()
            .resource_mut::<Messages<GamepadConnectionEvent>>()
            .write(GamepadConnectionEvent::new(
                entity,
                GamepadConnection::Connected {
                    name: "Test Gamepad".to_owned(),
                    vendor_id: None,
                    product_id: None,
                },
            ));
        app.update();
        (app, entity)
    }

    fn read_app_pad(app: &App, bindings: &InputBindings, entity: Entity) -> Pad {
        let keys = app.world().resource::<ButtonInput<KeyCode>>();
        let gamepad = app.world().get::<Gamepad>(entity).expect("connected pad");
        bindings.read_pad(keys, [gamepad])
    }

    #[test]
    fn default_bindings_match_static_keymap_and_preserve_opposing_dpad_cancellation() {
        let bindings = InputBindings::default();
        assert!((bindings.deadzone() - 0.20).abs() < f32::EPSILON);

        for &(code, expected) in super::super::BINDINGS {
            let mut input = ButtonInput::<KeyCode>::default();
            input.press(code);
            assert_eq!(bindings.read_pad(&input, []), Pad::new(expected));
        }

        let mut opposing = ButtonInput::<KeyCode>::default();
        opposing.press(KeyCode::ArrowLeft);
        opposing.press(KeyCode::ArrowRight);
        let pad = bindings.read_pad(&opposing, []);
        assert!(pad.held(Button::Left) && pad.held(Button::Right));
        assert_eq!(pad.field_input(), Input::Neutral);
    }

    #[test]
    fn genesis_abc_preset_swaps_keyboard_and_gamepad_face_buttons() {
        let mut input_settings = InputSettings::default();
        input_settings.apply_layout_preset(ControlLayoutPreset::GenesisAbc);
        let bindings = InputBindings::from_settings(&input_settings);

        let mut keys = ButtonInput::<KeyCode>::default();
        keys.press(KeyCode::KeyZ);
        assert_eq!(bindings.read_pad(&keys, []), Pad::new(Button::Camp));

        keys.reset_all();
        keys.press(KeyCode::KeyX);
        assert_eq!(bindings.read_pad(&keys, []), Pad::new(Button::Cancel));

        keys.reset_all();
        keys.press(KeyCode::KeyC);
        assert_eq!(bindings.read_pad(&keys, []), Pad::new(Button::Speak));

        let (mut app, pad_entity) = gamepad_app();
        app.world_mut()
            .resource_mut::<Messages<RawGamepadEvent>>()
            .write(RawGamepadEvent::Button(RawGamepadButtonChangedEvent::new(
                pad_entity,
                GamepadButton::East,
                1.0,
            )));
        app.update();
        assert_eq!(
            read_app_pad(&app, &bindings, pad_entity),
            Pad::new(Button::Speak)
        );
    }

    #[test]
    fn key_aliases_modifiers_and_explicit_empty_bindings_behave_accurately() {
        let mut settings = InputSettings::default();
        settings.bindings.insert(
            "ui_accept".to_owned(),
            ActionBinding {
                keys: vec!["Return".to_owned(), "Shift".to_owned()],
                joy_buttons: vec![],
                joy_axes: vec![],
            },
        );
        // An explicitly empty binding stays unbound instead of falling back,
        // whereas a missing action key is backfilled with its preset default.
        settings
            .bindings
            .insert("ui_cancel".to_owned(), ActionBinding::default());
        settings.bindings.remove("ui_up");

        let bindings = InputBindings::from_settings(&settings);
        let mut keys = ButtonInput::<KeyCode>::default();
        keys.press(KeyCode::NumpadEnter);
        assert_eq!(bindings.read_pad(&keys, []), Pad::new(Button::Speak));

        keys.reset_all();
        keys.press(KeyCode::ShiftRight);
        assert_eq!(bindings.read_pad(&keys, []), Pad::new(Button::Speak));

        keys.reset_all();
        keys.press(KeyCode::ArrowUp);
        assert_eq!(bindings.read_pad(&keys, []), Pad::new(Button::Up));

        keys.reset_all();
        keys.press(KeyCode::Escape);
        assert_eq!(bindings.read_pad(&keys, []), Pad::NEUTRAL);
        assert!(key_codes_from_name("UnknownKeyToken").is_empty());
        assert_eq!(gamepad_button_from_index(15), None);

        let min_dz = InputBindings::from_settings(&InputSettings {
            deadzone_pct: 0,
            ..InputSettings::default()
        });
        assert!((min_dz.deadzone() - 0.05).abs() < f32::EPSILON);
        let max_dz = InputBindings::from_settings(&InputSettings {
            deadzone_pct: 99,
            ..InputSettings::default()
        });
        assert!((max_dz.deadzone() - 0.60).abs() < f32::EPSILON);
    }

    #[test]
    fn gamepad_buttons_y_inverted_axes_triggers_deadzone_and_turbo_work() {
        let mut settings = InputSettings {
            deadzone_pct: 30,
            ..InputSettings::default()
        };
        settings
            .bindings
            .get_mut("psiv_camp")
            .unwrap()
            .joy_axes
            .push(JoyAxisBinding {
                axis: 4,
                positive: true,
            });
        settings
            .bindings
            .get_mut("ui_cancel")
            .unwrap()
            .joy_axes
            .push(JoyAxisBinding {
                axis: 3,
                positive: false,
            });

        let bindings = InputBindings::from_settings(&settings);
        assert!((bindings.deadzone() - 0.30).abs() < f32::EPSILON);

        let (mut app, pad_entity) = gamepad_app();

        // At deadzone boundary (<= 0.30): inactive.
        app.world_mut()
            .resource_mut::<Messages<RawGamepadEvent>>()
            .write(RawGamepadEvent::Axis(RawGamepadAxisChangedEvent::new(
                pad_entity,
                GamepadAxis::LeftStickY,
                0.30,
            )));
        app.update();
        assert_eq!(read_app_pad(&app, &bindings, pad_entity), Pad::NEUTRAL);

        // Bevy LeftStickY > +deadzone maps to Godot LeftStickY negative -> Button::Up.
        app.world_mut()
            .resource_mut::<Messages<RawGamepadEvent>>()
            .write(RawGamepadEvent::Axis(RawGamepadAxisChangedEvent::new(
                pad_entity,
                GamepadAxis::LeftStickY,
                0.35,
            )));
        app.update();
        assert_eq!(
            read_app_pad(&app, &bindings, pad_entity),
            Pad::new(Button::Up)
        );

        // Bevy LeftStickY < -deadzone -> Button::Down; RightStickY +0.5 -> Up on Right Y (positive: false).
        app.world_mut()
            .resource_mut::<Messages<RawGamepadEvent>>()
            .write_batch([
                RawGamepadEvent::Axis(RawGamepadAxisChangedEvent::new(
                    pad_entity,
                    GamepadAxis::LeftStickY,
                    -0.50,
                )),
                RawGamepadEvent::Axis(RawGamepadAxisChangedEvent::new(
                    pad_entity,
                    GamepadAxis::RightStickY,
                    0.50,
                )),
                RawGamepadEvent::Button(RawGamepadButtonChangedEvent::new(
                    pad_entity,
                    GamepadButton::LeftTrigger2,
                    0.45,
                )),
                RawGamepadEvent::Button(RawGamepadButtonChangedEvent::new(
                    pad_entity,
                    GamepadButton::RightTrigger,
                    1.0,
                )),
            ]);
        app.update();
        assert_eq!(
            read_app_pad(&app, &bindings, pad_entity),
            Pad::of(&[Button::Down, Button::Cancel, Button::Camp])
        );
        let keys = app.world().resource::<ButtonInput<KeyCode>>();
        let pad = app.world().get::<Gamepad>(pad_entity).unwrap();
        assert!(bindings.turbo_held(keys, [pad]));

        // D-pad & Start ordinal check (11..=14, 6).
        app.world_mut()
            .resource_mut::<Messages<RawGamepadEvent>>()
            .write_batch([
                RawGamepadEvent::Button(RawGamepadButtonChangedEvent::new(
                    pad_entity,
                    gamepad_button_from_index(14).unwrap(),
                    1.0,
                )),
                RawGamepadEvent::Button(RawGamepadButtonChangedEvent::new(
                    pad_entity,
                    gamepad_button_from_index(6).unwrap(),
                    1.0,
                )),
            ]);
        app.update();
        let combined = read_app_pad(&app, &bindings, pad_entity);
        assert!(combined.held(Button::Right) && combined.held(Button::Start));
    }

    #[test]
    fn trigger_axis_fallback_ignores_released_zero_and_merges_multiple_gamepads() {
        let mut settings = InputSettings::default();
        settings
            .bindings
            .get_mut("psiv_camp")
            .unwrap()
            .joy_axes
            .push(JoyAxisBinding {
                axis: 4,
                positive: true,
            });
        settings
            .bindings
            .get_mut("psiv_start")
            .unwrap()
            .joy_axes
            .push(JoyAxisBinding {
                axis: 5,
                positive: true,
            });
        let bindings = InputBindings::from_settings(&settings);

        let (mut app, pad1) = gamepad_app();
        let pad2 = app.world_mut().spawn_empty().id();
        app.world_mut()
            .resource_mut::<Messages<GamepadConnectionEvent>>()
            .write(GamepadConnectionEvent::new(
                pad2,
                GamepadConnection::Connected {
                    name: "Second Gamepad".to_owned(),
                    vendor_id: None,
                    product_id: None,
                },
            ));
        app.update();

        // Prime LeftTrigger2 and RightTrigger2 then release to 0.0 so both
        // button slots hold Some(0.0) while LeftZ/RightZ drive the triggers.
        app.world_mut()
            .resource_mut::<Messages<RawGamepadEvent>>()
            .write_batch([
                RawGamepadEvent::Button(RawGamepadButtonChangedEvent::new(
                    pad1,
                    GamepadButton::LeftTrigger2,
                    0.80,
                )),
                RawGamepadEvent::Button(RawGamepadButtonChangedEvent::new(
                    pad1,
                    GamepadButton::RightTrigger2,
                    0.80,
                )),
            ]);
        app.update();

        app.world_mut()
            .resource_mut::<Messages<RawGamepadEvent>>()
            .write_batch([
                RawGamepadEvent::Button(RawGamepadButtonChangedEvent::new(
                    pad1,
                    GamepadButton::LeftTrigger2,
                    0.0,
                )),
                RawGamepadEvent::Button(RawGamepadButtonChangedEvent::new(
                    pad1,
                    GamepadButton::RightTrigger2,
                    0.0,
                )),
                RawGamepadEvent::Axis(RawGamepadAxisChangedEvent::new(
                    pad1,
                    GamepadAxis::LeftZ,
                    0.60,
                )),
                RawGamepadEvent::Axis(RawGamepadAxisChangedEvent::new(
                    pad1,
                    GamepadAxis::RightZ,
                    0.60,
                )),
                RawGamepadEvent::Button(RawGamepadButtonChangedEvent::new(
                    pad2,
                    GamepadButton::DPadLeft,
                    1.0,
                )),
                RawGamepadEvent::Button(RawGamepadButtonChangedEvent::new(
                    pad2,
                    GamepadButton::RightTrigger,
                    1.0,
                )),
            ]);
        app.update();

        let keys = app.world().resource::<ButtonInput<KeyCode>>();
        let p1 = app.world().get::<Gamepad>(pad1).unwrap();
        let p2 = app.world().get::<Gamepad>(pad2).unwrap();
        assert_eq!(p1.get(GamepadButton::LeftTrigger2), Some(0.0));
        assert_eq!(p1.get(GamepadButton::RightTrigger2), Some(0.0));
        assert_eq!(
            bindings.read_pad(keys, [p1, p2]),
            Pad::of(&[Button::Left, Button::Camp, Button::Start])
        );
        assert!(bindings.turbo_held(keys, [p1, p2]));
    }

    #[test]
    fn reverse_key_gamepad_tokens_and_options_trigger_roundtrip_cleanly() {
        for idx in 0..=14 {
            let btn = gamepad_button_from_index(idx).expect("valid index");
            assert_eq!(gamepad_button_to_index(btn), Some(idx));
        }
        assert_eq!(gamepad_button_to_index(GamepadButton::LeftTrigger2), None);

        for code in [
            KeyCode::KeyA,
            KeyCode::KeyZ,
            KeyCode::Digit0,
            KeyCode::Digit9,
            KeyCode::ArrowUp,
            KeyCode::Enter,
            KeyCode::NumpadEnter,
            KeyCode::Space,
            KeyCode::Escape,
            KeyCode::Tab,
            KeyCode::Backspace,
            KeyCode::Backquote,
            KeyCode::Quote,
            KeyCode::Backslash,
            KeyCode::ShiftLeft,
            KeyCode::ControlRight,
            KeyCode::AltLeft,
            KeyCode::F1,
            KeyCode::F12,
        ] {
            let tok = key_code_to_name(code).expect("mapped token");
            assert!(
                key_codes_from_name(tok).contains(&code),
                "roundtrip failed for {code:?} -> {tok:?}"
            );
        }

        let mut settings = InputSettings::default();
        let default_bindings = InputBindings::from_settings(&settings);
        let mut keys = ButtonInput::<KeyCode>::default();
        keys.press(KeyCode::F1);
        assert!(default_bindings.options_just_pressed(&keys, []));
        keys.clear();
        assert!(!default_bindings.options_just_pressed(&keys, []));

        let (mut app, pad_entity) = gamepad_app();
        app.world_mut()
            .resource_mut::<Messages<RawGamepadEvent>>()
            .write(RawGamepadEvent::Button(RawGamepadButtonChangedEvent::new(
                pad_entity,
                GamepadButton::Select,
                1.0,
            )));
        app.update();
        let gp = app.world().get::<Gamepad>(pad_entity).unwrap();
        assert!(default_bindings.options_just_pressed(&keys, [gp]));

        settings.bindings.insert(
            "psiv_options".to_owned(),
            ActionBinding {
                keys: vec!["F8".to_owned()],
                joy_buttons: vec![],
                joy_axes: vec![JoyAxisBinding {
                    axis: 4,
                    positive: true,
                }],
            },
        );
        let custom = InputBindings::from_settings(&settings);
        keys.press(KeyCode::F1);
        assert!(!custom.options_just_pressed(&keys, []));
        keys.clear();
        keys.press(KeyCode::F8);
        assert!(custom.options_just_pressed(&keys, []));

        keys.clear();
        let mut prev_axis = false;
        app.world_mut()
            .resource_mut::<Messages<RawGamepadEvent>>()
            .write(RawGamepadEvent::Axis(RawGamepadAxisChangedEvent::new(
                pad_entity,
                GamepadAxis::LeftZ,
                0.85,
            )));
        app.update();
        let gp = app.world().get::<Gamepad>(pad_entity).unwrap();
        assert!(custom.options_axis_active([gp]));
        assert!(custom.options_triggered(&keys, [gp], &mut prev_axis));
        assert!(prev_axis);
        assert!(!custom.options_triggered(&keys, [gp], &mut prev_axis));

        app.world_mut()
            .resource_mut::<Messages<RawGamepadEvent>>()
            .write(RawGamepadEvent::Axis(RawGamepadAxisChangedEvent::new(
                pad_entity,
                GamepadAxis::LeftZ,
                0.0,
            )));
        app.update();
        let gp = app.world().get::<Gamepad>(pad_entity).unwrap();
        assert!(!custom.options_axis_active([gp]));
        assert!(!custom.options_triggered(&keys, [gp], &mut prev_axis));
        assert!(!prev_axis);
    }
}
