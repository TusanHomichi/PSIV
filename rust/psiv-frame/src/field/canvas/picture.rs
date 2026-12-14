//! Bounded, compact map-picture storage for [`super::FieldCanvas`].
//!
//! Avoids holding decoded full 4096x4096 boards on the Rust heap while
//! preserving retail art validation, wrapping seams, widescreen/guard viewports,
//! layout patch erasure, conveyor belts, art cycles and baked RGBA mod support:
//!
//! - Small/medium maps (`width * height * bpp <= plane_budget`) store packed
//!   pixels directly (`1 B/px` live-indexed or `4 B/px` baked RGBA).
//! - Tile-structured large maps (such as 4096x4096 overworlds) deduplicate
//!   16x16 tiles during row-streaming PNG decode into a `u16` grid + unique
//!   tile pool whenever total bytes stay within `plane_budget`, covering the
//!   entire map with zero re-decodes while panning.
//! - Incompressible large maps (such as noisy baked RGBA mods) abort tiling
//!   mid-stream in the same pass and retain a bounded nearby crop window
//!   (`<= plane_budget`) centered on the active viewport, re-centering only
//!   when the viewport moves past the retained margin.

use psiv_core::CameraEdges;
use psiv_core::palette::PALETTE_WORDS;
use psiv_pack::png;

use super::FieldViewport;
use super::atlas::{CompactAtlas, MapRowDecoder, TRANSPARENT_INDEX, bpp_for};
use crate::frame::FieldTarget;
use crate::map::{MAP_COLOURS, MapImageSource, MapView, TileBlit, map_palette, map_views_in};
use crate::software::ArtError;

/// Tile edge in pixels for deduplicated large-map storage.
const TILE_EDGE: usize = 16;
const TILE_PIXELS: usize = TILE_EDGE * TILE_EDGE;

/// Minimum per-plane byte budget: one maximum baked RGBA viewport.
pub(super) const MIN_PLANE_PICTURE_BYTES: usize =
    FieldViewport::MAX_WIDTH * FieldViewport::MAX_HEIGHT * 4;

/// Bounded nearby crop rectangle inside a full `(full_w, full_h)` picture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct WindowRect {
    pub(super) x: usize,
    pub(super) y: usize,
    pub(super) width: usize,
    pub(super) height: usize,
}

impl WindowRect {
    /// Plans a bounded crop window covering `viewport` inside `(full_w, full_h)`
    /// within `plane_budget` bytes (`width * height * bpp <= plane_budget`),
    /// giving balanced nearby margin in all four directions.
    pub(super) fn plan(
        full_w: usize,
        full_h: usize,
        bpp: usize,
        plane_budget: usize,
        viewport: FieldViewport,
        edges: CameraEdges,
    ) -> Self {
        let min_w = viewport.width().min(full_w).max(1);
        let min_h = viewport.height().min(full_h).max(1);
        let max_pixels = (plane_budget / bpp).max(min_w * min_h);

        let mut lo = 0usize;
        let mut hi = full_w.max(full_h);
        while lo < hi {
            let mid = lo + (hi - lo).div_ceil(2);
            let w = min_w.saturating_add(mid.saturating_mul(2)).min(full_w);
            let h = min_h.saturating_add(mid.saturating_mul(2)).min(full_h);
            if w.checked_mul(h).is_some_and(|px| px <= max_pixels) {
                lo = mid;
            } else {
                hi = mid - 1;
            }
        }
        let mut win_w = min_w.saturating_add(lo.saturating_mul(2)).min(full_w);
        let mut win_h = min_h.saturating_add(lo.saturating_mul(2)).min(full_h);
        if win_h == full_h && win_w < full_w {
            win_w = (max_pixels / win_h).max(win_w).min(full_w);
        } else if win_w == full_w && win_h < full_h {
            win_h = (max_pixels / win_w).max(win_h).min(full_h);
        }

        let x = Self::anchor_axis(full_w, win_w, viewport.origin().0, viewport.width(), edges);
        let y = Self::anchor_axis(full_h, win_h, viewport.origin().1, viewport.height(), edges);
        Self {
            x,
            y,
            width: win_w,
            height: win_h,
        }
    }

