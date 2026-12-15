//! Permanent viewport-aware, cached, reusable software field canvas.
//!
//! Draws the field's map base, conveyor belts, ordinary actors (party,
//! followers, vehicles, map objects, barrier beams, and — with observed scene
//! visuals — temporary objects, rewritten NPCs and Eclipse Torch flames) and
//! priority overlay into a reusable RGBA8 + conservative-coverage buffer.
//!
//! Accepts integer map-space origins and viewport dimensions from `1x1` up to
//! `416x241` (`320x224` native retail, up to `416x241` for 16:9 widescreen plus
//! 16-pixel smooth-camera interpolation guard), reusing the shared
//! map/belt/sprite/order rasterization core without duplicating rendering logic
//! or doing full-map work on stationary or camera-panned frames.

mod atlas;
mod budget;
mod cache;
mod inspect;
mod live;
mod picture;
mod plane;

use self::live::History;

pub use self::budget::{FieldCanvasAccounting, FieldCanvasBudget};
pub use self::inspect::{FieldSpriteLookup, FieldSpriteSelector, FieldSpriteSnapshot};

use std::path::PathBuf;

use psiv_core::CameraEdges;
use psiv_data::{PRESENTATION_FILE, PackOverlay};
use psiv_runtime::Session;

use self::budget::StripCache;
use self::cache::{CachedMap, MapCounters, PackIdentity, ensure_map};
use self::plane::RgbaPlane;
use super::actors::TemporarySheets;
use super::strips::{SpritePass, SpritePixel, compose_sprites_into};
use super::{
    FieldSprite, FieldSpriteOrder, RenderMode, SceneContext, SpritePlan, SpriteViewport,
    sprites_in_viewport_with_gate,
};
use crate::animation::{AnimatedField, DebugCampReceiptPin, FieldAnimation};
use crate::frame::{Coverage, Frame, HEIGHT, Layer, Rect, WIDTH};
use crate::map::{
    MAP_COLOURS, TileBlit, field_map_effect_gap, field_map_effect_refusal, field_map_refusal,
};
use crate::scene::SceneVisuals;
use crate::software::{FieldLayerGate, Unsupported, refuse_field_layer_with_gate};

/// Integer viewport rectangle in map pixels rendered by [`FieldCanvas`].
///
/// Native retail draws use [`Self::native`] (`320x224`). Widescreen and
/// smooth-camera presentation can request up to [`Self::MAX_WIDTH`]x[`Self::MAX_HEIGHT`]
/// (`416x241`) so the host positions the uploaded texture at `origin` while
/// smoothly interpolating its presentation camera across a legal step inside
/// the guard border.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FieldViewport {
    origin: (i32, i32),
    width: usize,
    height: usize,
}

impl FieldViewport {
    /// Maximum supported canvas width (`ceil(224 * 16/9) + 1 + 16`: fractional
    /// 16:9 widescreen span plus 16-pixel smooth-camera interpolation guard).
    pub const MAX_WIDTH: usize = 416;
    /// Maximum supported canvas height (`224 + 1 + 16`: fractional vertical
    /// span plus 16-pixel smooth-camera interpolation guard).
    pub const MAX_HEIGHT: usize = 241;

    /// Constructs a validated viewport at map-pixel `origin`, refusing zero
    /// dimensions or sizes past `416x241`.
    #[must_use]
    pub const fn new(origin: (i32, i32), width: usize, height: usize) -> Option<Self> {
        if width == 0 || height == 0 || width > Self::MAX_WIDTH || height > Self::MAX_HEIGHT {
            return None;
        }
        Some(Self {
            origin,
            width,
            height,
        })
    }

    /// The native `320x224` retail viewport anchored at `origin`.
    #[must_use]
    pub const fn native(origin: (i32, i32)) -> Self {
        Self {
            origin,
            width: WIDTH,
            height: HEIGHT,
        }
    }

    /// The native `320x224` viewport anchored at `session`'s current camera.
    #[must_use]
    pub fn for_session(session: &Session) -> Self {
        Self::native(session.runtime().camera().position())
    }

    /// Integer map-pixel coordinate of canvas pixel `(0, 0)`.
    #[must_use]
    pub const fn origin(self) -> (i32, i32) {
        self.origin
    }

    #[must_use]
    pub const fn width(self) -> usize {
        self.width
    }

    #[must_use]
    pub const fn height(self) -> usize {
        self.height
    }

