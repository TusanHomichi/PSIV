//! Engine-free non-blocking notification toast queue and timing model.

pub const MAX_STACKED_TOASTS: usize = 3;
pub const TOAST_HOLD_SECS: f32 = 2.6;
pub const TOAST_FADE_SECS: f32 = 0.25;

/// Visual accent severity for a shell toast notification.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToastTone {
    Info,
    Success,
    Warning,
}

/// Pure notification model entry rendered by host toast layers.
#[derive(Clone, Debug, PartialEq)]
pub struct ToastEntry {
    pub tone: ToastTone,
    pub title: String,
    pub detail: String,
    pub remaining_secs: f32,
}

impl ToastEntry {
    /// Returns opacity in `0.0..=1.0`, fading cleanly during the final `TOAST_FADE_SECS`.
    #[must_use]
    pub fn alpha(&self) -> f32 {
        (self.remaining_secs / TOAST_FADE_SECS).clamp(0.0, 1.0)
    }
}

/// Outcome of advancing [`ToastQueue`] by one frame, distinguishing in-place
/// fade-out updates from structural membership changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToastTick {
    Idle,
    FadeOnly,
    MembershipChanged,
}

/// Pure timed FIFO notification stack bounded to [`MAX_STACKED_TOASTS`].
#[derive(Clone, Debug, Default)]
pub struct ToastQueue {
    entries: Vec<ToastEntry>,
}

impl ToastQueue {
    /// Appends a notification, evicting the oldest entry if the stack exceeds 3 items.
    pub fn push(&mut self, tone: ToastTone, title: &str, detail: &str) {
        if self.entries.len() >= MAX_STACKED_TOASTS {
            self.entries.remove(0);
        }
        self.entries.push(ToastEntry {
            tone,
            title: title.to_owned(),
            detail: detail.to_owned(),
            remaining_secs: TOAST_HOLD_SECS + TOAST_FADE_SECS,
        });
    }

    /// Advances active toast timers by `delta_secs` and classifies whether
    /// membership changed (requiring UI rebuild) or only fade alpha changed.
    pub fn tick_detailed(&mut self, delta_secs: f32) -> ToastTick {
        if self.entries.is_empty() {
            return ToastTick::Idle;
        }
        let dt = delta_secs.max(0.0);
        let mut fading = false;
        for entry in &mut self.entries {
            entry.remaining_secs -= dt;
            if entry.remaining_secs <= TOAST_FADE_SECS {
                fading = true;
            }
        }
        let before = self.entries.len();
        self.entries.retain(|entry| entry.remaining_secs > 0.0);
        if self.entries.len() != before {
            ToastTick::MembershipChanged
        } else if fading {
            ToastTick::FadeOnly
        } else {
            ToastTick::Idle
        }
    }

    /// Advances active toast timers by `delta_secs` and returns true when redraw is needed.
    pub fn tick(&mut self, delta_secs: f32) -> bool {
        self.tick_detailed(delta_secs) != ToastTick::Idle
    }

    /// Clears all queued toasts (used when verification neutrality is enabled).
    pub fn clear(&mut self) {
        self.entries.clear();
    }

    /// Read-only view of currently active toasts (oldest first).
    #[must_use]
    pub fn entries(&self) -> &[ToastEntry] {
        &self.entries
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toast_tick_separates_hold_fade_in_place_and_expiry_membership_changes() {
        let mut q = ToastQueue::default();
        assert_eq!(q.tick_detailed(0.1), ToastTick::Idle);

        q.push(ToastTone::Success, "Saved", "Slot 1");
        // Still well inside the hold window: no visual change.
        assert_eq!(q.tick_detailed(2.0), ToastTick::Idle);
        assert_eq!(q.entries()[0].alpha(), 1.0);

        // Enter fade window without expiring: in-place modulate update only.
        assert_eq!(q.tick_detailed(0.65), ToastTick::FadeOnly);
        assert_eq!(q.entries().len(), 1);
        assert!(q.entries()[0].alpha() > 0.0 && q.entries()[0].alpha() < 1.0);

        // Subsequent fade frames keep returning FadeOnly (never rebuilding nodes).
        let prev_alpha = q.entries()[0].alpha();
        assert_eq!(q.tick_detailed(0.05), ToastTick::FadeOnly);
        assert!(q.entries()[0].alpha() < prev_alpha);

        // Final step expires the toast -> membership change triggers rebuild.
        assert_eq!(q.tick_detailed(0.3), ToastTick::MembershipChanged);
        assert!(q.entries().is_empty());
        assert_eq!(q.tick_detailed(0.1), ToastTick::Idle);
    }

    #[test]
    fn toast_queue_respects_fifo_max_stack_of_three() {
        let mut q = ToastQueue::default();
        q.push(ToastTone::Info, "1", "");
        q.push(ToastTone::Success, "2", "");
        q.push(ToastTone::Warning, "3", "");
        q.push(ToastTone::Info, "4", "");
        assert_eq!(q.entries().len(), 3);
        assert_eq!(q.entries()[0].title, "2");
        assert_eq!(q.entries()[2].title, "4");

        assert!(!q.tick(1.0));
        assert!(q.tick(1.7)); // enters fade window
        assert!(q.entries()[0].alpha() < 1.0);
        assert!(q.tick(0.3));
        assert!(q.entries().is_empty());
    }
}