    fn anchor_axis(
        full: usize,
        win: usize,
        origin: i32,
        vp_len: usize,
        edges: CameraEdges,
    ) -> usize {
        if win >= full {
            return 0;
        }
        match edges {
            CameraEdges::Wrapping => {
                let vp_start = i64::from(origin).rem_euclid(full as i64) as usize;
                let pad = win.saturating_sub(vp_len.min(full)) / 2;
                (vp_start + full - (pad % full)) % full
            }
            CameraEdges::Clamped => {
                let start = i64::from(origin);
                let end = start + vp_len as i64;
                let lo = start.max(0).min(full as i64) as usize;
                let hi = end.max(0).min(full as i64) as usize;
                if lo < hi {
                    let center = lo + (hi - lo) / 2;
                    center.saturating_sub(win / 2).min(full - win)
                } else if origin < 0 {
                    0
                } else {
                    full - win
                }
            }
        }
    }

    pub(super) fn covers(
        self,
        full_w: usize,
        full_h: usize,
        viewport: FieldViewport,
        edges: CameraEdges,
    ) -> bool {
        Self::axis_covers(
            full_w,
            self.x,
            self.width,
            viewport.origin().0,
            viewport.width(),
            edges,
        ) && Self::axis_covers(
            full_h,
            self.y,
            self.height,
            viewport.origin().1,
            viewport.height(),
            edges,
        )
    }

    fn axis_covers(
        full: usize,
        win_start: usize,
        win_len: usize,
        origin: i32,
        vp_len: usize,
        edges: CameraEdges,
    ) -> bool {
        if win_len >= full {
            return true;
        }
        match edges {
            CameraEdges::Wrapping => {
                if vp_len > win_len {
                    return false;
                }
                let vp_start = i64::from(origin).rem_euclid(full as i64) as usize;
                let rel = (vp_start + full - win_start) % full;
                rel + vp_len <= win_len
            }
            CameraEdges::Clamped => {
                let start = i64::from(origin);
                let end = start + vp_len as i64;
                let lo = start.max(0).min(full as i64) as usize;
                let hi = end.max(0).min(full as i64) as usize;
                lo >= hi || (lo >= win_start && hi <= win_start + win_len)
            }
        }
    }

    fn local_offset(map_coord: usize, win_start: usize, full: usize) -> usize {
        if map_coord >= win_start {
            map_coord - win_start
        } else {
            map_coord + full - win_start
        }
    }

    fn axis_intersects(
        full: usize,
        win_start: usize,
        win_len: usize,
        pos: usize,
        len: usize,
    ) -> bool {
        if win_len >= full {
            return true;
        }
        let win_end = win_start + win_len;
        let pos_end = pos + len;
        if win_end <= full {
            pos < win_end && pos_end > win_start
        } else {
            pos_end > win_start || pos < (win_end - full)
        }
    }

    pub(super) fn intersects_rect(
        self,
        full_w: usize,
        full_h: usize,
        x: usize,
        y: usize,
        w: usize,
        h: usize,
    ) -> bool {
        Self::axis_intersects(full_w, self.x, self.width, x, w)
            && Self::axis_intersects(full_h, self.y, self.height, y, h)
    }
}

/// Compact storage representation of a decoded map plane picture.
#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PictureStorageKind {
    Full,
    Tiled,
    Windowed,
}

enum PictureStorage {
    Full(Vec<u8>),
    Tiled {
        cols: usize,
        grid: Vec<u16>,
        tiles: Vec<u8>,
    },
    Windowed {
        window: WindowRect,
        data: Vec<u8>,
    },
}

/// One decoded map plane picture (base or priority overlay) bounded by
/// `plane_picture_max_bytes` while retaining full map dimensions.
pub(super) struct CachedPicture {
    width: usize,
    height: usize,
    indexed: bool,
    storage: PictureStorage,
}

impl CachedPicture {
    pub(super) fn width(&self) -> usize {
        self.width
    }

    pub(super) fn height(&self) -> usize {
        self.height
    }

    pub(super) fn is_indexed(&self) -> bool {
        self.indexed
    }

    #[cfg(test)]
    pub(super) fn storage_kind(&self) -> PictureStorageKind {
        match &self.storage {
            PictureStorage::Full(_) => PictureStorageKind::Full,
            PictureStorage::Tiled { .. } => PictureStorageKind::Tiled,
            PictureStorage::Windowed { .. } => PictureStorageKind::Windowed,
        }
    }

    pub(super) fn is_windowed(&self) -> bool {
        matches!(self.storage, PictureStorage::Windowed { .. })
    }

    pub(super) fn covers(&self, viewport: FieldViewport, edges: CameraEdges) -> bool {
        match &self.storage {
            PictureStorage::Full(_) | PictureStorage::Tiled { .. } => true,
            PictureStorage::Windowed { window, .. } => {
                window.covers(self.width, self.height, viewport, edges)
            }
        }
    }

