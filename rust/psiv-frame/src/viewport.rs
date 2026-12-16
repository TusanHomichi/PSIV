//! Presentation-only field framing and camera interpolation.
//!
//! The runtime keeps its native camera. The display applies the 14:15 pixel
//! aspect or widens the field after fitting the native frame. The canvas
//! covers that aperture throughout each allowed camera step.

mod camera;
mod canvas;

pub use camera::{SMOOTH_CAMERA_MAX_STEP_PX, SmoothCamera};
pub use canvas::{
    CanvasViewportRequest, SmoothViewportGuard, plan_field_viewport, viewport_covers,
};

use kit_viewport::{AxisClamp, Scaling, Size, fit_scale};
use psiv_data::{AspectMode, GraphicsSettings, ScalingMode};
use psiv_runtime::Session;

use crate::presenter::PresentationState;

pub const BASE_WIDTH: f32 = crate::WIDTH as f32;
pub const BASE_HEIGHT: f32 = crate::HEIGHT as f32;
/// Width multiplier converting square 320x224 storage pixels to a 4:3 DAR
/// (`320 * 14 / 15 = 298.667`, so `298.667 / 224 = 4 / 3`).
const RETAIL_4X3_ZOOM_X_RATIO: f32 = 14.0 / 15.0;
const WIDESCREEN_MAX_WORLD_W: f32 = BASE_HEIGHT * (16.0 / 9.0);
pub const MIN_ZOOM: f32 = 0.01;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewportInput {
    pub window_w: f32,
    pub window_h: f32,
    pub aspect: AspectMode,
    pub scaling: ScalingMode,
    pub smart_room_pillarbox: bool,
    pub is_full_field: bool,
    pub map_pixel_size: Option<(f32, f32)>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewportPlan {
    pub zoom_x: f32,
    pub zoom_y: f32,
    pub mask_world_w: f32,
    pub mask_world_h: f32,
    pub mask_enabled: bool,
    /// Whether this frame can show the field beyond the retail aperture.
    pub is_full_field: bool,
    wide_map_width: Option<f32>,
}

impl ViewportPlan {
    /// World pixels shared by the canvas, clip bars and game overlays.
    #[must_use]
    pub fn aperture(self) -> (f32, f32) {
        (self.mask_world_w, self.mask_world_h)
    }

    /// A wider view can move the displayed center away from the runtime center.
    /// No map clamp is applied to the native aperture or an unknown map.
    #[must_use]
    pub fn widescreen_camera_x(self, center_x: f32) -> Option<f32> {
        self.wide_map_width
            .map(|w| clamp_widescreen_camera_x(center_x, self.mask_world_w, w))
    }
}

/// Computes camera zoom and world-space framing mask dimensions purely from
/// window size and graphics settings.
#[must_use]
pub fn compute_viewport(input: ViewportInput) -> ViewportPlan {
    let w = input.window_w.max(1.0);
    let h = input.window_h.max(1.0);
    let window = Size::new(w, h);
    let base = Size::new(BASE_WIDTH, BASE_HEIGHT);
    let scaling = match input.scaling {
        ScalingMode::Fit => Scaling::Fit {
            min_scale: MIN_ZOOM,
        },
        ScalingMode::Integer => Scaling::Integer,
    };

    let (zoom_x, zoom_y) = match input.aspect {
        AspectMode::Retail4x3 => {
            let scale = fit_scale(
                window,
                base.with_pixel_aspect_x(RETAIL_4X3_ZOOM_X_RATIO),
                scaling,
            );
            (scale * RETAIL_4X3_ZOOM_X_RATIO, scale)
        }
        AspectMode::Stretch => (
            (w / BASE_WIDTH).max(MIN_ZOOM),
            (h / BASE_HEIGHT).max(MIN_ZOOM),
        ),
        AspectMode::SquarePixels | AspectMode::WidescreenField => {
            let scale = fit_scale(window, base, scaling);
            (scale, scale)
        }
    };
    let map_width = input.map_pixel_size.map(|(width, _)| width);
    let small_room = input.smart_room_pillarbox && map_width.is_some_and(|mw| mw <= BASE_WIDTH);
    let mask_world_w =
        if input.aspect == AspectMode::WidescreenField && input.is_full_field && !small_room {
            let visible = (w / zoom_x).clamp(BASE_WIDTH, WIDESCREEN_MAX_WORLD_W);
            match map_width {
                Some(mw) if mw >= BASE_WIDTH => visible.min(mw),
                _ => visible,
            }
        } else {
            BASE_WIDTH
        };
    ViewportPlan {
        zoom_x,
        zoom_y,
        mask_world_w,
        mask_world_h: BASE_HEIGHT,
        mask_enabled: input.aspect != AspectMode::Stretch,
        is_full_field: input.is_full_field,
        wide_map_width: map_width.filter(|_| mask_world_w > BASE_WIDTH),
    }
}

/// Clamps the presentation camera's horizontal center inside `[0, map_w]` so a
/// wider-than-320 widescreen field view never exposes void past map edges.
/// Maps narrower than `mask_world_w` are centered horizontally at `map_w / 2.0`.
fn clamp_widescreen_camera_x(center_x: f32, mask_world_w: f32, map_w: f32) -> f32 {
    AxisClamp {
        view_span: mask_world_w,
        map_span: map_w,
    }
    .clamp(center_x)
}

impl PresentationState {
    /// Resolve a live client's viewport from the observed frame. A scene
    /// can claim the retail aperture before the runtime enters scene mode.
    /// The caller can also have a camera before a session is mounted.
    #[must_use]
    pub fn viewport_plan(
        &self,
        session: Option<&Session>,
        graphics: &GraphicsSettings,
        window: (f32, f32),
    ) -> ViewportPlan {
        let map_pixel_size = session
            .and_then(|session| session.runtime().map_record())
            .map(|r| {
                (
                    r.dimensions.width_pixels as f32,
                    r.dimensions.height_pixels as f32,
                )
            });
        let mut plan = compute_viewport(ViewportInput {
            window_w: window.0,
            window_h: window.1,
            aspect: graphics.aspect_mode,
            scaling: graphics.scaling_mode,
            smart_room_pillarbox: graphics.smart_room_pillarbox,
            is_full_field: session.is_some_and(|session| self.can_expand_field(session)),
            map_pixel_size,
        });
        // The cinema mask also runs under Stretch. Its aperture remains
        // the native surface even when the window covers that whole area.
        plan.mask_enabled |= self.letterbox();
        plan
    }

    /// Menus can leave the wider map visible behind a fixed window. Scene
    /// bars keep the retail aperture until the presenter releases them,
    /// even if the runtime has already returned to the field.
    #[must_use]
    pub fn can_expand_field(&self, session: &Session) -> bool {
        session.title().is_none()
            && !self.battle_active()
            && !session.game_over_active()
            && !self.letterbox()
            && !session.runtime().scene_active()
    }

    /// Interpolating between field samples is safe only while the map is
    /// moving freely. Host overlays and user settings may still disable it.
    #[must_use]
    pub fn can_interpolate_camera(&self, session: &Session) -> bool {
        let rt = session.runtime();
        self.can_expand_field(session)
            && !session.battle_active()
            && session.camp_view().is_none()
            && session.shop_view().is_none()
            && self.display().transition().is_none()
            && !crate::camp::DestinationState::from_session(session).is_visible()
            && session.world_map_view().is_none()
            && !crate::camp::job_board_visible(session.job_board_view())
            && !rt.dialogue_open()
            && !rt.teleporting()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(aspect: AspectMode, scaling: ScalingMode) -> ViewportInput {
        ViewportInput {
            window_w: 1280.0,
            window_h: 800.0,
            aspect,
            scaling,
            smart_room_pillarbox: true,
            is_full_field: true,
            map_pixel_size: Some((1024.0, 1024.0)),
        }
    }

    #[test]
    fn retail_4x3_produces_exact_4_to_3_dar() {
        let fit = compute_viewport(input(AspectMode::Retail4x3, ScalingMode::Fit));
        let rendered_w = BASE_WIDTH * fit.zoom_x;
        let rendered_h = BASE_HEIGHT * fit.zoom_y;
        assert!(((rendered_w / rendered_h) - (4.0 / 3.0)).abs() < 1e-4);
        assert_eq!(fit.mask_world_w, BASE_WIDTH);
        assert_eq!(fit.mask_world_h, BASE_HEIGHT);

        let integer = compute_viewport(input(AspectMode::Retail4x3, ScalingMode::Integer));
        assert!((integer.zoom_y - 3.0).abs() < 1e-5);
        assert!((integer.zoom_x - 3.0 * RETAIL_4X3_ZOOM_X_RATIO).abs() < 1e-5);
    }

    #[test]
    fn integer_fit_uses_the_display_width_before_rounding() {
        let mut v = input(AspectMode::Retail4x3, ScalingMode::Integer);
        v.window_h = 672.0;
        // Three times the corrected display width is exactly 896 pixels.
        for (width, expected) in [(895.0, 2.0), (896.0, 3.0), (897.0, 3.0)] {
            v.window_w = width;
            let plan = compute_viewport(v);
            assert_eq!(plan.zoom_y, expected);
            assert_eq!(plan.mask_world_w, 320.0);
        }
    }

    #[test]
    fn widescreen_keeps_the_native_height_and_limits_the_exposed_world() {
        let mut v = input(AspectMode::WidescreenField, ScalingMode::Fit);
        v.window_w = 2048.0;
        v.window_h = 448.0;
        v.map_pixel_size = Some((4096.0, 128.0));
        v.is_full_field = true;
        let plan = compute_viewport(v);
        assert_eq!(plan.zoom_y, 2.0);
        assert_eq!(plan.mask_world_h, 224.0);
        assert_eq!(plan.mask_world_w, WIDESCREEN_MAX_WORLD_W);
        v.map_pixel_size = Some((368.0, 128.0));
        assert_eq!(compute_viewport(v).mask_world_w, 368.0);
    }

    #[test]
    fn square_and_stretch_modes_compute_expected_zooms() {
        let sq_int = compute_viewport(input(AspectMode::SquarePixels, ScalingMode::Integer));
        assert_eq!(sq_int.zoom_x, 3.0);
        assert_eq!(sq_int.zoom_y, 3.0);

        let stretch = compute_viewport(input(AspectMode::Stretch, ScalingMode::Fit));
        assert_eq!(stretch.zoom_x, 1280.0 / 320.0);
        assert_eq!(stretch.zoom_y, 800.0 / 224.0);
        assert!(!stretch.mask_enabled);
    }

    #[test]
    fn widescreen_expands_large_field_but_pillarboxes_small_rooms_and_non_field_modes() {
        let large = compute_viewport(input(AspectMode::WidescreenField, ScalingMode::Integer));
        assert!(large.mask_world_w > BASE_WIDTH);
        assert!(large.mask_world_w <= WIDESCREEN_MAX_WORLD_W + 1e-4);

        let mut room = input(AspectMode::WidescreenField, ScalingMode::Integer);
        room.map_pixel_size = Some((320.0, 224.0));
        let room_plan = compute_viewport(room);
        assert_eq!(room_plan.mask_world_w, BASE_WIDTH);

        room.smart_room_pillarbox = false;
        let room_unlocked = compute_viewport(room);
        assert_eq!(room_unlocked.mask_world_w, BASE_WIDTH);

        let mut non_field = input(AspectMode::WidescreenField, ScalingMode::Integer);
        non_field.is_full_field = false;
        assert_eq!(compute_viewport(non_field).mask_world_w, BASE_WIDTH);
    }

    #[test]
    fn fit_scales_below_one_for_small_viewports_while_integer_stays_at_least_one() {
        let mut sq_fit = input(AspectMode::SquarePixels, ScalingMode::Fit);
        sq_fit.window_w = 160.0;
        sq_fit.window_h = 112.0;
        let sq_plan = compute_viewport(sq_fit);
        assert_eq!(sq_plan.zoom_x, 0.5);
        assert_eq!(sq_plan.zoom_y, 0.5);

        let mut retail_fit = input(AspectMode::Retail4x3, ScalingMode::Fit);
        retail_fit.window_w = 160.0;
        retail_fit.window_h = 120.0;
        let retail_plan = compute_viewport(retail_fit);
        let rendered_w = BASE_WIDTH * retail_plan.zoom_x;
        let rendered_h = BASE_HEIGHT * retail_plan.zoom_y;
        assert!(rendered_w <= 160.0 + 1e-4);
        assert!(rendered_h <= 120.0 + 1e-4);
        assert!(((rendered_w / rendered_h) - (4.0 / 3.0)).abs() < 1e-4);

        let mut wide_fit = input(AspectMode::WidescreenField, ScalingMode::Fit);
        wide_fit.window_w = 240.0;
        wide_fit.window_h = 112.0;
        let wide_plan = compute_viewport(wide_fit);
        assert_eq!(wide_plan.zoom_x, 0.5);
        assert_eq!(wide_plan.zoom_y, 0.5);
        assert!(wide_plan.mask_world_w * wide_plan.zoom_x <= 240.0 + 1e-4);
        assert!(wide_plan.mask_world_h * wide_plan.zoom_y <= 112.0 + 1e-4);

        let mut sq_int = input(AspectMode::SquarePixels, ScalingMode::Integer);
        sq_int.window_w = 160.0;
        sq_int.window_h = 112.0;
        let int_plan = compute_viewport(sq_int);
        assert_eq!(int_plan.zoom_x, 1.0);
        assert_eq!(int_plan.zoom_y, 1.0);

        let mut tiny_fit = input(AspectMode::SquarePixels, ScalingMode::Fit);
        tiny_fit.window_w = 1.0;
        tiny_fit.window_h = 1.0;
        let tiny_plan = compute_viewport(tiny_fit);
        assert!(tiny_plan.zoom_x >= MIN_ZOOM);
        assert!(tiny_plan.zoom_y >= MIN_ZOOM);
    }

    #[test]
    fn clamp_widescreen_camera_x_clamps_edges_passes_interior_and_centers_narrow_maps() {
        // Left edge clamps to half of mask_world_w.
        assert!((clamp_widescreen_camera_x(160.0, 398.0, 1024.0) - 199.0).abs() < 1e-4);
        assert!((clamp_widescreen_camera_x(0.0, 398.0, 1024.0) - 199.0).abs() < 1e-4);

        // Right edge clamps to map_w - half of mask_world_w.
        assert!((clamp_widescreen_camera_x(900.0, 398.0, 1024.0) - 825.0).abs() < 1e-4);
        assert!((clamp_widescreen_camera_x(1024.0, 398.0, 1024.0) - 825.0).abs() < 1e-4);

        // Interior passes through untouched.
        assert!((clamp_widescreen_camera_x(512.0, 398.0, 1024.0) - 512.0).abs() < 1e-4);
        assert!((clamp_widescreen_camera_x(199.0, 398.0, 1024.0) - 199.0).abs() < 1e-4);
        assert!((clamp_widescreen_camera_x(825.0, 398.0, 1024.0) - 825.0).abs() < 1e-4);

        // Maps narrower than mask_world_w center horizontally at map_w / 2.
        assert!((clamp_widescreen_camera_x(160.0, 398.0, 320.0) - 160.0).abs() < 1e-4);
        assert!((clamp_widescreen_camera_x(50.0, 398.0, 360.0) - 180.0).abs() < 1e-4);
        assert!((clamp_widescreen_camera_x(398.0, 398.0, 398.0) - 199.0).abs() < 1e-4);
    }

    #[test]
    fn only_a_widened_field_with_map_bounds_clamps_the_camera() {
        let mut view = input(AspectMode::WidescreenField, ScalingMode::Fit);
        view.window_w = 1920.0;
        view.window_h = 1080.0;
        view.is_full_field = true;
        view.map_pixel_size = Some((1024.0, 512.0));
        let wide = compute_viewport(view);
        assert!(wide.mask_world_w > BASE_WIDTH);
        assert_eq!(
            wide.widescreen_camera_x(160.0),
            Some(wide.mask_world_w * 0.5)
        );
        assert_eq!(
            wide.widescreen_camera_x(999.0),
            Some(1024.0 - wide.mask_world_w * 0.5)
        );
        assert_eq!(wide.widescreen_camera_x(512.25), Some(512.25));
        view.is_full_field = false;
        assert_eq!(compute_viewport(view).widescreen_camera_x(160.0), None);
        view.is_full_field = true;
        view.map_pixel_size = None;
        assert_eq!(compute_viewport(view).widescreen_camera_x(160.0), None);
        view.map_pixel_size = Some((304.0, 512.0));
        view.smart_room_pillarbox = true;
        assert_eq!(compute_viewport(view).widescreen_camera_x(160.0), None);
        view.smart_room_pillarbox = false;
        assert_eq!(
            compute_viewport(view).widescreen_camera_x(160.0),
            Some(152.0)
        );
        view.aspect = AspectMode::SquarePixels;
        assert_eq!(compute_viewport(view).widescreen_camera_x(160.0), None);
    }
}
