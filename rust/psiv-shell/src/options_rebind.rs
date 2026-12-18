//! Engine-free smart input rebinding, cross-action conflict swap/move, slot
//! clearing, and deadzone geometry helpers shared between desktop hosts.

use std::collections::BTreeMap;

use psiv_data::settings::{
    ActionBinding, BindingSlot, ControllerGlyphs, DEADZONE_PCT_RANGE, JoyAxisBinding,
    KNOWN_INPUT_ACTIONS,
};

use crate::options_model::{action_display_name, format_joy_button_label};

/// Auto-cancel timeout (in seconds) while listening for a rebind input so
/// controller users can never become soft-locked waiting for Esc.
pub const REBIND_TIMEOUT_S: f32 = 5.0;

/// Active rebind listening state with an automatic countdown timeout.
#[derive(Clone, Debug, PartialEq)]
pub struct RebindListenState {
    pub action: String,
    pub slot: BindingSlot,
    pub remaining_s: f32,
}

impl RebindListenState {
    /// Creates a countdown listener starting at [`REBIND_TIMEOUT_S`].
    #[must_use]
    pub fn new(action: String, slot: BindingSlot) -> Self {
        Self {
            action,
            slot,
            remaining_s: REBIND_TIMEOUT_S,
        }
    }

    /// Advances the countdown by `dt` seconds. Returns `true` when expired.
    pub fn tick(&mut self, dt: f32) -> bool {
        if dt > 0.0 {
            self.remaining_s = (self.remaining_s - dt).max(0.0);
        }
        self.remaining_s <= 0.0
    }

    /// Remaining whole seconds rounded up (`1..=5`, or `0` when expired).
    #[must_use]
    pub fn remaining_secs_ceil(&self) -> u32 {
        self.remaining_s.ceil().max(0.0) as u32
    }

    /// Returns `true` when listening for `(action, slot)`.
    #[must_use]
    pub fn matches(&self, action: &str, slot: BindingSlot) -> bool {
        self.action == action && self.slot == slot
    }

    /// User-facing status prompt showing the cancel button/key and countdown.
    #[must_use]
    pub fn listening_prompt(&self, glyphs: ControllerGlyphs) -> String {
        let name = action_display_name(&self.action);
        let secs = self.remaining_secs_ceil().max(1);
        match glyphs {
            ControllerGlyphs::Xbox | ControllerGlyphs::PlayStation | ControllerGlyphs::Nintendo => {
                format!(
                    "Press a button for {name} ({})... (Guide or {secs}s cancels)",
                    self.slot.label()
                )
            }
            ControllerGlyphs::Auto | ControllerGlyphs::Keyboard => format!(
                "Press a key or button for {name} ({})... (Esc or {secs}s cancels)",
                self.slot.label()
            ),
        }
    }
}

/// Pure decision for a key or joypad button pressed while listening for a rebind.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RebindCaptureDecision {
    Cancel,
    Bind(CapturedInput),
    Ignore,
}

/// Newly captured keyboard or gamepad event destined for an action slot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CapturedInput {
    Key(String),
    JoyButton(u8),
    JoyAxis(JoyAxisBinding),
}

/// Informational toast payload emitted when rebinding resolves a conflict.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RebindToast {
    pub title: String,
    pub detail: String,
}

/// Outcome of assigning a captured input, including any conflict resolution.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RebindOutcome {
    pub status_text: String,
    pub toast: Option<RebindToast>,
    pub swapped_with: Option<String>,
}

/// Formats `input` into a short player-facing token obeying controller glyph family.
#[must_use]
pub fn format_captured_input(input: &CapturedInput, glyphs: ControllerGlyphs) -> String {
    match input {
        CapturedInput::Key(key) => key.clone(),
        CapturedInput::JoyButton(btn) => format!("[{}]", format_joy_button_label(glyphs, *btn)),
        CapturedInput::JoyAxis(axis) => {
            let sign = if axis.positive { "+" } else { "-" };
            format!("[Axis{}{sign}]", axis.axis)
        }
    }
}

