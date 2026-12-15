//! Shared scene/picture/opening/text/credits/scene-window caches and
//! 6-layer cutscene+text composition reused by both strict
//! [`crate::software::Renderer::compose_frame`] and live [`super::StagePlane`].

use std::sync::Arc;

use psiv_data::color::IndexLayout;
use psiv_data::panel_manifest::PanelManifest;
use psiv_data::{DialogueSet, GameData, PRESENTATION_FILE, PackOverlay};
use psiv_runtime::{EndingCreditsView, Session};

use crate::credits::{CreditsCompositor, PIXEL_BYTES};
use crate::display::{PresentationStyle, red_flash_color, rgba_f32_to_u8};
use crate::frame::{HEIGHT, Rect, WIDTH};
use crate::palette::CramState;
use crate::presenter::PresentationState;
use crate::scene::planes::{
    OPENING_BACKGROUND_PATH, OpeningPlane, PlaneStatus, ScenePanels, ScenePictureLayer,
};
use crate::scene::window::SceneWindow;
use crate::software::{ArtError, RenderResidency, Unsupported};
use crate::surface::{Sheet, Surface};
use crate::text_plane::TextPlaneRenderer;
use crate::window::{Quad, WindowTiles, rasterize};

use super::{HostArtSource, StagePlaneDiagnostics};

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
    window_load_failed: bool,
    portrait_load_failed: bool,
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
        self.window_load_failed = false;
        self.portrait_load_failed = false;
    }

    fn ensure_window_tiles(&mut self, source: &mut impl HostArtSource) -> Result<(), ArtError> {
        if self.window_tiles.is_some() {
            return Ok(());
        }
        let set = self
            .dialogue_set
            .as_ref()
            .ok_or_else(|| ArtError("scene window dialogue set missing".into()))?;
        let strip = source.load_sheet(&set.window.png)?;
        let rect = set.window.text_window.rect;
        let bounds = Rect::new(rect.x, rect.y, rect.width, rect.height);
        let tiles = WindowTiles::cut(&strip, set).ok_or_else(|| {
            ArtError(format!(
                "generic scene window tiles leave {}",
                set.window.png
            ))
        })?;
        self.window_tiles = Some((tiles, bounds));
        Ok(())
    }

    fn ensure_portrait(&mut self, source: &mut impl HostArtSource) -> Result<(), ArtError> {
        if self.portrait.is_some() {
            return Ok(());
        }
        let path = self
            .portrait_path
            .as_deref()
            .ok_or_else(|| ArtError("scene window portrait missing from pack".into()))?;
        let sheet = source.load_sheet(path)?;
        self.portrait = Some(Arc::new(sheet));
        Ok(())
    }

    fn assemble_quads(&self, window: &SceneWindow) -> Vec<Quad> {
        if window.has_window_tiles() && (window.portrait_rect().is_none() || window.has_portrait())
        {
            return window.quads();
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
                return frame_only;
            }
            return out;
        }
        window.quads_with(frame, portrait)
    }

    fn quads_strict(
        &mut self,
        window: &SceneWindow,
        source: &mut impl HostArtSource,
    ) -> Result<Vec<Quad>, Unsupported> {
        if !window.visible() && window.portrait_rect().is_none() {
            return Ok(Vec::new());
        }
        if window.visible() && !window.has_window_tiles() {
            self.ensure_window_tiles(source)
                .map_err(|error| Unsupported::Art(error.0))?;
        }
        if window.portrait_rect().is_some() && !window.has_portrait() {
            self.ensure_portrait(source)
                .map_err(|error| Unsupported::Art(error.0))?;
        }
        Ok(self.assemble_quads(window))
    }

    fn quads_live(
        &mut self,
        window: &SceneWindow,
        source: &mut impl HostArtSource,
        diagnostics: &mut StagePlaneDiagnostics,
    ) -> Vec<Quad> {
        if !window.visible() && window.portrait_rect().is_none() {
            return Vec::new();
        }
        if window.visible()
            && !window.has_window_tiles()
            && !self.window_load_failed
            && let Err(error) = self.ensure_window_tiles(source)
        {
            self.window_load_failed = true;
            diagnostics.push_error(format!("generic scene window: {error}"));
        }
        if window.portrait_rect().is_some()
            && !window.has_portrait()
            && !self.portrait_load_failed
            && self.portrait_path.is_some()
            && let Err(error) = self.ensure_portrait(source)
        {
            self.portrait_load_failed = true;
            diagnostics.push_error(format!("generic scene window portrait: {error}"));
        }
        self.assemble_quads(window)
    }
}

