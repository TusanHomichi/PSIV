//! Single reusable nearest-filter `Sprite2D` upload bridge over
//! [`psiv_frame::field::FieldCanvas`].
//!
//! Replaces the prior Godot map, priority overlay, conveyor-belt and actor
//! `Sprite2D` node trees with one `FieldCanvas` texture positioned at the
//! active integer [`FieldViewport`] origin. Per-simulation observation stays in
//! `FieldAnimation`/`SceneVisuals`; wall-clock camera/viewport refreshes reuse
//! the already-observed pose state without mutating simulation history.

use godot::classes::canvas_item::TextureFilter;
use godot::classes::image::Format;
use godot::classes::{Image, ImageTexture, Sprite2D, Texture2D};
use godot::prelude::*;

use psiv_core::CameraEdges;
use psiv_data::PackOverlay;
use psiv_frame::animation::DebugCampReceiptPin;
use psiv_frame::field::actors::TemporarySheets;
use psiv_frame::field::{FieldCanvas, FieldRender, FieldViewport, LiveDraw};
use psiv_frame::scene::SceneVisuals;
use psiv_frame::software::Unsupported;
use psiv_runtime::Session;

use crate::Field;
use crate::smooth_camera::SMOOTH_CAMERA_MAX_STEP_PX;

/// Node name for the single field canvas `Sprite2D` child under `Field`.
pub(crate) const FIELD_CANVAS_NODE_NAME: &str = "FieldCanvas";

/// Field canvas `z_index`: above scene plane-A pictures (`PICTURE_Z = 1`),
/// below field transition covers (`CoverPlane::Field = 25`), masks
/// (`499..=500`), cutscenes (`550`), and windows (`OVERLAY_Z_INDEX = 1000`).
pub(crate) const FIELD_CANVAS_Z: i32 = 5;

/// Loads packed temporary sprite sheet metadata from `presentation/panels.json`
/// for shared per-simulation rewritten-NPC observation.
pub(crate) fn load_temporary_sheets(pack: &PackOverlay) -> TemporarySheets {
    match TemporarySheets::load(pack) {
        Ok(sheets) => sheets,
        Err(error) => {
            godot_error!("field temporary sheet metadata failed to load: {error}");
            TemporarySheets::default()
        }
    }
}

/// True when `session` is in a non-field screen mode that owns the viewport
/// (`Title`, `GameOver`, `Battle`, `Destination`, `WorldMap`, or in-flight
/// space travel), matching `psiv_frame`'s field-layer refusal contract.
pub(crate) fn is_non_field_mode(session: &Session) -> bool {
    session.title().is_some()
        || session.game_over_active()
        || session.battle_active()
        || session.destination_view().is_some()
        || session.world_map_view().is_some()
        || session
            .flight_view()
            .is_some_and(|flight| flight.caption.is_some() || flight.arrival.is_none())
}

/// Smooth-camera guard policy for planning an integer [`FieldViewport`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum SmoothViewportGuard {
    /// No smooth-camera guard border; cover only the live aperture.
    Disabled,
    /// Reserve a stable-size smooth-camera guard covering `presentation_center`
    /// and both clamped presentation interpolation endpoints `(prev, curr)`
    /// when they form a legal [`SMOOTH_CAMERA_MAX_STEP_PX`] step.
    Enabled { endpoints: ((f32, f32), (f32, f32)) },
}

/// Inputs for computing the integer [`FieldViewport`] to render and upload.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct CanvasViewportRequest {
    pub(crate) verification_neutral: bool,
    pub(crate) runtime_camera: (i32, i32),
    pub(crate) presentation_center: (f32, f32),
    pub(crate) aperture: (f32, f32),
    pub(crate) smooth_guard: SmoothViewportGuard,
    pub(crate) wrapping_bounds: Option<(usize, usize)>,
}

/// Integer world-pixel span `[start, end)` required to cover a world-space
/// aperture centered at `center` with width/height `span`.
fn required_axis_bounds(center: f32, span: f32) -> (i32, i32) {
    let half = span.max(1.0) * 0.5;
    let start = (center - half).floor() as i32;
    let end = (center + half).ceil() as i32;
    (start, end.max(start.saturating_add(1)))
}

