//! Pure open/close cubic-eased transition state for shell UI overlays and drawers.

/// Duration of overlay open fade/slide transition in seconds.
pub(crate) const OPEN_DURATION_SECS: f32 = 0.16;
/// Duration of overlay close fade/slide transition in seconds.
pub(crate) const CLOSE_DURATION_SECS: f32 = 0.12;
/// Subtle vertical/horizontal slide travel distance in pixels during transition.
pub(crate) const SLIDE_OFFSET_PX: f32 = 10.0;

fn ease_out_cubic(t: f32) -> f32 {
    let clamped = t.clamp(0.0, 1.0);
    let inv = 1.0 - clamped;
    1.0 - inv * inv * inv
}

/// Time-stepped `0.0..=1.0` transition state for smoothly fading/sliding shell panels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct PanelTransition {
    open: bool,
    progress: f32,
}

impl PanelTransition {
    /// Creates a transition starting completely closed (`progress = 0.0`).
    pub(crate) const fn new_closed() -> Self {
        Self {
            open: false,
            progress: 0.0,
        }
    }

    /// Sets the target open/closed state, snapping immediately when `instant` is true.
    pub(crate) fn set_open(&mut self, open: bool, instant: bool) {
        self.open = open;
        if instant {
            self.progress = if open { 1.0 } else { 0.0 };
        }
    }

    /// Advances the transition by `delta_secs` and returns true while visibility/opacity changes.
    pub(crate) fn tick(&mut self, delta_secs: f32) -> bool {
        let target = if self.open { 1.0 } else { 0.0 };
        if (self.progress - target).abs() <= f32::EPSILON {
            return false;
        }
        let duration = if self.open {
            OPEN_DURATION_SECS
        } else {
            CLOSE_DURATION_SECS
        };
        let step = delta_secs.max(0.0) / duration.max(0.001);
        if self.open {
            self.progress = (self.progress + step).min(1.0);
        } else {
            self.progress = (self.progress - step).max(0.0);
        }
        true
    }

    /// Returns whether the overlay logically considers itself open.
    pub(crate) const fn is_open(self) -> bool {
        self.open
    }

    /// Returns whether the overlay remains visually active on screen (open or fading out).
    pub(crate) fn is_visible(self) -> bool {
        self.open || self.progress > 0.0
    }

    /// Cubic-eased `0.0..=1.0` opacity multiplier.
    pub(crate) fn eased_alpha(self) -> f32 {
        ease_out_cubic(self.progress)
    }

    /// Remaining slide travel in pixels (`SLIDE_OFFSET_PX` -> `0.0` as transition opens).
    pub(crate) fn slide_offset_px(self) -> f32 {
        (1.0 - self.eased_alpha()) * SLIDE_OFFSET_PX
    }
}