    /// Canvas-space rectangle `(0, 0, width, height)`.
    #[must_use]
    pub const fn bounds(self) -> Rect {
        Rect::new(0, 0, self.width as i32, self.height as i32)
    }

    const fn sprite_viewport(self) -> SpriteViewport {
        SpriteViewport {
            origin: self.origin,
            width: self.width,
            height: self.height,
        }
    }
}

/// Outcome of one [`FieldCanvas`] render call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FieldRender {
    /// Viewport the canvas currently holds.
    pub viewport: FieldViewport,
    /// `true` when the RGBA8 buffer changed; `false` on a stationary cache hit
    /// so a client can skip uploading the texture to the GPU.
    pub redrawn: bool,
}

/// Residency, byte footprint and reuse counters for diagnostics and cache tests.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FieldCanvasStats {
    pub cached_map_id: Option<u16>,
    pub cached_map_pictures: usize,
    pub cached_map_bytes: usize,
    pub cached_strips: usize,
    pub cached_strip_bytes: usize,
    pub buffer_bytes: usize,
    pub map_decodes: u64,
    pub strip_decodes: u64,
    pub base_redraws: u64,
    pub frame_redraws: u64,
    pub frame_reuses: u64,
    pub invalidations: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct BaseCacheKey {
    map_generation: u64,
    base_frame: u8,
    belt_generation: u64,
    belt_blits: Vec<TileBlit>,
    viewport: FieldViewport,
    edges: CameraEdges,
    map_palette: Option<[u16; MAP_COLOURS]>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FrameCacheKey {
    mode: RenderMode,
    gate: FieldLayerGate,
    map_visible: bool,
    strict_coverage: bool,
    cram_live: bool,
    base: Option<BaseCacheKey>,
    over_frame: Option<u8>,
    over_palette: Option<[u16; MAP_COLOURS]>,
    sprites: Vec<FieldSprite>,
    order: Option<FieldSpriteOrder>,
    sprite_palette: [Option<[u16; 16]>; 4],
    strip_generation: u64,
}

struct CachedTemporarySheets {
    resolved: Option<PathBuf>,
    sheets: TemporarySheets,
}

struct RenderRequest<'a> {
    session: &'a Session,
    pack: &'a PackOverlay,
    history: History<'a>,
    debug_camp_receipt: Option<DebugCampReceiptPin>,
    scene_visuals: Option<&'a SceneVisuals>,
    viewport: FieldViewport,
    mode: RenderMode,
    gate: FieldLayerGate,
}

/// Reusable, cached, viewport-aware software renderer for the field layer
/// (map base, conveyor belts, ordinary actors and priority overlay).
///
/// Retains the active map's decoded pictures, lazily decoded sprite strips,
/// cached viewport base snapshot and reusable RGBA8/coverage scratch buffers
/// across frames so stationary frames do zero pixel work and camera pans never
/// decode or transform the whole map. Switching to a different [`PackOverlay`]
/// (different root, active overlays, overlay order or resolved assets) drops
/// stale pack caches automatically; in-place edits to the same files on disk
/// require [`Self::invalidate`]. Any refused render clears the presented frame
/// so stale pixels can never be compared or uploaded.
pub struct FieldCanvas {
    budget: FieldCanvasBudget,
    pack_identity: Option<PackIdentity>,
    map: Option<CachedMap>,
    strips: StripCache,
    temporary_sheets: Option<CachedTemporarySheets>,
    next_generation: u64,
    base_plane: RgbaPlane,
    last_base_key: Option<BaseCacheKey>,
    plane: RgbaPlane,
    last_frame_key: Option<FrameCacheKey>,
    viewport: Option<FieldViewport>,
    map_visible: bool,
    last_sprites: Vec<FieldSprite>,
    sprite_pixels: Vec<SpritePixel>,
    map_decodes: u64,
    map_frame_evictions: u64,
    window_reloads: u64,
    base_redraws: u64,
    frame_redraws: u64,
    frame_reuses: u64,
    invalidations: u64,
}

impl Default for FieldCanvas {
    fn default() -> Self {
        Self::new()
    }
}

impl FieldCanvas {
    #[must_use]
    pub fn new() -> Self {
        Self::with_budget(FieldCanvasBudget::DEFAULT).expect("default budget is valid")
    }

