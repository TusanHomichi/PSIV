//! Overlay focus/navigation stack, gamepad/keycap prompt mapping, and
//! session pause-gating helpers.

use bevy::prelude::GamepadButton;
use psiv_data::settings::ControllerGlyphs;
use psiv_runtime::Activity;
use psiv_shell::pause_model::can_escape_open_pause;

use crate::session_host::PsivSessionResource;

/// Logical desktop shell overlays that can stack above gameplay.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ShellOverlay {
    Pause,
    Options,
    Mods,
    Setup,
}

/// Ordered modal/drawer navigation stack governing shell input focus and
/// gameplay pause state.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ShellNavStack {
    stack: Vec<ShellOverlay>,
}

impl ShellNavStack {
    /// Creates an empty navigation stack.
    #[must_use]
    pub const fn new() -> Self {
        Self { stack: Vec::new() }
    }

    /// Pushes `overlay` onto the top of the stack, promoting it if already open.
    pub fn push(&mut self, overlay: ShellOverlay) {
        self.stack.retain(|&existing| existing != overlay);
        self.stack.push(overlay);
    }

    /// Pops and returns the topmost overlay, if any.
    pub fn pop(&mut self) -> Option<ShellOverlay> {
        self.stack.pop()
    }

    /// Removes `overlay` anywhere from the stack and returns whether it was present.
    pub fn close(&mut self, overlay: ShellOverlay) -> bool {
        let before = self.stack.len();
        self.stack.retain(|&existing| existing != overlay);
        self.stack.len() != before
    }

    /// Closes every active overlay.
    pub fn clear(&mut self) {
        self.stack.clear();
    }

    /// Returns the topmost active overlay.
    #[must_use]
    pub fn top(&self) -> Option<ShellOverlay> {
        self.stack.last().copied()
    }

    /// Returns whether `overlay` is anywhere in the navigation stack.
    #[must_use]
    pub fn is_open(&self, overlay: ShellOverlay) -> bool {
        self.stack.contains(&overlay)
    }

    /// Returns whether at least one shell overlay is currently open.
    #[must_use]
    pub fn any_open(&self) -> bool {
        !self.stack.is_empty()
    }

    /// Returns the number of active stacked overlays.
    #[must_use]
    pub fn len(&self) -> usize {
        self.stack.len()
    }

    /// Returns `true` when no shell overlays are active.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.stack.is_empty()
    }

    /// Returns `true` while any shell overlay owns focus and pauses simulation ticks.
    #[must_use]
    pub fn blocks_gameplay(&self) -> bool {
        !self.stack.is_empty()
    }
}

/// Semantic UI prompt actions displayed in bottom controller/keyboard footers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PromptAction {
    Confirm,
    Cancel,
    Reset,
    Clear,
    PrevNextTab,
    Adjust,
    Navigate,
    Mods,
    Options,
}

/// Maps a positional Bevy [`GamepadButton`] to a semantic [`PromptAction`]
/// under `glyphs`, honoring Nintendo east/south confirm-cancel placement.
#[must_use]
pub const fn gamepad_button_prompt_action(
    glyphs: ControllerGlyphs,
    button: GamepadButton,
) -> Option<PromptAction> {
    match (glyphs, button) {
        (ControllerGlyphs::Nintendo, GamepadButton::East) => Some(PromptAction::Confirm),
        (ControllerGlyphs::Nintendo, GamepadButton::South) => Some(PromptAction::Cancel),
        (_, GamepadButton::South) => Some(PromptAction::Confirm),
        (_, GamepadButton::East) => Some(PromptAction::Cancel),
        (_, GamepadButton::North) => Some(PromptAction::Reset),
        (_, GamepadButton::West) => Some(PromptAction::Clear),
        _ => None,
    }
}

