//! The field map layer: the current map's pictures, sampled at the camera
//! and drawn through the field's two CRAM lines or in baked RGBA, without an
//! engine.
//!
//! The pack composes each map into two pictures
//! ([`psiv_runtime::Runtime::map_png`]): the planes' low-priority tiles, and
//! the priority overlay ([`psiv_runtime::Runtime::map_png_over`]) the VDP draws
//! above sprites. Both scroll together with the camera: on clamped maps
//! ([`CameraEdges::Clamped`]), screen pixel `(x, y)` reads picture pixel
//! `(camera.x + x, camera.y + y)` clipped to the picture's edges; on wrapping
//! maps ([`CameraEdges::Wrapping`], the toroidal overworlds selected by
//! `Field_Map_Index & $FFFE == 0`, `loc_45640`/`loc_45686` in
//! `docs/field/CAMERA.md`, 4096×4096 pixels in `docs/EXTRACTION.md`), screen
//! pixels wrap horizontally and vertically modulo the picture's dimensions
//! ([`map_views`]). Decoded [`MapPicture`]s retain their full map dimensions
//! (never pre-cropped to 320x224) so widescreen clients can reuse them.
//!
//! The Godot shell (`psiv-godot`'s `field_map.rs`) currently mounts a single
//! unwrapped `Sprite2D` per plane at `(0, 0)`, so native field captures agree
//! with this layer on clamped maps and interior views of wrapping maps but do
//! not yet wrap across overworld seams.
//!
//! The palette and fallback rules are shared with the Godot shell:
//! - While CRAM is live ([`psiv_runtime::CramView::live`]), a picture with a
//!   [`MapImageSource::PackIndex`] redirect always decodes as live CRAM slots
//!   from its decoded red channel (`0..32`, binary alpha); without a redirect
//!   ([`MapImageSource::Rewrite`]), an 8-bit indexed PNG decodes as live CRAM
//!   slots while a non-indexed 8-bit PNG (greyscale, RGB, greyscale+alpha or
//!   RGBA, honoring `tRNS`) falls back to baked straight-alpha RGBA8.
//! - While CRAM is not live ([`MapImageSource::Baked`]), every 8-bit PNG
//!   decodes to baked straight-alpha RGBA8.
//! - Base, priority overlay and conveyor-belt planes decide live-indexed vs
//!   baked independently; art-cycle frames and layout patch atlases follow
//!   their plane's mode and refuse a baked fallback on a live-indexed plane.
//! - Partial alpha (`1..=254`) is refused on live-indexed pictures (VDP 1-bit
//!   opacity), preserved verbatim in baked [`Sheet`] pixels and layout tile
//!   replacements, and left uncovered in [`Layer`] draws so coverage never
//!   claims an uncertain blend.
//!
//! The layer is a [`Layer`], not a frame: sprites, the party and the windows
//! above it are not drawn here, so its coverage says only which pixels the
//! map drew. [`crate::field`] draws the field sprites between the two
//! pictures under the same checks (`field_pictures`). Everything the
//! pictures cannot show is refused ([`Unsupported`]), including line scroll,
//! planes scrolled apart or with mismatched edge rules or wrapping extents,
//! empty wrapping extents, wrapping pictures whose size disagrees with the
//! camera extent, and updates the runtime cannot apply.
//! [`MapPlan`] selects the layout variant and art cycle, applies patch
//! tiles and draws conveyors below the actors. A running scene may replace
//! or blank the planes, so it is refused too. On clamped maps, pixels past
//! the picture's edge stay uncovered.

mod updates;
pub use updates::{MapPlan, MapPlane, TileAtlas, TileBlit};

use std::borrow::Cow;
use std::collections::BTreeMap;

use psiv_core::palette::PALETTE_WORDS;
use psiv_core::{Camera, CameraEdges, CameraPlane};
use psiv_data::color::cram_rgb;
use psiv_data::{MapUpdate, PackOverlay, UpdateProgram};
use psiv_pack::png;
use psiv_runtime::{EffectOutcome, MapUpdateView, Runtime, Session};

use crate::frame::{FieldTarget, HEIGHT, Layer, Rect, WIDTH};
use crate::indexed::{Indexed, rgba_from_png};
use crate::software::{ArtError, Unsupported, refuse_unsupported};
use crate::surface::Sheet;

/// The colours a map picture draws: CRAM lines 0 and 1. The pack's map
/// pictures hold 32 palette entries.
pub const MAP_COLOURS: usize = 32;

