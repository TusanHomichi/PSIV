//! Separate live Bevy 0.20.1 display path over `psiv_frame`'s shared
//! [`StagePlane`], [`WindowPlane`], and [`FieldCanvas`] planes, driven by the
//! same every-step [`PresentationState`] observation and [`HostEffects`].
//!
//! No second software compositor or scene/game rules live here:
//! - Each shared plane uploads its straight-alpha RGBA8 buffer into its own
//!   reusable nearest-filtered `Rgba8UnormSrgb` Bevy `Image` only when the
//!   plane reports changed/redrawn pixels, the shared black transfer changes
//!   for that plane, or after invalidation/teardown.
//! - Nearest-filtered sprites draw the picture, field, stage and windows.
//!   The camera pass applies poison, display blanking and the above-window
//!   cover in that order. Its integer blend rounds once per output byte.
//! - Coordinates map PSIV's Y-down map/screen pixel top-left `(x, y)` to
//!   Bevy's Y-up world space via [`psiv_top_left_to_world`] with
//!   `Anchor::TOP_LEFT`: the camera tracks `HostEffects::camera_target` in
//!   world space, `FieldCanvas` sits at its map-world `FieldViewport::origin()`,
//!   and screen-aligned planes sit at the current retail surface origin.
//! - Stale observations, mid-tick draws, unmounted battles, and upload errors
//!   fail closed by invalidating caches, clearing all four plane textures to
//!   transparent, hiding the sprites and clearing the camera fills.

mod screen;
mod sync;
use screen::ScreenLayers;
#[cfg(test)]
mod tests;

pub(crate) use sync::{
    clear_live_planes_on_error, sync_live_planes_in_world, sync_live_planes_system,
};

use std::num::NonZeroU32;

use bevy::camera::{ClearColorConfig, ScalingMode};
use bevy::prelude::*;
use bevy::render::view::{DebandDither, Msaa, Tonemapping};
use bevy::sprite::{Anchor, SpriteAlphaMode};
use kit_bevy_host::{
    DisplayOutputTarget, HostError, OffscreenDriver, clear_rgba8_image, create_rgb_upload_image,
    gpu_image_ready,
};
use psiv_data::{DialogueSet, PackOverlay};
use psiv_frame::display::{ContentPlane, CoverPlane, DisplayOverlays};
use psiv_frame::field::FieldCanvas;
use psiv_frame::software::RenderResidency;
use psiv_frame::stage_plane::StagePlane;
use psiv_frame::surface::Sheet;
use psiv_frame::transitions::WIPE_RECTS;
use psiv_frame::window_plane::WindowPlane;
use psiv_frame::{HEIGHT, WIDTH};

/// Retail `z = 1` plane-A scene picture plane (strictly beneath `FieldCanvas`).
pub const PICTURE_PLANE_Z: f32 = ContentPlane::Picture.z_index() as f32;
/// Retail `z = 5` field canvas plane (map base, belts, actors, priority overlay).
pub const FIELD_PLANE_Z: f32 = ContentPlane::Field.z_index() as f32;
/// Retail `z = 25` field-layer transition cover (`Doorway`, `SceneStart`).
pub const FIELD_COVER_Z: f32 = cover_plane_z(CoverPlane::Field);
/// Retail `z = 550` unified stage plane (Title, Battle, or Cutscene+Text).
pub const STAGE_PLANE_Z: f32 = ContentPlane::Stage.z_index() as f32;
/// Retail `z = 600` scene-layer transition cover (`GameStart`, `SceneFadeIn/Out`).
pub const SCENE_COVER_Z: f32 = cover_plane_z(CoverPlane::Scene);
/// Retail `z = 1000` unified field window plane (Dialogue, Camp, Shop, etc.).
pub const WINDOW_PLANE_Z: f32 = ContentPlane::Windows.z_index() as f32;
/// One-tick field poison flash strictly above windows (`1000`) and below `display_off` (`1002`).
pub const POISON_FLASH_Z: f32 = DisplayOverlays::POISON_Z as f32;
/// Retail `z = 1002` VDP display-off backdrop fill.
pub const DISPLAY_OFF_Z: f32 = DisplayOverlays::DISPLAY_OFF_Z as f32;
/// Retail `z = 1100` above-windows cover (`TransitionKind::Screen`, `Band`).
pub const ABOVE_WINDOWS_COVER_Z: f32 = cover_plane_z(CoverPlane::AboveWindows);

