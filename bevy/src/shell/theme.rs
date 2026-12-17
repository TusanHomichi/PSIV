//! Sleek Slate-Indigo Glass theme palette, responsive scaling geometry, and
//! open/close panel transitions matching `rust/psiv-godot/src/shell_ui/`.

use bevy::prelude::{Color, Vec2};

pub const GLASS_PANEL_BG: Color = Color::srgba(0.055, 0.085, 0.165, 0.86);
pub const GLASS_DRAWER_BG: Color = Color::srgba(0.055, 0.085, 0.165, 0.72);
pub const GLASS_SURFACE: Color = Color::srgba(0.085, 0.13, 0.23, 0.78);
pub const GLASS_SURFACE_FOCUS: Color = Color::srgba(0.125, 0.20, 0.35, 0.94);
pub const GLASS_SURFACE_DEEP: Color = Color::srgba(0.04, 0.065, 0.135, 0.90);
pub const GLASS_SURFACE_DISABLED: Color = Color::srgba(0.065, 0.09, 0.16, 0.65);
pub const SCRIM_MODAL: Color = Color::srgba(0.03, 0.05, 0.11, 0.50);
pub const SCRIM_DRAWER: Color = Color::srgba(0.03, 0.06, 0.13, 0.34);

pub const BORDER_GLASS: Color = Color::srgba(0.58, 0.75, 0.96, 0.45);
pub const BORDER_SUBTLE: Color = Color::srgba(0.58, 0.75, 0.96, 0.24);
pub const BORDER_FOCUS: Color = Color::srgba(0.97, 0.79, 0.28, 0.96);
pub const DIVIDER_COLOR: Color = Color::srgba(0.58, 0.75, 0.96, 0.32);

pub const TEXT_GOLD: Color = Color::srgb(0.97, 0.79, 0.28);
pub const TEXT_CYAN: Color = Color::srgb(0.30, 0.92, 0.85);
pub const TEXT_SECTION: Color = Color::srgb(0.55, 0.72, 0.94);
pub const TEXT_WHITE: Color = Color::srgb(0.95, 0.97, 1.0);
pub const TEXT_BODY: Color = Color::srgb(0.86, 0.91, 0.98);
pub const TEXT_MUTED: Color = Color::srgb(0.64, 0.75, 0.90);
pub const TEXT_SHADOW: Color = Color::srgba(0.0, 0.02, 0.08, 0.85);
pub const TEXT_ERROR: Color = Color::srgb(1.0, 0.52, 0.50);
pub const TEXT_GREEN: Color = Color::srgb(0.36, 0.92, 0.64);

pub const TRACK_BG: Color = Color::srgb(0.09, 0.14, 0.24);
pub const PILL_ON_BG: Color = Color::srgb(0.15, 0.66, 0.60);
pub const PILL_OFF_BG: Color = Color::srgb(0.15, 0.19, 0.28);
pub const BADGE_BG: Color = Color::srgba(0.09, 0.13, 0.23, 0.92);

/// Duration of overlay open fade/slide transition in seconds.
pub const OPEN_DURATION_SECS: f32 = 0.16;
/// Duration of overlay close fade/slide transition in seconds.
pub const CLOSE_DURATION_SECS: f32 = 0.12;
/// Subtle vertical/horizontal slide travel distance in pixels during transition.
pub const SLIDE_OFFSET_PX: f32 = 10.0;

/// Responsive scale factor from viewport height (`448` -> `0.85`, `640..=900` -> `1.0`,
/// `1080` -> `1.20`, `2160` -> `2.00`, capped at `2.25` base) multiplied by the user's
/// `ui_scale_pct` preference (`100` / `125` / `150`), clamped cleanly to `0.85..=2.75`.
#[must_use]
pub fn ui_scale_factor(viewport_h: f32, ui_scale_pct: u8) -> f32 {
    let base = if viewport_h < 640.0 {
        (0.85 + ((viewport_h - 448.0).max(0.0) / 192.0) * 0.15).clamp(0.85, 1.0)
    } else if viewport_h <= 900.0 {
        1.0
    } else if viewport_h <= 1080.0 {
        1.0 + ((viewport_h - 900.0) / 180.0) * 0.20
    } else {
        (1.20 + ((viewport_h - 1080.0) / 1080.0) * 0.80).min(2.25)
    };
    let user_mul = f32::from(ui_scale_pct.clamp(100, 150)) / 100.0;
    (base * user_mul).clamp(0.85, 2.75)
}