    /// Exact allocated heap bytes retained for this picture's pixel/tile data.
    pub(super) fn byte_size(&self) -> usize {
        match &self.storage {
            PictureStorage::Full(data) | PictureStorage::Windowed { data, .. } => data.capacity(),
            PictureStorage::Tiled { grid, tiles, .. } => {
                grid.capacity() * std::mem::size_of::<u16>() + tiles.capacity()
            }
        }
    }

    /// Draws this picture into `target` at map-space `origin` under `edges`,
    /// matching [`crate::map::draw_picture_in`] pixel-for-pixel.
    pub(super) fn draw_into<T: FieldTarget>(
        &self,
        target: &mut T,
        origin: (i32, i32),
        edges: CameraEdges,
        words: &[u16; PALETTE_WORDS],
    ) {
        let viewport = (target.width(), target.height());
        let views = map_views_in((self.width, self.height), origin, viewport, edges);
        if views.is_empty() {
            return;
        }
        let live = self.indexed.then(|| map_palette(words));
        match &self.storage {
            PictureStorage::Full(data) => draw_dense_views(
                data,
                self.width,
                None,
                (self.width, self.height),
                live.as_ref(),
                &views,
                target,
            ),
            PictureStorage::Windowed { window, data } => draw_dense_views(
                data,
                window.width,
                Some(*window),
                (self.width, self.height),
                live.as_ref(),
                &views,
                target,
            ),
            PictureStorage::Tiled { cols, grid, tiles } => {
                draw_tiled_views(*cols, grid, tiles, live.as_ref(), &views, target);
            }
        }
    }
}

fn draw_dense_views<T: FieldTarget>(
    data: &[u8],
    stride_px: usize,
    window: Option<WindowRect>,
    full_dims: (usize, usize),
    live: Option<&[[u8; 3]; MAP_COLOURS]>,
    views: &[MapView],
    target: &mut T,
) {
    if let Some(live) = live {
        for view in views {
            let src_x = view.source.x as usize;
            let src_y = view.source.y as usize;
            let width = view.source.width as usize;
            let height = view.source.height as usize;
            let (wx0, wy0) = match window {
                Some(win) => (
                    WindowRect::local_offset(src_x, win.x, full_dims.0),
                    WindowRect::local_offset(src_y, win.y, full_dims.1),
                ),
                None => (src_x, src_y),
            };
            for dy in 0..height {
                let row = (wy0 + dy) * stride_px + wx0;
                let screen_y = view.dest.1 + dy as i32;
                for (dx, &slot) in data[row..row + width].iter().enumerate() {
                    if slot != TRANSPARENT_INDEX {
                        target.put_rgb(view.dest.0 + dx as i32, screen_y, live[usize::from(slot)]);
                    }
                }
            }
        }
    } else {
        let pixels = data.as_chunks::<4>().0;
        for view in views {
            let src_x = view.source.x as usize;
            let src_y = view.source.y as usize;
            let width = view.source.width as usize;
            let height = view.source.height as usize;
            let (wx0, wy0) = match window {
                Some(win) => (
                    WindowRect::local_offset(src_x, win.x, full_dims.0),
                    WindowRect::local_offset(src_y, win.y, full_dims.1),
                ),
                None => (src_x, src_y),
            };
            for dy in 0..height {
                let row = (wy0 + dy) * stride_px + wx0;
                let screen_y = view.dest.1 + dy as i32;
                for (dx, &rgba) in pixels[row..row + width].iter().enumerate() {
                    target.put_rgba(view.dest.0 + dx as i32, screen_y, rgba);
                }
            }
        }
    }
}

