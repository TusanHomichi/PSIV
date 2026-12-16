//! Input and save-slot boot helpers for the field node.
//!
//! The pad is the shell's whole output as an input device; the title's own
//! reading of it is the runtime's (`psiv-runtime/src/session/title.rs`).

use crate::debug_config::{self, DebugVar};
use godot::classes::Input;
use godot::prelude::*;
use psiv_runtime::{Button, Pad};

/// Godot input action for each cartridge button, matching `godot/project.godot`.
const ACTIONS: &[(&str, Button)] = &[
    ("ui_up", Button::Up),
    ("ui_down", Button::Down),
    ("ui_left", Button::Left),
    ("ui_right", Button::Right),
    ("ui_cancel", Button::Cancel),
    ("ui_accept", Button::Speak),
    ("psiv_camp", Button::Camp),
    ("psiv_start", Button::Start),
];

fn action_for(button: Button) -> &'static str {
    ACTIONS
        .iter()
        .find_map(|&(action, mapped)| (mapped == button).then_some(action))
        .expect("every cartridge button has a Godot action")
}

/// This frame's joypad byte, from the engine's actions.
///
/// Each cartridge button has its own action: `ui_accept` is Genesis C,
/// `ButtonSpeak`; `ui_cancel` is B, `ButtonCancel`; `psiv_camp` is A,
/// `ButtonCamp`, which opens the field's camp menu (`FieldControls_GetInput`,
/// `ps4.asm:114890`) and confirms in the menus; `psiv_start` is `ButtonStart`.
/// Synthetic retail-pace `Speak` presses are merged by
/// [`psiv_frame::harness::HarnessStepper`].
///
/// This is the shell's whole output as an input device: the pad goes to
/// `Session::frame`, which resolves the field's direction and confirm
/// (`Pad::field_input`, in the cartridge's own order), reads the menus' presses
/// as edges and hands the byte to the dialogue runner, whose presses are its
/// own edges.
pub(crate) fn read_pad(opening_edge: Option<(Button, bool)>) -> Pad {
    let mut input = Input::singleton();
    // Exercise the same Godot action as the original opening driver. The
    // pad below is the only input the harness receives.
    if let Some((button, pressed)) = opening_edge {
        let action = action_for(button);
        if pressed {
            input.action_press(action);
        } else {
            input.action_release(action);
        }
    }
    let mut pad = Pad::NEUTRAL;
    for &(action, button) in ACTIONS {
        if input.is_action_pressed(action) {
            pad = pad.with(button);
        }
    }
    pad
}

/// `PSIV_DEBUG_INPUT=1`: log the resolved field input on every change,
/// splitting keymap faults (nothing arrives) from field-control faults (input
/// arrives, nothing moves). Debug-selector family.
pub(crate) fn debug_trace(resolved: psiv_core::Input) {
    use std::sync::Mutex;
    static LAST: Mutex<Option<psiv_core::Input>> = Mutex::new(None);
    if !debug_config::is_one(DebugVar::Input) {
        return;
    }
    let mut last = LAST.lock().expect("input trace lock");
    if *last != Some(resolved) {
        godot_print!("input: {resolved:?}");
        *last = Some(resolved);
    }
}