/// Stable integer smooth-camera axis length for `span`: worst-case fractional
/// single-frame span (`ceil(span) + 1`) plus a legal
/// [`SMOOTH_CAMERA_MAX_STEP_PX`] interpolation step.
fn smooth_stable_axis_len(span: f32) -> usize {
    (span.max(1.0).ceil() as usize)
        .saturating_add(1)
        .saturating_add(SMOOTH_CAMERA_MAX_STEP_PX as usize)
}

/// Computes `(origin, length)` along one axis within `limit`, always covering
/// `center` across `span`.
///
/// When `smooth_endpoints` is `Some((ep0, ep1))`, sizes the axis to the stable
/// smooth-camera width `smooth_stable_axis_len(span).min(limit)` and centers on
/// `center`, shifting only as needed to include both endpoints without ever
/// uncovering `center`.
fn plan_axis_viewport(
    center: f32,
    span: f32,
    smooth_endpoints: Option<(f32, f32)>,
    limit: usize,
) -> Option<(i32, usize)> {
    if !center.is_finite() || !span.is_finite() {
        return None;
    }
    let (req_lo, req_hi) = required_axis_bounds(center, span);
    let req_len = usize::try_from(req_hi.checked_sub(req_lo)?).ok()?;
    if req_len == 0 || req_len > limit {
        return None;
    }
    let Some((ep0, ep1)) = smooth_endpoints else {
        return Some((req_lo, req_len));
    };
    let target_len = smooth_stable_axis_len(span).clamp(req_len, limit);
    let spare = target_len - req_len;
    let req_lo64 = i64::from(req_lo);
    let req_hi64 = i64::from(req_hi);
    let target64 = target_len as i64;
    let min_lo = req_lo64 - spare as i64;
    let max_lo = req_lo64;
    let centered_lo = req_lo64 - (spare / 2) as i64;

    let (ep0_lo, ep0_hi) = required_axis_bounds(ep0, span);
    let (ep1_lo, ep1_hi) = required_axis_bounds(ep1, span);
    let union_lo = req_lo64.min(i64::from(ep0_lo)).min(i64::from(ep1_lo));
    let union_hi = req_hi64.max(i64::from(ep0_hi)).max(i64::from(ep1_hi));

    let chosen_lo = if union_hi - union_lo <= target64 {
        let need_min_lo = union_hi - target64;
        let need_max_lo = union_lo;
        centered_lo.clamp(need_min_lo, need_max_lo)
    } else {
        // Wrapping period capped `target_len` below the full two-endpoint span:
        // guarantee `center` stays covered while biasing spare pixels toward
        // the opposite endpoint.
        let biased_lo = (union_lo + union_hi - target64).div_euclid(2);
        biased_lo.clamp(min_lo, max_lo)
    };
    let origin = i32::try_from(chosen_lo).ok()?;
    origin.checked_add(i32::try_from(target_len).ok()?)?;
    Some((origin, target_len))
}

