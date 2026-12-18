//! Engine-free controller-first navigation state, accelerated hold-repeat
//! scheduler, analog stick hysteresis filter, and glyph close labels shared
//! between `psiv-godot` and the Bevy desktop Options overlay.

use psiv_data::settings::{BindingSlot, ControllerGlyphs};

use crate::options_model::OptionsTab;

/// Returns the device-aware Close button label for the active glyph family.
#[must_use]
pub const fn close_button_label(glyphs: ControllerGlyphs) -> &'static str {
    match glyphs {
        ControllerGlyphs::Xbox => "Close [B / Start]",
        ControllerGlyphs::PlayStation => "Close [Circle]",
        ControllerGlyphs::Nintendo => "Close [B / +]",
        ControllerGlyphs::Auto | ControllerGlyphs::Keyboard => "Close [Esc / F1]",
    }
}

/// Active tab, remembered per-tab row focus, and Controls binding slot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OptionsNavState {
    tab: OptionsTab,
    row_by_tab: [usize; 4],
    binding_slot: BindingSlot,
}

impl Default for OptionsNavState {
    fn default() -> Self {
        Self::new()
    }
}

impl OptionsNavState {
    /// Creates navigation state focused on the opening `Graphics` tab, row `0`.
    #[must_use]
    pub const fn new() -> Self {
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

    /// Currently active Options tab.
    #[must_use]
    pub const fn tab(&self) -> OptionsTab {
        self.tab
    }

    /// Focused row index remembered for the active tab.
    #[must_use]
    pub const fn focused_row(&self) -> usize {
        self.row_by_tab[Self::tab_index(self.tab)]
    }

    /// Selected binding slot (`Primary` or `Secondary`) on `Controls`.
    #[must_use]
    pub const fn binding_slot(&self) -> BindingSlot {
        self.binding_slot
    }

    /// Switches to `tab` and clamps the remembered row to `row_count`.
    pub fn select_tab(&mut self, tab: OptionsTab, row_count: usize) {
        self.tab = tab;
        self.clamp_row(row_count);
    }

    /// Moves focus on the active tab to `row` clamped within `row_count`.
    pub fn set_focused_row(&mut self, row: usize, row_count: usize) {
        let idx = Self::tab_index(self.tab);
        self.row_by_tab[idx] = if row_count == 0 {
            0
        } else {
            row.min(row_count - 1)
        };
    }

    /// Clamps the active tab's focused row after row counts change.
    pub fn clamp_row(&mut self, row_count: usize) {
        let cur = self.focused_row();
        self.set_focused_row(cur, row_count);
    }

    /// Steps vertical row focus by `delta.signum()`, wrapping on discrete
    /// presses (`wrap == true`) and clamping cleanly on held repeats.
    pub fn move_vertical(&mut self, delta: i32, row_count: usize, wrap: bool) -> bool {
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

    /// Selects an explicit Controls binding slot (`Primary` or `Secondary`).
    pub fn set_binding_slot(&mut self, slot: BindingSlot) {
        self.binding_slot = slot;
    }

    /// Moves Controls binding slot focus left (`Primary`) or right (`Secondary`).
    pub fn step_binding_slot(&mut self, delta: i32) -> bool {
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
pub struct HoldRepeater {
    vertical: AxisHold,
    horizontal: AxisHold,
}

impl HoldRepeater {
    /// Initial hold delay (seconds) before auto-repeat begins.
    pub const INITIAL_DELAY_S: f32 = 0.34;
    /// Standard repeat interval (seconds) after initial delay.
    pub const NORMAL_REPEAT_S: f32 = 0.11;
    /// Hold duration (seconds) after which horizontal slider scrubbing accelerates.
    pub const FAST_THRESHOLD_S: f32 = 1.15;
    /// Accelerated horizontal slider repeat interval (seconds).
    pub const FAST_REPEAT_S: f32 = 0.045;

    /// Creates an idle repeater with zero active axes.
    #[must_use]
    pub const fn new() -> Self {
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

    /// Sets vertical held direction (`-1`, `0`, or `+1`).
    pub fn set_vertical(&mut self, dir: i8) {
        self.vertical.set_dir(dir);
    }

    /// Sets horizontal held direction (`-1`, `0`, or `+1`).
    pub fn set_horizontal(&mut self, dir: i8) {
        self.horizontal.set_dir(dir);
    }

    /// Clears both held axes.
    pub fn clear(&mut self) {
        self.vertical = AxisHold::default();
        self.horizontal = AxisHold::default();
    }

    /// Advances both axes by `dt` seconds and returns `(dy, dx)` repeat counts.
    pub fn tick(&mut self, dt: f32, accelerate_horizontal: bool) -> (i32, i32) {
        let dy = self.vertical.tick(dt, false);
        let dx = self.horizontal.tick(dt, accelerate_horizontal);
        (dy, dx)
    }
}

/// Hysteresis filter turning analog left-stick deflection into crisp cardinal menu steps.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StickAxisState {
    x_dir: i8,
    y_dir: i8,
}

impl StickAxisState {
    /// Deflection magnitude threshold at which a neutral axis engages.
    pub const ENGAGE: f32 = 0.55;
    /// Deflection magnitude below which an active axis releases back to neutral.
    pub const RELEASE: f32 = 0.35;

    /// Creates a neutral stick filter.
    #[must_use]
    pub const fn new() -> Self {
        Self { x_dir: 0, y_dir: 0 }
    }

    /// Resets both stick axes to neutral.
    pub fn clear(&mut self) {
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

    /// Updates X and Y stick deflection (`-1.0..=1.0`, Y-down matching Godot
    /// joypad axes) and returns edge transitions `(dx_edge, dy_edge)`.
    pub fn update(&mut self, x: f32, y: f32) -> (Option<i8>, Option<i8>) {
        (
            Self::step_axis(&mut self.x_dir, x),
            Self::step_axis(&mut self.y_dir, y),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nav_state_remembers_per_tab_row_and_steps_binding_slots() {
        let mut nav = OptionsNavState::new();
        assert_eq!(nav.tab(), OptionsTab::Graphics);
        assert_eq!(nav.focused_row(), 0);
        assert!(nav.move_vertical(-1, 16, true));
        assert_eq!(nav.focused_row(), 15);
        nav.select_tab(OptionsTab::Audio, 10);
        assert_eq!(nav.focused_row(), 0);
        nav.select_tab(OptionsTab::Graphics, 16);
        assert_eq!(nav.focused_row(), 15);
        assert!(nav.step_binding_slot(1));
        assert_eq!(nav.binding_slot(), BindingSlot::Secondary);
        assert!(nav.step_binding_slot(-1));
        assert_eq!(nav.binding_slot(), BindingSlot::Primary);
    }

    #[test]
    fn hold_repeater_and_stick_hysteresis_behave_deterministically() {
        let mut rep = HoldRepeater::new();
        rep.set_horizontal(1);
        assert_eq!(rep.tick(0.20, true), (0, 0));
        assert_eq!(rep.tick(0.16, true), (0, 1));

        let mut stick = StickAxisState::new();
        assert_eq!(stick.update(0.20, -0.50), (None, None));
        assert_eq!(stick.update(0.55, -0.56), (Some(1), Some(-1)));
        assert_eq!(stick.update(0.40, -0.40), (None, None));
        assert_eq!(stick.update(0.30, -0.34), (Some(0), Some(0)));
        assert_eq!(
            close_button_label(ControllerGlyphs::Xbox),
            "Close [B / Start]"
        );
    }
}
