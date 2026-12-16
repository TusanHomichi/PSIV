//! Apply the shared presentation plan to Godot's camera, framing masks,
//! window and display server.

use godot::classes::display_server::{VSyncMode, WindowMode as GdWindowMode};
use godot::classes::{ColorRect, DisplayServer};
use godot::obj::Singleton;
use godot::prelude::*;
use psiv_data::{FramePacing, GraphicsSettings, PillarboxStyle, WindowMode};
use psiv_frame::viewport::{
    BASE_HEIGHT, BASE_WIDTH, ViewportInput, ViewportPlan, compute_viewport,
};

use crate::Field;

const MASK_Z_INDEX: i32 = 499;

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
    pillarbox_style: PillarboxStyle,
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
        if let Some(x) = ctx.plan.widescreen_camera_x(center.x) {
            center.x = x;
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
        let presenter = self.presenter.borrow();
        let letterbox_on = presenter.letterbox();
        let is_full_field = self
            .session
            .as_ref()
            .is_some_and(|session| presenter.can_expand_field(session));
        let map_pixel_size = self.runtime().and_then(|rt| rt.map_record()).map(|r| {
            (
                r.dimensions.width_pixels as f32,
                r.dimensions.height_pixels as f32,
            )
        });
        let gfx = &self.settings_store.settings().graphics;
        let plan = compute_viewport(ViewportInput {
            window_w: viewport_size.x,
            window_h: viewport_size.y,
            aspect: gfx.aspect_mode,
            scaling: gfx.scaling_mode,
            smart_room_pillarbox: gfx.smart_room_pillarbox,
            is_full_field,
            map_pixel_size,
        });
        PresentationViewport {
            viewport_size,
            is_full_field,
            pillarbox_style: gfx.pillarbox_style,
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

    fn sync_viewport_mask(&mut self, viewport_size: Vector2, plan: ViewportPlan) {
        if !plan.mask_enabled {
            self.hide_viewport_mask();
            return;
        }
        if self.viewport_mask.is_empty() {
            let Some(camera) = self.camera.as_mut() else {
                return;
            };
            for _ in 0..crate::LETTERBOX_BARS {
                let mut bar = ColorRect::new_alloc();
                bar.set_color(Color::from_rgb(0.0, 0.0, 0.0));
                bar.set_z_index(MASK_Z_INDEX);
                // The camera carries the fractional offset. Snapping a Control
                // in world coordinates first would shift the frame by a device
                // pixel as the camera interpolates between field ticks.
                camera.add_child(&bar);
                self.viewport_mask.push(bar);
            }
        }

        let view = crate::field_overlay::world_view_size(
            viewport_size,
            Vector2::new(plan.zoom_x, plan.zoom_y),
        );
        let aperture = Vector2::new(plan.mask_world_w, plan.mask_world_h);
        crate::field_overlay::place_frame_bars(
            &mut self.viewport_mask,
            Vector2::ZERO,
            view,
            aperture,
        );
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
        if let Some(x) = ctx.plan.widescreen_camera_x(center.x) {
            center.x = x;
        }
        if let Some(camera) = self.camera.as_mut() {
            let cur_pos = camera.get_position();
            if (cur_pos.x - center.x).abs() > 1e-4 || (cur_pos.y - center.y).abs() > 1e-4 {
                camera.set_position(center);
            }
        }
        if ctx.plan.mask_enabled && !ctx.letterbox_on {
            self.sync_viewport_mask(ctx.viewport_size, ctx.plan);
        }
        let aperture = if ctx.letterbox_on {
            (BASE_WIDTH, BASE_HEIGHT)
        } else {
            (ctx.plan.mask_world_w, ctx.plan.mask_world_h)
        };
        self.ensure_field_canvas_covers(center, aperture);
        self.place_surface_layers();
    }

    fn place_surface_layers(&mut self) {
        self.place_stage_plane();
        self.place_window_plane();
        self.sync_display_layers();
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
            self.place_surface_layers();
            return;
        }
        let ctx = self.resolve_presentation_viewport();
        let runtime_center_x = ctx
            .is_full_field
            .then(|| self.smooth_camera.surface_origin().0 as f32 + BASE_WIDTH * 0.5);

        let target_zoom = Vector2::new(ctx.plan.zoom_x, ctx.plan.zoom_y);
        let Some(camera) = self.camera.as_mut() else {
            return;
        };
        if (camera.get_zoom() - target_zoom).length_squared() > 1e-6 {
            camera.set_zoom(target_zoom);
        }

        let cur_pos = camera.get_position();
        let mut center = cur_pos;
        if let Some(clamped_x) = ctx
            .plan
            .widescreen_camera_x(runtime_center_x.unwrap_or(cur_pos.x))
        {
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
                ctx.pillarbox_style,
                ctx.viewport_size,
                playfield_size,
                false,
            );
        }
        if !ctx.plan.mask_enabled || ctx.letterbox_on {
            self.hide_viewport_mask();
            self.sync_field_canvas_viewport();
            self.place_surface_layers();
            return;
        }
        self.sync_viewport_mask(ctx.viewport_size, ctx.plan);
        self.sync_field_canvas_viewport();
        self.place_surface_layers();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_scale_computes_native_multiples_and_clamps_to_usable_screen() {
        assert_eq!(compute_window_size(4, None), (1280, 896));
        assert_eq!(compute_window_size(4, Some((1280, 800))), (1280, 800));
        assert_eq!(compute_window_size(3, Some((1920, 1080))), (960, 672));
        assert_eq!(compute_window_size(0, None), (320, 224));
        assert_eq!(compute_window_size(99, None), (2560, 1792));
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
}