/// Computes the validated integer [`FieldViewport`] for `request`.
///
/// - `verification_neutral` always uses the exact native `320x224` retail
///   viewport at `runtime_camera`.
/// - Ordinary modes cover the visible playfield aperture around
///   `presentation_center`, reserving a stable-size smooth-camera guard that
///   covers both clamped presentation endpoints of a legal
///   [`SMOOTH_CAMERA_MAX_STEP_PX`] interpolation without exceeding
///   `FieldViewport::MAX_WIDTH x MAX_HEIGHT` (`416x241`) or a wrapping map's
///   period.
pub(crate) fn plan_field_viewport(request: CanvasViewportRequest) -> Option<FieldViewport> {
    if request.verification_neutral {
        return Some(FieldViewport::native(request.runtime_camera));
    }
    let max_w = request
        .wrapping_bounds
        .map_or(FieldViewport::MAX_WIDTH, |(w, _)| {
            FieldViewport::MAX_WIDTH.min(w)
        });
    let max_h = request
        .wrapping_bounds
        .map_or(FieldViewport::MAX_HEIGHT, |(_, h)| {
            FieldViewport::MAX_HEIGHT.min(h)
        });
    let center = request.presentation_center;
    let (smooth_x, smooth_y) = match request.smooth_guard {
        SmoothViewportGuard::Disabled => (None, None),
        SmoothViewportGuard::Enabled {
            endpoints: (ep0, ep1),
        } => {
            let max_step = SMOOTH_CAMERA_MAX_STEP_PX as f32 + 1e-3;
            let within_step =
                |a: f32, b: f32| a.is_finite() && b.is_finite() && (a - b).abs() <= max_step;
            let legal_endpoints = within_step(ep0.0, ep1.0)
                && within_step(ep0.1, ep1.1)
                && within_step(ep0.0, center.0)
                && within_step(ep1.0, center.0)
                && within_step(ep0.1, center.1)
                && within_step(ep1.1, center.1);
            if legal_endpoints {
                (Some((ep0.0, ep1.0)), Some((ep0.1, ep1.1)))
            } else {
                // Un-snapped warp or stale endpoints fall back to centering on
                // `presentation_center` so a huge jump is never double-counted.
                (Some((center.0, center.0)), Some((center.1, center.1)))
            }
        }
    };
    let (x0, width) = plan_axis_viewport(center.0, request.aperture.0, smooth_x, max_w)?;
    let (y0, height) = plan_axis_viewport(center.1, request.aperture.1, smooth_y, max_h)?;
    FieldViewport::new((x0, y0), width, height)
}

/// True when `viewport` completely covers the integer world-pixel box needed
/// for `aperture` centered at `center`.
pub(crate) fn viewport_covers(
    viewport: FieldViewport,
    center: (f32, f32),
    aperture: (f32, f32),
) -> bool {
    let (req_x0, req_x1) = required_axis_bounds(center.0, aperture.0);
    let (req_y0, req_y1) = required_axis_bounds(center.1, aperture.1);
    let (ox, oy) = viewport.origin();
    let Some(vx1) = ox.checked_add(viewport.width() as i32) else {
        return false;
    };
    let Some(vy1) = oy.checked_add(viewport.height() as i32) else {
        return false;
    };
    ox <= req_x0 && req_x1 <= vx1 && oy <= req_y0 && req_y1 <= vy1
}

/// Reusable `FieldCanvas` + single Godot `Sprite2D`/`ImageTexture` upload state.
#[derive(Default)]
pub(crate) struct FieldPlane {
    canvas: FieldCanvas,
    sprite: Option<Gd<Sprite2D>>,
    texture: Option<Gd<ImageTexture>>,
    texture_size: Option<(i32, i32)>,
    sprite_bound: bool,
    texture_synced: bool,
    uploads: u64,
    skipped_uploads: u64,
    last_error: Option<String>,
    last_attempted_viewport: Option<FieldViewport>,
}

impl FieldPlane {
    /// Creates and stores the single nearest-filter `Sprite2D` node, returning
    /// a handle for the caller to attach to the scene tree.
    pub(crate) fn alloc_sprite(&mut self) -> Gd<Sprite2D> {
        let mut sprite = Sprite2D::new_alloc();
        sprite.set_name(FIELD_CANVAS_NODE_NAME);
        sprite.set_centered(false);
        sprite.set_z_index(FIELD_CANVAS_Z);
        sprite.set_texture_filter(TextureFilter::NEAREST);
        sprite.set_visible(false);
        let handle = sprite.clone();
        self.sprite = Some(sprite);
        self.sprite_bound = false;
        handle
    }

    pub(crate) fn sprite_mut(&mut self) -> &mut Option<Gd<Sprite2D>> {
        &mut self.sprite
    }

    pub(crate) fn sprite(&self) -> Option<&Gd<Sprite2D>> {
        self.sprite.as_ref()
    }

    pub(crate) fn texture(&self) -> Option<&Gd<ImageTexture>> {
        self.texture.as_ref()
    }

    pub(crate) fn canvas(&self) -> &FieldCanvas {
        &self.canvas
    }