/// The colours the map's palette indices draw: lines 0 and 1 of `words`.
#[must_use]
pub fn map_palette(words: &[u16; PALETTE_WORDS]) -> [[u8; 3]; MAP_COLOURS] {
    std::array::from_fn(|slot| cram_rgb(words[slot]))
}

/// Where a map picture's pixels come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MapImageSource<'a> {
    /// The pack's own index image for it, by file name.
    PackIndex(&'a str),
    /// The picture itself, its palette indices read at load (falling back to
    /// baked RGBA when the file is a non-indexed PNG).
    Rewrite,
    /// The picture's baked colours: the palette is not live, or the plane
    /// already fell back to baked colours.
    Baked,
}

/// How a map picture `name` (base, overlay, layout variant or patch atlas)
/// is drawn: from the live CRAM, by palette index, only while `live` (the
/// record carries the 64-word shadow the palette comes from).
#[must_use]
pub fn map_image_source<'a>(
    live: bool,
    images: Option<&'a BTreeMap<String, String>>,
    name: &str,
) -> MapImageSource<'a> {
    if !live {
        return MapImageSource::Baked;
    }
    match images.and_then(|images| images.get(name)) {
        Some(indexed) => MapImageSource::PackIndex(indexed),
        None => MapImageSource::Rewrite,
    }
}

/// One contiguous picture rectangle drawn onto the 320x224 screen.
///
/// A clamped map (or an interior view of a wrapping map) produces at most one
/// view, clipped to the picture's bounds. A wrapping map whose view crosses a
/// horizontal or vertical seam produces two views; a corner produces four; a
/// picture smaller than the screen repeats across it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MapView {
    /// Source rectangle inside the map picture, in picture pixels.
    pub source: Rect,
    /// Destination top-left on the 320x224 screen, in screen pixels.
    pub dest: (i32, i32),
}

/// Decomposes the 320x224 view at `camera` over a picture of `picture_size`
/// pixels into contiguous, non-overlapping [`MapView`] slices in row-major
/// screen order.
///
/// For [`CameraEdges::Clamped`], pixels before `(0, 0)` or past the picture's
/// edge are clipped away (yielding at most one slice). For
/// [`CameraEdges::Wrapping`] (`loc_45640`/`loc_45686`, `docs/field/CAMERA.md`),
/// coordinates wrap modulo `picture_size` on both axes; an empty picture has
/// no period and yields no views.
#[must_use]
pub fn map_views(
    picture_size: (usize, usize),
    camera: (i32, i32),
    edges: CameraEdges,
) -> Vec<MapView> {
    map_views_in(picture_size, camera, (WIDTH, HEIGHT), edges)
}

/// Decomposes a `viewport`-sized (`width`, `height`) view anchored at integer
/// map coordinate `origin` over a picture of `picture_size` pixels into
/// contiguous, non-overlapping [`MapView`] slices in row-major order.
#[must_use]
pub fn map_views_in(
    picture_size: (usize, usize),
    origin: (i32, i32),
    viewport: (usize, usize),
    edges: CameraEdges,
) -> Vec<MapView> {
    let (width, height) = picture_size;
    let xs = axis_spans(width, origin.0, viewport.0, edges);
    if xs.is_empty() {
        return Vec::new();
    }
    let ys = axis_spans(height, origin.1, viewport.1, edges);
    if ys.is_empty() {
        return Vec::new();
    }
    let mut views = Vec::with_capacity(xs.len() * ys.len());
    for &(src_y, dst_y, span_h) in &ys {
        for &(src_x, dst_x, span_w) in &xs {
            views.push(MapView {
                source: Rect::new(src_x, src_y, span_w, span_h),
                dest: (dst_x, dst_y),
            });
        }
    }
    views
}

/// One axis's `(source_start, screen_start, length)` spans for [`map_views`].
fn axis_spans(
    extent: usize,
    camera: i32,
    screen: usize,
    edges: CameraEdges,
) -> Vec<(i32, i32, i32)> {
    let Ok(extent) = i32::try_from(extent) else {
        return Vec::new();
    };
    if extent <= 0 {
        return Vec::new();
    }
    let extent = i64::from(extent);
    let screen = screen as i64;
    match edges {
        CameraEdges::Clamped => {
            let start = i64::from(camera);
            let lo = start.max(0);
            let hi = (start + screen).min(extent);
            if lo >= hi {
                Vec::new()
            } else {
                vec![(lo as i32, (lo - start) as i32, (hi - lo) as i32)]
            }
        }
        CameraEdges::Wrapping => {
            let mut src = i64::from(camera).rem_euclid(extent);
            let mut dst = 0_i64;
            let mut spans = Vec::new();
            while dst < screen {
                let len = (extent - src).min(screen - dst);
                spans.push((src as i32, dst as i32, len as i32));
                dst += len;
                src = 0;
            }
            spans
        }
    }
}

