//! Unified retail `z = 550` stage plane (`StagePlane`) and lazy `z = 1`
//! plane-A picture plane, plus shared scene/text/credits caches reused with
//! [`crate::software::Renderer::compose_frame`].
//!
//! All live composition borrows [`PresentationState`] and [`Session`]
//! immutably, never advancing a simulation or presentation clock. Mode
//! selection follows retail ownership:
//!
//! 1. **Title** (`session.title().is_some()`): lazy [`TitleArt`] load on first
//!    title frame, exact [`TitleSample::paint_surface`] software fade matching
//!    `TitleSample::frame`, wide-viewport blue backdrop returned via
//!    [`StageSyncOutcome::backdrop_rgb`], and immediate [`TitleArt`] drop on
//!    leaving title (`TitleEntry`, reload, or invalidation).
//! 2. **Battle** (`state.battle_active()`): draws [`PresentationState::stage`]
//!    (entry sweep, active combat, defeat-hold) reusing the surface while
//!    the presenter, stage and draw revision are unchanged.
//! 3. **Cutscene + Text**: composes the exact retail stack shared with
//!    `software::compose` (`OpeningPlane` -> `CreditsCompositor` ->
//!    `ScenePanels` -> `SceneWindow` -> `RedFlash` under [`PresentationStyle`]
//!    -> `TextPlaneRenderer` with live `flight_caption`), skipping stationary
//!    frames and dropping all resident art and surfaces immediately on hide,
//!    reset, or hot-reload.

mod caches;

pub(crate) use caches::{ComposePolicy, CutsceneTarget, SceneCaches, compose_cutscene_and_text};

use psiv_data::color::IndexLayout;
use psiv_data::{DialogueSet, PackOverlay, TITLE_PALETTE_CYCLE_FILE};
use psiv_runtime::Session;

use crate::display::PresentationStyle;
use crate::frame::Rect;
use crate::presenter::PresentationState;
use crate::scene::planes::{PlaneStatus, SceneArtSource, stage_colour};
use crate::software::{ArtError, RenderResidency};
use crate::surface::{Sheet, Surface};
use crate::text_plane::TextFontSource;
use crate::title::{TitleArt, TitlePicture, TitleSample};

/// On-demand pack/mod art decoder used by [`StagePlane`] and shared scene
/// caches.
///
/// Extends [`SceneArtSource`] (indexed/baked scene panels, plane-A pictures,
/// opening background) and [`TextFontSource`] (`RunText2` / staff / caption
/// font) with straight-alpha [`Sheet`] decoding for `TitleArt`, `SceneWindow`
/// and `CreditsCompositor`. Engine hosts (e.g. `psiv-godot`'s `PackAssets`)
/// can fall back to native image decoders for non-PNG / interlaced / WebP mod
/// images while pure-Rust callers pass `&PackOverlay`.
pub trait HostArtSource: SceneArtSource + TextFontSource {
    /// Decodes a pack or mod image into a straight-alpha RGBA8 [`Sheet`].
    fn load_sheet(&mut self, path: &str) -> Result<Sheet, ArtError>;
}

impl HostArtSource for PackOverlay {
    fn load_sheet(&mut self, path: &str) -> Result<Sheet, ArtError> {
        Sheet::read_rgba(self, path)
    }
}

impl HostArtSource for &PackOverlay {
    fn load_sheet(&mut self, path: &str) -> Result<Sheet, ArtError> {
        Sheet::read_rgba(self, path)
    }
}

impl<T: HostArtSource + ?Sized> HostArtSource for &mut T {
    fn load_sheet(&mut self, path: &str) -> Result<Sheet, ArtError> {
        (**self).load_sheet(path)
    }
}

/// Non-fatal diagnostics produced during live stage configuration or sync.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StagePlaneDiagnostics {
    pub warnings: Vec<String>,
    pub errors: Vec<String>,
}

impl StagePlaneDiagnostics {
    pub(super) fn push_error(&mut self, message: String) {
        self.errors.push(message);
    }
}