/// Scales a base pixel font size smoothly with `scale`, keeping at least `10 px`.
#[must_use]
pub fn scaled_font(base_px: i32, scale: f32) -> f32 {
    ((base_px as f32) * scale).round().max(10.0)
}

/// Scales a corner radius smoothly with `scale`.
#[must_use]
pub fn scaled_radius(base_px: f32, scale: f32) -> f32 {
    (base_px * scale).round().clamp(2.0, base_px * 2.5)
}

/// Scales a border thickness smoothly for HiDPI viewports (2x at 4K scale).
#[must_use]
pub fn scaled_border_width(base_px: i32, scale: f32) -> f32 {
    if base_px <= 0 {
        0.0
    } else if scale >= 1.75 {
        base_px.saturating_mul(2) as f32
    } else {
        base_px as f32
    }
}

/// Computes the 38% side drawer width across small windows through 4K
/// (`460..=1520 px`), always preserving at least `160 px` of unblurred playfield.
#[must_use]
pub fn drawer_width_px(viewport_w: f32) -> f32 {
    let target = (viewport_w * 0.38).round().clamp(460.0, 1520.0);
    let max_fit = (viewport_w - 160.0).max(320.0);
    target.min(max_fit)
}

/// Axis-aligned pixel rectangle for overlay scrim and panel layout.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OverlayRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// Resolved scrim region, panel frame bounds, and glass colors for modal vs drawer overlays.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OverlayBounds {
    pub blur_rect: OverlayRect,
    pub panel_rect: OverlayRect,
    pub scrim_tint: Color,
    pub panel_bg: Color,
}

impl OverlayBounds {
    /// Computes responsive modal or 38% left side-drawer geometry for `viewport`.
    #[must_use]
    pub fn for_viewport(viewport: Vec2, is_drawer: bool) -> Self {
        let vw = viewport.x.max(320.0);
        let vh = viewport.y.max(240.0);
        if is_drawer {
            let w = drawer_width_px(vw);
            let rect = OverlayRect {
                x: 0.0,
                y: 0.0,
                width: w,
                height: vh,
            };
            return Self {
                blur_rect: rect,
                panel_rect: rect,
                scrim_tint: SCRIM_DRAWER,
                panel_bg: GLASS_DRAWER_BG,
            };
        }
        let margin = (vw.min(vh) * 0.04).clamp(16.0, 48.0);
        let max_w = (vw - margin * 2.0).max(280.0);
        let max_h = (vh - margin * 2.0).max(220.0);
        let w = (vw * 0.68).round().clamp(640.0, 2200.0).min(max_w);
        let h = (vh * 0.80).round().clamp(500.0, 1680.0).min(max_h);
        Self {
            blur_rect: OverlayRect {
                x: 0.0,
                y: 0.0,
                width: vw,
                height: vh,
            },
            panel_rect: OverlayRect {
                x: (vw - w) * 0.5,
                y: (vh - h) * 0.5,
                width: w,
                height: h,
            },
            scrim_tint: SCRIM_MODAL,
            panel_bg: GLASS_PANEL_BG,
        }
    }
}

/// Computes responsive scale for the Pause drawer so 4K scales cleanly while
/// compact viewports keep comfortable padding inside the 38% drawer width.
#[must_use]
pub fn pause_drawer_scale(viewport: Vec2, ui_scale_pct: u8) -> f32 {
    let bounds = OverlayBounds::for_viewport(viewport, true);
    let scale = ui_scale_factor(viewport.y, ui_scale_pct);
    scale.min((bounds.panel_rect.width / 460.0).max(0.85))
}

fn ease_out_cubic(t: f32) -> f32 {
    let clamped = t.clamp(0.0, 1.0);
    let inv = 1.0 - clamped;
    1.0 - inv * inv * inv
}

/// Time-stepped `0.0..=1.0` transition state for smoothly fading/sliding shell panels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PanelTransition {
    open: bool,
    progress: f32,
}

impl Default for PanelTransition {
    fn default() -> Self {
        Self::new_closed()
    }
}

impl PanelTransition {
    /// Creates a transition starting completely closed (`progress = 0.0`).
    #[must_use]
    pub const fn new_closed() -> Self {
        Self {
            open: false,
            progress: 0.0,
        }
    }

    /// Sets the target open/closed state, snapping immediately when `instant` is true.
    pub fn set_open(&mut self, open: bool, instant: bool) {
        self.open = open;
        if instant {
            self.progress = if open { 1.0 } else { 0.0 };
        }
    }

