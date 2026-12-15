//! Single reusable nearest-filter `Sprite2D` upload bridge over
//! [`psiv_frame::stage_plane::StagePlane`] (`z = 550`) plus lazy `z = 1`
//! plane-A `PicturePlane`.
//!
//! Replaces `TitleScreen`, `BattleScreen`, `CutsceneLayer` and
//! `TextPlaneLayer` with one reusable 320×224 stage plane (anchored at the
//! retail surface origin), one lazy `z = 1` picture sprite, and
//! `RenderingServer.default_clear_color` for both `stage_colour(cram)` and
//! wide-viewport Sega title blue fade margins.

use godot::classes::Sprite2D;
use godot::classes::canvas_item::TextureFilter;
use godot::prelude::*;

use psiv_data::{DialogueSet, PackOverlay};
use psiv_frame::display::PresentationStyle;
use psiv_frame::presenter::PresentationState;
use psiv_frame::stage_plane::{StagePlane, StagePlaneDiagnostics};
use psiv_runtime::Session;

use crate::Field;
use crate::named_caches::CacheReport;
use crate::pack_assets::PackAssets;
use crate::plane::PlaneTexture;

/// Node name for the single `z = 550` stage-plane `Sprite2D` under `Field`.
pub(crate) const STAGE_PLANE_NODE_NAME: &str = "StagePlane";

/// Node name for the lazy `z = 1` plane-A picture `Sprite2D` under `Field`.
pub(crate) const PICTURE_PLANE_NODE_NAME: &str = "PicturePlane";

/// Above `letterbox` (`z = 500`, which draws strictly outside 320×224) and
/// strictly below `CoverPlane::Scene` (`z = 600`, including defeat fade-out).
pub(crate) const STAGE_PLANE_Z: i32 = 550;

/// Strictly below `FieldPlane` (`z = 5`) so field sprites composite over a
/// plane-A scene picture while the map plane is blanked.
pub(crate) const PICTURE_PLANE_Z: i32 = 1;

/// Reusable `StagePlane` + single Godot `StagePlane` (`z = 550`) and lazy
/// `PicturePlane` (`z = 1`) host state.
#[derive(Default)]
pub(crate) struct StagePlaneHost {
    plane: StagePlane,
    stage_sprite: Option<Gd<Sprite2D>>,
    stage_texture: PlaneTexture,
    stage_sprite_bound: bool,
    picture_sprite: Option<Gd<Sprite2D>>,
    picture_texture: PlaneTexture,
    picture_sprite_bound: bool,
    last_backdrop_rgb: Option<[u8; 3]>,
}

impl StagePlaneHost {
    /// Allocates and stores the single nearest-filter `z = 550` `Sprite2D`
    /// child, returning a handle for `Field` to attach to the scene tree.
    pub(crate) fn alloc_stage_sprite(&mut self) -> Gd<Sprite2D> {
        let mut sprite = Sprite2D::new_alloc();
        sprite.set_name(STAGE_PLANE_NODE_NAME);
        sprite.set_centered(false);
        sprite.set_z_index(STAGE_PLANE_Z);
        sprite.set_z_as_relative(false);
        sprite.set_texture_filter(TextureFilter::NEAREST);
        sprite.set_visible(false);
        let handle = sprite.clone();
        self.stage_sprite = Some(sprite);
        self.stage_sprite_bound = false;
        handle
    }

    /// Registers compact pack metadata without decoding pixels and invalidates
    /// any previously uploaded textures and cached backdrop colour.
    pub(crate) fn configure(&mut self, set: &DialogueSet, pack: &PackOverlay) {
        match self.plane.configure_with_diagnostics(set, pack) {
            Ok(diagnostics) => log_diagnostics(&diagnostics),
            Err(error) => {
                godot_warn!("scene panel manifest missing or invalid: {error}");
            }
        }
        self.stage_texture.invalidate();
        self.picture_texture.invalidate();
        self.last_backdrop_rgb = None;
        self.hide_sprites();
    }

    /// Drops resident stage/title/scene caches and hides both sprites (for
    /// title teardown or reset).
    pub(crate) fn hide_and_invalidate(&mut self) {
        self.plane.invalidate();
        self.stage_texture.invalidate();
        self.picture_texture.invalidate();
        self.last_backdrop_rgb = None;
        self.hide_sprites();
    }

    fn hide_sprites(&mut self) {
        if let Some(sprite) = self.stage_sprite.as_mut()
            && sprite.is_visible()
        {
            sprite.set_visible(false);
        }
        if let Some(sprite) = self.picture_sprite.as_mut()
            && sprite.is_visible()
        {
            sprite.set_visible(false);
        }
    }