fn find_conflict(
    bindings: &BTreeMap<String, ActionBinding>,
    target_action: &str,
    captured: &CapturedInput,
) -> Option<(String, usize)> {
    for &action in KNOWN_INPUT_ACTIONS {
        if action == target_action {
            continue;
        }
        let Some(binding) = bindings.get(action) else {
            continue;
        };
        let pos = match captured {
            CapturedInput::Key(key) => binding
                .keys
                .iter()
                .position(|k| k.eq_ignore_ascii_case(key)),
            CapturedInput::JoyButton(btn) => binding.joy_buttons.iter().position(|b| b == btn),
            CapturedInput::JoyAxis(axis) => binding.joy_axes.iter().position(|a| a == axis),
        };
        if let Some(idx) = pos {
            return Some((action.to_owned(), idx));
        }
    }
    None
}

fn apply_captured_to_target(
    binding: &mut ActionBinding,
    slot: BindingSlot,
    captured: &CapturedInput,
) -> Option<CapturedInput> {
    match captured {
        CapturedInput::Key(key) => {
            let prev = binding
                .key_in_slot(slot)
                .map(|k| CapturedInput::Key(k.to_owned()));
            binding.set_key_in_slot(slot, key.clone());
            prev
        }
        CapturedInput::JoyButton(btn) => {
            let prev = binding
                .joy_button_in_slot(slot)
                .map(CapturedInput::JoyButton);
            binding.set_joy_button_in_slot(slot, *btn);
            prev
        }
        CapturedInput::JoyAxis(axis) => {
            let prev = binding
                .joy_axis_in_slot(slot)
                .cloned()
                .map(CapturedInput::JoyAxis);
            binding.set_joy_axis_in_slot(slot, axis.axis, axis.positive);
            prev
        }
    }
}

fn same_captured(a: &CapturedInput, b: &CapturedInput) -> bool {
    match (a, b) {
        (CapturedInput::Key(x), CapturedInput::Key(y)) => x.eq_ignore_ascii_case(y),
        (CapturedInput::JoyButton(x), CapturedInput::JoyButton(y)) => x == y,
        (CapturedInput::JoyAxis(x), CapturedInput::JoyAxis(y)) => x == y,
        _ => false,
    }
}

fn resolve_other_conflict(
    other_binding: &mut ActionBinding,
    conflict_idx: usize,
    captured: &CapturedInput,
    previous: Option<&CapturedInput>,
) -> bool {
    match (captured, previous) {
        (CapturedInput::Key(_), Some(CapturedInput::Key(prev_key)))
            if !other_binding
                .keys
                .iter()
                .any(|k| k.eq_ignore_ascii_case(prev_key)) =>
        {
            other_binding.keys[conflict_idx] = prev_key.clone();
            true
        }
        (CapturedInput::Key(_), _) => {
            other_binding.keys.remove(conflict_idx);
            false
        }
        (CapturedInput::JoyButton(_), Some(CapturedInput::JoyButton(prev_btn)))
            if !other_binding.joy_buttons.contains(prev_btn) =>
        {
            other_binding.joy_buttons[conflict_idx] = *prev_btn;
            true
        }
        (CapturedInput::JoyButton(_), _) => {
            other_binding.joy_buttons.remove(conflict_idx);
            false
        }
        (CapturedInput::JoyAxis(_), Some(CapturedInput::JoyAxis(prev_axis)))
            if !other_binding.joy_axes.contains(prev_axis) =>
        {
            other_binding.joy_axes[conflict_idx] = prev_axis.clone();
            true
        }
        (CapturedInput::JoyAxis(_), _) => {
            other_binding.joy_axes.remove(conflict_idx);
            false
        }
    }
}

