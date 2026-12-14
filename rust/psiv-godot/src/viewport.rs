//! Presentation viewport scaling, aspect modes, widescreen field unmasking,
//! and window/VSync synchronization.
//!
//! `kit-viewport` supplies fit and clamp arithmetic. PSIV chooses the
//! 14:15 pixel aspect and widens only after the fit. The runtime camera
//! always retains the 320×224 field of view used by game rules.

use godot::classes::display_server::{VSyncMode, WindowMode as GdWindowMode};
use godot::classes::{ColorRect, DisplayServer};
use godot::obj::Singleton;
use godot::prelude::*;
use kit_viewport::{AxisClamp, Scaling, Size, fit_scale};
use psiv_data::{
    AspectMode, FramePacing, GraphicsSettings, PillarboxStyle, ScalingMode, WindowMode,
};

use crate::Field;

pub(crate) const BASE_WIDTH: f32 = 320.0;
pub(crate) const BASE_HEIGHT: f32 = 224.0;
/// Width multiplier converting square 320x224 storage pixels to a 4:3 DAR
/// (`320 * 14 / 15 = 298.667`, so `298.667 / 224 = 4 / 3`).
pub(crate) const RETAIL_4X3_ZOOM_X_RATIO: f32 = 14.0 / 15.0;
pub(crate) const WIDESCREEN_MAX_WORLD_W: f32 = BASE_HEIGHT * (16.0 / 9.0);
const MASK_Z_INDEX: i32 = 499;
const MIN_ZOOM: f32 = 0.01;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ViewportInput {
    pub(crate) window_w: f32,
    pub(crate) window_h: f32,
    pub(crate) aspect: AspectMode,
    pub(crate) scaling: ScalingMode,
    pub(crate) smart_room_pillarbox: bool,
    pub(crate) is_full_field: bool,
    pub(crate) map_pixel_size: Option<(f32, f32)>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ViewportPlan {
    pub(crate) zoom_x: f32,
    pub(crate) zoom_y: f32,
    pub(crate) mask_world_w: f32,
    pub(crate) mask_world_h: f32,
    pub(crate) mask_enabled: bool,
}

/// Computes camera zoom and world-space framing mask dimensions purely from
/// window size and graphics settings.
pub(crate) fn compute_viewport(input: ViewportInput) -> ViewportPlan {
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

    match input.aspect {
        AspectMode::Retail4x3 => {
            let scale = fit_scale(
                window,
                base.with_pixel_aspect_x(RETAIL_4X3_ZOOM_X_RATIO),
                scaling,
            );
            ViewportPlan {
                zoom_x: scale * RETAIL_4X3_ZOOM_X_RATIO,
                zoom_y: scale,
                mask_world_w: BASE_WIDTH,
                mask_world_h: BASE_HEIGHT,
                mask_enabled: true,
            }
        }
        AspectMode::SquarePixels => {
            let scale = fit_scale(window, base, scaling);
            ViewportPlan {
                zoom_x: scale,
                zoom_y: scale,
                mask_world_w: BASE_WIDTH,
                mask_world_h: BASE_HEIGHT,
                mask_enabled: true,
            }
        }
        AspectMode::Stretch => ViewportPlan {
            zoom_x: (w / BASE_WIDTH).max(MIN_ZOOM),
            zoom_y: (h / BASE_HEIGHT).max(MIN_ZOOM),
            mask_world_w: BASE_WIDTH,
            mask_world_h: BASE_HEIGHT,
            mask_enabled: false,
        },
        AspectMode::WidescreenField => {
            let scale = fit_scale(window, base, scaling);
            let small_room = input.smart_room_pillarbox
                && input.map_pixel_size.is_some_and(|(mw, _)| mw <= BASE_WIDTH);
            if !input.is_full_field || small_room {
                return ViewportPlan {
                    zoom_x: scale,
                    zoom_y: scale,
                    mask_world_w: BASE_WIDTH,
                    mask_world_h: BASE_HEIGHT,
                    mask_enabled: true,
                };
            }
            let visible_world_w = (w / scale).clamp(BASE_WIDTH, WIDESCREEN_MAX_WORLD_W);
            let clamped_w = match input.map_pixel_size {
                Some((mw, _)) if mw >= BASE_WIDTH => visible_world_w.min(mw),
                _ => visible_world_w,
            };
            ViewportPlan {
                zoom_x: scale,
                zoom_y: scale,
                mask_world_w: clamped_w,
                mask_world_h: BASE_HEIGHT,
                mask_enabled: true,
            }
        }
    }
}

/// Clamps the presentation camera's horizontal center inside `[0, map_w]` so a
/// wider-than-320 widescreen field view never exposes void past map edges.
/// Maps narrower than `mask_world_w` are centered horizontally at `map_w / 2.0`.
pub(crate) fn clamp_widescreen_camera_x(center_x: f32, mask_world_w: f32, map_w: f32) -> f32 {
    AxisClamp {
        view_span: mask_world_w,
        map_span: map_w,
    }
    .clamp(center_x)
}

/// Computes windowed pixel dimensions `(width, height)` for an integer
/// `window_scale` (`1..=8`) over the native `320x224` raster, clamped to
/// `usable_screen` when positive screen bounds are known.
pub(crate) fn compute_window_size(
    window_scale: u8,
    usable_screen: Option<(i32, i32)>,
) -> (i32, i32) {
    let scale = i32::from(window_scale.clamp(1, 8));
    let desired_w = (BASE_WIDTH as i32) * scale;
    let desired_h = (BASE_HEIGHT as i32) * scale;
    match usable_screen {
        Some((max_w, max_h)) if max_w > 0 && max_h > 0 => {
            (desired_w.min(max_w), desired_h.min(max_h))
        }
        _ => (desired_w, desired_h),
    }
}

/// Clamps configured `monitor_index` against detected `screen_count`.
pub(crate) fn resolve_target_screen(monitor_index: Option<u8>, screen_count: i32) -> Option<i32> {
    let idx = monitor_index?;
    (screen_count > 0).then(|| i32::from(idx).clamp(0, screen_count - 1))
}

/// Computes a centered top-left window position inside a monitor's usable rect.
pub(crate) fn centered_window_position(
    usable_pos: (i32, i32),
    usable_size: (i32, i32),
    win_size: (i32, i32),
) -> (i32, i32) {
    let dx = ((usable_size.0 - win_size.0) / 2).max(0);
    let dy = ((usable_size.1 - win_size.1) / 2).max(0);
    (usable_pos.0 + dx, usable_pos.1 + dy)
}

/// Applies window monitor, mode, optional integer scaling (`apply_size`), and
/// VSync settings via Godot's `DisplayServer` (silently skipped under `headless`).
pub(crate) fn apply_window_and_vsync(graphics: &GraphicsSettings, apply_size: bool) {
    let mut ds = DisplayServer::singleton();
    if ds.get_name().to_string().eq_ignore_ascii_case("headless") {
        return;
    }
    let window_mode = match graphics.window_mode {
        WindowMode::Windowed => GdWindowMode::WINDOWED,
        WindowMode::BorderlessFullscreen => GdWindowMode::FULLSCREEN,
    };
    let screen_count = ds.get_screen_count();
    let mut screen_changed = false;
    if let Some(target_screen) = resolve_target_screen(graphics.monitor_index, screen_count)
        && ds.window_get_current_screen() != target_screen
    {
        if ds.window_get_mode() != GdWindowMode::WINDOWED {
            ds.window_set_mode(GdWindowMode::WINDOWED);
        }
        ds.window_set_current_screen(target_screen);
        screen_changed = true;
    }
    let active_screen = ds.window_get_current_screen();
    if (apply_size || screen_changed) && graphics.window_mode == WindowMode::Windowed {
        let usable = ds.screen_get_usable_rect_ex().screen(active_screen).done();
        let (w, h) =
            compute_window_size(graphics.window_scale, Some((usable.size.x, usable.size.y)));
        let target = Vector2i::new(w, h);
        if ds.window_get_size() != target {
            ds.window_set_size(target);
        }
        let (px, py) = centered_window_position(
            (usable.position.x, usable.position.y),
            (usable.size.x, usable.size.y),
            (w, h),
        );
        ds.window_set_position(Vector2i::new(px, py));
    }
    if ds.window_get_mode() != window_mode {
        ds.window_set_mode(window_mode);
    }
    let vsync = match graphics.frame_pacing {
        FramePacing::Vsync => VSyncMode::ENABLED,
        FramePacing::Uncapped => VSyncMode::DISABLED,
    };
    if ds.window_get_vsync_mode() != vsync {
        ds.window_set_vsync_mode(vsync);
    }
}

struct PresentationViewport {
    viewport_size: Vector2,
    is_full_field: bool,
    map_pixel_size: Option<(f32, f32)>,
    gfx: GraphicsSettings,
    plan: ViewportPlan,
    letterbox_on: bool,
}

impl Field {
    /// Current visible world aperture `(width, height)` inside the framing
    /// mask or letterbox, for planning `FieldCanvas` upload dimensions.
    pub(crate) fn presentation_aperture(&self) -> (f32, f32) {
        if self.settings_store.is_verification_neutral() {
            return (BASE_WIDTH, BASE_HEIGHT);
        }
        let ctx = self.resolve_presentation_viewport();
        if ctx.letterbox_on {
            (BASE_WIDTH, BASE_HEIGHT)
        } else {
            (ctx.plan.mask_world_w, ctx.plan.mask_world_h)
        }
    }

    /// Presentation camera center for integer `runtime_camera`, applying
    /// widescreen horizontal clamping when active outside verification mode.
    pub(crate) fn presentation_camera_center_for(&self, runtime_camera: (i32, i32)) -> Vector2 {
        let mut center = Vector2::new(
            runtime_camera.0 as f32 + BASE_WIDTH * 0.5,
            runtime_camera.1 as f32 + BASE_HEIGHT * 0.5,
        );
        if self.settings_store.is_verification_neutral() {
            return center;
        }
        let ctx = self.resolve_presentation_viewport();
        if ctx.gfx.aspect_mode == AspectMode::WidescreenField
            && ctx.plan.mask_world_w > BASE_WIDTH
            && let Some((mw, _)) = ctx.map_pixel_size
        {
            center.x = clamp_widescreen_camera_x(center.x, ctx.plan.mask_world_w, mw);
        }
        center
    }

    /// Only the widescreen field can expand the game surface. Scaling
    /// and spare space around the viewport leave its size unchanged.
    pub(super) fn wipe_surface(&self) -> [f32; 2] {
        if self.settings_store.is_verification_neutral() {
            return [BASE_WIDTH, BASE_HEIGHT];
        }
        let plan = self.resolve_presentation_viewport().plan;
        [plan.mask_world_w, plan.mask_world_h]
    }

    fn resolve_presentation_viewport(&self) -> PresentationViewport {
        let viewport_size = self.base().get_viewport_rect().size;
        let is_full_field = self.is_full_field_presentation();
        let map_pixel_size = self.runtime().and_then(|rt| rt.map_record()).map(|r| {
            (
                r.dimensions.width_pixels as f32,
                r.dimensions.height_pixels as f32,
            )
        });
        let gfx = self.settings_store.settings().graphics.clone();
        let plan = compute_viewport(ViewportInput {
            window_w: viewport_size.x,
            window_h: viewport_size.y,
            aspect: gfx.aspect_mode,
            scaling: gfx.scaling_mode,
            smart_room_pillarbox: gfx.smart_room_pillarbox,
            is_full_field,
            map_pixel_size,
        });
        let letterbox_on = !self.letterbox.is_empty() && self.letterbox[0].is_visible();
        PresentationViewport {
            viewport_size,
            is_full_field,
            map_pixel_size,
            gfx,
            plan,
            letterbox_on,
        }
    }

    fn hide_viewport_mask(&mut self) {
        for bar in &mut self.viewport_mask {
            if bar.is_visible() {
                bar.set_visible(false);
            }
        }
    }

    fn sync_viewport_mask_at(
        &mut self,
        center: Vector2,
        viewport_size: Vector2,
        plan: ViewportPlan,
    ) {
        if !plan.mask_enabled {
            self.hide_viewport_mask();
            return;
        }
        if self.viewport_mask.is_empty() {
            for _ in 0..crate::LETTERBOX_BARS {
                let mut bar = ColorRect::new_alloc();
                bar.set_color(Color::from_rgb(0.0, 0.0, 0.0));
                bar.set_z_index(MASK_Z_INDEX);
                self.base_mut().add_child(&bar);
                self.viewport_mask.push(bar);
            }
        }

        let view = Vector2::new(
            viewport_size.x / plan.zoom_x.max(MIN_ZOOM),
            viewport_size.y / plan.zoom_y.max(MIN_ZOOM),
        );
        let top_left = center - view / 2.0;
        let frame_half = Vector2::new(plan.mask_world_w / 2.0, plan.mask_world_h / 2.0);
        let frame_tl = center - frame_half;
        let frame_br = center + frame_half;
        const BLEED: f32 = 2.0;
        let rects = [
            (
                top_left - Vector2::new(BLEED, BLEED),
                Vector2::new(
                    view.x + 2.0 * BLEED,
                    (frame_tl.y - top_left.y).max(0.0) + BLEED,
                ),
            ),
            (
                Vector2::new(top_left.x - BLEED, frame_br.y),
                Vector2::new(
                    view.x + 2.0 * BLEED,
                    (top_left.y + view.y - frame_br.y).max(0.0) + BLEED,
                ),
            ),
            (
                Vector2::new(top_left.x - BLEED, frame_tl.y),
                Vector2::new(
                    (frame_tl.x - top_left.x).max(0.0) + BLEED,
                    plan.mask_world_h,
                ),
            ),
            (
                Vector2::new(frame_br.x, frame_tl.y),
                Vector2::new(
                    (top_left.x + view.x - frame_br.x).max(0.0) + BLEED,
                    plan.mask_world_h,
                ),
            ),
        ];
        for (bar, (pos, size)) in self.viewport_mask.iter_mut().zip(rects) {
            let visible = size.x > BLEED || size.y > BLEED;
            if bar.is_visible() != visible {
                bar.set_visible(visible);
            }
            if visible {
                let cur_p = bar.get_position();
                if (cur_p.x - pos.x).abs() > 1e-4 || (cur_p.y - pos.y).abs() > 1e-4 {
                    bar.set_position(pos);
                }
                let cur_s = bar.get_size();
                if (cur_s.x - size.x).abs() > 1e-4 || (cur_s.y - size.y).abs() > 1e-4 {
                    bar.set_size(size);
                }
            }
        }
    }

    /// Updates presentation camera position (preserving widescreen horizontal
    /// clamping), keeps viewport framing bars aligned, and refreshes the
    /// `FieldCanvas` guard upload when sub-frame smooth camera steps past the
    /// uploaded texture bounds.
    pub(crate) fn apply_presentation_camera(&mut self, mut center: Vector2) {
        if self.settings_store.is_verification_neutral() {
            if let Some(camera) = self.camera.as_mut() {
                camera.set_position(center);
            }
            self.ensure_field_canvas_covers(center, (BASE_WIDTH, BASE_HEIGHT));
            return;
        }
        let ctx = self.resolve_presentation_viewport();
        if ctx.gfx.aspect_mode == AspectMode::WidescreenField
            && ctx.plan.mask_world_w > BASE_WIDTH
            && let Some((mw, _)) = ctx.map_pixel_size
        {
            center.x = clamp_widescreen_camera_x(center.x, ctx.plan.mask_world_w, mw);
        }
        if let Some(camera) = self.camera.as_mut() {
            let cur_pos = camera.get_position();
            if (cur_pos.x - center.x).abs() > 1e-4 || (cur_pos.y - center.y).abs() > 1e-4 {
                camera.set_position(center);
            }
        }
        if ctx.plan.mask_enabled && !ctx.letterbox_on {
            self.sync_viewport_mask_at(center, ctx.viewport_size, ctx.plan);
        }
        let aperture = if ctx.letterbox_on {
            (BASE_WIDTH, BASE_HEIGHT)
        } else {
            (ctx.plan.mask_world_w, ctx.plan.mask_world_h)
        };
        self.ensure_field_canvas_covers(center, aperture);
    }

    /// Applies current graphics settings to Camera2D zoom, world-space framing
    /// mask, and outer pillarbox artwork. Bypassed completely when
    /// `verification_neutral` is true so oracle captures remain exact.
    pub(crate) fn sync_viewport(&mut self) {
        if self.settings_store.is_verification_neutral() {
            self.hide_viewport_mask();
            if let Some(pillarbox) = self.pillarbox.as_mut() {
                pillarbox.bind_mut().sync(
                    PillarboxStyle::Black,
                    Vector2::ZERO,
                    Vector2::ZERO,
                    true,
                );
            }
            if let Some(post_process) = self.post_process.as_mut() {
                post_process.bind_mut().disable();
            }
            self.sync_field_canvas_viewport();
            return;
        }
        let ctx = self.resolve_presentation_viewport();
        let runtime_center_x = ctx
            .is_full_field
            .then(|| {
                self.runtime()
                    .map(|rt| rt.camera().position().0 as f32 + BASE_WIDTH * 0.5)
            })
            .flatten();

        let target_zoom = Vector2::new(ctx.plan.zoom_x, ctx.plan.zoom_y);
        let Some(camera) = self.camera.as_mut() else {
            return;
        };
        if (camera.get_zoom() - target_zoom).length_squared() > 1e-6 {
            camera.set_zoom(target_zoom);
        }

        let cur_pos = camera.get_position();
        let mut center = cur_pos;
        if ctx.gfx.aspect_mode == AspectMode::WidescreenField
            && ctx.plan.mask_world_w > BASE_WIDTH
            && let Some((mw, _)) = ctx.map_pixel_size
        {
            let unclamped_x = runtime_center_x.unwrap_or(cur_pos.x);
            let clamped_x = clamp_widescreen_camera_x(unclamped_x, ctx.plan.mask_world_w, mw);
            center.x = clamped_x;
            if (cur_pos.x - clamped_x).abs() > 1e-4 {
                camera.set_position(center);
            }
        } else if let Some(base_x) = runtime_center_x
            && (cur_pos.x - base_x).abs() > 1e-4
        {
            center.x = base_x;
            camera.set_position(center);
        }

        let playfield_size = if ctx.letterbox_on {
            Vector2::new(BASE_WIDTH * ctx.plan.zoom_x, BASE_HEIGHT * ctx.plan.zoom_y)
        } else if ctx.plan.mask_enabled {
            Vector2::new(
                ctx.plan.mask_world_w * ctx.plan.zoom_x,
                ctx.plan.mask_world_h * ctx.plan.zoom_y,
            )
        } else {
            ctx.viewport_size
        };
        let logical_size = if ctx.letterbox_on {
            Vector2::new(BASE_WIDTH, BASE_HEIGHT)
        } else if ctx.plan.mask_enabled {
            Vector2::new(ctx.plan.mask_world_w, ctx.plan.mask_world_h)
        } else {
            Vector2::new(BASE_WIDTH, BASE_HEIGHT)
        };
        if let Some(post_process) = self.post_process.as_mut() {
            post_process
                .bind_mut()
                .sync_playfield(ctx.viewport_size, playfield_size, logical_size);
        }
        if let Some(pillarbox) = self.pillarbox.as_mut() {
            pillarbox.bind_mut().sync(
                ctx.gfx.pillarbox_style,
                ctx.viewport_size,
                playfield_size,
                false,
            );
        }
        if !ctx.plan.mask_enabled || ctx.letterbox_on {
            self.hide_viewport_mask();
            self.sync_field_canvas_viewport();
            return;
        }
        self.sync_viewport_mask_at(center, ctx.viewport_size, ctx.plan);
        self.sync_field_canvas_viewport();
    }

    fn is_full_field_presentation(&self) -> bool {
        let Some(session) = self.session.as_ref() else {
            return false;
        };
        if session.title().is_some()
            || self.battle_presentation_active()
            || session.game_over_active()
            || session.runtime().scene_active()
        {
            return false;
        }
        let letterbox_active = !self.letterbox.is_empty() && self.letterbox[0].is_visible();
        !letterbox_active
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
    fn window_scale_computes_native_multiples_and_clamps_to_usable_screen() {
        assert_eq!(compute_window_size(4, None), (1280, 896));
        assert_eq!(compute_window_size(4, Some((1280, 800))), (1280, 800));
        assert_eq!(compute_window_size(3, Some((1920, 1080))), (960, 672));
        assert_eq!(compute_window_size(0, None), (320, 224));
        assert_eq!(compute_window_size(99, None), (2560, 1792));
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
    fn monitor_resolution_and_centering_clamp_cleanly() {
        assert_eq!(resolve_target_screen(None, 2), None);
        assert_eq!(resolve_target_screen(Some(0), 0), None);
        assert_eq!(resolve_target_screen(Some(0), 2), Some(0));
        assert_eq!(resolve_target_screen(Some(1), 2), Some(1));
        assert_eq!(resolve_target_screen(Some(9), 2), Some(1));

        assert_eq!(
            centered_window_position((1920, 0), (1920, 1080), (1280, 800)),
            (1920 + 320, 140)
        );
        assert_eq!(
            centered_window_position((0, 0), (1280, 800), (1280, 800)),
            (0, 0)
        );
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
}