/// Result of synchronizing the unified `z = 550` stage plane.
#[derive(Debug)]
pub struct StageSyncOutcome<'a> {
    /// Upload status for the single 320×224 RGBA8 `StagePlane` texture.
    pub status: PlaneStatus<'a>,
    /// VDP backdrop clear colour: `TitleSample::backdrop_rgb()` during Title
    /// (covering wide-viewport Sega blue fade margins), or
    /// `stage_colour(Some(state.cram()))` during gameplay, battle and scenes.
    pub backdrop_rgb: [u8; 3],
    /// Whether `TextPlaneRenderer` currently has visible rendered content on
    /// the stage plane (`RunText2` cells or flight caption).
    pub text_visible: bool,
    /// Non-fatal warnings or errors encountered while resolving art.
    pub diagnostics: StagePlaneDiagnostics,
}

/// Result of synchronizing the lazy `z = 1` plane-A picture plane.
#[derive(Debug)]
pub struct PictureSyncOutcome<'a> {
    pub status: PlaneStatus<'a>,
    pub diagnostics: StagePlaneDiagnostics,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct CutsceneKey {
    opening: bool,
    credits_revision: Option<u64>,
    panels: Vec<u16>,
    draws_window: bool,
    window_visible: bool,
    portrait_rect: Option<Rect>,
    window_mounted: bool,
    portrait_mounted: bool,
    window_mounted_revision: u64,
    red_flash_style: Option<PresentationStyle>,
    palette_generations: [u64; 4],
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum StageKey {
    Title(TitleSample),
    Battle {
        stage_epoch: u64,
        draw_revision: u64,
    },
    Cutscene(CutsceneKey),
}

/// Unified live `z = 550` stage plane (Title, Battle, or Cutscene+Text) plus
/// lazy `z = 1` plane-A picture compositor.
///
/// Reuses the exact same lower compositors and `SceneCaches` as
/// [`crate::software::Renderer::compose_frame`], borrows [`PresentationState`]
/// and [`Session`] immutably (zero clock mutation), skips stationary repaints,
/// and immediately drops title/scene residency when hidden, left or reloaded.
#[derive(Default)]
pub struct StagePlane {
    presenter_id: Option<u64>,
    caches: SceneCaches,
    title_art: Option<TitleArt>,
    title_picture: Option<(TitlePicture, Surface)>,
    title_load_failed: bool,
    frame: Option<StageFrame>,
}

/// The sampled state and its pixels are invalidated together. A scene with
/// no drawable assets can cache a hidden result without retaining a surface.
struct StageFrame {
    key: StageKey,
    surface: Option<Surface>,
    text_visible: bool,
}

impl StagePlane {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers compact pack metadata (`presentation/panels.json`, opening
    /// background path, dialogue font and scene-window metadata) without
    /// decoding any pixels, dropping all previously resident art and surfaces.
    ///
    /// # Errors
    ///
    /// Returns [`ArtError`] when `presentation/panels.json` exists in `pack`
    /// but fails to parse. Even on error, dialogue text and scene-window
    /// metadata remain registered so text and title continue to work.
    pub fn configure(&mut self, set: &DialogueSet, pack: &PackOverlay) -> Result<(), ArtError> {
        self.invalidate();
        self.caches.configure(set, pack).map(|_| ())
    }

    /// Like [`Self::configure`], returning non-fatal missing-asset diagnostics
    /// alongside any manifest parse error for live host logging.
    pub fn configure_with_diagnostics(
        &mut self,
        set: &DialogueSet,
        pack: &PackOverlay,
    ) -> Result<StagePlaneDiagnostics, ArtError> {
        self.invalidate();
        self.caches.configure(set, pack)
    }

    /// Drops all cached title art, scene panels, plane-A pictures, opening
    /// art, text font, credits tiles, generic scene-window sheets and the
    /// reusable stage surface (for pack/mod hot-reload or reset).
    pub fn invalidate(&mut self) {
        self.presenter_id = None;
        self.caches.invalidate();
        self.drop_title_art();
        self.frame = None;
    }

    /// Registers one panel entry for synthetic/engine-free callers without
    /// decoding pixels.
    pub fn register_panel(&mut self, id: u16, path: String, layout: IndexLayout) {
        self.caches.register_panel(id, path, layout);
        self.frame = None;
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
        self.caches.register_picture(source, art, screen_pos, path);
    }

    /// Sets the opening narration background path and vertical band offset for
    /// synthetic/engine-free callers without decoding pixels.
    pub fn set_opening_background(&mut self, path: String, screen_y: i32) {
        self.caches.set_opening_background(path, screen_y);
        self.frame = None;
    }

    /// Sets the pack-relative portrait path for [`SceneWindow`](crate::scene::window::SceneWindow) draws in
    /// synthetic/engine-free tests.
    pub fn set_scene_window_portrait_path(&mut self, path: Option<String>) {
        self.caches.set_scene_window_portrait_path(path);
        self.frame = None;
    }

    /// Current pixel residency across all scene/text/credits/window sub-caches.
    #[must_use]
    pub fn residency(&self) -> RenderResidency {
        self.caches.residency()
    }

    /// Whether lazy [`TitleArt`] is currently resident in memory.
    #[must_use]
    pub fn title_art_loaded(&self) -> bool {
        self.title_art.is_some()
    }

    /// Whether the reusable 320×224 stage output surface is currently allocated.
    #[must_use]
    pub fn has_stage_surface(&self) -> bool {
        self.stage_surface().is_some()
    }

    /// Whether `TextPlaneRenderer` drew visible content in the last stage sync.
    #[must_use]
    pub fn text_visible(&self) -> bool {
        self.frame.as_ref().is_some_and(|frame| frame.text_visible)
    }

    /// Raw 320×224 RGBA8 bytes of the current composed stage surface, or empty
    /// while hidden (for GPU upload-match probes).
    #[must_use]
    pub fn rgba(&self) -> &[u8] {
        self.stage_surface().map_or(&[], Surface::rgba)
    }

    fn stage_surface(&self) -> Option<&Surface> {
        self.frame.as_ref()?.surface.as_ref()
    }

    // A replacement presenter can have exactly the same draw revisions as
    // the previous one. Drop all of its retained surfaces before either sync.
    fn bind(&mut self, state: &PresentationState) {
        let id = state.presenter_id();
        if self.presenter_id.is_some_and(|prior| prior != id) {
            self.invalidate();
        }
        self.presenter_id = Some(id);
    }

    fn has_key(&self, key: &StageKey) -> bool {
        self.frame.as_ref().is_some_and(|frame| frame.key == *key)
    }

    fn take_surface(&mut self) -> Surface {
        self.frame
            .take()
            .and_then(|frame| frame.surface)
            .unwrap_or_default()
    }

    fn outcome(
        &self,
        changed: bool,
        backdrop_rgb: [u8; 3],
        diagnostics: StagePlaneDiagnostics,
    ) -> StageSyncOutcome<'_> {
        let status = match self.stage_surface() {
            Some(surface) => PlaneStatus::Ready { surface, changed },
            None => PlaneStatus::Hidden,
        };
        StageSyncOutcome {
            status,
            backdrop_rgb,
            text_visible: self.text_visible(),
            diagnostics,
        }
    }

    fn hide(
        &mut self,
        backdrop_rgb: [u8; 3],
        diagnostics: StagePlaneDiagnostics,
    ) -> StageSyncOutcome<'_> {
        self.frame = None;
        self.outcome(false, backdrop_rgb, diagnostics)
    }

    /// Synchronizes the lazy `z = 1` plane-A picture plane from immutable
    /// `&PresentationState` and `&Session`, hiding and dropping picture
    /// residency whenever [`PresentationState::hides_field_plane`] is true.
    pub fn sync_picture(
        &mut self,
        state: &PresentationState,
        session: &Session,
        source: &mut impl HostArtSource,
    ) -> PictureSyncOutcome<'_> {
        self.bind(state);
        let mut diagnostics = StagePlaneDiagnostics::default();
        let visible = (!state.hides_field_plane(session))
            .then(|| state.picture().visible())
            .flatten();
        self.caches.picture.reconcile_visible(visible);
        if visible.is_none() {
            return PictureSyncOutcome {
                status: PlaneStatus::Hidden,
                diagnostics,
            };
        }
        match self.caches.picture.sync(Some(state.cram()), source) {
            Ok(status) => PictureSyncOutcome {
                status,
                diagnostics,
            },
            Err(error) => {
                diagnostics.push_error(format!("scene picture: {error}"));
                PictureSyncOutcome {
                    status: PlaneStatus::Hidden,
                    diagnostics,
                }
            }
        }
    }

    /// Synchronizes the unified `z = 550` stage plane from immutable
    /// `&PresentationState` and `&Session`, handling Title, Battle, and
    /// Cutscene+Text without advancing any clock.
    pub fn sync_stage(
        &mut self,
        state: &PresentationState,
        session: &Session,
        style: PresentationStyle,
        pack: &PackOverlay,
        source: &mut impl HostArtSource,
    ) -> StageSyncOutcome<'_> {
        self.bind(state);
        // 1. Title mode (`session.title().is_some()`).
        if let Some(view) = session.title() {
            return self.sync_title(&view, session, pack, source);
        }

        // Left title: drop lazy TitleArt immediately.
        self.drop_title_art();
        let backdrop_rgb = stage_colour(Some(state.cram()));

        // 2. Battle mode (`state.battle_active()`).
        if state.battle_active() {
            return self.sync_battle(state, backdrop_rgb);
        }

        // 3. Cutscene + Text mode.
        self.sync_cutscene(state, session, style, source, backdrop_rgb)
    }

    fn drop_title_art(&mut self) {
        self.title_art = None;
        self.title_picture = None;
        self.title_load_failed = false;
    }

    fn sync_title(
        &mut self,
        view: &psiv_runtime::TitleView,
        session: &Session,
        pack: &PackOverlay,
        source: &mut impl HostArtSource,
    ) -> StageSyncOutcome<'_> {
        self.caches.reconcile_hidden();
        let mut diagnostics = StagePlaneDiagnostics::default();

        if self.title_load_failed {
            return self.hide([0; 3], diagnostics);
        }
        if self.title_art.is_none() {
            let runtime = session.runtime();
            let data = runtime.data();
            let Some(cycle) = data.title_palette_cycle() else {
                diagnostics.push_error(format!(
                    "title: CRAM replay manifest missing: {TITLE_PALETTE_CYCLE_FILE}; rebuild the pack"
                ));
                self.title_load_failed = true;
                return self.hide([0; 3], diagnostics);
            };
            match TitleArt::load(
                pack,
                runtime.dialogue_pack(),
                cycle,
                data.sound_test(),
                |path| source.load_sheet(path),
            ) {
                Ok(art) => self.title_art = Some(art),
                Err(error) => {
                    diagnostics.push_error(format!("title: {error}"));
                    self.title_load_failed = true;
                    return self.hide([0; 3], diagnostics);
                }
            }
        }

        let art = self.title_art.as_ref().expect("loaded above");
        let sample = art.sample(view);
        let backdrop_rgb = sample.backdrop_rgb();
        let key = StageKey::Title(sample);
        if self.has_key(&key) {
            return self.outcome(false, backdrop_rgb, diagnostics);
        }

        // Reuse the foreground plane across consecutive Sega fade ticks when
        // only `fade_tick` changed.
        let need_fg = self
            .title_picture
            .as_ref()
            .is_none_or(|(pic, _)| *pic != sample.picture);
        if need_fg {
            match art.draw(sample.picture) {
                Ok(plane) => self.title_picture = Some((sample.picture, plane)),
                Err(error) => {
                    diagnostics.push_error(format!("title: {error}"));
                    self.title_picture = None;
                    return self.hide(backdrop_rgb, diagnostics);
                }
            }
        }

        let mut surface = self.take_surface();
        let (_, fg) = self.title_picture.as_ref().expect("drawn above");
        sample.paint_surface(fg, &mut surface);
        self.frame = Some(StageFrame {
            key,
            surface: Some(surface),
            text_visible: false,
        });
        self.outcome(true, backdrop_rgb, diagnostics)
    }

    fn sync_battle(
        &mut self,
        state: &PresentationState,
        backdrop_rgb: [u8; 3],
    ) -> StageSyncOutcome<'_> {
        self.caches.reconcile_hidden();
        let mut diagnostics = StagePlaneDiagnostics::default();
        let stage = state.stage();
        if !stage.drawable() {
            return self.hide(backdrop_rgb, diagnostics);
        }
        let key = StageKey::Battle {
            stage_epoch: state.stage_epoch(),
            draw_revision: stage.draw_revision(),
        };
        if self.has_key(&key) {
            return self.outcome(false, backdrop_rgb, diagnostics);
        }

        let mut surface = self.take_surface();
        if let Err(error) = stage.draw(&mut surface) {
            diagnostics.push_error(format!("battle: {error}"));
            return self.hide(backdrop_rgb, diagnostics);
        }
        self.frame = Some(StageFrame {
            key,
            surface: Some(surface),
            text_visible: false,
        });
        self.outcome(true, backdrop_rgb, diagnostics)
    }

    fn sync_cutscene(
        &mut self,
        state: &PresentationState,
        session: &Session,
        style: PresentationStyle,
        source: &mut impl HostArtSource,
        backdrop_rgb: [u8; 3],
    ) -> StageSyncOutcome<'_> {
        let credits_view = session.runtime().ending_credits();
        let credits_active = credits_view.is_some();
        let (text_active, text_dirty) = self.caches.reconcile(
            state,
            credits_active,
            true,
            !state.hides_field_plane(session),
        );
        let mut diagnostics = StagePlaneDiagnostics::default();

        let opening = state.opening_visible();
        let panels = state.panels().visible();
        let draws_window = state.draws_scene_window(credits_active);
        let red_flash = state.red_flash().active();
        if !(opening
            || credits_active
            || !panels.is_empty()
            || draws_window
            || red_flash
            || text_active)
        {
            return self.hide(backdrop_rgb, diagnostics);
        }

        let window = state.scene_window();
        let cram = state.cram();
        let key = StageKey::Cutscene(CutsceneKey {
            opening,
            credits_revision: credits_view.map(|view| view.revision),
            panels: panels.to_vec(),
            draws_window,
            window_visible: window.visible(),
            portrait_rect: window.portrait_rect(),
            window_mounted: window.has_window_tiles(),
            portrait_mounted: window.has_portrait(),
            window_mounted_revision: window.mounted_revision(),
            red_flash_style: red_flash.then_some(style),
            // The opening image and credits use a full plane. Other scene
            // panels use only the palette lines selected by their art tiles.
            // Text has its own ink-aware redraw decision from reconcile().
            palette_generations: if opening || credits_active {
                std::array::from_fn(|i| cram.line_generation(i))
            } else {
                self.caches.panels.palette_generations(cram)
            },
        });
        if !text_dirty && self.has_key(&key) {
            return self.outcome(false, backdrop_rgb, diagnostics);
        }

        let mut surface = self.take_surface();
        surface.clear();
        let composed = match compose_cutscene_and_text(
            state,
            &mut self.caches,
            session,
            style,
            source,
            ComposePolicy::Live,
            &mut surface,
        ) {
            Ok(composed) => composed,
            Err(error) => {
                diagnostics.push_error(format!("scene: {error}"));
                return self.hide(backdrop_rgb, diagnostics);
            }
        };
        self.frame = Some(StageFrame {
            key,
            surface: composed.drew_any.then_some(surface),
            text_visible: composed.text_visible,
        });
        self.outcome(true, backdrop_rgb, composed.diagnostics)
    }
}
