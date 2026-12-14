//! Permanent viewport-aware, cached, reusable software field canvas.
//!
//! Draws the field's map base, conveyor belts, ordinary actors (party,
//! followers, vehicles, map objects, barrier beams, and — with observed scene
//! visuals — temporary objects, rewritten NPCs and Eclipse Torch flames) and
//! priority overlay into a reusable RGBA8 + conservative-coverage buffer.
//!
//! Accepts integer map-space origins and viewport dimensions from `1x1` up to
//! `400x226` (`320x224` native retail, up to `400x226` for 16:9 widescreen plus
//! 1-pixel smooth-camera guard), reusing the shared map/belt/sprite/order
//! rasterization core without duplicating rendering logic or doing full-map
//! work on stationary or camera-panned frames.

mod cache;

use std::path::PathBuf;

use psiv_core::CameraEdges;
use psiv_core::palette::PALETTE_WORDS;
use psiv_data::{PRESENTATION_FILE, PackOverlay};
use psiv_runtime::Session;

use self::cache::{CachedMap, PackIdentity, StripCache, ensure_map};
use super::actors::TemporarySheets;
use super::{
    FieldSprite, FieldSpriteOrder, SceneContext, SpritePass, SpritePixel, SpriteViewport,
    compose_sprites_into, sprites_in_viewport,
};
use crate::animation::{AnimatedField, DebugCampReceiptPin, FieldAnimation};
use crate::frame::{Coverage, FieldTarget, HEIGHT, Layer, Rect, WIDTH};
use crate::map::{MAP_COLOURS, TileBlit, draw_belt_blits_in, draw_picture_in, field_map_refusal};
use crate::scene::SceneVisuals;
use crate::software::Unsupported;
use crate::surface::over;

/// Integer viewport rectangle in map pixels rendered by [`FieldCanvas`].
///
/// Native retail draws use [`Self::native`] (`320x224`). Widescreen and
/// smooth-camera presentation can request up to [`Self::MAX_WIDTH`]x[`Self::MAX_HEIGHT`]
/// (`400x226`) so the host positions the uploaded texture at `origin` while
/// smoothly interpolating its presentation camera inside the guard border.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FieldViewport {
    origin: (i32, i32),
    width: usize,
    height: usize,
}

impl FieldViewport {
    /// Maximum supported canvas width (`ceil(224 * 16/9) + 1` widescreen + guard).
    pub const MAX_WIDTH: usize = 400;
    /// Maximum supported canvas height (`224 + 2` vertical smooth-camera guard).
    pub const MAX_HEIGHT: usize = 226;

    /// Constructs a validated viewport at map-pixel `origin`, refusing zero
    /// dimensions or sizes past `400x226`.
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

#[derive(Default)]
struct RgbaPlane {
    width: usize,
    height: usize,
    rgba: Vec<u8>,
    covered: Vec<bool>,
}

impl RgbaPlane {
    fn resize_clear(&mut self, width: usize, height: usize) {
        self.width = width;
        self.height = height;
        let pixels = width * height;
        self.rgba.resize(pixels * 4, 0);
        self.rgba.fill(0);
        self.covered.resize(pixels, false);
        self.covered.fill(false);
    }

    fn clear_empty(&mut self) {
        self.width = 0;
        self.height = 0;
        self.rgba.clear();
        self.covered.clear();
    }

    fn copy_from(&mut self, src: &Self) {
        self.width = src.width;
        self.height = src.height;
        self.rgba.resize(src.rgba.len(), 0);
        self.rgba.copy_from_slice(&src.rgba);
        self.covered.resize(src.covered.len(), false);
        self.covered.copy_from_slice(&src.covered);
    }

    fn byte_size(&self) -> usize {
        self.rgba.capacity() + self.covered.capacity()
    }

    fn pixel_rgba(&self, x: usize, y: usize) -> Option<[u8; 4]> {
        (x < self.width && y < self.height).then(|| {
            let at = (y * self.width + x) * 4;
            [
                self.rgba[at],
                self.rgba[at + 1],
                self.rgba[at + 2],
                self.rgba[at + 3],
            ]
        })
    }

    fn pixel(&self, x: usize, y: usize) -> Option<[u8; 3]> {
        (x < self.width && y < self.height).then(|| {
            let index = y * self.width + x;
            if self.covered[index] {
                let at = index * 4;
                [self.rgba[at], self.rgba[at + 1], self.rgba[at + 2]]
            } else {
                [0, 0, 0]
            }
        })
    }