/// One decoded live-CRAM map picture: palette slots on CRAM lines 0 and 1
/// (`0..MAP_COLOURS`) and 1-bit opacity, at full map dimensions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexedMap {
    pub(super) width: usize,
    pub(super) height: usize,
    pub(super) index: Vec<u8>,
    pub(super) opaque: Vec<bool>,
}

impl IndexedMap {
    fn from_indexed(path: &str, indexed: Indexed) -> Result<Self, ArtError> {
        let valid_dims = i32::try_from(indexed.width).is_ok_and(|w| w > 0)
            && i32::try_from(indexed.height).is_ok_and(|h| h > 0)
            && indexed
                .width
                .checked_mul(indexed.height)
                .is_some_and(|n| n == indexed.index.len() && n == indexed.opaque.len());
        if !valid_dims {
            return Err(ArtError(format!(
                "{path}: invalid dimensions {}x{}",
                indexed.width, indexed.height
            )));
        }
        if let Some(slot) = first_index_past_field_lines(&indexed.index, &indexed.opaque) {
            return Err(ArtError(format!(
                "{path}: index {slot}, past the field's CRAM lines 0 and 1"
            )));
        }
        Ok(Self {
            width: indexed.width,
            height: indexed.height,
            index: indexed.index,
            opaque: indexed.opaque,
        })
    }

    fn from_red_channel(path: &str, sheet: &Sheet) -> Result<Self, ArtError> {
        let bounds = sheet.bounds();
        let (width, height) = (bounds.width as usize, bounds.height as usize);
        let pixels = sheet.rgba().as_chunks::<4>().0;
        let mut index = Vec::with_capacity(pixels.len());
        let mut opaque = Vec::with_capacity(pixels.len());
        for &[r, _, _, a] in pixels {
            if a != 0 && a != 255 {
                return Err(ArtError(format!(
                    "{path} has a partial alpha {a}, which the VDP cannot show"
                )));
            }
            let is_opaque = a == 255;
            if is_opaque && usize::from(r) >= MAP_COLOURS {
                return Err(ArtError(format!(
                    "{path}: index {r}, past the field's CRAM lines 0 and 1"
                )));
            }
            index.push(r);
            opaque.push(is_opaque);
        }
        Ok(Self {
            width,
            height,
            index,
            opaque,
        })
    }

    #[must_use]
    pub fn width(&self) -> usize {
        self.width
    }

    #[must_use]
    pub fn height(&self) -> usize {
        self.height
    }

    /// Per-pixel CRAM slots (`0..MAP_COLOURS` for every opaque pixel).
    #[must_use]
    pub fn indices(&self) -> &[u8] {
        &self.index
    }

    /// Per-pixel 1-bit opacity (`false` is transparent).
    #[must_use]
    pub fn opaque(&self) -> &[bool] {
        &self.opaque
    }

    /// Encodes the picture as `[slot, 0, 0, alpha]` RGBA8 for a palette shader.
    #[must_use]
    pub fn to_index_sheet(&self) -> Sheet {
        let bytes = self
            .index
            .iter()
            .zip(&self.opaque)
            .flat_map(|(&slot, &opaque)| [slot, 0, 0, if opaque { 255 } else { 0 }])
            .collect();
        Sheet::from_rgba(self.width as i32, self.height as i32, bytes)
            .expect("IndexedMap dimensions are non-empty and fit i32")
    }

    /// Resolves the picture through lines 0 and 1 of `words` into straight-alpha RGBA8.
    #[must_use]
    pub fn to_rgba(&self, words: &[u16; PALETTE_WORDS]) -> Sheet {
        let palette = map_palette(words);
        let bytes = self
            .index
            .iter()
            .zip(&self.opaque)
            .flat_map(|(&slot, &opaque)| {
                if opaque {
                    let [r, g, b] = palette[usize::from(slot)];
                    [r, g, b, 255]
                } else {
                    [0, 0, 0, 0]
                }
            })
            .collect();
        Sheet::from_rgba(self.width as i32, self.height as i32, bytes)
            .expect("IndexedMap dimensions are non-empty and fit i32")
    }
}

/// One decoded map picture at full map dimensions: either live CRAM palette
/// slots or baked straight-alpha RGBA8 pixels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MapPicture {
    /// Drawn through lines 0 and 1 of the runtime's live CRAM ([`map_palette`]).
    Indexed(IndexedMap),
    /// Drawn in its own straight-alpha RGBA8 colours, independent of CRAM.
    Baked(Sheet),
}