/// Shared clock-free scene/picture/opening/text/credits/scene-window caches
/// reused by both strict [`crate::software::RenderCaches`] and live
/// [`StagePlane`].
#[derive(Default)]
pub(crate) struct SceneCaches {
    pub(crate) panels: ScenePanels,
    pub(crate) picture: ScenePictureLayer,
    pub(crate) opening: OpeningPlane,
    pub(crate) opening_has_background: bool,
    pub(crate) text: TextPlaneRenderer,
    credits: Option<CreditsCache>,
    credits_load_failed: bool,
    scene_window_art: SceneWindowArtCache,
}

impl SceneCaches {
    pub(crate) fn configure(
        &mut self,
        set: &DialogueSet,
        pack: &PackOverlay,
    ) -> Result<StagePlaneDiagnostics, ArtError> {
        self.invalidate();
        self.panels = ScenePanels::default();
        self.picture = ScenePictureLayer::default();
        self.opening = OpeningPlane::default();
        self.opening_has_background = false;
        self.text.configure(set.clone());
        self.scene_window_art.configure(set.clone(), None);

        // The opening image has a fixed pack path. A malformed panel
        // manifest only deprives it of the optional screen offset.
        if pack.is_file(OPENING_BACKGROUND_PATH) {
            self.opening
                .load_background(OPENING_BACKGROUND_PATH.to_owned());
            self.opening_has_background = true;
        }
        let mut diagnostics = StagePlaneDiagnostics::default();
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
                } else {
                    diagnostics.push_error(format!(
                        "scene panel {} failed to load: {}",
                        panel.id, panel.png
                    ));
                }
            }
            for picture in &manifest.scene_pictures {
                if !self.picture.register_record(picture) {
                    diagnostics.push_error(format!("scene picture record unreadable: {picture:?}"));
                    continue;
                }
                if !pack.is_file(&picture.png) {
                    diagnostics.push_error(format!(
                        "scene picture {} failed to load: {}",
                        picture.source_rom_addr, picture.png
                    ));
                }
            }
            for portrait in &manifest.portraits {
                if portrait.id == "shopkeeper_2" {
                    portrait_path = Some(portrait.png.clone());
                }
            }
        }
        self.scene_window_art.configure(set.clone(), portrait_path);
        Ok(diagnostics)
    }

    pub(crate) fn invalidate(&mut self) {
        self.panels.invalidate();
        self.picture.invalidate();
        self.opening.invalidate();
        self.text.invalidate();
        self.credits = None;
        self.credits_load_failed = false;
        self.scene_window_art.drop_loaded();
    }

    pub(crate) fn register_panel(&mut self, id: u16, path: String, layout: IndexLayout) {
        self.panels.register(id, path, layout);
    }

    pub(crate) fn register_picture(
        &mut self,
        source: u32,
        art: (u32, u16),
        screen_pos: (i32, i32),
        path: String,
    ) {
        self.picture.register(source, art, screen_pos, path);
    }

    pub(crate) fn set_opening_background(&mut self, path: String, screen_y: i32) {
        self.opening.set_screen_y(screen_y);
        self.opening.load_background(path);
        self.opening_has_background = true;
    }

    pub(crate) fn set_scene_window_portrait_path(&mut self, path: Option<String>) {
        self.scene_window_art.portrait_path = path;
        self.scene_window_art.portrait = None;
        self.scene_window_art.portrait_load_failed = false;
    }

    pub(crate) fn residency(&self) -> RenderResidency {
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

    /// Reconcile visible layers and return the text renderer’s visibility
    /// and redraw decision, including caption ink and active palette lines.
    pub(crate) fn reconcile(
        &mut self,
        state: &PresentationState,
        credits_active: bool,
        include_flight_caption: bool,
        include_picture: bool,
    ) -> (bool, bool) {
        self.panels.reconcile_visible(state.panels().visible());
        self.picture
            .reconcile_visible(include_picture.then(|| state.picture().visible()).flatten());
        self.opening.reconcile_visible(state.opening_visible());
        let caption = include_flight_caption
            .then(|| state.flight_caption())
            .flatten();
        let text = self
            .text
            .reconcile(state.text_plane(), caption, Some(state.cram()));
        if !credits_active {
            self.credits = None;
            self.credits_load_failed = false;
        }
        if !state.draws_scene_window(credits_active) {
            self.scene_window_art.drop_loaded();
        }
        text
    }

    pub(crate) fn reconcile_hidden(&mut self) {
        self.panels.reconcile_visible(&[]);
        self.picture.reconcile_visible(None);
        self.opening.reconcile_visible(false);
        self.text.clear_residency();
        self.credits = None;
        self.credits_load_failed = false;
        self.scene_window_art.drop_loaded();
    }

    pub(crate) fn sync_credits(
        &mut self,
        view: &EndingCreditsView,
        data: &GameData,
        set: &DialogueSet,
        cram: &CramState,
        source: &mut impl HostArtSource,
    ) -> Result<&[u8], ArtError> {
        if self.credits.is_none() {
            let assets = data
                .ending_credits()
                .ok_or_else(|| ArtError("ending credits assets missing from pack".into()))?;
            let font_sheet = source.load_sheet(&set.font.png)?;
            let bounds = font_sheet.bounds();
            let width = usize::try_from(bounds.width)
                .map_err(|_| ArtError("credits font width invalid".into()))?;
            let height = usize::try_from(bounds.height)
                .map_err(|_| ArtError("credits font height invalid".into()))?;
            let compositor =
                CreditsCompositor::new(assets, &set.font, font_sheet.rgba(), width, height);
            self.credits = Some(CreditsCache {
                compositor,
                rgba: vec![0; PIXEL_BYTES],
            });
        }
        let cache = self.credits.as_mut().expect("initialized above");
        debug_assert_eq!(cache.rgba.len(), WIDTH * HEIGHT * 4);
        cache
            .compositor
            .compose(view, cram.words(), &mut cache.rgba);
        Ok(&cache.rgba)
    }
}