/// Expanded 2D orthographic near/far range so every retail `z` in `1..=1100`
/// sits strictly inside the camera frustum (Bevy's default 2D near is `-1000`).
pub const CAMERA_NEAR: f32 = -2000.0;
pub const CAMERA_FAR: f32 = 2000.0;

/// Converts a PSIV Y-down top-left pixel coordinate `(x, y)` into Bevy's Y-up
/// 2D world space at depth `z` (paired with `Anchor::TOP_LEFT`).
#[must_use]
pub const fn psiv_top_left_to_world(x: f32, y: f32, z: f32) -> Vec3 {
    Vec3::new(x, -y, z)
}

/// Computes the Bevy Y-up world camera center for a 320x224 retail surface
/// whose PSIV Y-down top-left origin is `surface_origin`.
#[must_use]
pub const fn surface_camera_center(surface_origin: (i32, i32)) -> Vec3 {
    Vec3::new(
        surface_origin.0 as f32 + WIDTH as f32 * 0.5,
        -(surface_origin.1 as f32 + HEIGHT as f32 * 0.5),
        0.0,
    )
}

/// Maps a [`CoverPlane`] to its canonical retail z coordinate.
#[must_use]
pub const fn cover_plane_z(plane: CoverPlane) -> f32 {
    plane.z_index() as f32
}

/// Marker for the live-planes 2D orthographic display camera.
#[derive(Component)]
pub struct LivePlanesCamera;

/// Marker for the `z = 1` plane-A scene picture sprite.
#[derive(Component)]
pub struct PicturePlaneSprite;

/// Marker for the `z = 5` `FieldCanvas` sprite.
#[derive(Component)]
pub struct FieldCanvasSprite;

/// Marker for the `z = 550` `StagePlane` sprite.
#[derive(Component)]
pub struct StagePlaneSprite;

/// Marker for the `z = 1000` `WindowPlane` sprite.
#[derive(Component)]
pub struct WindowPlaneSprite;

/// Marker for one of the four reusable transition cover sprites (`0..4`).
#[derive(Component)]
pub struct TransitionCoverSprite(pub usize);

/// Pre-allocated nearest-filtered `Rgba8UnormSrgb` GPU upload images for the
/// four shared software planes.
#[derive(Resource, Clone)]
pub struct LivePlaneTextures {
    pub picture: Handle<Image>,
    pub field: Handle<Image>,
    pub stage: Handle<Image>,
    pub window: Handle<Image>,
    pub width: NonZeroU32,
    pub height: NonZeroU32,
}

impl LivePlaneTextures {
    /// Returns all four plane image handles in z-order.
    #[must_use]
    pub fn handles(&self) -> [&Handle<Image>; 4] {
        [&self.picture, &self.field, &self.stage, &self.window]
    }
}

/// Fixed entity handles for every sprite and camera spawned by the live-planes
/// display path (zero per-frame spawning or despawning).
#[derive(Resource, Clone, Copy)]
pub struct LivePlaneEntities {
    pub camera: Entity,
    pub picture: Entity,
    pub field: Entity,
    pub stage: Entity,
    pub window: Entity,
    pub transitions: [Entity; WIPE_RECTS],
}

/// Upload and stationary-skip counters across all shared planes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LivePlaneCounters {
    pub sync_passes: u64,
    pub picture_uploads: u64,
    pub field_uploads: u64,
    pub stage_uploads: u64,
    pub window_uploads: u64,
    pub skipped_uploads: u64,
}

impl LivePlaneCounters {
    /// Sum of actual CPU-to-image uploads performed across all four planes.
    #[must_use]
    pub const fn total_uploads(self) -> u64 {
        self.picture_uploads + self.field_uploads + self.stage_uploads + self.window_uploads
    }
}