impl MapPicture {
    /// Decodes an 8-bit non-interlaced PNG according to `source`, matching
    /// `psiv-godot`'s `field_map.rs` fallback rules:
    ///
    /// - [`MapImageSource::PackIndex`] always decodes as [`MapPicture::Indexed`],
    ///   reading the CRAM slot from the decoded red channel and refusing
    ///   partial alpha or opaque slots past [`MAP_COLOURS`].
    /// - [`MapImageSource::Rewrite`] decodes an indexed PNG (colour type 3) as
    ///   [`MapPicture::Indexed`], and falls back to [`MapPicture::Baked`] for
    ///   non-indexed PNGs (colour types 0, 2, 4 or 6).
    /// - [`MapImageSource::Baked`] always decodes as [`MapPicture::Baked`].
    ///
    /// # Errors
    ///
    /// The bytes are not a valid 8-bit non-interlaced PNG, have invalid
    /// dimensions, `PLTE`, or `tRNS`, or (on the indexed path) carry partial
    /// alpha or an opaque slot past [`MAP_COLOURS`].
    pub fn decode(source: MapImageSource<'_>, path: &str, data: &[u8]) -> Result<Self, ArtError> {
        let image = png::decode(data).map_err(|error| ArtError(format!("{path}: {}", error.0)))?;
        match (source, image.colour) {
            (MapImageSource::Baked, _) => Ok(Self::Baked(rgba_from_png(path, image)?)),
            (MapImageSource::Rewrite, 3) => {
                let indexed = Indexed::from_png(path, image)?;
                Ok(Self::Indexed(IndexedMap::from_indexed(path, indexed)?))
            }
            (MapImageSource::Rewrite, _) => Ok(Self::Baked(rgba_from_png(path, image)?)),
            (MapImageSource::PackIndex(_), 3) => {
                let mut indexed = Indexed::from_png(path, image)?;
                // Godot loads a supplied index image directly. Its shader reads
                // the decoded red channel. Only Rewrite makes red equal the PNG index.
                for slot in &mut indexed.index {
                    *slot = indexed.palette[usize::from(*slot)][0];
                }
                Ok(Self::Indexed(IndexedMap::from_indexed(path, indexed)?))
            }
            (MapImageSource::PackIndex(_), _) => {
                let sheet = rgba_from_png(path, image)?;
                Ok(Self::Indexed(IndexedMap::from_red_channel(path, &sheet)?))
            }
        }
    }

    /// Reads and decodes `name` from `pack` under `source` ([`Self::decode`]).
    ///
    /// # Errors
    ///
    /// The resolved asset cannot be read from `pack` or fails [`Self::decode`].
    pub fn read(
        pack: &PackOverlay,
        source: MapImageSource<'_>,
        name: &str,
    ) -> Result<Self, ArtError> {
        let path = match source {
            MapImageSource::PackIndex(indexed) => indexed,
            MapImageSource::Rewrite | MapImageSource::Baked => name,
        };
        let data = pack
            .read_asset_bytes(path)
            .map_err(|error| ArtError(format!("{path}: {error}")))?;
        Self::decode(source, path, &data)
    }

    #[must_use]
    pub fn is_indexed(&self) -> bool {
        matches!(self, Self::Indexed(_))
    }

    #[must_use]
    pub fn width(&self) -> usize {
        match self {
            Self::Indexed(picture) => picture.width,
            Self::Baked(sheet) => sheet.bounds().width as usize,
        }
    }

    #[must_use]
    pub fn height(&self) -> usize {
        match self {
            Self::Indexed(picture) => picture.height,
            Self::Baked(sheet) => sheet.bounds().height as usize,
        }
    }

    #[must_use]
    pub fn bounds(&self) -> Rect {
        Rect::new(0, 0, self.width() as i32, self.height() as i32)
    }

    /// Straight-alpha RGBA8 pixels at full map dimensions under `words`,
    /// borrowing a baked [`Sheet`] without copying and resolving an indexed
    /// picture through lines 0 and 1 of `words`.
    #[must_use]
    pub fn to_rgba(&self, words: &[u16; PALETTE_WORDS]) -> Cow<'_, Sheet> {
        match self {
            Self::Indexed(picture) => Cow::Owned(picture.to_rgba(words)),
            Self::Baked(sheet) => Cow::Borrowed(sheet),
        }
    }

    /// Approximate resident pixel storage in bytes (for cache diagnostics).
    pub(crate) fn byte_size(&self) -> usize {
        match self {
            Self::Indexed(picture) => picture.index.len() + picture.opaque.len(),
            Self::Baked(sheet) => sheet.rgba().len(),
        }
    }
}