    fn rgb(&self) -> Vec<u8> {
        let mut out = vec![0; self.width * self.height * 3];
        for (index, (&covered, pixel)) in self
            .covered
            .iter()
            .zip(self.rgba.as_chunks::<4>().0)
            .enumerate()
        {
            if covered {
                out[index * 3..index * 3 + 3].copy_from_slice(&pixel[..3]);
            }
        }
        out
    }

    fn covered(&self, region: Rect) -> Result<(), Coverage> {
        let inside = |start: i32, length: i32, limit: usize| {
            usize::try_from(start).is_ok_and(|start| {
                usize::try_from(length).is_ok_and(|length| {
                    length > 0 && start.checked_add(length).is_some_and(|end| end <= limit)
                })
            })
        };
        if !inside(region.x, region.width, self.width)
            || !inside(region.y, region.height, self.height)
        {
            return Err(Coverage::Outside(region));
        }
        let (x0, y0) = (region.x as usize, region.y as usize);
        for y in y0..y0 + region.height as usize {
            for x in x0..x0 + region.width as usize {
                if !self.covered[y * self.width + x] {
                    return Err(Coverage::Uncovered { x, y });
                }
            }
        }
        Ok(())
    }

    fn to_layer(&self) -> Option<Layer> {
        if self.width != WIDTH || self.height != HEIGHT {
            return None;
        }
        let mut layer = Layer::new();
        for (index, (&covered, pixel)) in self
            .covered
            .iter()
            .zip(self.rgba.as_chunks::<4>().0)
            .enumerate()
        {
            if covered {
                layer.put(
                    (index % WIDTH) as i32,
                    (index / WIDTH) as i32,
                    [pixel[0], pixel[1], pixel[2]],
                );
            }
        }
        Some(layer)
    }
}

impl FieldTarget for RgbaPlane {
    fn width(&self) -> usize {
        self.width
    }

    fn height(&self) -> usize {
        self.height
    }

    fn put_rgb(&mut self, x: i32, y: i32, [r, g, b]: [u8; 3]) {
        let (Ok(x), Ok(y)) = (usize::try_from(x), usize::try_from(y)) else {
            return;
        };
        if x >= self.width || y >= self.height {
            return;
        }
        let index = y * self.width + x;
        let at = index * 4;
        self.rgba[at..at + 4].copy_from_slice(&[r, g, b, 255]);
        self.covered[index] = true;
    }

    fn put_rgba(&mut self, x: i32, y: i32, pixel: [u8; 4]) {
        if pixel[3] == 0 {
            return;
        }
        let (Ok(x), Ok(y)) = (usize::try_from(x), usize::try_from(y)) else {
            return;
        };
        if x >= self.width || y >= self.height {
            return;
        }
        let index = y * self.width + x;
        let at = index * 4;
        if pixel[3] == 255 {
            self.rgba[at..at + 4].copy_from_slice(&pixel);
            self.covered[index] = true;
        } else {
            let mut dst = [
                self.rgba[at],
                self.rgba[at + 1],
                self.rgba[at + 2],
                self.rgba[at + 3],
            ];
            over(&mut dst, pixel);
            self.rgba[at..at + 4].copy_from_slice(&dst);
            self.covered[index] = false;
        }
    }

    fn uncover(&mut self, x: i32, y: i32) {
        let (Ok(x), Ok(y)) = (usize::try_from(x), usize::try_from(y)) else {
            return;
        };
        if x >= self.width || y >= self.height {
            return;
        }
        let index = y * self.width + x;
        self.rgba[index * 4..index * 4 + 4].fill(0);
        self.covered[index] = false;
    }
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
    base: BaseCacheKey,
    over_frame: Option<u8>,
    over_palette: Option<[u16; MAP_COLOURS]>,
    sprites: Vec<FieldSprite>,
    order: Option<FieldSpriteOrder>,
    sprite_palette: Option<[u16; PALETTE_WORDS]>,
    strip_generation: u64,
}

struct CachedTemporarySheets {
    resolved: Option<PathBuf>,
    sheets: TemporarySheets,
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
#[derive(Default)]
pub struct FieldCanvas {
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
    last_sprites: Vec<FieldSprite>,
    sprite_pixels: Vec<SpritePixel>,
    map_decodes: u64,
    strip_decodes: u64,
    base_redraws: u64,
    frame_redraws: u64,
    frame_reuses: u64,
    invalidations: u64,
}

impl FieldCanvas {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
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
        self.base_plane.clear_empty();
        self.next_generation += 1;
        self.clear_frame();
    }