fn draw_tiled_views<T: FieldTarget>(
    cols: usize,
    grid: &[u16],
    tiles: &[u8],
    live: Option<&[[u8; 3]; MAP_COLOURS]>,
    views: &[MapView],
    target: &mut T,
) {
    if let Some(live) = live {
        for view in views {
            let src_x = view.source.x as usize;
            let src_y = view.source.y as usize;
            let width = view.source.width as usize;
            let height = view.source.height as usize;
            for dy in 0..height {
                let my = src_y + dy;
                let ty = my / TILE_EDGE;
                let in_y = my % TILE_EDGE;
                let screen_y = view.dest.1 + dy as i32;
                let grid_row = ty * cols;
                let mut dx = 0usize;
                while dx < width {
                    let mx = src_x + dx;
                    let tx = mx / TILE_EDGE;
                    let in_x = mx % TILE_EDGE;
                    let run = (TILE_EDGE - in_x).min(width - dx);
                    let tile_id = usize::from(grid[grid_row + tx]);
                    let start = tile_id * TILE_PIXELS + in_y * TILE_EDGE + in_x;
                    for (i, &slot) in tiles[start..start + run].iter().enumerate() {
                        if slot != TRANSPARENT_INDEX {
                            target.put_rgb(
                                view.dest.0 + (dx + i) as i32,
                                screen_y,
                                live[usize::from(slot)],
                            );
                        }
                    }
                    dx += run;
                }
            }
        }
    } else {
        let tile_pixels = tiles.as_chunks::<4>().0;
        for view in views {
            let src_x = view.source.x as usize;
            let src_y = view.source.y as usize;
            let width = view.source.width as usize;
            let height = view.source.height as usize;
            for dy in 0..height {
                let my = src_y + dy;
                let ty = my / TILE_EDGE;
                let in_y = my % TILE_EDGE;
                let screen_y = view.dest.1 + dy as i32;
                let grid_row = ty * cols;
                let mut dx = 0usize;
                while dx < width {
                    let mx = src_x + dx;
                    let tx = mx / TILE_EDGE;
                    let in_x = mx % TILE_EDGE;
                    let run = (TILE_EDGE - in_x).min(width - dx);
                    let tile_id = usize::from(grid[grid_row + tx]);
                    let start = tile_id * TILE_PIXELS + in_y * TILE_EDGE + in_x;
                    for (i, &rgba) in tile_pixels[start..start + run].iter().enumerate() {
                        target.put_rgba(view.dest.0 + (dx + i) as i32, screen_y, rgba);
                    }
                    dx += run;
                }
            }
        }
    }
}

const EMPTY_BUCKET: u16 = u16::MAX;
const INITIAL_BUCKET_COUNT: usize = 256;

fn hash_tile(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h ^= h >> 33;
    h = h.wrapping_mul(0xff51_afd7_ed55_8ccd);
    h ^= h >> 33;
    h
}

struct TileBuilder {
    width: usize,
    cols: usize,
    bpp: usize,
    max_unique_tiles: usize,
    grid: Vec<u16>,
    tiles: Vec<u8>,
    unique_tiles: usize,
    buckets: Vec<u16>,
    strip: Vec<u8>,
    strip_rows: usize,
    scratch_tile: Vec<u8>,
}

impl TileBuilder {
    fn try_new(width: usize, height: usize, bpp: usize, plane_budget: usize) -> Option<Self> {
        let cols = width.div_ceil(TILE_EDGE);
        let rows = height.div_ceil(TILE_EDGE);
        let grid_len = cols.checked_mul(rows)?;
        let grid_bytes = grid_len.checked_mul(std::mem::size_of::<u16>())?;
        let tile_bytes = TILE_PIXELS * bpp;
        let strip_bytes = width.checked_mul(TILE_EDGE)?.checked_mul(bpp)?;
        if grid_bytes + tile_bytes > plane_budget || strip_bytes > plane_budget {
            return None;
        }
        let max_unique_tiles =
            ((plane_budget - grid_bytes) / tile_bytes).min(usize::from(EMPTY_BUCKET));
        if max_unique_tiles == 0 {
            return None;
        }
        Some(Self {
            width,
            cols,
            bpp,
            max_unique_tiles,
            grid: Vec::with_capacity(grid_len),
            tiles: Vec::new(),
            unique_tiles: 0,
            buckets: vec![EMPTY_BUCKET; INITIAL_BUCKET_COUNT],
            strip: vec![0u8; strip_bytes],
            strip_rows: 0,
            scratch_tile: vec![0u8; tile_bytes],
        })
    }