/// Active conveyor-belt tiles drawn over the patched base picture, below
/// sprites and the priority overlay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BeltLayer {
    atlas: MapPicture,
    blits: Vec<TileBlit>,
}

impl BeltLayer {
    pub(super) fn new(atlas: MapPicture, blits: Vec<TileBlit>) -> Self {
        Self { atlas, blits }
    }

    #[must_use]
    pub fn atlas(&self) -> &MapPicture {
        &self.atlas
    }

    #[must_use]
    pub fn blits(&self) -> &[TileBlit] {
        &self.blits
    }

    fn draw(
        &self,
        layer: &mut Layer,
        base_size: (usize, usize),
        camera: (i32, i32),
        edges: CameraEdges,
        words: &[u16; PALETTE_WORDS],
    ) {
        draw_belt_blits_in(
            &self.atlas,
            &self.blits,
            layer,
            base_size,
            camera,
            edges,
            words,
        );
    }
}

pub(crate) fn draw_belt_blits_in<T: FieldTarget>(
    atlas: &MapPicture,
    blits: &[TileBlit],
    target: &mut T,
    base_size: (usize, usize),
    origin: (i32, i32),
    edges: CameraEdges,
    words: &[u16; PALETTE_WORDS],
) {
    let views = map_views_in(base_size, origin, (target.width(), target.height()), edges);
    if views.is_empty() {
        return;
    }
    let live = map_palette(words);
    for view in &views {
        let (vx0, vy0) = (view.source.x, view.source.y);
        let (vx1, vy1) = (vx0 + view.source.width, vy0 + view.source.height);
        for &TileBlit {
            source_x,
            x,
            y,
            edge,
        } in blits
        {
            let (ix0, iy0) = (x.max(vx0), y.max(vy0));
            let (ix1, iy1) = ((x + edge).min(vx1), (y + edge).min(vy1));
            if ix0 >= ix1 || iy0 >= iy1 {
                continue;
            }
            match atlas {
                MapPicture::Indexed(indexed) => {
                    for map_y in iy0..iy1 {
                        let src_row = (map_y - y) as usize * indexed.width + source_x as usize;
                        let screen_y = view.dest.1 + (map_y - vy0);
                        for map_x in ix0..ix1 {
                            let at = src_row + (map_x - x) as usize;
                            if indexed.opaque[at] {
                                target.put_rgb(
                                    view.dest.0 + (map_x - vx0),
                                    screen_y,
                                    live[usize::from(indexed.index[at])],
                                );
                            }
                        }
                    }
                }
                MapPicture::Baked(sheet) => {
                    let width = sheet.bounds().width as usize;
                    let pixels = sheet.rgba().as_chunks::<4>().0;
                    for map_y in iy0..iy1 {
                        let src_row = (map_y - y) as usize * width + source_x as usize;
                        let screen_y = view.dest.1 + (map_y - vy0);
                        for map_x in ix0..ix1 {
                            target.put_rgba(
                                view.dest.0 + (map_x - vx0),
                                screen_y,
                                pixels[src_row + (map_x - x) as usize],
                            );
                        }
                    }
                }
            }
        }
    }
}

/// The current map's pictures, decoded at full map dimensions.
///
/// The base picture, conveyor-belt atlas and priority overlay each keep
/// their own live-indexed vs baked-RGBA mode, matching `psiv-godot`'s
/// `field_map.rs`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MapPictures {
    base: MapPicture,
    belts: Option<BeltLayer>,
    over: Option<MapPicture>,
    /// Whether sampling clips at picture edges or wraps toroidally.
    edges: CameraEdges,
}