/// Assigns `captured` into `(target_action, slot)` and resolves cross-action
/// duplicates by swapping the previous binding (or moving when vacant).
pub fn apply_rebind_with_swap(
    bindings: &mut BTreeMap<String, ActionBinding>,
    target_action: &str,
    slot: BindingSlot,
    captured: CapturedInput,
    glyphs: ControllerGlyphs,
) -> RebindOutcome {
    let conflict = find_conflict(bindings, target_action, &captured);
    let target_binding = bindings.entry(target_action.to_owned()).or_default();
    let previous = apply_captured_to_target(target_binding, slot, &captured);

    let cap_label = format_captured_input(&captured, glyphs);
    let target_name = action_display_name(target_action);

    let Some((other_action, conflict_idx)) = conflict else {
        return RebindOutcome {
            status_text: format!("Bound {target_name} ({}) to {cap_label}.", slot.label()),
            toast: None,
            swapped_with: None,
        };
    };

    let swap_prev = previous.filter(|prev| !same_captured(prev, &captured));
    let other_name = action_display_name(&other_action);
    let swapped = if let Some(other_binding) = bindings.get_mut(&other_action) {
        resolve_other_conflict(other_binding, conflict_idx, &captured, swap_prev.as_ref())
    } else {
        false
    };

    let (status_text, title, detail) = if swapped {
        let prev_label = swap_prev
            .as_ref()
            .map_or_else(String::new, |p| format_captured_input(p, glyphs));
        (
            format!(
                "Bound {target_name} ({}) to {cap_label}; swapped {prev_label} to {other_name}.",
                slot.label()
            ),
            format!("Swapped {cap_label}"),
            format!("{target_name} ({}) <-> {other_name}", slot.label()),
        )
    } else {
        (
            format!(
                "Bound {target_name} ({}) to {cap_label}; moved from {other_name}.",
                slot.label()
            ),
            format!("Moved {cap_label}"),
            format!(
                "Reassigned from {other_name} to {target_name} ({}).",
                slot.label()
            ),
        )
    };

    RebindOutcome {
        status_text,
        toast: Some(RebindToast { title, detail }),
        swapped_with: Some(other_action),
    }
}

/// Removes all alternate Secondary key/button/axis bindings from `action` while
/// preserving its Primary bindings cleanly.
pub fn clear_secondary_slot(bindings: &mut BTreeMap<String, ActionBinding>, action: &str) -> bool {
    let Some(binding) = bindings.get_mut(action) else {
        return false;
    };
    let before = (
        binding.keys.len(),
        binding.joy_buttons.len(),
        binding.joy_axes.len(),
    );
    binding.keys.truncate(1);
    binding.joy_buttons.truncate(1);
    binding.joy_axes.truncate(1);
    let after = (
        binding.keys.len(),
        binding.joy_buttons.len(),
        binding.joy_axes.len(),
    );
    after != before
}

/// Normalized circular stick magnitude (`0.0..=1.0`) from raw `(x, y)` axes.
#[must_use]
pub fn stick_magnitude(x: f32, y: f32) -> f32 {
    x.hypot(y).clamp(0.0, 1.0)
}

/// Deadzone magnitude threshold (`0.05..=0.60`) corresponding to `deadzone_pct`.
#[must_use]
pub fn deadzone_threshold(deadzone_pct: u8) -> f32 {
    let clamped = deadzone_pct.clamp(*DEADZONE_PCT_RANGE.start(), *DEADZONE_PCT_RANGE.end());
    f32::from(clamped) / 100.0
}

/// Returns true once stick radial magnitude clears the configured deadzone threshold.
#[must_use]
pub fn stick_exceeds_deadzone(x: f32, y: f32, deadzone_pct: u8) -> bool {
    stick_magnitude(x, y) >= deadzone_threshold(deadzone_pct)
}

#[cfg(test)]
mod tests {
    use psiv_data::settings::default_action_bindings;

    use super::*;

    #[test]
    fn swap_move_clear_and_deadzone_work_across_slots() {
        let mut bindings = default_action_bindings();
        let clean = apply_rebind_with_swap(
            &mut bindings,
            "ui_accept",
            BindingSlot::Secondary,
            CapturedInput::Key("K".to_owned()),
            ControllerGlyphs::Xbox,
        );
        assert_eq!(clean.swapped_with, None);
        assert_eq!(clean.toast, None);

        let swapped = apply_rebind_with_swap(
            &mut bindings,
            "ui_accept",
            BindingSlot::Primary,
            CapturedInput::Key("escape".to_owned()),
            ControllerGlyphs::Xbox,
        );
        assert_eq!(swapped.swapped_with.as_deref(), Some("ui_cancel"));
        assert!(swapped.toast.is_some());
        assert_eq!(
            bindings["ui_cancel"].key_in_slot(BindingSlot::Primary),
            Some("Enter")
        );

        assert!(clear_secondary_slot(&mut bindings, "ui_accept"));
        assert_eq!(
            bindings["ui_accept"].key_in_slot(BindingSlot::Secondary),
            None
        );
        assert!(!stick_exceeds_deadzone(0.10, 0.10, 20));
        assert!(stick_exceeds_deadzone(0.20, 0.20, 25));
    }
}
