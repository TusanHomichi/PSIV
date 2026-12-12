//! The certification harness's retail dialogue pace
//! (`PSIV_DEBUG_AUTOCLOSE_SCENE=1` with `PSIV_DEBUG_RETAIL_PACE=1`).
//!
//! Oracle tapes hold Speak for four frames to dismiss a page. Under the retail
//! pace a completed page is held for those frames and then dismissed with an
//! ordinary Speak press in the pad, so the runtime's own edge and swallow rules
//! decide it, exactly as they decide a player's press. The pace is a harness,
//! not a game rule: nothing on [`Session::frame`]'s product path reads it.
//!
//! The Godot shell and the headless frame checks (`rust/psiv-frame/tests/`)
//! drive the same pace, so a native capture and a software frame at the same
//! tick come from the same session state.

use crate::{Frame, Pad, Routed, Runtime, Session};

/// Frames a completed page is held before the pace dismisses it: the oracle
/// tapes' Speak hold.
pub const RETAIL_DISMISS_HOLD_FRAMES: u16 = 4;

/// The pace's hold on the page on screen.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RetailPace {
    /// Frames the dismissable page has been held.
    wait: u16,
}

impl RetailPace {
    /// Whether this frame's pad carries the pace's Speak, read from `runtime`
    /// before the frame runs. A dismissable page is held for
    /// [`RETAIL_DISMISS_HOLD_FRAMES`] frames, then pressed; a page that is not
    /// dismissable starts the hold over.
    pub fn press(&mut self, runtime: &Runtime) -> bool {
        self.step(runtime.dialogue_view().is_some_and(|view| view.dismissable))
    }

    fn step(&mut self, dismissable: bool) -> bool {
        let speak = dismissable && self.wait >= RETAIL_DISMISS_HOLD_FRAMES;
        self.wait = if dismissable && !speak {
            self.wait.saturating_add(1)
        } else {
            0
        };
        speak
    }

    /// A field frame whose window was not open before it ran holds nothing.
    pub fn window_closed(&mut self) {
        self.wait = 0;
    }

    /// Reads what a frame opened: a scene's dialogue that opened or resumed
    /// starts its hold over.
    pub fn observe(&mut self, routed: &[Routed]) {
        if routed.iter().any(|routed| {
            matches!(
                routed,
                Routed::SceneDialogue { .. } | Routed::SceneDialogueResume { .. }
            )
        }) {
            self.wait = 0;
        }
    }

    /// One field frame under the pace with no other input, in the shell's
    /// order: the window is read, the pad pressed, the frame run and what it
    /// opened observed.
    pub fn field_frame(&mut self, session: &mut Session) -> Frame {
        let window_open = session.runtime().dialogue_open();
        let speak = self.press(session.runtime());
        if !window_open {
            self.window_closed();
        }
        let pad = if speak {
            Pad::NEUTRAL.with(crate::Button::Speak)
        } else {
            Pad::NEUTRAL
        };
        let frame = session.frame(pad);
        self.observe(&frame.routed);
        frame
    }
}

#[cfg(test)]
mod tests {
    use super::{RETAIL_DISMISS_HOLD_FRAMES, RetailPace};

    #[test]
    fn a_dismissable_page_is_held_then_pressed_once() {
        let mut pace = RetailPace::default();
        let presses: Vec<bool> = (0..12).map(|_| pace.step(true)).collect();
        let hold = usize::from(RETAIL_DISMISS_HOLD_FRAMES);
        let expected: Vec<bool> = (0..12).map(|frame| frame % (hold + 1) == hold).collect();
        assert_eq!(presses, expected);
    }

    #[test]
    fn a_page_that_is_not_dismissable_restarts_the_hold() {
        let mut pace = RetailPace::default();
        for _ in 0..RETAIL_DISMISS_HOLD_FRAMES - 1 {
            assert!(!pace.step(true));
        }
        assert!(!pace.step(false));
        for _ in 0..RETAIL_DISMISS_HOLD_FRAMES {
            assert!(!pace.step(true));
        }
        assert!(pace.step(true));
    }

    #[test]
    fn a_closed_window_restarts_the_hold() {
        let mut pace = RetailPace::default();
        for _ in 0..RETAIL_DISMISS_HOLD_FRAMES {
            assert!(!pace.step(true));
        }
        pace.window_closed();
        assert!(!pace.step(true));
    }
}
