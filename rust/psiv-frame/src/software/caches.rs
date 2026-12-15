//! Mutable render-only caches and options for engine-free whole-frame
//! composition ([`super::Renderer::compose_frame`]).
//!
//! [`RenderCaches`] holds decoded pixel buffers, lazy plane compositors and
//! scratch surfaces only — never any simulation or animation clock. Dropping
//! or invalidating caches cannot alter [`PresentationState`], and hiding,
//! clearing, resetting or hot-reloading immediately drops stale resident art
//! and reusable surfaces.

use std::path::PathBuf;
use std::sync::Arc;

use psiv_data::color::IndexLayout;
use psiv_data::mods::ActivePack;
use psiv_data::panel_manifest::PanelManifest;
use psiv_data::{DialogueSet, GameData, PRESENTATION_FILE, PackOverlay};
use psiv_runtime::EndingCreditsView;

use crate::animation::DebugCampReceiptPin;
use crate::credits::{CreditsCompositor, PIXEL_BYTES};
use crate::display::PresentationStyle;
use crate::field::FieldCanvas;
use crate::palette::CramState;
use crate::presenter::PresentationState;
use crate::scene::planes::{
    OPENING_BACKGROUND_PATH, OpeningPlane, PlaneResidency, ScenePanels, ScenePictureLayer,
};
use crate::scene::window::SceneWindow;
use crate::surface::Sheet;
use crate::text_plane::TextPlaneRenderer;
use crate::window::{Quad, WindowTiles};
use crate::{HEIGHT, Rect, WIDTH};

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

/// Snapshot of pixel buffers currently held by [`RenderCaches`].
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

struct CreditsCache {
    compositor: CreditsCompositor,
    rgba: Vec<u8>,
}

#[derive(Default)]
struct SceneWindowArtCache {
    dialogue_set: Option<DialogueSet>,
    portrait_path: Option<String>,
    window_tiles: Option<(WindowTiles, Rect)>,
    portrait: Option<Arc<Sheet>>,
}

impl SceneWindowArtCache {
    fn configure(&mut self, set: DialogueSet, portrait_path: Option<String>) {
        self.dialogue_set = Some(set);
        self.portrait_path = portrait_path;
        self.drop_loaded();
    }

    fn drop_loaded(&mut self) {
        self.window_tiles = None;
        self.portrait = None;
    }

    fn quads_for(
        &mut self,
        window: &SceneWindow,
        pack: &PackOverlay,
    ) -> Result<Vec<Quad>, Unsupported> {
        if !window.visible() && window.portrait_rect().is_none() {
            return Ok(Vec::new());
        }
        if window.visible() && !window.has_window_tiles() && self.window_tiles.is_none() {
            let set = self
                .dialogue_set
                .as_ref()
                .ok_or_else(|| Unsupported::Art("scene window dialogue set missing".into()))?;
            let strip = Sheet::read_rgba(pack, &set.window.png)
                .map_err(|error| Unsupported::Art(error.0))?;
            let rect = set.window.text_window.rect;
            let bounds = Rect::new(rect.x, rect.y, rect.width, rect.height);
            let tiles = WindowTiles::cut(&strip, set).ok_or_else(|| {
                Unsupported::Art(format!(
                    "generic scene window tiles leave {}",
                    set.window.png
                ))
            })?;
            self.window_tiles = Some((tiles, bounds));
        }
        if window.portrait_rect().is_some() && !window.has_portrait() && self.portrait.is_none() {
            let path = self.portrait_path.as_deref().ok_or_else(|| {
                Unsupported::Art("scene window portrait missing from pack".into())
            })?;
            let sheet = Sheet::read_rgba(pack, path).map_err(|error| Unsupported::Art(error.0))?;
            self.portrait = Some(Arc::new(sheet));
        }
        if window.has_window_tiles() && (window.portrait_rect().is_none() || window.has_portrait())
        {
            return Ok(window.quads());
        }
        let frame = if window.has_window_tiles() {
            None
        } else {
            self.window_tiles
                .as_ref()
                .map(|(tiles, rect)| (tiles, *rect))
        };
        let portrait = if window.has_portrait() {
            None
        } else {
            self.portrait.as_ref()
        };
        // Combine mounted art on `window` with lazily loaded fallback art when
        // one side was mounted by the caller and the other was not.
        if window.has_window_tiles() || window.has_portrait() {
            let mut out = window.quads();
            if !window.has_portrait()
                && let (Some(art), Some(rect)) = (portrait, window.portrait_rect())
            {
                Quad::tile(&mut out, art, rect);
            }
            if !window.has_window_tiles() && window.visible() {
                let mut frame_only = window.quads_with(frame, None);
                frame_only.extend(out);
                return Ok(frame_only);
            }
            return Ok(out);
        }
        Ok(window.quads_with(frame, portrait))
    }
}