    pub(crate) fn texture_size(&self) -> Option<(i32, i32)> {
        self.texture_size
    }

    pub(crate) fn uploads(&self) -> u64 {
        self.uploads
    }

    pub(crate) fn skipped_uploads(&self) -> u64 {
        self.skipped_uploads
    }

    pub(crate) fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    /// Drops all `FieldCanvas` pack/frame caches and clears the displayed
    /// texture so hot-reload and title return can never show stale pixels.
    pub(crate) fn invalidate(&mut self) {
        self.canvas.invalidate();
        self.last_error = None;
        self.last_attempted_viewport = None;
        self.drop_texture();
    }

    /// Hides the field sprite while a non-field screen (`Title`, `Destination`,
    /// `WorldMap`, `Flight`, `Battle`, `GameOver`) owns the frame, keeping the
    /// underlying canvas caches warm for return to the field.
    pub(crate) fn hide_for_non_field_mode(&mut self) {
        self.last_error = None;
        self.last_attempted_viewport = None;
        if let Some(sprite) = self.sprite.as_mut() {
            sprite.set_visible(false);
        }
    }

    /// Clears the displayed sprite and drops the GPU texture so refused states
    /// never leave stale pixels readable on screen or through the node.
    fn drop_texture(&mut self) {
        self.texture = None;
        self.texture_size = None;
        self.sprite_bound = false;
        self.texture_synced = false;
        if let Some(sprite) = self.sprite.as_mut() {
            sprite.set_visible(false);
            sprite.set_texture(Gd::<Texture2D>::null_arg());
        }
    }

    /// True when a synced canvas frame is currently uploaded and covers
    /// `aperture` centered at `center`.
    pub(crate) fn covers(&self, center: (f32, f32), aperture: (f32, f32)) -> bool {
        self.texture_synced
            && self
                .canvas
                .viewport()
                .is_some_and(|vp| viewport_covers(vp, center, aperture))
    }

    /// Currently uploaded canvas viewport when synced.
    pub(crate) fn uploaded_viewport(&self) -> Option<FieldViewport> {
        self.texture_synced
            .then(|| self.canvas.viewport())
            .flatten()
    }

    /// Records a refusal diagnostic once per distinct message, updates the
    /// failed viewport target, clears the presented canvas frame, and drops
    /// any stale display texture.
    fn set_error_state(&mut self, attempted: Option<FieldViewport>, message: String) -> bool {
        self.last_attempted_viewport = attempted;
        self.canvas.clear_frame();
        self.drop_texture();
        if self.last_error.as_deref() != Some(message.as_str()) {
            self.last_error = Some(message);
            true
        } else {
            false
        }
    }

    fn record_error(&mut self, map_id: u16, attempted: Option<FieldViewport>, message: String) {
        if self.set_error_state(attempted, message) {
            let message = self.last_error.as_deref().unwrap_or_default();
            godot_error!("field canvas refused map {map_id:#05x}: {message}");
        }
    }

    /// True when a wall-clock retry would repeat the exact viewport that just
    /// failed without any intervening state change.
    fn should_skip_retry(&self, desired: Option<FieldViewport>) -> bool {
        self.last_error.is_some() && desired == self.last_attempted_viewport
    }

