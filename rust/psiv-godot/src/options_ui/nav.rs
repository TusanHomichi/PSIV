//! Pure controller-first navigation state, accelerated hold-repeat timers,
//! analog stick Schmitt trigger, and cubic rect morphing for `OptionsOverlay`.

use godot::prelude::{Rect2, Vector2};
use psiv_data::settings::BindingSlot;

use psiv_shell::options_model::OptionsTab;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct OptionsNavState {
    tab: OptionsTab,
    row_by_tab: [usize; 4],
    binding_slot: BindingSlot,
}

impl OptionsNavState {
    pub(crate) const fn new() -> Self {
        Self {
            tab: OptionsTab::Graphics,
            row_by_tab: [0; 4],
            binding_slot: BindingSlot::Primary,
        }
    }

    const fn tab_index(tab: OptionsTab) -> usize {
        match tab {
            OptionsTab::Graphics => 0,
            OptionsTab::Audio => 1,
            OptionsTab::Gameplay => 2,
            OptionsTab::Controls => 3,
        }
    }

    pub(crate) const fn tab(&self) -> OptionsTab {
        self.tab
    }

    pub(crate) const fn focused_row(&self) -> usize {
        self.row_by_tab[Self::tab_index(self.tab)]
    }

    pub(crate) const fn binding_slot(&self) -> BindingSlot {
        self.binding_slot
    }

    pub(crate) fn select_tab(&mut self, tab: OptionsTab, row_count: usize) {
        self.tab = tab;
        self.clamp_row(row_count);
    }

    pub(crate) fn set_focused_row(&mut self, row: usize, row_count: usize) {
        let idx = Self::tab_index(self.tab);
        self.row_by_tab[idx] = if row_count == 0 {
            0
        } else {
            row.min(row_count - 1)
        };
    }

    pub(crate) fn clamp_row(&mut self, row_count: usize) {
        let cur = self.focused_row();
        self.set_focused_row(cur, row_count);
    }

    pub(crate) fn move_vertical(&mut self, delta: i32, row_count: usize, wrap: bool) -> bool {
        if row_count == 0 || delta == 0 {
            return false;
        }
        let cur = self.focused_row().min(row_count - 1);
        let len = row_count as isize;
        let step = delta.signum() as isize;
        let next = if wrap {
            (cur as isize + step).rem_euclid(len) as usize
        } else {
            (cur as isize + step).clamp(0, len - 1) as usize
        };
        if next != cur {
            self.set_focused_row(next, row_count);
            true
        } else {
            false
        }
    }

    pub(crate) fn set_binding_slot(&mut self, slot: BindingSlot) {
        self.binding_slot = slot;
    }

    pub(crate) fn step_binding_slot(&mut self, delta: i32) -> bool {
        let target = if delta < 0 {
            BindingSlot::Primary
        } else if delta > 0 {
            BindingSlot::Secondary
        } else {
            return false;
        };
        if self.binding_slot != target {
            self.binding_slot = target;
            true
        } else {
            false
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
struct AxisHold {
    dir: i8,
    held_s: f32,
    next_fire_s: f32,
}

impl AxisHold {
    fn set_dir(&mut self, dir: i8) {
        let norm = dir.signum();
        if norm == self.dir {
            return;
        }
        self.dir = norm;
        self.held_s = 0.0;
        self.next_fire_s = if norm == 0 {
            0.0
        } else {
            HoldRepeater::INITIAL_DELAY_S
        };
    }

    fn tick(&mut self, dt: f32, accelerate: bool) -> i32 {
        if self.dir == 0 || dt <= 0.0 {
            return 0;
        }
        self.held_s += dt;
        let mut steps = 0_i32;
        while self.held_s >= self.next_fire_s && steps < 2 {
            steps += 1;
            let interval = if accelerate && self.held_s >= HoldRepeater::FAST_THRESHOLD_S {
                HoldRepeater::FAST_REPEAT_S
            } else {
                HoldRepeater::NORMAL_REPEAT_S
            };
            self.next_fire_s += interval;
        }
        if self.held_s >= self.next_fire_s {
            let interval = if accelerate && self.held_s >= HoldRepeater::FAST_THRESHOLD_S {
                HoldRepeater::FAST_REPEAT_S
            } else {
                HoldRepeater::NORMAL_REPEAT_S
            };
            self.next_fire_s = self.held_s + interval;
        }
        steps * i32::from(self.dir)
    }
}

/// D-pad / stick / keyboard repeat scheduler with slider scrubbing acceleration.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct HoldRepeater {
    vertical: AxisHold,
    horizontal: AxisHold,
}

impl HoldRepeater {
    pub(crate) const INITIAL_DELAY_S: f32 = 0.34;
    pub(crate) const NORMAL_REPEAT_S: f32 = 0.11;
    pub(crate) const FAST_THRESHOLD_S: f32 = 1.15;
    pub(crate) const FAST_REPEAT_S: f32 = 0.045;

    pub(crate) const fn new() -> Self {
        Self {
            vertical: AxisHold {
                dir: 0,
                held_s: 0.0,
                next_fire_s: 0.0,
            },
            horizontal: AxisHold {
                dir: 0,
                held_s: 0.0,
                next_fire_s: 0.0,
            },
        }
    }

    pub(crate) fn set_vertical(&mut self, dir: i8) {
        self.vertical.set_dir(dir);
    }

    pub(crate) fn set_horizontal(&mut self, dir: i8) {
        self.horizontal.set_dir(dir);
    }

    pub(crate) fn clear(&mut self) {
        self.vertical = AxisHold::default();
        self.horizontal = AxisHold::default();
    }

    pub(crate) fn tick(&mut self, dt: f32, accelerate_horizontal: bool) -> (i32, i32) {
        let dy = self.vertical.tick(dt, false);
        let dx = self.horizontal.tick(dt, accelerate_horizontal);
        (dy, dx)
    }
}

/// Hysteresis filter turning analog left-stick deflection into crisp cardinal menu steps.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct StickAxisState {
    x_dir: i8,
    y_dir: i8,
}

impl StickAxisState {
    pub(crate) const ENGAGE: f32 = 0.55;
    pub(crate) const RELEASE: f32 = 0.35;

    pub(crate) const fn new() -> Self {
        Self { x_dir: 0, y_dir: 0 }
    }

    pub(crate) fn clear(&mut self) {
        self.x_dir = 0;
        self.y_dir = 0;
    }

    fn step_axis(prev: &mut i8, val: f32) -> Option<i8> {
        let next = match *prev {
            d if d < 0 => {
                if val > -Self::RELEASE {
                    if val >= Self::ENGAGE { 1 } else { 0 }
                } else {
                    -1
                }
            }
            d if d > 0 => {
                if val < Self::RELEASE {
                    if val <= -Self::ENGAGE { -1 } else { 0 }
                } else {
                    1
                }
            }
            _ => {
                if val >= Self::ENGAGE {
                    1
                } else if val <= -Self::ENGAGE {
                    -1
                } else {
                    0
                }
            }
        };
        if next != *prev {
            *prev = next;
            Some(next)
        } else {
            None
        }
    }

    pub(crate) fn update(&mut self, x: f32, y: f32) -> (Option<i8>, Option<i8>) {
        (
            Self::step_axis(&mut self.x_dir, x),
            Self::step_axis(&mut self.y_dir, y),
        )
    }
}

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