    fn intern_scratch_tile(&mut self) -> Option<u16> {
        let mask = self.buckets.len() - 1;
        let mut slot = (hash_tile(&self.scratch_tile) as usize) & mask;
        let tile_bytes = self.scratch_tile.len();
        loop {
            let entry = self.buckets[slot];
            if entry == EMPTY_BUCKET {
                if self.unique_tiles >= self.max_unique_tiles {
                    return None;
                }
                if self.tiles.len() + tile_bytes > self.tiles.capacity() {
                    let remaining = self.max_unique_tiles - self.unique_tiles;
                    let grow = self.unique_tiles.max(16).min(remaining);
                    self.tiles.reserve_exact(grow * tile_bytes);
                }
                let id = self.unique_tiles as u16;
                self.unique_tiles += 1;
                self.tiles.extend_from_slice(&self.scratch_tile);
                self.buckets[slot] = id;
                if self.unique_tiles * 2 >= self.buckets.len() {
                    self.grow_buckets();
                }
                return Some(id);
            }
            let start = usize::from(entry) * tile_bytes;
            if &self.tiles[start..start + tile_bytes] == self.scratch_tile.as_slice() {
                return Some(entry);
            }
            slot = (slot + 1) & mask;
        }
    }

    fn grow_buckets(&mut self) {
        let new_len = self.buckets.len() * 2;
        let mask = new_len - 1;
        let mut new_buckets = vec![EMPTY_BUCKET; new_len];
        let tile_bytes = self.scratch_tile.len();
        for id in 0..self.unique_tiles {
            let start = id * tile_bytes;
            let mut slot = (hash_tile(&self.tiles[start..start + tile_bytes]) as usize) & mask;
            while new_buckets[slot] != EMPTY_BUCKET {
                slot = (slot + 1) & mask;
            }
            new_buckets[slot] = id as u16;
        }
        self.buckets = new_buckets;
    }

    fn push_row(&mut self, row: &[u8]) -> bool {
        let row_bytes = self.width * self.bpp;
        let dst = self.strip_rows * row_bytes;
        self.strip[dst..dst + row_bytes].copy_from_slice(row);
        self.strip_rows += 1;
        if self.strip_rows == TILE_EDGE {
            return self.flush_strip();
        }
        true
    }

    fn flush_strip(&mut self) -> bool {
        if self.strip_rows == 0 {
            return true;
        }
        let row_bytes = self.width * self.bpp;
        let tile_row_bytes = TILE_EDGE * self.bpp;
        for tx in 0..self.cols {
            let x0 = tx * TILE_EDGE;
            let copy_px = TILE_EDGE.min(self.width - x0);
            let copy_bytes = copy_px * self.bpp;
            self.scratch_tile.fill(0);
            for ry in 0..self.strip_rows {
                let src = ry * row_bytes + x0 * self.bpp;
                let dst = ry * tile_row_bytes;
                self.scratch_tile[dst..dst + copy_bytes]
                    .copy_from_slice(&self.strip[src..src + copy_bytes]);
            }
            let Some(id) = self.intern_scratch_tile() else {
                return false;
            };
            self.grid.push(id);
        }
        self.strip_rows = 0;
        true
    }

    fn finish(mut self) -> Option<PictureStorage> {
        if !self.flush_strip() {
            return None;
        }
        self.grid.shrink_to_fit();
        self.tiles.shrink_to_fit();
        Some(PictureStorage::Tiled {
            cols: self.cols,
            grid: self.grid,
            tiles: self.tiles,
        })
    }
}

enum PictureAccumulator {
    Full {
        data: Vec<u8>,
    },
    Bounded {
        full_w: usize,
        full_h: usize,
        bpp: usize,
        window: WindowRect,
        window_data: Vec<u8>,
        tiler: Option<Box<TileBuilder>>,
    },
}

impl PictureAccumulator {
    fn new(
        full_w: usize,
        full_h: usize,
        bpp: usize,
        plane_budget: usize,
        viewport: FieldViewport,
        edges: CameraEdges,
        allow_tiling: bool,
    ) -> Self {
        let raw_bytes = full_w
            .checked_mul(full_h)
            .and_then(|px| px.checked_mul(bpp));
        if let Some(bytes) = raw_bytes
            && bytes <= plane_budget
        {
            Self::Full {
                data: Vec::with_capacity(bytes),
            }
        } else {
            let window = WindowRect::plan(full_w, full_h, bpp, plane_budget, viewport, edges);
            let win_bytes = window.width * window.height * bpp;
            let tiler = if allow_tiling {
                TileBuilder::try_new(full_w, full_h, bpp, plane_budget).map(Box::new)
            } else {
                None
            };
            Self::Bounded {
                full_w,
                full_h,
                bpp,
                window,
                window_data: vec![0u8; win_bytes],
                tiler,
            }
        }
    }