    /// Renders `FieldCanvas::present_live` into `viewport` and uploads
    /// the RGBA8 plane when redrawn or when the GPU texture was unsynced.
    fn render_and_upload(
        &mut self,
        session: &Session,
        draw: LiveDraw<'_>,
        scene: &SceneVisuals,
        pack: &PackOverlay,
        viewport: FieldViewport,
    ) -> Result<FieldRender, Unsupported> {
        let map_id = session.runtime().map_id().0;
        let camp_pin = crate::boot::debug_camp_fixture().then_some(DebugCampReceiptPin::tape_22());
        self.last_attempted_viewport = Some(viewport);
        let outcome = match self
            .canvas
            .present_live(session, draw, scene, pack, viewport, camp_pin)
        {
            Ok(outcome) => outcome,
            Err(error) => {
                if matches!(error, Unsupported::Mode(_)) {
                    self.hide_for_non_field_mode();
                    self.texture_synced = false;
                } else {
                    self.record_error(map_id, Some(viewport), error.to_string());
                }
                return Err(error);
            }
        };
        self.last_error = None;
        if outcome.redrawn || !self.texture_synced {
            let width = self.canvas.width() as i32;
            let height = self.canvas.height() as i32;
            if !self.upload_rgba(width, height) {
                self.record_error(
                    map_id,
                    Some(viewport),
                    format!("failed to upload {width}x{height} RGBA8 field texture"),
                );
                return Err(Unsupported::Art(format!(
                    "failed to upload {width}x{height} RGBA8 field texture"
                )));
            }
        } else {
            self.skipped_uploads = self.skipped_uploads.saturating_add(1);
        }
        let (ox, oy) = outcome.viewport.origin();
        if let Some(sprite) = self.sprite.as_mut() {
            let pos = Vector2::new(ox as f32, oy as f32);
            if (sprite.get_position() - pos).length_squared() > 1e-6 {
                sprite.set_position(pos);
            }
            if !sprite.is_visible() {
                sprite.set_visible(true);
            }
        }
        Ok(outcome)
    }

    fn upload_rgba(&mut self, width: i32, height: i32) -> bool {
        let rgba = self.canvas.rgba();
        let expected = usize::try_from(width)
            .ok()
            .and_then(|w| usize::try_from(height).ok().and_then(|h| w.checked_mul(h)))
            .and_then(|pixels| pixels.checked_mul(4));
        if expected != Some(rgba.len()) || width <= 0 || height <= 0 {
            return false;
        }
        let bytes = PackedByteArray::from(rgba);
        let Some(image) = Image::create_from_data(width, height, false, Format::RGBA8, &bytes)
        else {
            return false;
        };
        match self.texture.as_mut() {
            Some(texture) if self.texture_size == Some((width, height)) => {
                texture.update(&image);
            }
            Some(texture) => {
                texture.set_image(&image);
                self.texture_size = Some((width, height));
            }
            None => {
                let Some(texture) = ImageTexture::create_from_image(&image) else {
                    return false;
                };
                self.texture = Some(texture);
                self.texture_size = Some((width, height));
                self.sprite_bound = false;
            }
        }
        if !self.sprite_bound
            && let (Some(sprite), Some(texture)) = (self.sprite.as_mut(), self.texture.as_ref())
        {
            sprite.set_texture(texture);
            self.sprite_bound = true;
        }
        self.texture_synced = true;
        self.uploads = self.uploads.saturating_add(1);
        true
    }

    /// Verification probe matching `BattleScreen::debug_upload_matches`.
    pub(crate) fn upload_matches(&self) -> bool {
        self.sprite
            .as_ref()
            .filter(|node| node.is_visible_in_tree())
            .and_then(|node| node.get_texture())
            .and_then(|texture| texture.get_image())
            .is_some_and(|image| image.get_data().as_slice() == self.canvas.rgba())
    }
}

impl Field {
    /// Desired `FieldViewport` for the current camera position, aspect mode,
    /// letterbox state, smooth-camera guard and active map edges.
    pub(crate) fn desired_field_viewport(&self, session: &Session) -> Option<FieldViewport> {
        let runtime = session.runtime();
        let runtime_camera = runtime.camera().position();
        let verification_neutral = self.settings_store.is_verification_neutral();
        let presentation_center = self
            .camera
            .as_ref()
            .map(|cam| {
                let p = cam.get_position();
                (p.x, p.y)
            })
            .unwrap_or_else(|| {
                let p = self.presentation_camera_center_for(runtime_camera);
                (p.x, p.y)
            });
        let aperture = self.presentation_aperture();
        let smooth_guard = if self.smooth_camera_allowed() {
            let (prev_pos, curr_pos) = self
                .smooth_camera
                .planned_endpoints(runtime.map_id().0, runtime_camera);
            let prev_center = self.presentation_camera_center_for(prev_pos);
            let curr_center = self.presentation_camera_center_for(curr_pos);
            SmoothViewportGuard::Enabled {
                endpoints: (
                    (prev_center.x, prev_center.y),
                    (curr_center.x, curr_center.y),
                ),
            }
        } else {
            SmoothViewportGuard::Disabled
        };
        let bounds = runtime.camera().bounds_on(runtime.camera().active_plane());
        let wrapping_bounds = (bounds.edges == CameraEdges::Wrapping)
            .then(|| {
                usize::try_from(bounds.width)
                    .ok()
                    .zip(usize::try_from(bounds.height).ok())
            })
            .flatten();
        plan_field_viewport(CanvasViewportRequest {
            verification_neutral,
            runtime_camera,
            presentation_center,
            aperture,
            smooth_guard,
            wrapping_bounds,
        })
    }

