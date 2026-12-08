//! How a chunk's pattern-name words become pixels, and the two map renders
//! made of them: the port of retired `psiv_tools.chunk_draw`, the rendering half of
//! `layouts` and `psiv_tools.render`, with retail citations retained (#216, slice 3).
//! (#216, slice 3).
//!
//! A pixel is `palette_line * 16 + colour_index`. A tile's indices come from
//! `gfx::decode_tile`, so they are below 16, and a pixel's low nybble says
//! whether its colour is 0: that is the transparency test of a compositing
//! draw, with no separate mask.

use super::layouts::{ChunkTable, Layout, MAX_CHUNKS, TilePatterns};
use crate::PackError;
use crate::json::Json;
use crate::png;

/// `ChunkTilesToBuffer`'s four cells across and four rows down.
pub const CHUNK_TILES: usize = 4;
pub const CHUNK_WORDS: usize = CHUNK_TILES * CHUNK_TILES;
pub const CHUNK_BYTES: usize = CHUNK_WORDS * 2;
pub const TILE_PIXELS: usize = 8;
pub const CHUNK_PIXELS: usize = CHUNK_TILES * TILE_PIXELS;
/// The 11-bit pattern index.
pub const VRAM_TILES: usize = 0x800;

const TILE_INDEX_MASK: u16 = 0x07FF;
const H_FLIP_BIT: u16 = 11;
const V_FLIP_BIT: u16 = 12;
const PALETTE_BIT: u16 = 13;
const COLLISION_BIT: u16 = 14;
const PRIORITY_BIT: u16 = 15;
/// `ChunkTilesToBuffer` / `ChunkTilesToVRAM`: the collision bit never reaches
/// the VDP.
const VDP_WORD_MASK: u16 = 0xBFFF;
/// Pixel values are `palette_line * 16 + colour_index`, so colour 0 of CRAM
/// lines 0 and 1 are indices 0 and 16.
pub const OVERLAY_TRANSPARENT_INDICES: [u8; 2] = [0, 16];

pub fn tile_index(word: u16) -> u16 {
    word & TILE_INDEX_MASK
}

pub fn collision_flag(word: u16) -> u8 {
    ((word >> COLLISION_BIT) & 1) as u8
}

pub fn vdp_word(word: u16) -> u16 {
    word & VDP_WORD_MASK
}

pub fn priority(word: u16) -> bool {
    word >> PRIORITY_BIT & 1 != 0
}

/// One chunk's tiles drawn into a 32x32 block: every pixel of a loaded tile at
/// `palette_line * 16 + colour_index`, colour 0 included, and 0 where no tile
/// was drawn.
pub type PreparedChunk = [u8; CHUNK_PIXELS * CHUNK_PIXELS];

/// Chunk drawings by chunk id, for the planes of one map: they index the same
/// chunk table and patterns.
pub type Prepared = Vec<Option<Box<PreparedChunk>>>;

pub fn no_prepared_chunks() -> Prepared {
    vec![None; MAX_CHUNKS]
}

/// `prepare_chunk`: draw `(tile_x, tile_y, word)` entries the way the VDP draws
/// each word. A pattern the map never loaded draws nothing.
pub fn prepare_chunk(
    entries: impl IntoIterator<Item = (usize, usize, u16)>,
    patterns: &TilePatterns,
) -> Box<PreparedChunk> {
    let mut pixels: Box<PreparedChunk> = Box::new([0; CHUNK_PIXELS * CHUNK_PIXELS]);
    for (tile_x, tile_y, raw) in entries {
        let word = vdp_word(raw);
        let index = tile_index(word);
        if !patterns.is_loaded(index) {
            continue;
        }
        let tile = &patterns.tiles[usize::from(index)];
        let shift = ((word >> PALETTE_BIT) & 1) as u8 * 16;
        let flip_x = word >> H_FLIP_BIT & 1 != 0;
        let flip_y = word >> V_FLIP_BIT & 1 != 0;
        for y in 0..TILE_PIXELS {
            let source_y = if flip_y { TILE_PIXELS - 1 - y } else { y };
            let row = &tile[source_y * TILE_PIXELS..(source_y + 1) * TILE_PIXELS];
            let start = (tile_y * TILE_PIXELS + y) * CHUNK_PIXELS + tile_x * TILE_PIXELS;
            for (x, out) in pixels[start..start + TILE_PIXELS].iter_mut().enumerate() {
                let source_x = if flip_x { TILE_PIXELS - 1 - x } else { x };
                *out = row[source_x] + shift;
            }
        }
    }
    pixels
}