/// Read-only inspection snapshot of the live Bevy camera, plane sprite
/// visibility, world/screen coordinates, z-order, and cache/upload counters.
#[derive(Debug, Clone, PartialEq)]
pub struct LivePlanesSnapshot {
    pub camera_translation: Vec3,
    pub clear_color_rgb: [u8; 3],
    pub picture_visible: bool,
    pub picture_translation: Vec3,
    pub field_visible: bool,
    pub field_translation: Vec3,
    pub stage_visible: bool,
    pub stage_translation: Vec3,
    pub window_visible: bool,
    pub window_translation: Vec3,
    pub active_transition_rects: usize,
    pub transition_z: Option<f32>,
    pub poison_flash_visible: bool,
    pub display_off_visible: bool,
    pub counters: LivePlaneCounters,
    pub title_art_loaded: bool,
    pub text_visible: bool,
    pub stage_residency: RenderResidency,
}

/// ECS resource owning `psiv_frame`'s shared live [`StagePlane`],
/// [`WindowPlane`], and [`FieldCanvas`] compositors and their upload state.
#[derive(Resource)]
pub struct LivePlanesResource {
    pub(super) stage_plane: StagePlane,
    pub(super) window_plane: WindowPlane,
    pub(super) field_canvas: FieldCanvas,
    black_ramp: Option<(CoverPlane, [u8; 256])>,
    pub(super) picture_synced: bool,
    pub(super) field_synced: bool,
    pub(super) stage_synced: bool,
    pub(super) window_synced: bool,
    pub(super) counters: LivePlaneCounters,
    pub(super) backdrop_rgb: Option<[u8; 3]>,
    pub(super) surface_origin: (i32, i32),
    pub(super) last_diagnostics: Vec<String>,
    pub(super) last_error: Option<String>,
    pub(super) needs_full_clear: bool,
}

impl LivePlanesResource {
    /// Configures [`StagePlane`], [`WindowPlane`], and [`FieldCanvas`] against
    /// the mounted pack without decoding lazy title/scene/map art prematurely.
    ///
    /// # Errors
    ///
    /// Returns an error if `StagePlane` manifest parsing fails or `WindowPlane`
    /// fails to load core dialogue/chrome sheets.
    pub fn load(dialogue: &DialogueSet, pack: &PackOverlay) -> Result<Self, String> {
        let mut stage_plane = StagePlane::new();
        let mut last_diagnostics = Vec::new();
        let stage_diag = stage_plane
            .configure_with_diagnostics(dialogue, pack)
            .map_err(|e| format!("StagePlane::configure failed: {e}"))?;
        if !stage_diag.errors.is_empty() {
            return Err(format!(
                "StagePlane::configure failed: {}",
                stage_diag.errors.join("; ")
            ));
        }
        last_diagnostics.extend(stage_diag.warnings);

        let mut window_plane = WindowPlane::default();
        let win_diag =
            window_plane.configure(dialogue, pack, |path| Sheet::read_rgba(pack, path).ok());
        if !win_diag.errors.is_empty() {
            return Err(format!(
                "WindowPlane::configure failed: {}",
                win_diag.errors.join("; ")
            ));
        }
        last_diagnostics.extend(win_diag.warnings);

        Ok(Self {
            stage_plane,
            window_plane,
            field_canvas: FieldCanvas::new(),
            black_ramp: None,
            picture_synced: false,
            field_synced: false,
            stage_synced: false,
            window_synced: false,
            counters: LivePlaneCounters::default(),
            backdrop_rgb: None,
            surface_origin: (0, 0),
            last_diagnostics,
            last_error: None,
            needs_full_clear: false,
        })
    }

    #[must_use]
    pub fn counters(&self) -> LivePlaneCounters {
        self.counters
    }

    #[must_use]
    pub fn stage_plane(&self) -> &StagePlane {
        &self.stage_plane
    }

    #[must_use]
    pub fn window_plane(&self) -> &WindowPlane {
        &self.window_plane
    }

    #[must_use]
    pub fn field_canvas(&self) -> &FieldCanvas {
        &self.field_canvas
    }

    #[must_use]
    pub fn last_diagnostics(&self) -> &[String] {
        &self.last_diagnostics
    }

    #[must_use]
    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    pub(crate) fn mark_for_reload(&mut self) {
        self.needs_full_clear = true;
    }

    pub(crate) fn take_needs_full_clear(&mut self) -> bool {
        std::mem::take(&mut self.needs_full_clear)
    }

    fn channels(&self, plane: ContentPlane) -> Option<&[u8; 256]> {
        Self::transfer(self.black_ramp.as_ref(), plane)
    }