/// Compositing policy distinguishing strict verification (`compose_frame`)
/// from best-effort live presentation (`StagePlane`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ComposePolicy {
    Strict,
    Live,
}

/// Target surface shared between `software::compose` (`Frame`) and
/// `StagePlane` (`Surface`) so the 6-layer cutscene + text stack is authored
/// once.
pub(crate) trait CutsceneTarget {
    fn replace_opaque_rgba(&mut self, rgba: &[u8], label: &'static str) -> Result<(), Unsupported>;
    fn composite_surface(&mut self, surface: &Surface);
    fn blend_full_rgba(&mut self, rgba: [u8; 4]);
}

impl CutsceneTarget for Surface {
    fn replace_opaque_rgba(
        &mut self,
        rgba: &[u8],
        _label: &'static str,
    ) -> Result<(), Unsupported> {
        self.copy_rgba(rgba);
        Ok(())
    }

    fn composite_surface(&mut self, surface: &Surface) {
        self.composite_over(surface);
    }

    fn blend_full_rgba(&mut self, rgba: [u8; 4]) {
        self.blend_fill(rgba);
    }
}

#[derive(Debug, Default)]
pub(crate) struct CutsceneComposeOutcome {
    pub(crate) diagnostics: StagePlaneDiagnostics,
    pub(crate) drew_any: bool,
    pub(crate) text_visible: bool,
}

/// Single shared compositor for the retail `z = 550` + `z = 560` stage stack:
///
/// 1. `OpeningPlane` (opaque 320×224)
/// 2. `CreditsCompositor` (opaque 320×224)
/// 3. `ScenePanels` (transparent 320×224, DMA stack order)
/// 4. `SceneWindow` (frame then tiled portrait)
/// 5. `RedFlash` (translucent full-screen tint under `style`)
/// 6. `TextPlaneRenderer` (`RunText2` cells; plus `flight_caption` in live mode)
pub(crate) fn compose_cutscene_and_text<T: CutsceneTarget>(
    state: &PresentationState,
    caches: &mut SceneCaches,
    session: &Session,
    style: PresentationStyle,
    source: &mut impl HostArtSource,
    policy: ComposePolicy,
    target: &mut T,
) -> Result<CutsceneComposeOutcome, Unsupported> {
    let credits_view = session.runtime().ending_credits();
    let mut outcome = CutsceneComposeOutcome::default();
    let diagnostics = &mut outcome.diagnostics;

    if policy == ComposePolicy::Strict
        && let Some(&missing_id) = state.missing_visible_panels().first()
    {
        return Err(Unsupported::Art(format!(
            "scene panel {missing_id:#05x} is not decoded in the runtime pack"
        )));
    }

    // 1. `OpeningPlane` (opaque 320×224).
    if state.opening_visible() {
        if !caches.opening_has_background {
            let msg = "opening background art missing from pack";
            if policy == ComposePolicy::Strict {
                return Err(Unsupported::Art(msg.into()));
            }
            diagnostics.push_error(msg.into());
        }
        // The live opening always owns an opaque backdrop, even if the
        // image itself is absent. OpeningPlane supplies that from CRAM.
        match caches.opening.sync(Some(state.cram()), &mut *source) {
            Ok(PlaneStatus::Ready { surface, .. }) => {
                target.replace_opaque_rgba(surface.rgba(), "opening stage")?;
                outcome.drew_any = true;
            }
            Ok(PlaneStatus::Hidden) => {
                if policy == ComposePolicy::Strict {
                    return Err(Unsupported::Art("opening stage produced no pixels".into()));
                }
            }
            Err(error) => {
                if policy == ComposePolicy::Strict {
                    return Err(Unsupported::Art(error.0));
                }
                diagnostics.push_error(format!("opening background: {error}"));
            }
        }
    }

    // 2. `CreditsCompositor` (opaque 320×224).
    if let Some(view) = credits_view {
        let runtime = session.runtime();
        if policy == ComposePolicy::Strict || !caches.credits_load_failed {
            match caches.sync_credits(
                view,
                runtime.data(),
                runtime.dialogue_pack(),
                state.cram(),
                &mut *source,
            ) {
                Ok(rgba) => {
                    target.replace_opaque_rgba(rgba, "ending credits")?;
                    outcome.drew_any = true;
                }
                Err(error) => {
                    if policy == ComposePolicy::Strict {
                        return Err(Unsupported::Art(error.0));
                    }
                    caches.credits_load_failed = true;
                    diagnostics.push_error(format!("ending credits: {error}"));
                }
            }
        }
    }

    // 3. `ScenePanels` (transparent 320×224, DMA stack order).
    let visible_panels = state.panels().visible();
    if !visible_panels.is_empty() {
        if policy == ComposePolicy::Strict {
            for &id in visible_panels {
                if !caches.panels.contains(id) {
                    return Err(Unsupported::Art(format!(
                        "scene panel {id:#05x} is not registered in render caches"
                    )));
                }
            }
        }
        match caches.panels.sync(Some(state.cram()), &mut *source) {
            Ok(PlaneStatus::Ready { surface, .. }) => {
                target.composite_surface(surface);
                outcome.drew_any = true;
            }
            Ok(PlaneStatus::Hidden) => {
                if policy == ComposePolicy::Strict {
                    return Err(Unsupported::Art(
                        "visible scene panel stack produced no pixels".into(),
                    ));
                }
            }
            Err(error) => {
                if policy == ComposePolicy::Strict {
                    return Err(Unsupported::Art(error.0));
                }
                diagnostics.push_error(format!("scene panels: {error}"));
            }
        }
    }

    // 4. `SceneWindow` (frame then tiled portrait).
    if state.draws_scene_window(credits_view.is_some()) {
        let quads = match policy {
            ComposePolicy::Strict => caches
                .scene_window_art
                .quads_strict(state.scene_window(), &mut *source)?,
            ComposePolicy::Live => {
                caches
                    .scene_window_art
                    .quads_live(state.scene_window(), &mut *source, diagnostics)
            }
        };
        if !quads.is_empty() {
            let mut surface = Surface::default();
            match rasterize(&quads, &mut surface) {
                Ok(()) => {
                    target.composite_surface(&surface);
                    outcome.drew_any = true;
                }
                Err((src, dest)) => {
                    let msg = format!("scene window blit {src} at {dest} leaves its sheet");
                    if policy == ComposePolicy::Strict {
                        return Err(Unsupported::Art(msg));
                    }
                    diagnostics.push_error(msg);
                }
            }
        }
    }

    // 5. `RedFlash` (translucent full-screen tint).
    if state.red_flash().active() {
        target.blend_full_rgba(rgba_f32_to_u8(red_flash_color(style)));
        outcome.drew_any = true;
    }

    // 6. `TextPlaneRenderer` (`RunText2` cells; live mode also includes flight
    // captions, while strict mode refuses exposed flight captions).
    let caption = match policy {
        ComposePolicy::Strict => {
            if state.flight_caption().is_some() {
                return Err(Unsupported::Mode("flight"));
            }
            if state.missing_visible_text() {
                return Err(Unsupported::Art(
                    "visible plane text entry failed to resolve".into(),
                ));
            }
            None
        }
        ComposePolicy::Live => state.flight_caption(),
    };

    if state.text_plane().has_visible_content(caption) {
        match caches.text.sync(
            state.text_plane(),
            caption,
            Some(state.cram()),
            &mut *source,
        ) {
            Ok(PlaneStatus::Ready { surface, .. }) => {
                target.composite_surface(surface);
                outcome.drew_any = true;
                outcome.text_visible = true;
            }
            Ok(PlaneStatus::Hidden) => {}
            Err(error) => {
                if policy == ComposePolicy::Strict {
                    return Err(Unsupported::Art(error.0));
                }
                diagnostics.push_error(format!("text plane: {error}"));
            }
        }
    }

    Ok(outcome)
}