    /// Constructs a [`FieldCanvas`] enforcing an explicit [`FieldCanvasBudget`],
    /// returning `None` if the budget cannot hold one active map pair.
    #[must_use]
    pub fn with_budget(budget: FieldCanvasBudget) -> Option<Self> {
        if !budget.is_valid() {
            return None;
        }
        Some(Self {
            budget,
            pack_identity: None,
            map: None,
            strips: StripCache::default(),
            temporary_sheets: None,
            next_generation: 0,
            base_plane: RgbaPlane::default(),
            last_base_key: None,
            plane: RgbaPlane::default(),
            last_frame_key: None,
            viewport: None,
            map_visible: false,
            last_sprites: Vec::new(),
            sprite_pixels: Vec::new(),
            map_decodes: 0,
            map_frame_evictions: 0,
            window_reloads: 0,
            base_redraws: 0,
            frame_redraws: 0,
            frame_reuses: 0,
            invalidations: 0,
        })
    }

    /// Explicit memory and entry ceilings enforced by this canvas's caches.
    #[must_use]
    pub const fn budget(&self) -> FieldCanvasBudget {
        self.budget
    }

    /// Drops all cached map pictures, sprite strips, temporary sheets, base
    /// snapshot and rendered frame (for mod/pack hot-reload).
    pub fn invalidate(&mut self) {
        self.pack_identity = None;
        self.clear_pack_caches();
        self.invalidations += 1;
    }

    fn clear_pack_caches(&mut self) {
        self.map = None;
        self.strips.clear();
        self.temporary_sheets = None;
        self.last_base_key = None;
        self.base_plane.clear_and_shrink();
        self.sprite_pixels.clear();
        self.sprite_pixels.shrink_to_fit();
        self.next_generation += 1;
        self.clear_frame();
        self.plane.clear_and_shrink();
    }

    /// Clears the currently presented RGBA8/coverage frame and sprite list
    /// while keeping decoded map/strip pack caches warm.
    pub fn clear_frame(&mut self) {
        self.plane.clear_empty();
        self.last_frame_key = None;
        self.viewport = None;
        self.map_visible = false;
        self.last_sprites.clear();
    }

    /// Renders a snapshot-only field (counterpart of [`crate::field::field_layer`])
    /// into `viewport`.
    ///
    /// # Errors
    ///
    /// Preserves all strict map, sprite, art and wrapping refusals; clears the
    /// presented frame on any error.
    pub fn render_session(
        &mut self,
        session: &Session,
        pack: &PackOverlay,
        viewport: FieldViewport,
    ) -> Result<FieldRender, Unsupported> {
        self.render_guarded(RenderRequest {
            session,
            pack,
            history: History::Sampled(None),
            debug_camp_receipt: None,
            scene_visuals: None,
            viewport,
            mode: RenderMode::Strict,
            gate: FieldLayerGate::Standard,
        })
    }

    /// Renders an observed field with sprite playback history (counterpart of
    /// [`AnimatedField::field_layer`]) into `viewport`.
    ///
    /// # Errors
    ///
    /// Preserves all strict map, sprite, art and wrapping refusals; clears the
    /// presented frame on any error.
    pub fn render_observed(
        &mut self,
        field: &AnimatedField<'_>,
        pack: &PackOverlay,
        viewport: FieldViewport,
    ) -> Result<FieldRender, Unsupported> {
        self.render_guarded(RenderRequest {
            session: field.session,
            pack,
            history: History::Sampled(Some(field.animation)),
            debug_camp_receipt: field.debug_camp_receipt,
            scene_visuals: None,
            viewport,
            mode: RenderMode::Strict,
            gate: FieldLayerGate::Standard,
        })
    }

    /// Renders an observed field with accumulated [`SceneVisuals`] and packed
    /// temporary sheets (counterpart of [`AnimatedField::field_layer_with_scene`])
    /// into `viewport`.
    ///
    /// # Errors
    ///
    /// Preserves all strict scene, map, sprite, art and wrapping refusals;
    /// clears the presented frame on any error.
    pub fn render_observed_with_scene(
        &mut self,
        field: &AnimatedField<'_>,
        scene: &SceneVisuals,
        pack: &PackOverlay,
        viewport: FieldViewport,
    ) -> Result<FieldRender, Unsupported> {
        self.render_guarded(RenderRequest {
            session: field.session,
            pack,
            history: History::Sampled(Some(field.animation)),
            debug_camp_receipt: field.debug_camp_receipt,
            scene_visuals: Some(scene),
            viewport,
            mode: RenderMode::Strict,
            gate: FieldLayerGate::Standard,
        })
    }

