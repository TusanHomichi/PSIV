//! Godot cubic rect morphing alongside shared `psiv_shell::options_nav`
//! navigation state, hold-repeat scheduler, and analog stick hysteresis.

use godot::prelude::{Rect2, Vector2};

pub(crate) use psiv_shell::options_nav::{HoldRepeater, OptionsNavState, StickAxisState};

/// Smooth cubic-eased rectangle morpher between Graphics drawer and centered modal.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct RectLerp {
    from: Rect2,
    current: Rect2,
    target: Rect2,
    elapsed_s: f32,
}

impl RectLerp {
    pub(crate) const DURATION_S: f32 = 0.14;

    pub(crate) fn new(rect: Rect2) -> Self {
        Self {
            from: rect,
            current: rect,
            target: rect,
            elapsed_s: Self::DURATION_S,
        }
    }

    pub(crate) fn snap(&mut self, rect: Rect2) {
        self.from = rect;
        self.current = rect;
        self.target = rect;
        self.elapsed_s = Self::DURATION_S;
    }

    pub(crate) fn set_target(&mut self, target: Rect2, instant: bool) {
        if instant {
            self.snap(target);
            return;
        }
        if self.target != target {
            self.from = self.current;
            self.target = target;
            self.elapsed_s = 0.0;
        }
    }

    pub(crate) fn tick(&mut self, dt: f32) -> bool {
        if self.elapsed_s >= Self::DURATION_S {
            if self.current != self.target {
                self.current = self.target;
                return true;
            }
            return false;
        }
        self.elapsed_s = (self.elapsed_s + dt.max(0.0)).min(Self::DURATION_S);
        let t = (self.elapsed_s / Self::DURATION_S).clamp(0.0, 1.0);
        let inv = 1.0 - t;
        let ease = 1.0 - inv * inv * inv;
        let lerp_v = |a: Vector2, b: Vector2| {
            Vector2::new(a.x + (b.x - a.x) * ease, a.y + (b.y - a.y) * ease)
        };
        self.current = if t >= 1.0 {
            self.target
        } else {
            Rect2::new(
                lerp_v(self.from.position, self.target.position),
                lerp_v(self.from.size, self.target.size),
            )
        };
        true
    }

    pub(crate) fn current(&self) -> Rect2 {
        self.current
    }
}
