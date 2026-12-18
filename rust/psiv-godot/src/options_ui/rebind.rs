//! Godot key/joypad classification bridged onto shared
//! `psiv_shell::options_rebind` smart conflict-swapping rebind helpers.

use godot::global::{JoyButton, Key};
use godot::obj::EngineEnum;

use crate::input_remap::key_to_name;
#[cfg(test)]
pub(crate) use psiv_shell::options_rebind::REBIND_TIMEOUT_S;
pub(crate) use psiv_shell::options_rebind::{
    CapturedInput, RebindCaptureDecision, RebindListenState, apply_rebind_with_swap,
    clear_secondary_slot, deadzone_threshold, stick_exceeds_deadzone, stick_magnitude,
};

/// Classifies a pressed key during rebind listening (`Escape` always cancels).
pub(crate) fn classify_rebind_key(code: Key) -> RebindCaptureDecision {
    if code == Key::ESCAPE {
        return RebindCaptureDecision::Cancel;
    }
    key_to_name(code).map_or(RebindCaptureDecision::Ignore, |name| {
        RebindCaptureDecision::Bind(CapturedInput::Key(name))
    })
}

/// Classifies a pressed joypad button during rebind listening (`Guide` always
/// cancels and is never bound to a game action).
pub(crate) fn classify_rebind_joy_button(button: JoyButton) -> RebindCaptureDecision {
    if button == JoyButton::GUIDE {
        return RebindCaptureDecision::Cancel;
    }
    u8::try_from(button.ord())
        .ok()
        .map_or(RebindCaptureDecision::Ignore, |idx| {
            RebindCaptureDecision::Bind(CapturedInput::JoyButton(idx))
        })
}