    /// Renders and uploads the field canvas for the current simulation step.
    ///
    /// Expects `self.animation` and `self.presentation.visuals` to have already
    /// observed this simulation step (`enter_field_with_scene`,
    /// `reload_field_with_scene`, or `sample_field`). Records any newly drawn
    /// temporary/rewritten/torch slots in `FieldAnimation::sprite_order` so
    /// equal-feet-Y ties stay deterministic.
    pub(crate) fn render_field_canvas_step(&mut self) {
        self.render_field_canvas_inner(true);
    }

    /// Presentation-only field canvas refresh for wall-clock smooth camera
    /// guard misses or viewport/aspect changes (including while paused or in
    /// Options). Never mutates `FieldAnimation` or `SceneVisuals`.
    pub(crate) fn refresh_field_canvas_presentation(&mut self) {
        self.render_field_canvas_inner(false);
    }

    /// Refreshes the uploaded canvas during wall-clock smooth camera gliding
    /// only when the interpolated aperture steps outside the uploaded guard.
    pub(crate) fn ensure_field_canvas_covers(&mut self, center: Vector2, aperture: (f32, f32)) {
        if self.battle_field_visibility.is_some() || self.battle_presentation_active() {
            return;
        }
        if self.session.as_ref().is_none_or(is_non_field_mode) {
            return;
        }
        if !self.field_plane.covers((center.x, center.y), aperture) {
            if let Some(session) = self.session.as_ref()
                && self
                    .field_plane
                    .should_skip_retry(self.desired_field_viewport(session))
            {
                return;
            }
            self.refresh_field_canvas_presentation();
        }
    }

    /// Refreshes the uploaded canvas after a viewport/settings sync whenever
    /// the desired `FieldViewport` changed (e.g. aspect toggle, resize, or
    /// widescreen camera clamp) without advancing simulation observation.
    pub(crate) fn sync_field_canvas_viewport(&mut self) {
        if self.battle_field_visibility.is_some() || self.battle_presentation_active() {
            return;
        }
        let Some(session) = self.session.as_ref() else {
            return;
        };
        if is_non_field_mode(session) {
            self.field_plane.hide_for_non_field_mode();
            return;
        }
        let desired = self.desired_field_viewport(session);
        if desired != self.field_plane.uploaded_viewport() {
            if self.field_plane.should_skip_retry(desired) {
                return;
            }
            self.refresh_field_canvas_presentation();
        }
    }

    fn render_field_canvas_inner(&mut self, observe_temporary_slots: bool) {
        if self.battle_field_visibility.is_some() || self.battle_presentation_active() {
            return;
        }
        let Some(session) = self.session.as_ref() else {
            return;
        };
        if is_non_field_mode(session) {
            self.field_plane.hide_for_non_field_mode();
            return;
        }
        let map_id = session.runtime().map_id().0;
        let Some(viewport) = self.desired_field_viewport(session) else {
            self.field_plane.record_error(
                map_id,
                None,
                "field viewport dimensions out of range".to_owned(),
            );
            return;
        };
        let draw = if observe_temporary_slots {
            LiveDraw::Step(&mut self.animation)
        } else {
            LiveDraw::Refresh(&self.animation)
        };
        let _ = self.field_plane.render_and_upload(
            session,
            draw,
            &self.presentation.visuals,
            self.pack_assets.overlay(),
            viewport,
        );
    }
}

#[cfg(test)]
mod tests;