    /// Renders the `z = 5` field plane for whole-frame composition
    /// ([`crate::software::Renderer::compose_frame`]): allows active scenes,
    /// blanked maps (sprites only) and observed character visibility hides
    /// while enforcing all strict map-effect, camera, art, history and
    /// wrapping refusals and preserving conservative per-pixel coverage.
    pub(crate) fn render_whole_frame(
        &mut self,
        field: &AnimatedField<'_>,
        scene: &SceneVisuals,
        pack: &PackOverlay,
        viewport: FieldViewport,
        picture_visible: bool,
    ) -> Result<FieldRender, Unsupported> {
        self.render_guarded(RenderRequest {
            session: field.session,
            pack,
            history: History::Sampled(Some(field.animation)),
            debug_camp_receipt: field.debug_camp_receipt,
            scene_visuals: Some(scene),
            viewport,
            mode: RenderMode::Strict,
            gate: FieldLayerGate::WholeFrame { picture_visible },
        })
    }

    /// Draw the native field over the already composed lower planes. The
    /// rasterizer records unknown pixels as it draws, including ambiguous
    /// sprite overlaps and unavailable frames. A later opaque tile can hide
    /// them, so compositing never needs to scan the sprite list again.
    pub(crate) fn composite_onto_frame(&self, frame: &mut Frame) {
        self.plane.composite(frame);
    }

    /// Renders the live retained field presentation behind active scenes, full
    /// scene covers, temporary actors and interrupted/faulted scenes into
    /// `viewport`, sharing visibility, blanking and temporary-actor decisions
    /// with the Godot shell via [`SceneVisuals`].
    ///
    /// Unlike [`Self::render_observed_with_scene`], active scenes, panel
    /// cutscenes, battle-entry covers, blanked displays/VRAM/planes, character
    /// visibility hides, faulted scenes, fallback/absent temporary actors,
    /// unlined indexed sprite strips on a live palette, unmodeled map effects
    /// (`Tunnels`, `Scroll`, unsupported updates, unresolved layout writes,
    /// undecoded effect entries) and split/mismatched FG/BG camera planes keep
    /// updating the RGBA8 presentation buffer (`rgba`/`pixel_rgba`) on the
    /// active camera plane while withholding strict verification coverage
    /// (`covered`/`pixel`/`to_layer`). When the session returns to an ordinary
    /// verifiable field, full pixel coverage resumes and matches
    /// [`Self::render_observed_with_scene`].
    ///
    /// # Errors
    ///
    /// Still refuses non-field modes, empty wrapping active-plane extents, art
    /// errors, wrapping geometry/aliasing refusals and unobserved or
    /// out-of-sync scene history; clears the presented frame on any error.
    pub fn render_presentation(
        &mut self,
        field: &AnimatedField<'_>,
        scene: &SceneVisuals,
        pack: &PackOverlay,
        viewport: FieldViewport,
    ) -> Result<FieldRender, Unsupported> {
        self.render_guarded(RenderRequest {
            session: field.session,
            pack,
            history: History::Sampled(Some(field.animation)),
            debug_camp_receipt: field.debug_camp_receipt,
            scene_visuals: Some(scene),
            viewport,
            mode: RenderMode::Presentation,
            gate: FieldLayerGate::Standard,
        })
    }

    fn render_guarded(&mut self, request: RenderRequest<'_>) -> Result<FieldRender, Unsupported> {
        match self.render_inner(&request) {
            Ok(outcome) => Ok(outcome),
            Err(error) => {
                self.clear_frame();
                self.strips.evict_all_to_budget(self.budget);
                Err(error)
            }
        }
    }