/// `overlay_chunk`: composite `chunk` into the plane cell; colour 0 shows
/// through.
fn overlay_chunk(
    pixels: &mut [u8],
    width: usize,
    chunk_x: usize,
    chunk_y: usize,
    chunk: &PreparedChunk,
) {
    let origin = chunk_y * CHUNK_PIXELS * width + chunk_x * CHUNK_PIXELS;
    for (y, row) in chunk.as_chunks::<CHUNK_PIXELS>().0.iter().enumerate() {
        let start = origin + y * width;
        for (out, &pixel) in pixels[start..start + CHUNK_PIXELS].iter_mut().zip(row) {
            if pixel & 0x0F != 0 {
                *out = pixel;
            }
        }
    }
}

fn whole_chunk(
    chunks: &ChunkTable,
    chunk_id: u8,
    patterns: &TilePatterns,
) -> Result<Box<PreparedChunk>, PackError> {
    let words = chunks.get(chunk_id)?;
    Ok(prepare_chunk(
        words
            .iter()
            .enumerate()
            .map(|(i, &word)| (i % CHUNK_TILES, i / CHUNK_TILES, word)),
        patterns,
    ))
}

/// `compose_layout`: draw one plane into an index buffer; with `base` given,
/// composite over it the way the VDP overlays plane A on plane B.
pub fn compose_layout(
    chunks: &ChunkTable,
    layout: &Layout,
    patterns: &TilePatterns,
    base: Option<Vec<u8>>,
    prepared: &mut Prepared,
) -> Result<Vec<u8>, PackError> {
    let (width, height) = (layout.width_pixels(), layout.height_pixels());
    if let Some(base) = &base
        && base.len() != width * height
    {
        return Err(PackError(format!(
            "Base image is {} bytes, expected {} for a {width}x{height} plane",
            base.len(),
            width * height
        )));
    }
    let compositing = base.is_some();
    let mut pixels = base.unwrap_or_else(|| vec![0; width * height]);
    for chunk_y in 0..layout.height_chunks {
        for chunk_x in 0..layout.width_chunks {
            let chunk_id = layout.chunk_at(chunk_x, chunk_y);
            let slot = &mut prepared[usize::from(chunk_id)];
            if slot.is_none() {
                *slot = Some(whole_chunk(chunks, chunk_id, patterns)?);
            }
            let Some(chunk) = slot.as_deref() else {
                continue;
            };
            if compositing {
                overlay_chunk(&mut pixels, width, chunk_x, chunk_y, chunk);
            } else {
                let origin = chunk_y * CHUNK_PIXELS * width + chunk_x * CHUNK_PIXELS;
                for (y, row) in chunk.as_chunks::<CHUNK_PIXELS>().0.iter().enumerate() {
                    let start = origin + y * width;
                    pixels[start..start + CHUNK_PIXELS].copy_from_slice(row);
                }
            }
        }
    }
    Ok(pixels)
}

fn line_colours(palette: &[[u8; 3]]) -> &[[u8; 3]] {
    &palette[..palette.len().min(32)]
}

/// An indexed map image before it is a PNG: what [`Picture::encode`] writes.
/// Two pictures of one map under one palette are the same file exactly when
/// their pixels are the same.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Picture {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<u8>,
    pub palette: Vec<[u8; 3]>,
    pub transparent: &'static [u8],
}

impl Picture {
    /// The PNG.
    pub fn encode(&self) -> Result<Vec<u8>, PackError> {
        Ok(png::encode_indexed(
            self.width as u32,
            self.height as u32,
            &self.pixels,
            &self.palette,
            self.transparent,
        )?)
    }

    /// The PNG and its image digest, from one encode.
    pub fn encode_with_sha256(&self) -> Result<(Vec<u8>, String), PackError> {
        Ok(png::encode_indexed_with_sha256(
            self.width as u32,
            self.height as u32,
            &self.pixels,
            &self.palette,
            self.transparent,
        )?)
    }
}

/// `render_layout`: plane `layout` with plane `overlay` composited over it, as
/// an indexed picture. Plane A is always in front of plane B, so pass the BG
/// as `layout` and the FG as `overlay`.
pub fn render_layout(
    chunks: &ChunkTable,
    layout: &Layout,
    overlay: &Layout,
    patterns: &TilePatterns,
    palette: &[[u8; 3]],
) -> Result<Picture, PackError> {
    let mut prepared = no_prepared_chunks();
    let pixels = compose_layout(chunks, layout, patterns, None, &mut prepared)?;
    if (overlay.width_chunks, overlay.height_chunks) != (layout.width_chunks, layout.height_chunks)
    {
        return Err(PackError(format!(
            "Overlay plane is {}x{} chunks but the base plane is {}x{}",
            overlay.width_chunks, overlay.height_chunks, layout.width_chunks, layout.height_chunks
        )));
    }
    let pixels = compose_layout(chunks, overlay, patterns, Some(pixels), &mut prepared)?;
    Ok(Picture {
        width: layout.width_pixels(),
        height: layout.height_pixels(),
        pixels,
        palette: line_colours(palette).to_vec(),
        transparent: &[],
    })
}

