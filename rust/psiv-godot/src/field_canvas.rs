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
use psiv_frame::animation::{DebugCampReceiptPin, FieldAnimation};
use psiv_frame::field::{FieldCanvas, FieldRender, FieldViewport};
use psiv_frame::scene::SceneVisuals;
use psiv_frame::software::Unsupported;
use psiv_runtime::Session;

use crate::Field;
use psiv_frame::viewport::{
    CanvasViewportRequest, SmoothViewportGuard, plan_field_viewport, viewport_covers,
};

/// Node name for the single field canvas `Sprite2D` child under `Field`.
pub(crate) const FIELD_CANVAS_NODE_NAME: &str = "FieldCanvas";

/// Field canvas `z_index`: above scene plane-A pictures (`PICTURE_PLANE_Z = 1`),
/// below field transition covers (`CoverPlane::Field = 25`), masks
/// (`499..=500`), stage (`550`), and windows (`OVERLAY_Z_INDEX = 1000`).
pub(crate) const FIELD_CANVAS_Z: i32 = 5;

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
        animation: &FieldAnimation,
        scene: &SceneVisuals,
        pack: &PackOverlay,
        viewport: FieldViewport,
        camp_pin: Option<DebugCampReceiptPin>,
    ) -> Result<FieldRender, Unsupported> {
        let map_id = session.runtime().map_id().0;
        self.last_attempted_viewport = Some(viewport);
        let outcome = match self
            .canvas
            .present_live(session, animation, scene, pack, viewport, camp_pin)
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

    /// Verification probe matching `StagePlaneHost::upload_matches`.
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
        let runtime_camera = self.smooth_camera.surface_origin();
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
    /// Borrows [`Field::presenter`] read-only: pose sampling, rewritten-NPC
    /// playback latching and temporary-node tie-order slots were already
    /// observed once in [`psiv_frame::presenter::PresentationState`].
    pub(crate) fn render_field_canvas_step(&mut self) {
        self.render_field_canvas_inner();
    }

    /// Presentation-only field canvas refresh for wall-clock smooth camera
    /// guard misses or viewport/aspect changes (including while paused or in
    /// Options). Borrows [`Field::presenter`] read-only and never mutates
    /// observed state.
    pub(crate) fn refresh_field_canvas_presentation(&mut self) {
        self.render_field_canvas_inner();
    }

    fn field_plane_hidden(&self) -> bool {
        self.session
            .as_ref()
            .is_none_or(|session| self.presenter.borrow().hides_field_plane(session))
    }

    /// Refreshes the uploaded canvas during wall-clock smooth camera gliding
    /// only when the interpolated aperture steps outside the uploaded guard.
    pub(crate) fn ensure_field_canvas_covers(&mut self, center: Vector2, aperture: (f32, f32)) {
        if self.field_plane_hidden() {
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
        if self.field_plane_hidden() {
            self.field_plane.hide_for_non_field_mode();
            return;
        }
        let Some(session) = self.session.as_ref() else {
            return;
        };
        let desired = self.desired_field_viewport(session);
        if desired != self.field_plane.uploaded_viewport() {
            if self.field_plane.should_skip_retry(desired) {
                return;
            }
            self.refresh_field_canvas_presentation();
        }
    }

    fn render_field_canvas_inner(&mut self) {
        if self.field_plane_hidden() {
            self.field_plane.hide_for_non_field_mode();
            return;
        }
        let Some(session) = self.session.as_ref() else {
            return;
        };
        let map_id = session.runtime().map_id().0;
        let Some(viewport) = self.desired_field_viewport(session) else {
            self.field_plane.record_error(
                map_id,
                None,
                "field viewport dimensions out of range".to_owned(),
            );
            return;
        };
        let state = self.presenter.borrow();
        let _ = self.field_plane.render_and_upload(
            session,
            state.animation(),
            state.visuals(),
            self.pack_assets.overlay(),
            viewport,
            self.harness.camp_receipt_pin(),
        );
    }
}

#[cfg(test)]
mod tests;