    fn render_inner(&mut self, request: &RenderRequest<'_>) -> Result<FieldRender, Unsupported> {
        let &RenderRequest {
            session,
            pack,
            ref history,
            debug_camp_receipt,
            scene_visuals,
            viewport,
            mode,
            gate,
        } = request;
        let animation = history.animation();
        let map_visible = scene_visuals.is_none_or(SceneVisuals::map_visible);
        let (overlay_cover, effect_gap) = match (mode, gate) {
            (RenderMode::Strict, FieldLayerGate::WholeFrame { .. }) => {
                refuse_field_layer_with_gate(session, animation, gate)?;
                if map_visible {
                    field_map_effect_refusal(session.runtime())?;
                }
                (false, false)
            }
            (RenderMode::Strict, _) => {
                field_map_refusal(session, animation)?;
                (false, false)
            }
            (RenderMode::Presentation, _) => {
                let cover = mode.has_overlay(session, animation)?;
                let gap = field_map_effect_gap(session.runtime())?;
                (cover, gap)
            }
        };
        if self
            .pack_identity
            .as_ref()
            .is_none_or(|identity| !identity.matches(pack))
        {
            self.clear_pack_caches();
            self.pack_identity = Some(PackIdentity::from_overlay(pack));
        }
        let runtime = session.runtime();
        let cram = runtime.cram();
        let map_words: [u16; MAP_COLOURS] = cram.words[..MAP_COLOURS]
            .try_into()
            .expect("PALETTE_WORDS >= MAP_COLOURS");
        let (ensured, base_size, base_key, over_frame, over_palette, edges) =
            if map_visible || !gate.composes_scene() {
                let mut counters = MapCounters {
                    map_decodes: &mut self.map_decodes,
                    map_frame_evictions: &mut self.map_frame_evictions,
                    window_reloads: &mut self.window_reloads,
                };
                let ensured = ensure_map(
                    &mut self.map,
                    &mut self.next_generation,
                    runtime,
                    pack,
                    viewport,
                    self.budget,
                    &mut counters,
                )?;
                let active = self.map.as_ref().expect("cached map ensured").active(
                    ensured.base_frame,
                    ensured.over_frame,
                    ensured.transient_belts.as_ref(),
                );
                let base_size = (active.base.width(), active.base.height());
                let base_uses_cram = active.base.is_indexed()
                    || active
                        .belt_atlas
                        .is_some_and(|atlas| !active.belt_blits.is_empty() && atlas.is_indexed());
                let base_key = BaseCacheKey {
                    map_generation: active.generation,
                    base_frame: active.base_frame,
                    belt_generation: active.belt_generation,
                    belt_blits: active.belt_blits.to_vec(),
                    viewport,
                    edges: active.edges,
                    map_palette: base_uses_cram.then_some(map_words),
                };
                let over_frame = active.over_frame;
                let over_palette = active
                    .over
                    .filter(|over| over.is_indexed())
                    .map(|_| map_words);
                let edges = active.edges;
                (
                    Some(ensured),
                    base_size,
                    Some(base_key),
                    over_frame,
                    over_palette,
                    edges,
                )
            } else {
                let edges = runtime
                    .camera()
                    .bounds_on(runtime.camera().active_plane())
                    .edges;
                (None, (0, 0), None, None, None, edges)
            };

        if scene_visuals.is_some() {
            let resolved = pack.resolve_asset(PRESENTATION_FILE);
            if self
                .temporary_sheets
                .as_ref()
                .is_none_or(|cached| cached.resolved != resolved)
            {
                self.temporary_sheets = Some(CachedTemporarySheets {
                    resolved,
                    sheets: TemporarySheets::load(pack)?,
                });
            }
        }
        let temp_sheets = scene_visuals
            .and(self.temporary_sheets.as_ref())
            .map(|cached| &cached.sheets);
        let scene_ctx = scene_visuals
            .zip(temp_sheets)
            .map(|(visuals, sheets)| SceneContext { visuals, sheets });
        let SpritePlan {
            sprites,
            incomplete_custom,
        } = sprites_in_viewport_with_gate(
            session,
            animation,
            debug_camp_receipt,
            scene_ctx,
            Some(viewport.sprite_viewport()),
            mode,
            gate,
        )?;
        self.strips
            .ensure(runtime, pack, &sprites, temp_sheets, self.budget)?;

        let unlined_live_sprite = cram.live
            && sprites.iter().any(|sprite| {
                sprite.frame.is_some() && self.strips.strips().is_unlined_indexed(&sprite.sheet)
            });
        let retained_character_hide = scene_visuals.is_some_and(|visuals| {
            runtime
                .game()
                .party_members()
                .into_iter()
                .any(|id| !visuals.character_visible(id.0))
        });
        let strict_coverage = match mode {
            RenderMode::Strict => true,
            RenderMode::Presentation => {
                matches!(history, History::Sampled(_))
                    && !overlay_cover
                    && !effect_gap
                    && !runtime.scene_active()
                    && cram.display
                    && !animation.is_some_and(|history| history.faulted)
                    && map_visible
                    && !retained_character_hide
                    && !incomplete_custom
                    && !unlined_live_sprite
            }
        };

        let order = animation.map(FieldAnimation::sprite_order).cloned();
        let mut sprite_palette = [None; 4];
        if cram.live {
            for sprite in &sprites {
                if sprite.frame.is_some()
                    && let Some(line) = self.strips.strips().live_cram_line(&sprite.sheet)
                {
                    let slot = usize::from(line);
                    if sprite_palette[slot].is_none() {
                        let start = slot * 16;
                        sprite_palette[slot] = Some(
                            cram.words[start..start + 16]
                                .try_into()
                                .expect("CRAM line is 16 words"),
                        );
                    }
                }
            }
        }
        let frame_key = FrameCacheKey {
            mode,
            gate,
            map_visible,
            strict_coverage,
            cram_live: cram.live,
            base: map_visible.then(|| base_key.clone()).flatten(),
            over_frame: map_visible.then_some(over_frame).flatten(),
            over_palette: map_visible.then_some(over_palette).flatten(),
            sprites,
            order,
            sprite_palette,
            strip_generation: self.strips.generation(),
        };

        if self.viewport == Some(viewport) && self.last_frame_key.as_ref() == Some(&frame_key) {
            self.frame_reuses += 1;
            return Ok(FieldRender {
                viewport,
                redrawn: false,
            });
        }

        let active = ensured.as_ref().map(|ensured| {
            self.map.as_ref().expect("cached map ensured").active(
                ensured.base_frame,
                ensured.over_frame,
                ensured.transient_belts.as_ref(),
            )
        });
        if map_visible && let (Some(active), Some(base_key)) = (active.as_ref(), base_key) {
            if self.last_base_key.as_ref() != Some(&base_key) {
                self.base_plane
                    .resize_clear(viewport.width, viewport.height);
                active
                    .base
                    .draw_into(&mut self.base_plane, viewport.origin, edges, &cram.words);
                if let Some(atlas) = active.belt_atlas
                    && !active.belt_blits.is_empty()
                {
                    atlas.draw_belt_blits_into(
                        active.belt_blits,
                        &mut self.base_plane,
                        base_size,
                        viewport.origin,
                        edges,
                        &cram.words,
                    );
                }
                self.last_base_key = Some(base_key);
                self.base_redraws += 1;
            }
            self.plane.copy_from(&self.base_plane);
        } else {
            self.plane.resize_clear(viewport.width, viewport.height);
        }

        if !frame_key.sprites.is_empty() {
            let pass = SpritePass {
                base_size,
                origin: viewport.origin,
                edges,
                words: &cram.words,
                live: cram.live,
                clip_to_map: map_visible
                    && !matches!(
                        gate,
                        FieldLayerGate::WholeFrame {
                            picture_visible: true
                        }
                    ),
                sprites: &frame_key.sprites,
                strips: self.strips.strips(),
                order: frame_key.order.as_ref(),
                mode,
            };
            compose_sprites_into(&mut self.plane, &pass, &mut self.sprite_pixels)?;
        } else {
            self.sprite_pixels.clear();
        }
        if map_visible && let Some(over) = active.as_ref().and_then(|active| active.over) {
            over.draw_into(&mut self.plane, viewport.origin, edges, &cram.words);
        }
        if !strict_coverage {
            self.plane.clear_coverage();
        }

        self.viewport = Some(viewport);
        self.map_visible = map_visible;
        self.last_sprites.clone_from(&frame_key.sprites);
        self.last_frame_key = Some(frame_key);
        self.frame_redraws += 1;
        Ok(FieldRender {
            viewport,
            redrawn: true,
        })
    }

