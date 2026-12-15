//! Mutable render-only caches and options for engine-free whole-frame
//! composition ([`super::Renderer::compose_frame`]).
//!
//! [`RenderCaches`] holds decoded pixel buffers, lazy plane compositors and
//! scratch surfaces only — never any simulation or animation clock. Dropping
//! or invalidating caches cannot alter [`PresentationState`], and hiding,
//! clearing, resetting or hot-reloading immediately drops stale resident art
//! and reusable surfaces.
//!
//! Scene panels, plane-A pictures, opening art, text-plane fonts, ending
//! credits and generic scene-window caches are delegated to
//! [`crate::stage_plane::SceneCaches`] so strict software composition and live
//! [`crate::stage_plane::StagePlane`] share one implementation.

use std::path::PathBuf;

use psiv_data::color::IndexLayout;
use psiv_data::mods::ActivePack;
use psiv_data::{DialogueSet, GameData, PackOverlay};

use crate::animation::DebugCampReceiptPin;
use crate::display::PresentationStyle;
use crate::field::FieldCanvas;
use crate::presenter::PresentationState;
use crate::scene::planes::PlaneResidency;
use crate::stage_plane::SceneCaches;

use super::{ArtError, Unsupported};

/// Render-time options for [`super::Renderer::compose_frame`].
///
/// These options affect presentation output only and never mutate
/// [`PresentationState`] or advance any observer clock.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RenderOptions {
    /// Retail vs accessibility `reduce_flashes` rendering style.
    pub style: PresentationStyle,
    /// Optional debug-only pin for the deterministic tape-22 camp receipt.
    pub debug_camp_receipt: Option<DebugCampReceiptPin>,
}

/// Snapshot of pixel buffers currently held by [`RenderCaches`] and
/// [`crate::stage_plane::StagePlane`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RenderResidency {
    pub panels: PlaneResidency,
    pub picture: PlaneResidency,
    pub opening: PlaneResidency,
    pub text: PlaneResidency,
    pub credits_active: bool,
    pub credits_bytes: usize,
    pub scene_window_tiles_loaded: bool,
    pub scene_window_portrait_loaded: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct OverlayKey {
    base_pack: PathBuf,
    root: Option<ActivePack>,
    active_packs: Vec<ActivePack>,
    patched_files: Vec<String>,
}

impl OverlayKey {
    fn from_overlay(pack: &PackOverlay) -> Self {
        Self {
            base_pack: pack.base_pack().to_path_buf(),
            root: pack.root().cloned(),
            active_packs: pack.active_packs().to_vec(),
            patched_files: pack.patched_files().to_vec(),
        }
    }
}

/// Reusable, clock-free render caches for [`super::Renderer::compose_frame`].
///
/// Owns [`FieldCanvas`] plus shared [`SceneCaches`] (`ScenePanels`,
/// `ScenePictureLayer`, `OpeningPlane`, `TextPlaneRenderer`, lazy ending
/// credits composition and lazy generic scene-window sheets). Switching to a
/// different [`PackOverlay`] or calling [`Self::invalidate`] immediately drops
/// all cached pixels and surfaces so stale layers can never survive reset,
/// hide or hot-reload.
#[derive(Default)]
pub struct RenderCaches {
    overlay_key: Option<OverlayKey>,
    pub(super) field_canvas: FieldCanvas,
    pub(super) scene: SceneCaches,
}

impl RenderCaches {
    /// Creates an empty cache that lazily registers metadata from the active
    /// pack on the first [`super::Renderer::compose_frame`] call.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers compact pack metadata (`presentation/panels.json`, opening
    /// background path and dialogue font metadata) without decoding any pixels.
    ///
    /// # Errors
    ///
    /// Returns [`ArtError`] when the pack has no dialogue set or its panel
    /// manifest is present but unreadable.
    pub fn load(data: &GameData, pack: &PackOverlay) -> Result<Self, ArtError> {
        let set = data
            .dialogue()
            .ok_or_else(|| ArtError("the pack has no dialogue set".into()))?;
        let mut caches = Self::default();
        caches.configure(&set, pack)?;
        Ok(caches)
    }

    /// Re-registers compact metadata for `(set, pack)` and drops all previously
    /// resident pixel buffers and surfaces immediately.
    ///
    /// # Errors
    ///
    /// Returns [`ArtError`] when `presentation/panels.json` exists in `pack`
    /// but fails to parse.
    pub fn configure(&mut self, set: &DialogueSet, pack: &PackOverlay) -> Result<(), ArtError> {
        self.invalidate();
        // Retry an unreadable manifest even when the overlay hasn't changed.
        self.scene.configure(set, pack)?;
        self.overlay_key = Some(OverlayKey::from_overlay(pack));
        Ok(())
    }

    /// Drops all cached map pictures, sprite strips, scene panels, scene
    /// pictures, opening art, text font, credits tiles, generic scene-window
    /// sheets and reusable surfaces (for pack/mod hot-reload or reset).
    pub fn invalidate(&mut self) {
        self.overlay_key = None;
        self.field_canvas.invalidate();
        self.scene.invalidate();
    }

    /// Registers one panel entry for synthetic/engine-free callers without
    /// decoding pixels.
    pub fn register_panel(&mut self, id: u16, path: String, layout: IndexLayout) {
        self.scene.register_panel(id, path, layout);
    }

    /// Registers one plane-A scene picture entry for synthetic/engine-free
    /// callers without decoding pixels.
    pub fn register_picture(
        &mut self,
        source: u32,
        art: (u32, u16),
        screen_pos: (i32, i32),
        path: String,
    ) {
        self.scene.register_picture(source, art, screen_pos, path);
    }

    /// Sets the opening narration background path and vertical band offset for
    /// synthetic/engine-free callers without decoding pixels.
    pub fn set_opening_background(&mut self, path: String, screen_y: i32) {
        self.scene.set_opening_background(path, screen_y);
    }

    /// Sets the pack-relative portrait path for [`crate::scene::window::SceneWindow`]
    /// draws in synthetic/engine-free tests.
    pub fn set_scene_window_portrait_path(&mut self, path: Option<String>) {
        self.scene.set_scene_window_portrait_path(path);
    }

    /// Current pixel residency across all cached planes.
    #[must_use]
    pub fn residency(&self) -> RenderResidency {
        self.scene.residency()
    }

    /// Ensures compact metadata matches `pack`; switching overlays triggers an
    /// automatic full invalidation and re-registration.
    pub(super) fn ensure_configured(
        &mut self,
        set: &DialogueSet,
        pack: &PackOverlay,
    ) -> Result<(), Unsupported> {
        let key = OverlayKey::from_overlay(pack);
        if self.overlay_key.as_ref() != Some(&key) {
            self.configure(set, pack)
                .map_err(|error| Unsupported::Art(error.0))?;
        }
        Ok(())
    }

    /// Reconciles all lazy plane caches against immutable `state` and drops
    /// hidden or cleared plane buffers immediately.
    pub(super) fn reconcile(&mut self, state: &PresentationState, credits_active: bool) {
        // `compose_frame` renders `RunText2` cells only (exposed in-flight
        // captions stay refused while lower flight planes are unmodelled), so
        // drop text-plane residency as soon as `RunText2` cells clear.
        self.scene.reconcile(state, credits_active, false, true);
    }
}