    /// Repositions visible stage and picture sprites to `origin`.
    pub(crate) fn place(&mut self, origin: Vector2) {
        if let Some(sprite) = self.stage_sprite.as_mut()
            && sprite.is_visible()
            && (sprite.get_position() - origin).length_squared() > 1e-6
        {
            sprite.set_position(origin);
        }
        if let Some(sprite) = self.picture_sprite.as_mut()
            && sprite.is_visible()
            && (sprite.get_position() - origin).length_squared() > 1e-6
        {
            sprite.set_position(origin);
        }
    }

    /// Synchronizes the `z = 550` stage plane, `RenderingServer.default_clear_color`,
    /// and lazy `z = 1` picture plane from immutable `&PresentationState` and
    /// `&Session`. Returns a newly allocated `PicturePlane` `Sprite2D` handle
    /// on first use so `Field` can attach it to the scene tree.
    pub(crate) fn sync(
        &mut self,
        state: &PresentationState,
        session: &Session,
        style: PresentationStyle,
        assets: &PackAssets,
        origin: Vector2,
    ) -> Option<Gd<Sprite2D>> {
        let mut source = assets;
        let outcome = self
            .plane
            .sync_stage(state, session, style, assets.overlay(), &mut source);
        log_diagnostics(&outcome.diagnostics);
        if self.last_backdrop_rgb != Some(outcome.backdrop_rgb) {
            let [r, g, b] = outcome.backdrop_rgb;
            godot::classes::RenderingServer::singleton()
                .set_default_clear_color(Color::from_rgba8(r, g, b, 255));
            self.last_backdrop_rgb = Some(outcome.backdrop_rgb);
        }

        let stage_tex = self.stage_texture.sync(outcome.status, "stage_plane");
        match stage_tex {
            Some(texture) => {
                if let Some(sprite) = self.stage_sprite.as_mut() {
                    if !self.stage_sprite_bound {
                        sprite.set_texture(&texture);
                        self.stage_sprite_bound = true;
                    }
                    if (sprite.get_position() - origin).length_squared() > 1e-6 {
                        sprite.set_position(origin);
                    }
                    if !sprite.is_visible() {
                        sprite.set_visible(true);
                    }
                }
            }
            None => {
                if let Some(sprite) = self.stage_sprite.as_mut()
                    && sprite.is_visible()
                {
                    sprite.set_visible(false);
                }
            }
        }

        let pic_outcome = self.plane.sync_picture(state, session, &mut source);
        log_diagnostics(&pic_outcome.diagnostics);
        let pic_tex = self
            .picture_texture
            .sync(pic_outcome.status, "picture_plane");
        match pic_tex {
            Some(texture) => {
                let mut newly_created = None;
                if self.picture_sprite.is_none() {
                    let mut sprite = Sprite2D::new_alloc();
                    sprite.set_name(PICTURE_PLANE_NODE_NAME);
                    sprite.set_centered(false);
                    sprite.set_z_index(PICTURE_PLANE_Z);
                    sprite.set_z_as_relative(false);
                    sprite.set_texture_filter(TextureFilter::NEAREST);
                    sprite.set_visible(false);
                    newly_created = Some(sprite.clone());
                    self.picture_sprite = Some(sprite);
                    self.picture_sprite_bound = false;
                }
                if let Some(sprite) = self.picture_sprite.as_mut() {
                    if !self.picture_sprite_bound {
                        sprite.set_texture(&texture);
                        self.picture_sprite_bound = true;
                    }
                    if (sprite.get_position() - origin).length_squared() > 1e-6 {
                        sprite.set_position(origin);
                    }
                    if !sprite.is_visible() {
                        sprite.set_visible(true);
                    }
                }
                newly_created
            }
            None => {
                if let Some(sprite) = self.picture_sprite.as_mut()
                    && sprite.is_visible()
                {
                    sprite.set_visible(false);
                }
                None
            }
        }
    }

    /// Verification probe matching `FieldPlane::upload_matches`: compares the
    /// live `StagePlane` GPU texture image against the CPU RGBA8 buffer.
    pub(crate) fn upload_matches(&self) -> bool {
        self.stage_sprite
            .as_ref()
            .filter(|node| node.is_visible_in_tree())
            .and_then(|node| node.get_texture())
            .and_then(|texture| texture.get_image())
            .is_some_and(|image| image.get_data().as_slice() == self.plane.rgba())
    }

    /// Child count of the single `StagePlane` `Sprite2D` (always `Some(0)` once
    /// allocated, matching `BattleScreen`'s enemy probe contract).
    pub(crate) fn stage_child_count(&self) -> Option<i32> {
        self.stage_sprite
            .as_ref()
            .map(|node| node.get_child_count())
    }