    fn transfer(ramp: Option<&(CoverPlane, [u8; 256])>, plane: ContentPlane) -> Option<&[u8; 256]> {
        ramp.filter(|(cover, _)| cover.covers(plane))
            .map(|(_, channels)| channels)
    }

    fn set_black_ramp(&mut self, next: Option<(CoverPlane, [u8; 256])>) {
        let changed = |plane| {
            Self::transfer(self.black_ramp.as_ref(), plane) != Self::transfer(next.as_ref(), plane)
        };
        self.picture_synced &= !changed(ContentPlane::Picture);
        self.field_synced &= !changed(ContentPlane::Field);
        self.stage_synced &= !changed(ContentPlane::Stage);
        self.black_ramp = next;
    }

    /// Drops resident pixel caches across all three shared planes while keeping
    /// pack manifest/dialogue definitions configured so the next sync rebuilds
    /// cleanly from cold caches.
    pub fn invalidate_all(&mut self) {
        self.stage_plane.invalidate();
        self.window_plane.clear_transient();
        self.field_canvas.invalidate();
        self.black_ramp = None;
        self.picture_synced = false;
        self.field_synced = false;
        self.stage_synced = false;
        self.window_synced = false;
        self.backdrop_rgb = None;
    }
}

/// Allocates the four nearest-filtered `Rgba8UnormSrgb` plane images and spawns
/// the live-planes orthographic `Camera2d` plus reusable plane/overlay sprites
/// directly into `app`.
///
/// When `DisplayOutputTarget` is present, the camera renders into that shared
/// offscreen image; otherwise it targets the primary window.
///
/// # Errors
///
/// Returns [`HostError`] if `Assets<Image>` is missing or image allocation fails.
pub fn install_live_planes_display(
    app: &mut App,
    width: NonZeroU32,
    height: NonZeroU32,
) -> Result<(), HostError> {
    let textures = {
        let mut images = app
            .world_mut()
            .get_resource_mut::<Assets<Image>>()
            .ok_or(HostError::MissingResource("Assets<Image>"))?;
        LivePlaneTextures {
            picture: create_rgb_upload_image(&mut images, width, height)?,
            field: create_rgb_upload_image(&mut images, width, height)?,
            stage: create_rgb_upload_image(&mut images, width, height)?,
            window: create_rgb_upload_image(&mut images, width, height)?,
            width,
            height,
        }
    };

    let output_target = app.world().get_resource::<DisplayOutputTarget>().cloned();
    let (cam_w, cam_h) = output_target
        .as_ref()
        .map_or((width.get(), height.get()), DisplayOutputTarget::size);

    ScreenLayers::install(app);
    let entities = {
        let world = app.world_mut();
        let mut cam_entity = world.spawn((
            LivePlanesCamera,
            ScreenLayers::default(),
            Camera2d,
            bevy::camera::CompositingSpace::Srgb,
            Camera {
                order: 0,
                clear_color: ClearColorConfig::Custom(Color::BLACK),
                ..default()
            },
            Transform::from_translation(surface_camera_center((0, 0))),
            Msaa::Off,
            Tonemapping::None,
            DebandDither::Disabled,
            Projection::Orthographic(OrthographicProjection {
                near: CAMERA_NEAR,
                far: CAMERA_FAR,
                scaling_mode: ScalingMode::Fixed {
                    width: cam_w as f32,
                    height: cam_h as f32,
                },
                ..OrthographicProjection::default_2d()
            }),
        ));
        if let Some(target) = output_target.as_ref() {
            cam_entity.insert(target.render_target());
        }
        let camera = cam_entity.id();

        let picture = spawn_plane_sprite(
            world,
            PicturePlaneSprite,
            textures.picture.clone(),
            PICTURE_PLANE_Z,
        );
        let field = spawn_plane_sprite(
            world,
            FieldCanvasSprite,
            textures.field.clone(),
            FIELD_PLANE_Z,
        );
        let stage = spawn_plane_sprite(
            world,
            StagePlaneSprite,
            textures.stage.clone(),
            STAGE_PLANE_Z,
        );
        let window = spawn_plane_sprite(
            world,
            WindowPlaneSprite,
            textures.window.clone(),
            WINDOW_PLANE_Z,
        );
        let transitions = std::array::from_fn(|index| {
            spawn_color_overlay(world, TransitionCoverSprite(index), SCENE_COVER_Z)
        });
        LivePlaneEntities {
            camera,
            picture,
            field,
            stage,
            window,
            transitions,
        }
    };

    app.insert_resource(textures);
    app.insert_resource(entities);
    Ok(())
}