    /// Advances the transition by `delta_secs` and returns `true` while visibility/opacity changes.
    pub fn tick(&mut self, delta_secs: f32) -> bool {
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
    #[must_use]
    pub const fn is_open(self) -> bool {
        self.open
    }

    /// Returns whether the overlay remains visually active on screen (open or fading out).
    #[must_use]
    pub fn is_visible(self) -> bool {
        self.open || self.progress > 0.0
    }

    /// Cubic-eased `0.0..=1.0` opacity multiplier.
    #[must_use]
    pub fn eased_alpha(self) -> f32 {
        ease_out_cubic(self.progress)
    }

    /// Remaining slide travel in pixels (`SLIDE_OFFSET_PX` -> `0.0` as transition opens).
    #[must_use]
    pub fn slide_offset_px(self) -> f32 {
        (1.0 - self.eased_alpha()) * SLIDE_OFFSET_PX
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ui_scale_factor_and_scaled_primitives_follow_godot_thresholds() {
        assert!((ui_scale_factor(448.0, 100) - 0.85).abs() < 1e-4);
        assert!((ui_scale_factor(640.0, 100) - 1.0).abs() < 1e-4);
        assert!((ui_scale_factor(800.0, 100) - 1.0).abs() < 1e-4);
        assert!((ui_scale_factor(1080.0, 100) - 1.2).abs() < 1e-4);
        assert!((ui_scale_factor(2160.0, 100) - 2.0).abs() < 1e-4);
        assert!((ui_scale_factor(800.0, 125) - 1.25).abs() < 1e-4);
        assert!((ui_scale_factor(800.0, 150) - 1.50).abs() < 1e-4);
        assert!((ui_scale_factor(2160.0, 200) - 2.75).abs() < 1e-4);
        assert!((ui_scale_factor(448.0, 50) - 0.85).abs() < 1e-4);

        assert!((scaled_font(12, 0.5) - 10.0).abs() < 1e-4);
        assert!((scaled_font(15, 1.2) - 18.0).abs() < 1e-4);
        assert!((scaled_radius(6.0, 1.0) - 6.0).abs() < 1e-4);
        assert!((scaled_radius(1.0, 0.5) - 2.0).abs() < 1e-4);
        assert!((scaled_border_width(0, 2.0) - 0.0).abs() < 1e-4);
        assert!((scaled_border_width(1, 1.5) - 1.0).abs() < 1e-4);
        assert!((scaled_border_width(1, 1.75) - 2.0).abs() < 1e-4);
    }

    #[test]
    fn overlay_bounds_and_drawer_scale_adapt_from_small_to_4k() {
        let small = OverlayBounds::for_viewport(Vec2::new(640.0, 448.0), true);
        assert!((small.panel_rect.width - 460.0).abs() < 1e-4);
        assert!((pause_drawer_scale(Vec2::new(640.0, 448.0), 100) - 0.85).abs() < 1e-4);

        let uhd_drawer = OverlayBounds::for_viewport(Vec2::new(3840.0, 2160.0), true);
        assert!((uhd_drawer.panel_rect.width - 1459.0).abs() < 1e-4);
        assert!((pause_drawer_scale(Vec2::new(3840.0, 2160.0), 100) - 2.0).abs() < 1e-4);

        let modal = OverlayBounds::for_viewport(Vec2::new(1280.0, 800.0), false);
        assert!((modal.panel_rect.width - 870.0).abs() < 1e-4);
        assert!((modal.panel_rect.height - 640.0).abs() < 1e-4);
        assert!((modal.panel_rect.x - 205.0).abs() < 1e-4);
    }

    #[test]
    fn panel_transition_eases_and_supports_instant_snap() {
        let mut tr = PanelTransition::new_closed();
        assert!(!tr.is_open());
        assert!(!tr.is_visible());
        assert!((tr.slide_offset_px() - SLIDE_OFFSET_PX).abs() < 1e-4);

        tr.set_open(true, false);
        assert!(tr.is_open());
        assert!(tr.is_visible());
        assert!(tr.tick(OPEN_DURATION_SECS * 0.5));
        assert!(tr.eased_alpha() > 0.5);
        assert!(tr.tick(OPEN_DURATION_SECS));
        assert!(!tr.tick(0.016));
        assert!((tr.slide_offset_px()).abs() < 1e-4);

        tr.set_open(false, true);
        assert!(!tr.is_open());
        assert!(!tr.is_visible());
    }
}