impl MapPictures {
    /// Reads the pictures `runtime`'s map shows through `pack`, by the
    /// shell's rule ([`map_image_source`] and [`MapPicture::read`]).
    ///
    /// # Errors
    ///
    /// The map has no picture, a picture will not decode, a cycle frame or
    /// patch atlas mismatches its plane's colour mode, a live-indexed picture
    /// uses partial alpha or a colour past the field's two lines, or on a
    /// wrapping map a picture's dimensions disagree with the camera's wrapping
    /// extent.
    pub fn load(runtime: &Runtime, pack: &PackOverlay) -> Result<MapPictures, Unsupported> {
        let id = runtime.map_id().0;
        let live = runtime.cram().live;
        let bounds = runtime.camera().bounds_on(runtime.camera().active_plane());
        let edges = bounds.edges;
        let images = runtime.map_record().map(|record| &record.map_update_images);
        let read = |name: &str, wants_live: bool| {
            let source = map_image_source(wants_live, images, name);
            MapPicture::read(pack, source, name)
        };
        let pictures = MapPlan::new(runtime)
            .pictures(
                runtime.tile_art_frame(),
                &runtime.map_updates().belt_blits,
                live,
                edges,
                read,
            )
            .map_err(|error| Unsupported::Art(format!("map {id:#05x}: {error}")))?;
        if edges == CameraEdges::Wrapping {
            validate_wrapping_picture(id, "base", &pictures.base, bounds)?;
            if let Some(over) = &pictures.over {
                validate_wrapping_picture(id, "overlay", over, bounds)?;
            }
        }
        Ok(pictures)
    }

    #[must_use]
    pub fn base(&self) -> &MapPicture {
        &self.base
    }

    #[must_use]
    pub fn belts(&self) -> Option<&BeltLayer> {
        self.belts.as_ref()
    }

    #[must_use]
    pub fn over(&self) -> Option<&MapPicture> {
        self.over.as_ref()
    }

    /// Pictures already decoded: `indexed` when their pixels are CRAM slots.
    #[cfg(test)]
    pub(crate) fn from_pictures(base: Indexed, over: Option<Indexed>, indexed: bool) -> Self {
        let wrap = |picture: Indexed| {
            if indexed {
                MapPicture::Indexed(
                    IndexedMap::from_indexed("test", picture).expect("valid test indexed picture"),
                )
            } else {
                MapPicture::Baked(picture.to_sheet("test").expect("valid test baked picture"))
            }
        };
        MapPictures {
            base: wrap(base),
            belts: None,
            over: over.map(wrap),
            edges: CameraEdges::Clamped,
        }
    }

    /// Synthetic baked RGBA pictures for composition tests.
    #[cfg(test)]
    pub(crate) fn from_baked(base: Sheet, over: Option<Sheet>, edges: CameraEdges) -> Self {
        MapPictures {
            base: MapPicture::Baked(base),
            belts: None,
            over: over.map(MapPicture::Baked),
            edges,
        }
    }

    /// Overrides the edge sampling rule on synthetic pictures.
    #[cfg(test)]
    pub(crate) fn with_edges(mut self, edges: CameraEdges) -> Self {
        self.edges = edges;
        self
    }

    /// Whether these pictures clip at their edges or wrap toroidally.
    #[must_use]
    pub const fn edges(&self) -> CameraEdges {
        self.edges
    }

    /// The layer the pictures show with the camera at `camera` (the top-left
    /// picture pixel on screen) and `words` in CRAM, under these pictures'
    /// edge rule ([`Self::edges`]). The base picture draws first (with active
    /// belts above it), then its priority overlay; a transparent pixel draws
    /// nothing, a partial-alpha pixel leaves that screen pixel uncovered, and
    /// on a clamped map the view past a picture's edge stays uncovered.
    #[must_use]
    pub fn draw(&self, camera: (i32, i32), words: &[u16; PALETTE_WORDS]) -> Layer {
        self.draw_with_edges(camera, self.edges, words)
    }

    /// As [`Self::draw`], sampling under an explicit [`CameraEdges`] rule.
    #[must_use]
    pub fn draw_with_edges(
        &self,
        camera: (i32, i32),
        edges: CameraEdges,
        words: &[u16; PALETTE_WORDS],
    ) -> Layer {
        let mut layer = Layer::new();
        draw_picture_in(&self.base, &mut layer, camera, edges, words);
        if let Some(belts) = &self.belts {
            belts.draw(
                &mut layer,
                (self.base.width(), self.base.height()),
                camera,
                edges,
                words,
            );
        }
        if let Some(over) = &self.over {
            draw_picture_in(over, &mut layer, camera, edges, words);
        }
        layer
    }

    /// Draws the base picture (the planes' low-priority tiles) and any active
    /// conveyor-belt tiles above it into `layer`.
    pub(crate) fn draw_base(
        &self,
        layer: &mut Layer,
        camera: (i32, i32),
        words: &[u16; PALETTE_WORDS],
    ) {
        draw_picture_in(&self.base, layer, camera, self.edges, words);
        if let Some(belts) = &self.belts {
            belts.draw(
                layer,
                (self.base.width(), self.base.height()),
                camera,
                self.edges,
                words,
            );
        }
    }