fn spawn_plane_sprite<M: Component>(
    world: &mut World,
    marker: M,
    image: Handle<Image>,
    z: f32,
) -> Entity {
    let mut sprite = Sprite::from_image(image);
    sprite.alpha_mode = SpriteAlphaMode::Blend;
    world
        .spawn((
            marker,
            sprite,
            Anchor::TOP_LEFT,
            Transform::from_translation(psiv_top_left_to_world(0.0, 0.0, z)),
            Visibility::Hidden,
        ))
        .id()
}

fn spawn_color_overlay<M: Component>(world: &mut World, marker: M, z: f32) -> Entity {
    let mut sprite = Sprite::from_color(Color::BLACK, Vec2::new(WIDTH as f32, HEIGHT as f32));
    sprite.alpha_mode = SpriteAlphaMode::Blend;
    world
        .spawn((
            marker,
            sprite,
            Anchor::TOP_LEFT,
            Transform::from_translation(psiv_top_left_to_world(0.0, 0.0, z)),
            Visibility::Hidden,
        ))
        .id()
}

/// Readiness gate confirming all four live-plane `Image` handles are extracted
/// into `RenderAssets<GpuImage>`.
pub(crate) fn live_plane_textures_ready(app: &App) -> Result<bool, String> {
    let textures = app.world().resource::<LivePlaneTextures>();
    Ok(textures
        .handles()
        .into_iter()
        .all(|handle| gpu_image_ready(app, handle)))
}

/// Returns `true` when at least one live-plane or overlay sprite is currently
/// visible in `world`.
#[must_use]
pub(crate) fn any_live_plane_visible(world: &World) -> bool {
    let entities = *world.resource::<LivePlaneEntities>();
    let is_visible = |id: Entity| {
        world
            .entity(id)
            .get::<Visibility>()
            .is_some_and(|vis| *vis == Visibility::Visible)
    };
    is_visible(entities.picture)
        || is_visible(entities.field)
        || is_visible(entities.stage)
        || is_visible(entities.window)
        || entities.transitions.into_iter().any(is_visible)
}

/// Settles the offscreen live-planes display once with zero simulation steps.
///
/// When every plane and overlay sprite is currently hidden (for example at
/// capture boot before the first scheduled sync or on a `vram_blanked()` tick
/// with no overlays), temporarily displays the transparent `StagePlane` sprite
/// at the active surface origin while `OffscreenDriver::prepare` compiles and
/// settles the shared 2D blend sprite pipeline, then restores its original
/// visibility and transform. This prevents `PipelineCache` from staying empty
/// on all-hidden frames and ensures subsequent settled readbacks execute a
/// single GPU pass via `OffscreenDriver::rerender_and_read_rgb24`.
pub(crate) fn prepare_live_planes_driver(
    app: &mut App,
    driver: &mut OffscreenDriver,
) -> Result<(), String> {
    if any_live_plane_visible(app.world()) {
        return driver
            .prepare(
                app,
                live_plane_textures_ready,
                crate::session_host::read_sim_clock,
            )
            .map_err(|e| e.to_string());
    }

    let (stage_entity, saved_visibility, saved_translation) = {
        let world = app.world_mut();
        let entities = *world.resource::<LivePlaneEntities>();
        let textures = world.resource::<LivePlaneTextures>().clone();
        let surface_origin = {
            let mut live = world.resource_mut::<LivePlanesResource>();
            live.stage_synced = false;
            live.surface_origin
        };
        {
            let mut images = world.resource_mut::<Assets<Image>>();
            clear_rgba8_image(
                &mut images,
                &textures.stage,
                textures.width,
                textures.height,
                [0; 4],
            )
            .map_err(|e| e.to_string())?;
        }
        let mut stage = world.entity_mut(entities.stage);
        let saved_visibility = stage
            .get::<Visibility>()
            .copied()
            .unwrap_or(Visibility::Hidden);
        let saved_translation = stage
            .get::<Transform>()
            .map_or(psiv_top_left_to_world(0.0, 0.0, STAGE_PLANE_Z), |tf| {
                tf.translation
            });
        if let Some(mut tf) = stage.get_mut::<Transform>() {
            tf.translation = psiv_top_left_to_world(
                surface_origin.0 as f32,
                surface_origin.1 as f32,
                STAGE_PLANE_Z,
            );
        }
        if let Some(mut vis) = stage.get_mut::<Visibility>() {
            *vis = Visibility::Visible;
        }
        (entities.stage, saved_visibility, saved_translation)
    };

    let result = driver
        .prepare(
            app,
            live_plane_textures_ready,
            crate::session_host::read_sim_clock,
        )
        .map_err(|e| e.to_string());

    if let Ok(mut stage) = app.world_mut().get_entity_mut(stage_entity) {
        if let Some(mut vis) = stage.get_mut::<Visibility>() {
            *vis = saved_visibility;
        }
        if let Some(mut tf) = stage.get_mut::<Transform>() {
            tf.translation = saved_translation;
        }
    }

    result
}