/// What went into a priority overlay.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PriorityCounts {
    pub tiles_fg: usize,
    pub tiles_bg: usize,
    pub opaque_pixels: usize,
    pub chunks_with_priority_tiles: usize,
}

impl PriorityCounts {
    pub fn to_json(&self) -> Json {
        Json::object()
            .with(
                "tiles",
                Json::object()
                    .with("fg", self.tiles_fg)
                    .with("bg", self.tiles_bg),
            )
            .with("opaque_pixels", self.opaque_pixels)
            .with(
                "chunks_with_priority_tiles",
                self.chunks_with_priority_tiles,
            )
    }
}

type PriorityTiles = Vec<(usize, usize, u16)>;

/// `priority_tiles`: each chunk definition's priority tiles, empty when it has
/// none.
fn priority_tiles(chunks: &ChunkTable) -> Vec<PriorityTiles> {
    chunks
        .words
        .iter()
        .map(|words| {
            words
                .iter()
                .enumerate()
                .filter(|&(_, &word)| priority(word))
                .map(|(i, &word)| (i % CHUNK_TILES, i / CHUNK_TILES, word))
                .collect()
        })
        .collect()
}

/// `_draw_priority_plane`: draw one plane's priority tiles, returning how many
/// it placed. A plane not drawing a priority tile draws nothing at all.
fn draw_priority_plane(
    layout: &Layout,
    tiles_by_chunk: &[PriorityTiles],
    patterns: &TilePatterns,
    pixels: &mut [u8],
    prepared: &mut Prepared,
) -> usize {
    let width = layout.width_pixels();
    let mut placed = 0;
    for chunk_y in 0..layout.height_chunks {
        for chunk_x in 0..layout.width_chunks {
            let chunk_id = usize::from(layout.chunk_at(chunk_x, chunk_y));
            let Some(tiles) = tiles_by_chunk.get(chunk_id).filter(|t| !t.is_empty()) else {
                continue;
            };
            placed += tiles.len();
            let chunk = prepared[chunk_id]
                .get_or_insert_with(|| prepare_chunk(tiles.iter().copied(), patterns));
            overlay_chunk(pixels, width, chunk_x, chunk_y, chunk);
        }
    }
    placed
}

/// `priority_overlay`: the above-sprites layer of one map as a picture,
/// `None` when the map has no priority pixels, plus what went into it. A
/// renderer draws base, then sprites, then this.
pub fn priority_overlay(
    chunks: &ChunkTable,
    bg: &Layout,
    fg: &Layout,
    patterns: &TilePatterns,
    palette: &[[u8; 3]],
) -> Result<(Option<Picture>, PriorityCounts), PackError> {
    let (width, height) = (bg.width_pixels(), bg.height_pixels());
    if (fg.width_pixels(), fg.height_pixels()) != (width, height) {
        return Err(PackError(format!(
            "map planes are {}x{} and {width}x{height}; an overlay has to line up with the base \
             render",
            fg.width_pixels(),
            fg.height_pixels()
        )));
    }
    let tiles_by_chunk = priority_tiles(chunks);
    let mut pixels = vec![0u8; width * height];
    // Both planes draw a chunk's same priority tiles, so they share drawings.
    let mut prepared = no_prepared_chunks();
    // Plane B first, plane A over it, as the base render and the VDP do.
    let tiles_bg = draw_priority_plane(bg, &tiles_by_chunk, patterns, &mut pixels, &mut prepared);
    let tiles_fg = draw_priority_plane(fg, &tiles_by_chunk, patterns, &mut pixels, &mut prepared);
    let counts = PriorityCounts {
        tiles_fg,
        tiles_bg,
        opaque_pixels: pixels.iter().filter(|&&p| p != 0).count(),
        chunks_with_priority_tiles: tiles_by_chunk.iter().filter(|t| !t.is_empty()).count(),
    };
    if counts.opaque_pixels == 0 {
        return Ok((None, counts));
    }
    let image = Picture {
        width,
        height,
        pixels,
        palette: line_colours(palette).to_vec(),
        transparent: &OVERLAY_TRANSPARENT_INDICES,
    };
    Ok((Some(image), counts))
}

#[cfg(test)]
mod contract_tests;
#[cfg(test)]
mod tests;