    /// Draws the priority overlay, the tiles the VDP shows above sprites,
    /// into `layer`, if the map has one.
    pub(crate) fn draw_over(
        &self,
        layer: &mut Layer,
        camera: (i32, i32),
        words: &[u16; PALETTE_WORDS],
    ) {
        if let Some(over) = &self.over {
            draw_picture_in(over, layer, camera, self.edges, words);
        }
    }
}

pub(crate) fn validate_wrapping_picture(
    id: u16,
    which: &str,
    picture: &MapPicture,
    bounds: psiv_core::CameraBounds,
) -> Result<(), Unsupported> {
    if bounds.edges != CameraEdges::Wrapping {
        return Ok(());
    }
    let (Some(expected_w), Some(expected_h)) = (
        usize::try_from(bounds.width).ok().filter(|&w| w > 0),
        usize::try_from(bounds.height).ok().filter(|&h| h > 0),
    ) else {
        return Err(Unsupported::Art(format!(
            "map {id:#05x}: wrapping camera has empty extent {}x{}",
            bounds.width, bounds.height
        )));
    };
    if (picture.width(), picture.height()) != (expected_w, expected_h) {
        return Err(Unsupported::Art(format!(
            "map {id:#05x}: wrapping {which} picture {}x{} does not match camera extent {expected_w}x{expected_h}",
            picture.width(),
            picture.height()
        )));
    }
    Ok(())
}

pub(crate) fn draw_picture_in<T: FieldTarget>(
    picture: &MapPicture,
    target: &mut T,
    origin: (i32, i32),
    edges: CameraEdges,
    words: &[u16; PALETTE_WORDS],
) {
    let viewport = (target.width(), target.height());
    match picture {
        MapPicture::Indexed(indexed) => {
            let live = map_palette(words);
            for view in map_views_in((indexed.width, indexed.height), origin, viewport, edges) {
                let src_x = view.source.x as usize;
                let src_y = view.source.y as usize;
                let width = view.source.width as usize;
                let height = view.source.height as usize;
                for dy in 0..height {
                    let row = (src_y + dy) * indexed.width + src_x;
                    let screen_y = view.dest.1 + dy as i32;
                    for dx in 0..width {
                        let at = row + dx;
                        if indexed.opaque[at] {
                            target.put_rgb(
                                view.dest.0 + dx as i32,
                                screen_y,
                                live[usize::from(indexed.index[at])],
                            );
                        }
                    }
                }
            }
        }
        MapPicture::Baked(sheet) => {
            let pic_width = sheet.bounds().width as usize;
            let pic_height = sheet.bounds().height as usize;
            let pixels = sheet.rgba().as_chunks::<4>().0;
            for view in map_views_in((pic_width, pic_height), origin, viewport, edges) {
                let src_x = view.source.x as usize;
                let src_y = view.source.y as usize;
                let width = view.source.width as usize;
                let height = view.source.height as usize;
                for dy in 0..height {
                    let row = (src_y + dy) * pic_width + src_x;
                    let screen_y = view.dest.1 + dy as i32;
                    for dx in 0..width {
                        target.put_rgba(view.dest.0 + dx as i32, screen_y, pixels[row + dx]);
                    }
                }
            }
        }
    }
}

/// Whether viewport pixel (`x`, `y`) inside `viewport` anchored at `origin`
/// lies inside a `width` x `height` picture under `edges`.
pub(crate) fn picture_shows_in(
    width: usize,
    height: usize,
    origin: (i32, i32),
    viewport: (usize, usize),
    edges: CameraEdges,
    x: i32,
    y: i32,
) -> bool {
    if width == 0
        || height == 0
        || !(0..viewport.0 as i32).contains(&x)
        || !(0..viewport.1 as i32).contains(&y)
    {
        return false;
    }
    match edges {
        CameraEdges::Clamped => {
            usize::try_from(i64::from(origin.1) + i64::from(y)).is_ok_and(|row| row < height)
                && usize::try_from(i64::from(origin.0) + i64::from(x)).is_ok_and(|col| col < width)
        }
        CameraEdges::Wrapping => true,
    }
}

/// The first opaque index past [`MAP_COLOURS`]: one the shell's map shader
/// would clamp, and this layer refuses.
fn first_index_past_field_lines(index: &[u8], opaque: &[bool]) -> Option<u8> {
    index
        .iter()
        .zip(opaque)
        .find_map(|(&slot, &opaque)| (opaque && usize::from(slot) >= MAP_COLOURS).then_some(slot))
}