    /// Whether `TextPlaneRenderer` drew visible content in the last stage sync.
    pub(crate) fn text_visible(&self) -> bool {
        self.plane.text_visible()
    }

    /// Named-cache reports for the #92 memory bracket (`stage_plane` ceiling 1,
    /// lazy `picture_plane` ceiling 1).
    pub(crate) fn cache_reports(&self) -> [CacheReport; 2] {
        let mut picture = CacheReport::textures(
            "picture_plane",
            self.picture_texture.texture().into_iter(),
            1,
        );
        picture.nodes = usize::from(self.picture_sprite.is_some());
        [
            CacheReport::textures("stage_plane", self.stage_texture.texture().into_iter(), 1),
            picture,
        ]
    }
}

fn log_diagnostics(diagnostics: &StagePlaneDiagnostics) {
    for warning in &diagnostics.warnings {
        godot_warn!("{warning}");
    }
    for error in &diagnostics.errors {
        godot_error!("{error}");
    }
}

#[godot_api(secondary)]
impl Field {
    /// Expensive verification probe. The rendering server's dummy backend
    /// retains the initial image, so only a live renderer can supply evidence
    /// of later uploads (`PSIV_LOAD_REQUIRE_UPLOADS=1`).
    #[func]
    fn debug_stage_upload_matches(&self) -> bool {
        self.stage_plane.upload_matches()
    }

    /// True while a battle stage (entry sweep, active combat, or defeat hold)
    /// owns `StagePlane`.
    #[func]
    fn debug_battle_active(&self) -> bool {
        self.presenter.borrow().battle_active()
    }

    /// True while the battle entry sweep owns `StagePlane`.
    #[func]
    fn debug_battle_loading(&self) -> bool {
        self.presenter.borrow().stage().loading()
    }

    /// Enabled enemy body count on the active battle stage, or `-1` when no
    /// battle is active.
    #[func]
    fn debug_battle_enabled_bodies(&self) -> i32 {
        self.presenter
            .borrow()
            .stage()
            .enabled_bodies()
            .map_or(-1, |count| count as i32)
    }

    /// True while `TextPlaneRenderer` has visible rendered cells or a flight
    /// caption on `StagePlane`.
    #[func]
    fn debug_text_plane_visible(&self) -> bool {
        self.stage_plane.text_visible()
    }
}

impl Field {
    /// Active accessibility rendering style (`Retail` in verification-neutral
    /// mode or when `reduce_flashes` is off; `ReduceFlashes` otherwise).
    pub(crate) fn presentation_style(&self) -> PresentationStyle {
        if !self.settings_store.is_verification_neutral()
            && self.settings_store.settings().graphics.reduce_flashes
        {
            PresentationStyle::ReduceFlashes
        } else {
            PresentationStyle::Retail
        }
    }

    /// Top-left origin of the centred 320×224 retail surface in world
    /// coordinates, shared by `PicturePlane`, `StagePlane` and `WindowPlane`.
    pub(crate) fn retail_surface_origin(&self) -> Vector2 {
        self.surface_top_left().unwrap_or_else(|| {
            crate::retail_surface::surface_origin(
                self.base().get_canvas_transform().affine_inverse(),
                self.base().get_viewport_rect(),
            )
        })
    }

    /// Synchronizes `StagePlane` (`z = 550`), `PicturePlane` (`z = 1`), and
    /// `RenderingServer.default_clear_color` from immutable observed state,
    /// deferring intermediate GPU uploads during multi-step turbo loops.
    pub(crate) fn sync_stage_plane(&mut self) {
        if self.defer_stage_upload {
            return;
        }
        self.sync_stage_plane_now();
    }

    /// Unconditionally synchronizes `StagePlane` (`z = 550`), `PicturePlane`
    /// (`z = 1`), and `RenderingServer.default_clear_color` from immutable
    /// observed state without advancing any clock.
    pub(crate) fn sync_stage_plane_now(&mut self) {
        let Some(session) = self.session.as_ref() else {
            self.stage_plane.hide_and_invalidate();
            return;
        };
        let style = self.presentation_style();
        let origin = self.retail_surface_origin();
        let new_picture_sprite = {
            let state = self.presenter.borrow();
            self.stage_plane
                .sync(&state, session, style, &self.pack_assets, origin)
        };
        if let Some(sprite) = new_picture_sprite {
            self.base_mut().add_child(&sprite);
        }
    }

    /// Repositions visible `StagePlane` and `PicturePlane` sprites to match
    /// the current camera origin.
    pub(crate) fn place_stage_plane(&mut self) {
        let origin = self.retail_surface_origin();
        self.stage_plane.place(origin);
    }
}