/// Captures a read-only inspection snapshot of the live-planes camera, sprite
/// visibility, world/screen positions, z-order, and upload counters.
#[must_use]
pub fn snapshot_live_planes(world: &World) -> LivePlanesSnapshot {
    let entities = *world.resource::<LivePlaneEntities>();
    let live = world.resource::<LivePlanesResource>();
    let read_pose = |id: Entity| -> (bool, Vec3) {
        let entity = world.entity(id);
        let visible = entity
            .get::<Visibility>()
            .is_some_and(|vis| *vis == Visibility::Visible);
        let translation = entity
            .get::<Transform>()
            .map_or(Vec3::ZERO, |tf| tf.translation);
        (visible, translation)
    };
    let camera_translation = world
        .entity(entities.camera)
        .get::<Transform>()
        .map_or(Vec3::ZERO, |tf| tf.translation);
    let (picture_visible, picture_translation) = read_pose(entities.picture);
    let (field_visible, field_translation) = read_pose(entities.field);
    let (stage_visible, stage_translation) = read_pose(entities.stage);
    let (window_visible, window_translation) = read_pose(entities.window);
    let screen = world.entity(entities.camera).get::<ScreenLayers>().unwrap();
    let [poison_flash_visible, display_off_visible] = screen.fills.map(|fill| fill.w != 0);

    let mut active_transition_rects = usize::from(screen.cover.w != 0);
    let mut transition_z = (screen.cover.w != 0).then_some(ABOVE_WINDOWS_COVER_Z);
    for entity in entities.transitions {
        let (vis, tf) = read_pose(entity);
        if vis {
            active_transition_rects += 1;
            transition_z = Some(tf.z);
        }
    }

    LivePlanesSnapshot {
        camera_translation,
        clear_color_rgb: live.backdrop_rgb.unwrap_or([0, 0, 0]),
        picture_visible,
        picture_translation,
        field_visible,
        field_translation,
        stage_visible,
        stage_translation,
        window_visible,
        window_translation,
        active_transition_rects,
        transition_z,
        poison_flash_visible,
        display_off_visible,
        counters: live.counters,
        title_art_loaded: live.stage_plane.title_art_loaded(),
        text_visible: live.stage_plane.text_visible(),
        stage_residency: live.stage_plane.residency(),
    }
}

/// Returns `true` when all four live-plane CPU image buffers are completely
/// cleared to transparent (`[0, 0, 0, 0]`) and every plane/overlay sprite is
/// hidden.
#[must_use]
pub fn live_plane_textures_are_clear(world: &World) -> bool {
    let textures = world.resource::<LivePlaneTextures>();
    let images = world.resource::<Assets<Image>>();
    let expected_len = WIDTH * HEIGHT * 4;
    let textures_clear = textures.handles().into_iter().all(|handle| {
        images
            .get(handle)
            .and_then(|image| image.data.as_deref())
            .is_some_and(|data| data.len() == expected_len && data.iter().all(|&b| b == 0))
    });
    let snap = snapshot_live_planes(world);
    textures_clear
        && !snap.picture_visible
        && !snap.field_visible
        && !snap.stage_visible
        && !snap.window_visible
        && snap.active_transition_rects == 0
        && !snap.poison_flash_visible
        && !snap.display_off_visible
}
