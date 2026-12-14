//! Streaming map row decoder and compact patch/conveyor tile atlas for
//! [`super::FieldCanvas`].

use std::collections::{BTreeMap, BTreeSet};

use psiv_core::CameraEdges;
use psiv_core::palette::PALETTE_WORDS;
use psiv_data::PackOverlay;
use psiv_pack::png;

use crate::frame::FieldTarget;
use crate::indexed::{PngRgbaFormat, validate_indexed_chunks};
use crate::map::{
    MAP_COLOURS, MapImageSource, TileBlit, map_image_source, map_palette, map_views_in,
};
use crate::software::ArtError;

/// Sentinel value in 1-byte/pixel live-indexed storage marking a transparent
/// pixel. Disjoint from valid opaque field CRAM slots (`0..MAP_COLOURS`).
pub(super) const TRANSPARENT_INDEX: u8 = 0xFF;

pub(super) fn bpp_for(indexed: bool) -> usize {
    if indexed { 1 } else { 4 }
}

fn source_path<'a>(source: MapImageSource<'a>, name: &'a str) -> &'a str {
    match source {
        MapImageSource::PackIndex(indexed) => indexed,
        MapImageSource::Rewrite | MapImageSource::Baked => name,
    }
}

pub(super) fn read_map_asset_bytes<'a>(
    pack: &PackOverlay,
    images: Option<&'a BTreeMap<String, String>>,
    name: &'a str,
    wants_live: bool,
) -> Result<(MapImageSource<'a>, &'a str, Vec<u8>), ArtError> {
    let source = map_image_source(wants_live, images, name);
    let path = source_path(source, name);
    let data = pack
        .read_asset_bytes(path)
        .map_err(|error| ArtError(format!("{path}: {error}")))?;
    Ok((source, path, data))
}

/// Determines whether `(source, colour)` decodes as live-indexed or baked RGBA,
/// matching [`crate::map::MapPicture::decode`].
pub(super) fn source_is_indexed(source: MapImageSource<'_>, colour: u8) -> bool {
    match (source, colour) {
        (MapImageSource::Baked, _) => false,
        (MapImageSource::Rewrite, 3) => true,
        (MapImageSource::Rewrite, _) => false,
        (MapImageSource::PackIndex(_), _) => true,
    }
}