    /// Viewport of the currently valid frame, or `None` before the first
    /// successful draw or after a refusal/invalidation.
    #[must_use]
    pub const fn viewport(&self) -> Option<FieldViewport> {
        self.viewport
    }

    /// Whether the currently held frame drew the map planes (`false` before
    /// the first draw, after a refusal/invalidation, or while blanked by
    /// `InitVramAndCram`, `ClearPlanes`, or a scene picture `DmaPlanes`).
    #[must_use]
    pub const fn map_visible(&self) -> bool {
        self.map_visible
    }

    #[must_use]
    pub const fn width(&self) -> usize {
        self.plane.width
    }

    #[must_use]
    pub const fn height(&self) -> usize {
        self.plane.height
    }

    /// Straight-alpha RGBA8 pixels (`width * height * 4`), empty when no valid
    /// frame is held.
    #[must_use]
    pub fn rgba(&self) -> &[u8] {
        &self.plane.rgba
    }

    /// RGB24 pixels (`width * height * 3`), matching [`Layer::rgb`] semantics
    /// (`[0, 0, 0]` where uncovered), empty when no valid frame is held.
    #[must_use]
    pub fn rgb(&self) -> Vec<u8> {
        self.plane.rgb()
    }

    /// RGB pixel at viewport `(x, y)` (matching [`Layer::pixel`]), or `None`
    /// outside the viewport or when no valid frame is held.
    #[must_use]
    pub fn pixel(&self, x: usize, y: usize) -> Option<[u8; 3]> {
        self.plane.pixel(x, y)
    }