/// Reusable, clock-free render caches for [`super::Renderer::compose_frame`].
///
/// Owns [`FieldCanvas`], [`ScenePanels`], [`ScenePictureLayer`],
/// [`OpeningPlane`], [`TextPlaneRenderer`], lazy ending credits composition and
/// lazy generic scene-window sheets. Switching to a different [`PackOverlay`]
/// or calling [`Self::invalidate`] immediately drops all cached pixels and
/// surfaces so stale layers can never survive reset, hide or hot-reload.
#[derive(Default)]
pub struct RenderCaches {
    overlay_key: Option<OverlayKey>,
    pub(super) field_canvas: FieldCanvas,
    pub(super) panels: ScenePanels,
    pub(super) picture: ScenePictureLayer,
    pub(super) opening: OpeningPlane,
    pub(super) opening_has_background: bool,
    pub(super) text: TextPlaneRenderer,
    credits: Option<CreditsCache>,
    scene_window_art: SceneWindowArtCache,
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
        self.panels = ScenePanels::default();
        self.picture = ScenePictureLayer::default();
        self.opening = OpeningPlane::default();
        self.opening_has_background = false;
        self.text.configure(set.clone());

        let mut portrait_path = None;
        if pack.is_file(PRESENTATION_FILE) {
            let manifest: PanelManifest = pack
                .read_json_data(PRESENTATION_FILE)
                .map_err(|error| ArtError(format!("{PRESENTATION_FILE}: {error}")))?;
            if let Some(opening) = &manifest.opening_background {
                self.opening.set_screen_y(opening.screen_y);
            }
            for panel in &manifest.panels {
                if pack.is_file(&panel.png) {
                    self.panels.register_record(panel);
                }
            }
            for picture in &manifest.scene_pictures {
                let _ = self.picture.register_record(picture);
            }
            for portrait in &manifest.portraits {
                if portrait.id == "shopkeeper_2" {
                    portrait_path = Some(portrait.png.clone());
                }
            }
        }
        if pack.is_file(OPENING_BACKGROUND_PATH) {
            self.opening
                .load_background(OPENING_BACKGROUND_PATH.to_owned());
            self.opening_has_background = true;
        }
        self.scene_window_art.configure(set.clone(), portrait_path);
        // A failed manifest read must be retried even for the same overlay.
        self.overlay_key = Some(OverlayKey::from_overlay(pack));
        Ok(())
    }

    /// Drops all cached map pictures, sprite strips, scene panels, scene
    /// pictures, opening art, text font, credits tiles, generic scene-window
    /// sheets and reusable surfaces (for pack/mod hot-reload or reset).
    pub fn invalidate(&mut self) {
        self.overlay_key = None;
        self.field_canvas.invalidate();
        self.panels.invalidate();
        self.picture.invalidate();
        self.opening.invalidate();
        self.text.invalidate();
        self.credits = None;
        self.scene_window_art.drop_loaded();
    }

    /// Registers one panel entry for synthetic/engine-free callers without
    /// decoding pixels.
    pub fn register_panel(&mut self, id: u16, path: String, layout: IndexLayout) {
        self.panels.register(id, path, layout);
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
        self.picture.register(source, art, screen_pos, path);
    }

    /// Sets the opening narration background path and vertical band offset for
    /// synthetic/engine-free callers without decoding pixels.
    pub fn set_opening_background(&mut self, path: String, screen_y: i32) {
        self.opening.set_screen_y(screen_y);
        self.opening.load_background(path);
        self.opening_has_background = true;
    }

    /// Sets the pack-relative portrait path for [`SceneWindow`] draws in
    /// synthetic/engine-free tests.
    pub fn set_scene_window_portrait_path(&mut self, path: Option<String>) {
        self.scene_window_art.portrait_path = path;
        self.scene_window_art.portrait = None;
    }

    /// Current pixel residency across all cached planes.
    #[must_use]
    pub fn residency(&self) -> RenderResidency {
        RenderResidency {
            panels: self.panels.residency(),
            picture: self.picture.residency(),
            opening: self.opening.residency(),
            text: self.text.residency(),
            credits_active: self.credits.is_some(),
            credits_bytes: self.credits.as_ref().map_or(0, |cache| cache.rgba.len()),
            scene_window_tiles_loaded: self.scene_window_art.window_tiles.is_some(),
            scene_window_portrait_loaded: self.scene_window_art.portrait.is_some(),
        }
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
        self.panels.reconcile_visible(state.panels().visible());
        self.picture.reconcile_visible(state.picture().visible());
        self.opening.reconcile_visible(state.opening_visible());
        // `compose_frame` renders `RunText2` cells only (exposed in-flight
        // captions stay refused while lower flight planes are unmodelled), so
        // drop text-plane residency as soon as `RunText2` cells clear.
        let _ = self
            .text
            .reconcile(state.text_plane(), None, Some(state.cram()));
        if !credits_active {
            self.credits = None;
        }
        if !state.draws_scene_window(credits_active) {
            self.scene_window_art.drop_loaded();
        }
    }

    /// Synchronizes the lazy ending-credits compositor and returns its opaque
    /// 320×224 RGBA8 buffer.
    pub(super) fn sync_credits(
        &mut self,
        view: &EndingCreditsView,
        data: &GameData,
        set: &DialogueSet,
        cram: &CramState,
        pack: &PackOverlay,
    ) -> Result<&[u8], Unsupported> {
        if self.credits.is_none() {
            let assets = data.ending_credits().ok_or_else(|| {
                Unsupported::Art("ending credits assets missing from pack".into())
            })?;
            let font_sheet =
                Sheet::read_rgba(pack, &set.font.png).map_err(|error| Unsupported::Art(error.0))?;
            let bounds = font_sheet.bounds();
            let width = usize::try_from(bounds.width)
                .map_err(|_| Unsupported::Art("credits font width invalid".into()))?;
            let height = usize::try_from(bounds.height)
                .map_err(|_| Unsupported::Art("credits font height invalid".into()))?;
            let compositor =
                CreditsCompositor::new(assets, &set.font, font_sheet.rgba(), width, height);
            self.credits = Some(CreditsCache {
                compositor,
                rgba: vec![0; PIXEL_BYTES],
            });
        }
        let cache = self.credits.as_mut().expect("initialized above");
        // A cache can serve different observed sessions with equal local
        // revision numbers. Keep the decoded sheets and buffer, then paint
        // from the supplied nametables and palette on each requested draw.
        debug_assert_eq!(cache.rgba.len(), WIDTH * HEIGHT * 4);
        cache
            .compositor
            .compose(view, cram.words(), &mut cache.rgba);
        Ok(&cache.rgba)
    }

    pub(super) fn scene_window_quads(
        &mut self,
        window: &SceneWindow,
        pack: &PackOverlay,
    ) -> Result<Vec<Quad>, Unsupported> {
        self.scene_window_art.quads_for(window, pack)
    }
}