#[cfg(test)]
fn index_past_field_lines(picture: &Indexed) -> Option<u8> {
    first_index_past_field_lines(&picture.index, &picture.opaque)
}

/// The map layer `session` shows: its pictures at the runtime's camera, in
/// the runtime's CRAM.
///
/// # Errors
///
/// The session shows a screen that replaces the field, a scene, a blank
/// display, or a map effect the pictures cannot show; or the pictures cannot
/// be drawn ([`MapPictures::load`]).
pub fn map_layer(session: &Session, pack: &PackOverlay) -> Result<Layer, Unsupported> {
    let pictures = field_pictures(session, pack)?;
    let runtime = session.runtime();
    Ok(pictures.draw(runtime.camera().position(), &runtime.cram().words))
}

/// Refuses a session whose map planes cannot be drawn ([`map_layer`]'s
/// refusals), shared by [`field_pictures`] and cached field canvases.
pub(crate) fn field_map_refusal(session: &Session) -> Result<(), Unsupported> {
    refuse_unsupported(session, true)?;
    let runtime = session.runtime();
    if runtime.scene_active() {
        return Err(Unsupported::Overlay(
            "a scene, whose planes the shell blanks and replaces",
        ));
    }
    if !runtime.cram().display {
        return Err(Unsupported::Overlay("the backdrop of a blanked display"));
    }
    let programs = runtime
        .map_record()
        .and_then(|record| record.map_updates.as_deref())
        .unwrap_or_default();
    if let Some(what) = effect_refusal(runtime.map_effects(), runtime.map_updates(), programs)
        .or_else(|| camera_refusal(runtime.camera()))
    {
        return Err(Unsupported::Effect(what));
    }
    Ok(())
}

/// The pictures of the field `session` shows, once nothing on it is
/// something the pictures cannot show ([`map_layer`]'s refusals).
pub(crate) fn field_pictures(
    session: &Session,
    pack: &PackOverlay,
) -> Result<MapPictures, Unsupported> {
    field_map_refusal(session)?;
    MapPictures::load(session.runtime(), pack)
}

/// What of the map's effects and updates the pictures cannot show, if
/// anything. Scroll writes report only the latest call, so refuse those
/// programs by kind. The runtime retains belt blits and the art frame.
fn effect_refusal(
    effects: &EffectOutcome,
    updates: &MapUpdateView,
    programs: &[MapUpdate],
) -> Option<String> {
    if let Some(update) = updates.unsupported.first() {
        return Some(format!(
            "map update {:#04x}, which needs {}",
            update.index, update.missing
        ));
    }
    let gaps = [
        (
            effects.unresolved_layout_writes > 0,
            "layout writes the pack has not resolved",
        ),
        (
            effects.undecoded_entries > 0,
            "map effect entries the pack has not decoded",
        ),
        (
            programs.iter().any(|update| {
                matches!(
                    update.program,
                    UpdateProgram::Tunnels | UpdateProgram::Scroll { .. }
                )
            }),
            "line scroll",
        ),
    ];
    gaps.into_iter()
        .find(|(active, _)| *active)
        .map(|(_, what)| what.to_owned())
}

/// What of the camera the pictures cannot show, if anything: they hold both
/// planes together, so foreground and background must share position, edge
/// rule, and (when wrapping) a positive map extent.
pub(crate) fn camera_refusal(camera: &Camera) -> Option<String> {
    let (fg, bg) = (CameraPlane::Foreground, CameraPlane::Background);
    if camera.position_on(fg) != camera.position_on(bg) {
        return Some(format!(
            "the planes scrolled apart (foreground {:?}, background {:?})",
            camera.position_on(fg),
            camera.position_on(bg)
        ));
    }
    let (fg_bounds, bg_bounds) = (camera.bounds_on(fg), camera.bounds_on(bg));
    if fg_bounds.edges != bg_bounds.edges {
        return Some(format!(
            "planes with different edge rules (foreground {:?}, background {:?})",
            fg_bounds.edges, bg_bounds.edges
        ));
    }
    if fg_bounds.edges == CameraEdges::Wrapping {
        if fg_bounds.width != bg_bounds.width || fg_bounds.height != bg_bounds.height {
            return Some(format!(
                "wrapping planes with different extents (foreground {}x{}, background {}x{})",
                fg_bounds.width, fg_bounds.height, bg_bounds.width, bg_bounds.height
            ));
        }
        if fg_bounds.width <= 0 || fg_bounds.height <= 0 {
            return Some("a wrapping map with empty extent".to_owned());
        }
    }
    None
}

#[cfg(test)]
mod tests;