    /// Straight-alpha RGBA8 pixel at viewport `(x, y)`, including partial-alpha
    /// baked pixels, or `None` outside the viewport or when no valid frame is
    /// held.
    #[must_use]
    pub fn pixel_rgba(&self, x: usize, y: usize) -> Option<[u8; 4]> {
        self.plane.pixel_rgba(x, y)
    }

    /// Conservative coverage check over `region` in canvas-local coordinates.
    ///
    /// # Errors
    ///
    /// `region` leaves the canvas (or no valid frame is held), or names the
    /// first uncovered pixel in reading order.
    pub fn covered(&self, region: Rect) -> Result<(), Coverage> {
        self.plane.covered(region)
    }

    /// Converts a valid native `320x224` canvas frame into a [`Layer`].
    #[must_use]
    pub fn to_layer(&self) -> Option<Layer> {
        self.plane.to_layer()
    }

    /// Sprites placed in the last valid frame, in viewport-local coordinates
    /// (for client diagnostics).
    #[must_use]
    pub fn sprites(&self) -> &[FieldSprite] {
        &self.last_sprites
    }

    /// Full decoded pixel dimensions `(width, height)` of the currently cached
    /// map base picture, if any.
    #[must_use]
    pub fn map_size(&self) -> Option<(usize, usize)> {
        self.map.as_ref().and_then(CachedMap::base_size)
    }

    /// Current cache residency, byte footprint and reuse counters.
    #[must_use]
    pub fn stats(&self) -> FieldCanvasStats {
        let sprite_scratch_bytes =
            self.sprite_pixels.capacity() * std::mem::size_of::<SpritePixel>();
        FieldCanvasStats {
            cached_map_id: self.map.as_ref().map(CachedMap::map_id),
            cached_map_pictures: self.map.as_ref().map_or(0, CachedMap::picture_count),
            cached_map_bytes: self.map.as_ref().map_or(0, CachedMap::byte_size),
            cached_strips: self.strips.len(),
            cached_strip_bytes: self.strips.byte_size(),
            buffer_bytes: self.plane.byte_size()
                + self.base_plane.byte_size()
                + sprite_scratch_bytes,
            map_decodes: self.map_decodes,
            strip_decodes: self.strips.decodes,
            base_redraws: self.base_redraws,
            frame_redraws: self.frame_redraws,
            frame_reuses: self.frame_reuses,
            invalidations: self.invalidations,
        }
    }

    /// Named Rust cache residency alongside explicit ceilings and eviction counters.
    #[must_use]
    pub fn accounting(&self) -> FieldCanvasAccounting {
        let stats = self.stats();
        FieldCanvasAccounting {
            map_bytes: stats.cached_map_bytes,
            map_ceiling_bytes: self.budget.map_cache_max_bytes,
            strip_bytes: stats.cached_strip_bytes,
            strip_ceiling_bytes: self.budget.strip_cache_max_bytes,
            strip_entries: stats.cached_strips,
            strip_ceiling_entries: self.budget.strip_cache_max_entries,
            buffer_bytes: stats.buffer_bytes,
            total_resident_bytes: stats.cached_map_bytes
                + stats.cached_strip_bytes
                + stats.buffer_bytes,
            map_frame_evictions: self.map_frame_evictions,
            strip_evictions: self.strips.evictions,
            window_reloads: self.window_reloads,
        }
    }
}

#[cfg(test)]
mod tests;