/// Returns the device-appropriate keycap/button glyph label for `action`.
#[must_use]
pub const fn prompt_keycap(glyphs: ControllerGlyphs, action: PromptAction) -> &'static str {
    match (glyphs, action) {
        (ControllerGlyphs::PlayStation, PromptAction::Confirm) => "Cross",
        (ControllerGlyphs::PlayStation, PromptAction::Cancel) => "Circle",
        (ControllerGlyphs::PlayStation, PromptAction::Reset) => "Triangle",
        (ControllerGlyphs::PlayStation, PromptAction::Clear) => "Square",
        (ControllerGlyphs::PlayStation, PromptAction::PrevNextTab) => "L1/R1",
        (ControllerGlyphs::PlayStation, PromptAction::Options) => "Create",
        (ControllerGlyphs::Nintendo, PromptAction::Confirm) => "A",
        (ControllerGlyphs::Nintendo, PromptAction::Cancel) => "B",
        (ControllerGlyphs::Nintendo, PromptAction::Reset) => "X",
        (ControllerGlyphs::Nintendo, PromptAction::Clear) => "Y",
        (ControllerGlyphs::Nintendo, PromptAction::PrevNextTab) => "L/R",
        (ControllerGlyphs::Nintendo, PromptAction::Options) => "Minus",
        (ControllerGlyphs::Xbox, PromptAction::Confirm) => "A",
        (ControllerGlyphs::Xbox, PromptAction::Cancel) => "B",
        (ControllerGlyphs::Xbox, PromptAction::Reset) => "Y",
        (ControllerGlyphs::Xbox, PromptAction::Clear) => "X",
        (ControllerGlyphs::Xbox, PromptAction::PrevNextTab) => "LB/RB",
        (ControllerGlyphs::Xbox, PromptAction::Options) => "View",
        (ControllerGlyphs::Auto | ControllerGlyphs::Keyboard, PromptAction::Confirm) => "Enter/Z",
        (ControllerGlyphs::Auto | ControllerGlyphs::Keyboard, PromptAction::Cancel) => "Esc/X",
        (ControllerGlyphs::Auto | ControllerGlyphs::Keyboard, PromptAction::Reset) => "R",
        (ControllerGlyphs::Auto | ControllerGlyphs::Keyboard, PromptAction::Clear) => "Del",
        (ControllerGlyphs::Auto | ControllerGlyphs::Keyboard, PromptAction::PrevNextTab) => "Tab",
        (ControllerGlyphs::Auto | ControllerGlyphs::Keyboard, PromptAction::Options) => "F1",
        (_, PromptAction::Adjust) => "Left/Right",
        (_, PromptAction::Navigate) => "D-Pad",
        (_, PromptAction::Mods) => "M",
    }
}

/// Returns whether bare `Escape` may open the Pause drawer without stealing
/// retail cancel input on title submenus, battles, or active windows/job boards.
#[must_use]
pub fn can_open_pause_from_session(state: &PsivSessionResource) -> bool {
    let session = state.session();
    let title = session.title();
    let on_title = title.is_some();
    let title_phase = title.map(|t| t.phase);
    let free_field = session.activity() == Activity::Field
        && !state.presenter().battle_active()
        && !psiv_frame::camp::job_board_visible(session.job_board_view());
    can_escape_open_pause(on_title, title_phase, free_field)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nav_stack_promotes_dedups_and_closes_cleanly() {
        let mut stack = ShellNavStack::new();
        assert!(stack.is_empty());
        assert!(!stack.blocks_gameplay());

        stack.push(ShellOverlay::Pause);
        stack.push(ShellOverlay::Options);
        assert_eq!(stack.len(), 2);
        assert_eq!(stack.top(), Some(ShellOverlay::Options));
        assert!(stack.blocks_gameplay());

        // Pushing an already-open overlay promotes it instead of duplicating.
        stack.push(ShellOverlay::Pause);
        assert_eq!(stack.len(), 2);
        assert_eq!(stack.top(), Some(ShellOverlay::Pause));

        assert!(stack.close(ShellOverlay::Options));
        assert!(!stack.close(ShellOverlay::Mods));
        assert_eq!(stack.pop(), Some(ShellOverlay::Pause));
        assert!(stack.is_empty());
        assert!(!stack.blocks_gameplay());
    }

    #[test]
    fn prompt_keycaps_and_nintendo_swap_match_shell_contract() {
        assert_eq!(
            gamepad_button_prompt_action(ControllerGlyphs::Xbox, GamepadButton::South),
            Some(PromptAction::Confirm)
        );
        assert_eq!(
            gamepad_button_prompt_action(ControllerGlyphs::Xbox, GamepadButton::East),
            Some(PromptAction::Cancel)
        );
        assert_eq!(
            gamepad_button_prompt_action(ControllerGlyphs::Nintendo, GamepadButton::East),
            Some(PromptAction::Confirm)
        );
        assert_eq!(
            gamepad_button_prompt_action(ControllerGlyphs::Nintendo, GamepadButton::South),
            Some(PromptAction::Cancel)
        );
        assert_eq!(
            gamepad_button_prompt_action(ControllerGlyphs::PlayStation, GamepadButton::North),
            Some(PromptAction::Reset)
        );
        assert_eq!(
            gamepad_button_prompt_action(ControllerGlyphs::PlayStation, GamepadButton::West),
            Some(PromptAction::Clear)
        );

        assert_eq!(
            prompt_keycap(ControllerGlyphs::PlayStation, PromptAction::Confirm),
            "Cross"
        );
        assert_eq!(
            prompt_keycap(ControllerGlyphs::Nintendo, PromptAction::Cancel),
            "B"
        );
        assert_eq!(
            prompt_keycap(ControllerGlyphs::Xbox, PromptAction::PrevNextTab),
            "LB/RB"
        );
        assert_eq!(
            prompt_keycap(ControllerGlyphs::Keyboard, PromptAction::Confirm),
            "Enter/Z"
        );
    }
}