    fn push_row(&mut self, y: usize, row: &[u8]) {
        match self {
            Self::Full { data } => data.extend_from_slice(row),
            Self::Bounded {
                full_w,
                full_h,
                bpp,
                window,
                window_data,
                tiler,
            } => {
                let wy = (y + *full_h - window.y) % *full_h;
                if wy < window.height {
                    let dst_row = wy * window.width * *bpp;
                    let len1 = (*full_w - window.x).min(window.width);
                    let src1 = window.x * *bpp;
                    let bytes1 = len1 * *bpp;
                    window_data[dst_row..dst_row + bytes1]
                        .copy_from_slice(&row[src1..src1 + bytes1]);
                    if len1 < window.width {
                        let len2 = window.width - len1;
                        let bytes2 = len2 * *bpp;
                        window_data[dst_row + bytes1..dst_row + bytes1 + bytes2]
                            .copy_from_slice(&row[..bytes2]);
                    }
                }
                if let Some(builder) = tiler.as_mut()
                    && !builder.push_row(row)
                {
                    *tiler = None;
                }
            }
        }
    }

    fn finish(self) -> PictureStorage {
        match self {
            Self::Full { mut data } => {
                data.shrink_to_fit();
                PictureStorage::Full(data)
            }
            Self::Bounded {
                window,
                mut window_data,
                tiler,
                ..
            } => {
                if let Some(tiled) = tiler.and_then(|tiler| tiler.finish()) {
                    tiled
                } else {
                    window_data.shrink_to_fit();
                    PictureStorage::Windowed {
                        window,
                        data: window_data,
                    }
                }
            }
        }
    }
}

pub(super) struct DecodePictureRequest<'a> {
    pub(super) source: MapImageSource<'a>,
    pub(super) path: &'a str,
    pub(super) data: &'a [u8],
    pub(super) expected_indexed: Option<bool>,
    pub(super) mode_mismatch_error: &'a str,
    pub(super) patch_atlas: Option<&'a CompactAtlas>,
    pub(super) patch_blits: &'a [TileBlit],
    pub(super) viewport: FieldViewport,
    pub(super) edges: CameraEdges,
    pub(super) plane_budget: usize,
    pub(super) allow_tiling: bool,
}

/// Stream-decodes a map plane PNG directly into a bounded [`CachedPicture`],
/// validating every pixel and applying `patch_blits` on the fly without ever
/// allocating a full decoded large map board.
pub(super) fn decode_cached_picture(
    req: DecodePictureRequest<'_>,
) -> Result<CachedPicture, ArtError> {
    struct State<'a> {
        dec: MapRowDecoder<'a>,
        dims: (usize, usize),
        indexed: bool,
        row_buf: Vec<u8>,
        scratch_rgba: Vec<u8>,
        accum: PictureAccumulator,
    }
    let state = png::decode_rows(
        req.data,
        |error| ArtError(format!("{}: {}", req.path, error.0)),
        |header| {
            let dec = MapRowDecoder::from_header(req.source, req.path, header)?;
            let indexed = dec.is_indexed();
            if let Some(expected) = req.expected_indexed
                && indexed != expected
            {
                return Err(ArtError(req.mode_mismatch_error.to_owned()));
            }
            if let Some(atlas) = req.patch_atlas
                && atlas.is_indexed() != indexed
            {
                return Err(ArtError(
                    "patch atlas does not match the map's colours".into(),
                ));
            }
            let bpp = bpp_for(indexed);
            let row_buf = Vec::with_capacity(header.width * bpp);
            let scratch_rgba = if matches!(dec, MapRowDecoder::PackIndexRgba(_)) {
                Vec::with_capacity(header.width * 4)
            } else {
                Vec::new()
            };
            let accum = PictureAccumulator::new(
                header.width,
                header.height,
                bpp,
                req.plane_budget,
                req.viewport,
                req.edges,
                req.allow_tiling,
            );
            Ok(State {
                dec,
                dims: (header.width, header.height),
                indexed,
                row_buf,
                scratch_rgba,
                accum,
            })
        },
        |state, y, png_row| {
            state.dec.decode_row(
                req.path,
                png_row,
                &mut state.row_buf,
                &mut state.scratch_rgba,
            )?;
            if let Some(atlas) = req.patch_atlas
                && !req.patch_blits.is_empty()
            {
                atlas.apply_blits_to_row(y, req.patch_blits, &mut state.row_buf);
            }
            state.accum.push_row(y, &state.row_buf);
            Ok(())
        },
    )?;
    Ok(CachedPicture {
        width: state.dims.0,
        height: state.dims.1,
        indexed: state.indexed,
        storage: state.accum.finish(),
    })
}