pub(super) enum MapRowDecoder<'a> {
    IndexedDirect {
        palette_len: usize,
        trns: &'a [u8],
    },
    PackIndexPlte {
        palette: &'a [[u8; 3]],
        trns: &'a [u8],
    },
    PackIndexRgba(PngRgbaFormat<'a>),
    Baked(PngRgbaFormat<'a>),
}

impl<'a> MapRowDecoder<'a> {
    pub(super) fn from_header(
        source: MapImageSource<'_>,
        path: &str,
        header: png::Header<'a>,
    ) -> Result<Self, ArtError> {
        let valid_dims = i32::try_from(header.width).is_ok_and(|w| w > 0)
            && i32::try_from(header.height).is_ok_and(|h| h > 0)
            && header.width.checked_mul(header.height).is_some();
        if !valid_dims {
            return Err(ArtError(format!(
                "{path}: invalid dimensions {}x{}",
                header.width, header.height
            )));
        }
        match (source, header.colour) {
            (MapImageSource::Baked, _) => Ok(Self::Baked(PngRgbaFormat::from_chunks(
                path,
                header.colour,
                header.plte,
                header.trns,
            )?)),
            (MapImageSource::Rewrite, 3) => {
                if let Some(alpha) = header.trns.iter().find(|&&a| a != 0 && a != 255) {
                    return Err(ArtError(format!(
                        "{path} has a partial alpha {alpha}, which the VDP cannot show"
                    )));
                }
                let palette = validate_indexed_chunks(path, header.plte, header.trns)?;
                Ok(Self::IndexedDirect {
                    palette_len: palette.len(),
                    trns: header.trns,
                })
            }
            (MapImageSource::Rewrite, _) => Ok(Self::Baked(PngRgbaFormat::from_chunks(
                path,
                header.colour,
                header.plte,
                header.trns,
            )?)),
            (MapImageSource::PackIndex(_), 3) => {
                if let Some(alpha) = header.trns.iter().find(|&&a| a != 0 && a != 255) {
                    return Err(ArtError(format!(
                        "{path} has a partial alpha {alpha}, which the VDP cannot show"
                    )));
                }
                let palette = validate_indexed_chunks(path, header.plte, header.trns)?;
                Ok(Self::PackIndexPlte {
                    palette,
                    trns: header.trns,
                })
            }
            (MapImageSource::PackIndex(_), _) => Ok(Self::PackIndexRgba(
                PngRgbaFormat::from_chunks(path, header.colour, header.plte, header.trns)?,
            )),
        }
    }

    pub(super) fn is_indexed(&self) -> bool {
        !matches!(self, Self::Baked(_))
    }

    pub(super) fn decode_row(
        &self,
        path: &str,
        png_row: &[u8],
        out: &mut Vec<u8>,
        scratch_rgba: &mut Vec<u8>,
    ) -> Result<(), ArtError> {
        out.clear();
        match self {
            Self::IndexedDirect { palette_len, trns } => {
                for &index in png_row {
                    if usize::from(index) >= *palette_len {
                        return Err(ArtError(format!(
                            "{path}: index {index} has no palette entry"
                        )));
                    }
                    let opaque = trns.get(usize::from(index)) != Some(&0);
                    if opaque {
                        if usize::from(index) >= MAP_COLOURS {
                            return Err(ArtError(format!(
                                "{path}: index {index}, past the field's CRAM lines 0 and 1"
                            )));
                        }
                        out.push(index);
                    } else {
                        out.push(TRANSPARENT_INDEX);
                    }
                }
            }
            Self::PackIndexPlte { palette, trns } => {
                for &index in png_row {
                    let Some(&[r, _, _]) = palette.get(usize::from(index)) else {
                        return Err(ArtError(format!(
                            "{path}: index {index} has no palette entry"
                        )));
                    };
                    let opaque = trns.get(usize::from(index)) != Some(&0);
                    if opaque {
                        if usize::from(r) >= MAP_COLOURS {
                            return Err(ArtError(format!(
                                "{path}: index {r}, past the field's CRAM lines 0 and 1"
                            )));
                        }
                        out.push(r);
                    } else {
                        out.push(TRANSPARENT_INDEX);
                    }
                }
            }
            Self::PackIndexRgba(fmt) => {
                scratch_rgba.clear();
                fmt.decode_row(path, png_row, scratch_rgba)?;
                for &[r, _, _, a] in scratch_rgba.as_chunks::<4>().0 {
                    if a != 0 && a != 255 {
                        return Err(ArtError(format!(
                            "{path} has a partial alpha {a}, which the VDP cannot show"
                        )));
                    }
                    if a == 255 {
                        if usize::from(r) >= MAP_COLOURS {
                            return Err(ArtError(format!(
                                "{path}: index {r}, past the field's CRAM lines 0 and 1"
                            )));
                        }
                        out.push(r);
                    } else {
                        out.push(TRANSPARENT_INDEX);
                    }
                }
            }
            Self::Baked(fmt) => {
                fmt.decode_row(path, png_row, out)?;
            }
        }
        Ok(())
    }
}

/// Validates an entire map PNG row-by-row without retaining any decoded pixel
/// buffer, returning whether it decodes as live-indexed (`true`) or baked RGBA.
pub(super) fn validate_and_probe_mode(
    pack: &PackOverlay,
    images: Option<&BTreeMap<String, String>>,
    name: &str,
    wants_live: bool,
) -> Result<bool, ArtError> {
    let (source, path, data) = read_map_asset_bytes(pack, images, name, wants_live)?;
    let state = png::decode_rows(
        &data,
        |error| ArtError(format!("{path}: {}", error.0)),
        |header| {
            let dec = MapRowDecoder::from_header(source, path, header)?;
            let indexed = dec.is_indexed();
            let row_buf = Vec::with_capacity(header.width * bpp_for(indexed));
            let scratch_rgba = if matches!(dec, MapRowDecoder::PackIndexRgba(_)) {
                Vec::with_capacity(header.width * 4)
            } else {
                Vec::new()
            };
            Ok((dec, indexed, row_buf, scratch_rgba))
        },
        |(dec, _, row_buf, scratch_rgba), _y, png_row| {
            dec.decode_row(path, png_row, row_buf, scratch_rgba)
        },
    )?;
    Ok(state.1)
}

struct SparseTile {
    data: Vec<u8>,
    last_used: u64,
}

enum AtlasStorage {
    /// Contiguous top `rows_stored` rows (`width * rows_stored * bpp` bytes).
    Rows { rows_stored: usize, data: Vec<u8> },
    /// Sparse deduplicated `edge x edge` tile squares keyed by `source_x`.
    Tiles {
        edge: usize,
        tiles: BTreeMap<i32, SparseTile>,
    },
}

/// Compact patch or conveyor-belt tile atlas (`1 B/px` indexed or `4 B/px` baked).
///
/// Only rows `0..edge` are ever addressed by [`crate::map::TileAtlas`], so
/// giant atlases store either rows `0..edge` (when within `atlas_budget`) or
/// only the distinct referenced `edge x edge` tile squares.
pub(super) struct CompactAtlas {
    width: usize,
    height: usize,
    indexed: bool,
    storage: AtlasStorage,
}

impl CompactAtlas {
    pub(super) fn read(
        pack: &PackOverlay,
        images: Option<&BTreeMap<String, String>>,
        name: &str,
        wants_live: bool,
        edge: usize,
        referenced_x: Option<&BTreeSet<i32>>,
        atlas_budget: usize,
    ) -> Result<Self, ArtError> {
        let (source, path, data) = read_map_asset_bytes(pack, images, name, wants_live)?;
        struct State<'a> {
            dec: MapRowDecoder<'a>,
            dims: (usize, usize),
            indexed: bool,
            bpp: usize,
            row_buf: Vec<u8>,
            scratch_rgba: Vec<u8>,
            storage: AtlasStorage,
        }
        let mut state = png::decode_rows(
            &data,
            |error| ArtError(format!("{path}: {}", error.0)),
            |header| {
                let dec = MapRowDecoder::from_header(source, path, header)?;
                let indexed = dec.is_indexed();
                let bpp = bpp_for(indexed);
                let row_buf = Vec::with_capacity(header.width * bpp);
                let scratch_rgba = if matches!(dec, MapRowDecoder::PackIndexRgba(_)) {
                    Vec::with_capacity(header.width * 4)
                } else {
                    Vec::new()
                };
                let rows_needed = if edge == 0 {
                    header.height
                } else {
                    edge.min(header.height)
                };
                let rows_bytes = header
                    .width
                    .checked_mul(rows_needed)
                    .and_then(|px| px.checked_mul(bpp));
                let use_rows = rows_bytes.is_some_and(|b| b <= atlas_budget)
                    || referenced_x.is_none()
                    || edge == 0;
                let storage = if use_rows {
                    AtlasStorage::Rows {
                        rows_stored: rows_needed,
                        data: Vec::with_capacity(rows_bytes.unwrap_or(0)),
                    }
                } else {
                    let mut tiles = BTreeMap::new();
                    let tile_bytes = edge * edge * bpp;
                    for &sx in referenced_x.expect("checked Some above") {
                        if let Ok(sx_u) = usize::try_from(sx)
                            && sx_u.saturating_add(edge) <= header.width
                            && edge <= header.height
                        {
                            tiles.insert(
                                sx,
                                SparseTile {
                                    data: vec![0u8; tile_bytes],
                                    last_used: 0,
                                },
                            );
                        }
                    }
                    AtlasStorage::Tiles { edge, tiles }
                };
                Ok(State {
                    dec,
                    dims: (header.width, header.height),
                    indexed,
                    bpp,
                    row_buf,
                    scratch_rgba,
                    storage,
                })
            },
            |state, y, png_row| {
                state
                    .dec
                    .decode_row(path, png_row, &mut state.row_buf, &mut state.scratch_rgba)?;
                match &mut state.storage {
                    AtlasStorage::Rows { rows_stored, data } => {
                        if y < *rows_stored {
                            data.extend_from_slice(&state.row_buf);
                        }
                    }
                    AtlasStorage::Tiles { edge, tiles } => {
                        if y < *edge {
                            let row_tile_bytes = *edge * state.bpp;
                            for (&sx, tile) in tiles.iter_mut() {
                                let src = sx as usize * state.bpp;
                                let dst = y * row_tile_bytes;
                                tile.data[dst..dst + row_tile_bytes]
                                    .copy_from_slice(&state.row_buf[src..src + row_tile_bytes]);
                            }
                        }
                    }
                }
                Ok(())
            },
        )?;
        match &mut state.storage {
            AtlasStorage::Rows { data, .. } => data.shrink_to_fit(),
            AtlasStorage::Tiles { tiles, .. } => {
                for tile in tiles.values_mut() {
                    tile.data.shrink_to_fit();
                }
            }
        }
        Ok(Self {
            width: state.dims.0,
            height: state.dims.1,
            indexed: state.indexed,
            storage: state.storage,
        })
    }

    pub(super) fn width(&self) -> usize {
        self.width
    }

    pub(super) fn height(&self) -> usize {
        self.height
    }

    pub(super) fn is_indexed(&self) -> bool {
        self.indexed
    }

    pub(super) fn byte_size(&self) -> usize {
        match &self.storage {
            AtlasStorage::Rows { data, .. } => data.capacity(),
            AtlasStorage::Tiles { tiles, .. } => {
                tiles.values().map(|tile| tile.data.capacity()).sum()
            }
        }
    }

    pub(super) fn covers_blits(&self, blits: &[TileBlit]) -> bool {
        match &self.storage {
            AtlasStorage::Rows { rows_stored, .. } => blits.iter().all(|b| {
                (b.edge as usize) <= *rows_stored && (b.source_x + b.edge) as usize <= self.width
            }),
            AtlasStorage::Tiles { edge, tiles } => blits
                .iter()
                .all(|b| b.edge as usize == *edge && tiles.contains_key(&b.source_x)),
        }
    }

    pub(super) fn touch_blits(&mut self, blits: &[TileBlit], use_tick: u64) {
        if let AtlasStorage::Tiles { tiles, .. } = &mut self.storage {
            for blit in blits {
                if let Some(tile) = tiles.get_mut(&blit.source_x) {
                    tile.last_used = use_tick;
                }
            }
        }
    }

    /// Merges newly decoded sparse tiles into `self`, refreshing `active_x`
    /// timestamps and LRU-evicting inactive tiles until `byte_size() <= atlas_budget`.
    /// Returns `Err(incoming)` when either atlas uses contiguous `Rows` storage
    /// or dimensions/format differ.
    pub(super) fn merge_sparse(
        &mut self,
        incoming: Self,
        active_x: &BTreeSet<i32>,
        use_tick: u64,
        atlas_budget: usize,
    ) -> Result<(), Self> {
        let Self {
            width,
            height,
            indexed,
            storage,
        } = incoming;
        if self.width != width || self.height != height || self.indexed != indexed {
            return Err(Self {
                width,
                height,
                indexed,
                storage,
            });
        }
        let AtlasStorage::Tiles {
            edge: in_edge,
            tiles: in_tiles,
        } = storage
        else {
            return Err(Self {
                width,
                height,
                indexed,
                storage,
            });
        };
        let AtlasStorage::Tiles { edge, tiles } = &mut self.storage else {
            return Err(Self {
                width,
                height,
                indexed,
                storage: AtlasStorage::Tiles {
                    edge: in_edge,
                    tiles: in_tiles,
                },
            });
        };
        if *edge != in_edge {
            return Err(Self {
                width,
                height,
                indexed,
                storage: AtlasStorage::Tiles {
                    edge: in_edge,
                    tiles: in_tiles,
                },
            });
        }
        for &sx in active_x {
            if let Some(tile) = tiles.get_mut(&sx) {
                tile.last_used = use_tick;
            }
        }
        for (sx, mut tile) in in_tiles {
            tile.last_used = use_tick;
            tiles.insert(sx, tile);
        }
        while tiles
            .values()
            .map(|tile| tile.data.capacity())
            .sum::<usize>()
            > atlas_budget
        {
            let victim = tiles
                .iter()
                .filter(|&(sx, _)| !active_x.contains(sx))
                .min_by_key(|&(&sx, tile)| (tile.last_used, sx))
                .map(|(&sx, _)| sx);
            let Some(sx) = victim else {
                break;
            };
            tiles.remove(&sx);
        }
        Ok(())
    }

    #[cfg(test)]
    pub(super) fn sparse_tile_count(&self) -> Option<usize> {
        match &self.storage {
            AtlasStorage::Rows { .. } => None,
            AtlasStorage::Tiles { tiles, .. } => Some(tiles.len()),
        }
    }

    fn tile_row_slice(&self, source_x: i32, tile_y: usize, edge: usize) -> &[u8] {
        let bpp = bpp_for(self.indexed);
        match &self.storage {
            AtlasStorage::Rows { data, .. } => {
                let start = (tile_y * self.width + source_x as usize) * bpp;
                &data[start..start + edge * bpp]
            }
            AtlasStorage::Tiles {
                edge: stored_edge,
                tiles,
            } => {
                debug_assert_eq!(*stored_edge, edge);
                let tile = tiles
                    .get(&source_x)
                    .expect("sparse atlas ensured for active blit");
                let start = tile_y * edge * bpp;
                &tile.data[start..start + edge * bpp]
            }
        }
    }

    /// Overwrites patched tile spans in `row_buf` for map row `map_y`,
    /// replacing transparent and partial-alpha pixels alike.
    pub(super) fn apply_blits_to_row(&self, map_y: usize, blits: &[TileBlit], row_buf: &mut [u8]) {
        let bpp = bpp_for(self.indexed);
        let y_i32 = map_y as i32;
        for &TileBlit {
            source_x,
            x,
            y,
            edge,
        } in blits
        {
            if y_i32 < y || y_i32 >= y + edge {
                continue;
            }
            let tile_y = (y_i32 - y) as usize;
            let src = self.tile_row_slice(source_x, tile_y, edge as usize);
            let dst_start = x as usize * bpp;
            row_buf[dst_start..dst_start + edge as usize * bpp].copy_from_slice(src);
        }
    }

    /// Draws active conveyor-belt tiles into `target`, matching
    /// [`crate::map::draw_belt_blits_in`] pixel-for-pixel.
    pub(super) fn draw_belt_blits_into<T: FieldTarget>(
        &self,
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
        let live = self.indexed.then(|| map_palette(words));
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
                let start_dx = (ix0 - x) as usize;
                let span_w = (ix1 - ix0) as usize;
                for map_y in iy0..iy1 {
                    let tile_y = (map_y - y) as usize;
                    let screen_y = view.dest.1 + (map_y - vy0);
                    let row = self.tile_row_slice(source_x, tile_y, edge as usize);
                    if let Some(live) = live.as_ref() {
                        for (i, &slot) in row[start_dx..start_dx + span_w].iter().enumerate() {
                            if slot != TRANSPARENT_INDEX {
                                target.put_rgb(
                                    view.dest.0 + (ix0 - vx0) + i as i32,
                                    screen_y,
                                    live[usize::from(slot)],
                                );
                            }
                        }
                    } else {
                        let pixels = row.as_chunks::<4>().0;
                        for (i, &rgba) in pixels[start_dx..start_dx + span_w].iter().enumerate() {
                            target.put_rgba(view.dest.0 + (ix0 - vx0) + i as i32, screen_y, rgba);
                        }
                    }
                }
            }
        }
    }
}