    fn clear_frame(&mut self) {
        self.plane.clear_empty();
        self.last_frame_key = None;
        self.viewport = None;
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
        self.render_guarded(session, pack, None, None, None, viewport)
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
        self.render_guarded(
            field.session,
            pack,
            Some(field.animation),
            field.debug_camp_receipt,
            None,
            viewport,
        )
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
        self.render_guarded(
            field.session,
            pack,
            Some(field.animation),
            field.debug_camp_receipt,
            Some(scene),
            viewport,
        )
    }

    fn render_guarded(
        &mut self,
        session: &Session,
        pack: &PackOverlay,
        animation: Option<&FieldAnimation>,
        debug_camp_receipt: Option<DebugCampReceiptPin>,
        scene_visuals: Option<&SceneVisuals>,
        viewport: FieldViewport,
    ) -> Result<FieldRender, Unsupported> {
        match self.render_inner(
            session,
            pack,
            animation,
            debug_camp_receipt,
            scene_visuals,
            viewport,
        ) {
            Ok(outcome) => Ok(outcome),
            Err(error) => {
                self.clear_frame();
                Err(error)
            }
        }
    }

    fn render_inner(
        &mut self,
        session: &Session,
        pack: &PackOverlay,
        animation: Option<&FieldAnimation>,
        debug_camp_receipt: Option<DebugCampReceiptPin>,
        scene_visuals: Option<&SceneVisuals>,
        viewport: FieldViewport,
    ) -> Result<FieldRender, Unsupported> {
        field_map_refusal(session)?;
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
        let active = ensure_map(
            &mut self.map,
            &mut self.next_generation,
            runtime,
            pack,
            &mut self.map_decodes,
        )?;
        let base_size = (active.base.width(), active.base.height());
        let map_words: [u16; MAP_COLOURS] = cram.words[..MAP_COLOURS]
            .try_into()
            .expect("PALETTE_WORDS >= MAP_COLOURS");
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
        let _ = active;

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
        let sprites = sprites_in_viewport(
            session,
            animation,
            debug_camp_receipt,
            scene_ctx,
            Some(viewport.sprite_viewport()),
        )?;
        self.strips.ensure(
            runtime,
            pack,
            &sprites,
            temp_sheets,
            &mut self.strip_decodes,
        )?;

        let order = animation.map(FieldAnimation::sprite_order).cloned();
        let sprite_palette = (cram.live && !sprites.is_empty()).then_some(cram.words);
        let frame_key = FrameCacheKey {
            base: base_key.clone(),
            over_frame,
            over_palette,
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

        let active = self
            .map
            .as_ref()
            .expect("cached map ensured")
            .active(base_key.base_frame, over_frame);
        if self.last_base_key.as_ref() != Some(&base_key) {
            self.base_plane
                .resize_clear(viewport.width, viewport.height);
            draw_picture_in(
                active.base,
                &mut self.base_plane,
                viewport.origin,
                edges,
                &cram.words,
            );
            if let Some(atlas) = active.belt_atlas
                && !active.belt_blits.is_empty()
            {
                draw_belt_blits_in(
                    atlas,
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
        let pass = SpritePass {
            base_size,
            origin: viewport.origin,
            edges,
            words: &cram.words,
            live: cram.live,
            sprites: &frame_key.sprites,
            strips: self.strips.strips(),
            order: frame_key.order.as_ref(),
        };
        compose_sprites_into(&mut self.plane, &pass, &mut self.sprite_pixels)?;
        if let Some(over) = active.over {
            draw_picture_in(over, &mut self.plane, viewport.origin, edges, &cram.words);
        }

        self.viewport = Some(viewport);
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
            strip_decodes: self.strip_decodes,
            base_redraws: self.base_redraws,
            frame_redraws: self.frame_redraws,
            frame_reuses: self.frame_reuses,
            invalidations: self.invalidations,
        }
    }
}

#[cfg(test)]
mod tests;
