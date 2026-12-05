//! Making a `layout_write` something a runtime can apply: the port of
//! `psiv_tools/map_patches.py`, which owns the retail citations (#216, slice 3).
//! A write resolves to the collision cells it changes and a tile in the map's
//! patch atlas, drawn with the map's own tileset and palette.
//!
//! The scene writes the atlas must carry are `scene_writes.rs`'s; only its
//! [`Via::Scene`] rows add chunks here.

use std::collections::{BTreeMap, BTreeSet};

use super::draw::{
    CHUNK_PIXELS, CHUNK_TILES, OVERLAY_TRANSPARENT_INDICES, prepare_chunk, priority,
};
use super::effects::{field, field_mut, int, items, text};
use super::layouts::{ChunkTable, MapLayout, Plane, TilePatterns, chunk_collision_cells};
use super::overworld::Overworld;
use super::records::MapRecord;
use crate::PackError;
use crate::json::Json;
use crate::png;

mod palette;
mod scene_writes;
pub use palette::resolve_palette_effects;
use scene_writes::{GARUBERK_DOOR_OPENING_1, GARUBERK_DOOR_OPENING_2};
pub use scene_writes::{
    SCENE_CHUNK_WRITES, SceneChunkWrite, Via, garuberk_door_chunks, row_chunks,
};

/// The atlas is one row of 32x32 tiles.
pub const ATLAS_TILE_PIXELS: usize = CHUNK_PIXELS;

fn refuse<T>(message: String) -> Result<T, PackError> {
    Err(PackError(message))
}

/// `scene_patch_chunks`: the original animation chunks this map's live scene
/// writes need, sorted.
pub fn scene_patch_chunks(rom: &[u8], record: &MapRecord) -> Result<Vec<u8>, PackError> {
    let events: BTreeSet<u8> = record
        .interaction_areas
        .entries
        .iter()
        .filter(|area| area.record.interaction_type == 2)
        .map(|area| area.record.parameter)
        .collect();
    let mut chunks = BTreeSet::new();
    if events.contains(&8) {
        // Event_BioPlantDoorOpening: delay, upper chunk, lower chunk; FF.
        match rom.get(0x6B9A4..0x6B9AE) {
            Some(table) if table[9] == 0xFF => {
                chunks.extend([1, 2, 4, 5, 7, 8].map(|i| table[i]));
            }
            _ => return refuse("BioPlant door animation table is incomplete".into()),
        }
    }
    if events.contains(&0x13) {
        // Opening and closing tables: CPU delay, chunk; FF. $4F is the original
        // closed chunk checked by Event_ElevatorDoorOpening.
        chunks.insert(0x4F);
        for offset in [0x6C334, 0x6C46E] {
            match rom.get(offset..offset + 9) {
                Some(table) if table[8] == 0xFF => {
                    chunks.extend(table[1..8].iter().step_by(2));
                }
                _ => return refuse("elevator door animation table is incomplete".into()),
            }
        }
    }
    if events.contains(&GARUBERK_DOOR_OPENING_1) || events.contains(&GARUBERK_DOOR_OPENING_2) {
        chunks.extend(garuberk_door_chunks(rom)?);
    }
    for row in SCENE_CHUNK_WRITES
        .iter()
        .filter(|row| row.via == Via::Scene && row.map_id == record.id)
    {
        chunks.extend(row_chunks(rom, row)?);
    }
    Ok(chunks.into_iter().collect())
}

/// Census counts from [`resolve_map_effects`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PatchCounts {
    pub layout_writes: usize,
    pub collision_authoritative: usize,
    pub picture_only: usize,
    pub cells: usize,
    pub map_change_cells: usize,
}

impl PatchCounts {
    pub fn to_json(&self) -> Json {
        Json::object()
            .with("layout_writes", self.layout_writes)
            .with("collision_authoritative", self.collision_authoritative)
            .with("picture_only", self.picture_only)
            .with("cells", self.cells)
            .with("map_change_cells", self.map_change_cells)
    }
}

/// `resolve_map_effects`: fold resolved cells into a map's effect list, and
/// collect its patched chunks.
pub fn resolve_map_effects(
    decoded: &MapLayout,
    effects: &[Json],
) -> Result<(Vec<Json>, Vec<u8>, PatchCounts), PackError> {
    let plane = decoded.spec.collision_plane().name();
    let mut chunk_ids = Vec::new();
    let mut counts = PatchCounts::default();
    let mut resolved_effects = Vec::with_capacity(effects.len());
    for effect in effects {
        let mut paths = Vec::new();
        for path in items(effect, "paths") {
            // The cell's two planes once this path's writes are done: a path
            // can stamp both (`-$1000(a1)` off a BG pointer), and the picture
            // of either write is the VDP's, FG over BG (#38).
            let mut after: BTreeMap<(i128, i128), [u8; 2]> = BTreeMap::new();
            // Each layout write's chunk, in order, for the pass below.
            let mut written = Vec::new();
            for write in items(path, "writes") {
                if text(write, "kind") != "layout_write" {
                    continue;
                }
                let (Some(x), Some(y), Some(chunk_id)) = (
                    int(write, "chunk_x"),
                    int(write, "chunk_y"),
                    int(write, "chunk_id"),
                ) else {
                    return refuse(format!(
                        "layout_write at {} has no chunk or chunk id",
                        text(write, "at")
                    ));
                };
                let (ux, uy) = (x as usize, y as usize);
                let inside = |layout: &super::layouts::Layout| {
                    x >= 0 && y >= 0 && ux < layout.width_chunks && uy < layout.height_chunks
                };
                if !inside(&decoded.fg) || !inside(&decoded.bg) {
                    return refuse(format!(
                        "layout_write at {} names chunk ({x}, {y}) outside the map",
                        text(write, "at")
                    ));
                }
                let cell = after
                    .entry((x, y))
                    .or_insert([decoded.fg.chunk_at(ux, uy), decoded.bg.chunk_at(ux, uy)]);
                cell[usize::from(text(write, "plane") == "bg")] = chunk_id as u8;
                written.push((x, y));
            }
            let mut written = written.into_iter();
            let mut writes = Vec::new();
            for write in items(path, "writes") {
                if text(write, "kind") != "layout_write" {
                    writes.push(write.clone());
                    continue;
                }
                counts.layout_writes += 1;
                let (Some(chunk_id), Some(cell_x), Some(cell_y)) = (
                    int(write, "chunk_id"),
                    int(write, "cell_x"),
                    int(write, "cell_y"),
                ) else {
                    return refuse(format!(
                        "layout_write at {} has no chunk id or no cell",
                        text(write, "at")
                    ));
                };
                let Some(words) = usize::try_from(chunk_id)
                    .ok()
                    .and_then(|id| decoded.chunks.words.get(id))
                else {
                    return refuse(format!(
                        "layout_write names chunk 0x{chunk_id:02X}, outside the {} this map loads",
                        decoded.chunks.words.len()
                    ));
                };
                let values = chunk_collision_cells(words);
                let cells: Vec<Json> = [(0, 0), (1, 0), (0, 1), (1, 1)]
                    .into_iter()
                    .zip(values)
                    .map(|((dx, dy), collision)| {
                        Json::object()
                            .with("x", Json::Int(cell_x + dx))
                            .with("y", Json::Int(cell_y + dy))
                            .with("collision", collision)
                    })
                    .collect();
                let authoritative = text(write, "plane") == plane;
                if authoritative {
                    counts.collision_authoritative += 1;
                } else {
                    counts.picture_only += 1;
                }
                counts.cells += cells.len();
                counts.map_change_cells += values.iter().filter(|&&v| v == 1).count();
                chunk_ids.push(chunk_id as u8);
                let Some(key) = written.next() else {
                    return refuse(format!(
                        "layout_write at {} was not read with the others",
                        text(write, "at")
                    ));
                };
                let [fg, bg] = after[&key];
                writes.push(
                    write
                        .clone()
                        .with("cells", cells)
                        .with("collision_authoritative", authoritative)
                        .with("collision_plane", plane)
                        .with("fg_chunk_id", fg)
                        .with("bg_chunk_id", bg),
                );
            }
            paths.push(path.clone().with("writes", writes));
        }
        resolved_effects.push(effect.clone().with("paths", paths));
    }
    Ok((resolved_effects, chunk_ids, counts))
}

/// The tile groups by flag, and the FG/BG pairs they need composed.
pub type OverworldPatches = (Vec<Json>, Vec<(u8, u8)>);
type FlagCells = BTreeMap<(usize, usize), [u8; 2]>;
/// A PNG and its image digest.
pub type Encoded = (Vec<u8>, String);
/// The base PNG, the overlay PNG if any, and the tile entries.
pub type PatchAtlas = (Encoded, Option<Encoded>, Vec<Json>);

/// `resolve_overworld_patches`: the paged loader's hooks as tiles by flag, and
/// the FG/BG pairs they need composed. Distinct flags must not touch one chunk,
/// or one precomposed tile would hide an unmodelled combination.
pub fn resolve_overworld_patches(
    decoded: &MapLayout,
    overworld: Option<&Overworld>,
) -> Result<OverworldPatches, PackError> {
    let Some(overworld) = overworld else {
        return Ok((Vec::new(), Vec::new()));
    };
    let (width, height) = (decoded.bg.width_chunks, decoded.bg.height_chunks);
    if (decoded.fg.width_chunks, decoded.fg.height_chunks) != (width, height) {
        return refuse("overworld planes have different dimensions".into());
    }
    // Flags in first-seen order, each with its cells in coordinate order.
    let mut by_flag: Vec<(u16, FlagCells)> = Vec::new();
    let mut owner: BTreeMap<(usize, usize), u16> = BTreeMap::new();
    for patch in &overworld.patches {
        let flag = patch.event_flag;
        if flag >= 512 {
            return refuse(format!(
                "overworld event flag {flag} is outside the event bank"
            ));
        }
        let at = match by_flag.iter().position(|(seen, _)| *seen == flag) {
            Some(at) => at,
            None => {
                by_flag.push((flag, BTreeMap::new()));
                by_flag.len() - 1
            }
        };
        for write in &patch.writes {
            if write.chunk_ids.is_empty() {
                return refuse("overworld hook contains an empty chunk write".into());
            }
            for (step, &chunk_id) in write.chunk_ids.iter().enumerate() {
                let (x, y) = (write.chunk_x + step, write.chunk_y);
                if x >= width || y >= height {
                    return refuse(format!(
                        "overworld patch chunk ({x},{y}) is outside {width}x{height}"
                    ));
                }
                if usize::from(chunk_id) >= decoded.chunks.words.len() {
                    return refuse(format!(
                        "overworld patch chunk {chunk_id:#04x} is not loaded"
                    ));
                }
                let previous = *owner.entry((x, y)).or_insert(flag);
                if previous != flag {
                    return refuse(format!(
                        "overworld chunk ({x},{y}) has overlapping flags {previous:#x}/{flag:#x}"
                    ));
                }
                let pair = by_flag[at]
                    .1
                    .entry((x, y))
                    .or_insert_with(|| [decoded.fg.chunk_at(x, y), decoded.bg.chunk_at(x, y)]);
                pair[usize::from(write.plane == Plane::Bg)] = chunk_id;
            }
        }
    }
    let collision_plane = usize::from(decoded.spec.collision_plane() == Plane::Bg);
    let mut groups = Vec::with_capacity(by_flag.len());
    let mut pairs = BTreeSet::new();
    for (flag, cells) in by_flag {
        let mut tiles = Vec::with_capacity(cells.len());
        for ((x, y), pair) in cells {
            let collision_id = pair[collision_plane];
            let collision = chunk_collision_cells(decoded.chunks.get(collision_id)?);
            tiles.push(
                Json::object()
                    .with("chunk_x", x)
                    .with("chunk_y", y)
                    .with("fg_chunk_id", pair[0])
                    .with("bg_chunk_id", pair[1])
                    .with("collision_chunk_id", collision_id)
                    .with("collision", collision.to_vec()),
            );
            pairs.insert((pair[0], pair[1]));
        }
        groups.push(Json::object().with("event_flag", flag).with("tiles", tiles));
    }
    Ok((groups, pairs.into_iter().collect()))
}

type Tile = Box<[u8; CHUNK_PIXELS * CHUNK_PIXELS]>;

/// `compose_chunk`: one chunk definition drawn, colour 0 of either line as 0,
/// and how many tiles it placed. `priority_only` keeps the above-sprites tiles.
fn compose_chunk(
    chunks: &ChunkTable,
    patterns: &TilePatterns,
    chunk_id: u8,
    priority_only: bool,
) -> Result<(Tile, usize), PackError> {
    let words = chunks.get(chunk_id)?;
    let entries: Vec<(usize, usize, u16)> = words
        .iter()
        .enumerate()
        .filter(|&(_, &word)| !priority_only || priority(word))
        .map(|(i, &word)| (i % CHUNK_TILES, i / CHUNK_TILES, word))
        .collect();
    let placed = entries
        .iter()
        .filter(|&&(_, _, word)| patterns.is_loaded(super::draw::tile_index(word)))
        .count();
    let mut pixels = prepare_chunk(entries, patterns);
    for pixel in pixels.iter_mut() {
        if *pixel & 0x0F == 0 {
            *pixel = 0;
        }
    }
    Ok((pixels, placed))
}

fn over(fg: &Tile, bg: &Tile) -> Tile {
    let mut out = bg.clone();
    for (pixel, &value) in out.iter_mut().zip(fg.iter()) {
        if value & 0x0F != 0 {
            *pixel = value;
        }
    }
    out
}

fn atlas(tiles: &[Tile], palette: &[[u8; 3]], transparent: &[u8]) -> Result<Encoded, PackError> {
    let width = ATLAS_TILE_PIXELS * tiles.len();
    let mut pixels = vec![0u8; width * ATLAS_TILE_PIXELS];
    for (index, tile) in tiles.iter().enumerate() {
        for (y, row) in tile.as_chunks::<ATLAS_TILE_PIXELS>().0.iter().enumerate() {
            let start = y * width + index * ATLAS_TILE_PIXELS;
            pixels[start..start + ATLAS_TILE_PIXELS].copy_from_slice(row);
        }
    }
    Ok(png::encode_indexed_with_sha256(
        width as u32,
        ATLAS_TILE_PIXELS as u32,
        &pixels,
        palette,
        transparent,
    )?)
}

/// `patch_atlas`: raw chunk tiles, then composed overworld pairs, in one row.
/// The overlay is `None` when no raw tile has priority pixels and there are no
/// composites; composites always get one, so a changed chunk can clear the
/// baked map's old above-sprites pixels.
pub fn patch_atlas(
    decoded: &MapLayout,
    chunk_ids: &BTreeSet<u8>,
    palette: &[[u8; 3]],
    composite_pairs: &[(u8, u8)],
) -> Result<PatchAtlas, PackError> {
    if chunk_ids.is_empty() && composite_pairs.is_empty() {
        return refuse("cannot build an atlas from no chunks".into());
    }
    let (chunks, patterns) = (&decoded.chunks, &decoded.patterns);
    let mut base_tiles = Vec::new();
    let mut over_tiles = Vec::new();
    let mut entries = Vec::new();
    let mut priority_pixels = 0;
    let entry = |index: usize, placed: usize, opaque: usize, collision_id: u8| {
        Ok::<Json, PackError>(
            Json::object()
                .with("index", index)
                .with("x", index * ATLAS_TILE_PIXELS)
                .with("priority_tiles", placed)
                .with("priority_pixels", opaque)
                .with(
                    "collision",
                    chunk_collision_cells(chunks.get(collision_id)?).to_vec(),
                ),
        )
    };
    for &chunk_id in chunk_ids {
        let (base, _) = compose_chunk(chunks, patterns, chunk_id, false)?;
        let (above, placed) = compose_chunk(chunks, patterns, chunk_id, true)?;
        let opaque = above.iter().filter(|&&value| value != 0).count();
        priority_pixels += opaque;
        base_tiles.push(base);
        over_tiles.push(above);
        entries.push(entry(entries.len(), placed, opaque, chunk_id)?.with("chunk_id", chunk_id));
    }
    for &(fg_id, bg_id) in composite_pairs {
        let (fg, _) = compose_chunk(chunks, patterns, fg_id, false)?;
        let (bg, _) = compose_chunk(chunks, patterns, bg_id, false)?;
        let (fg_over, fg_count) = compose_chunk(chunks, patterns, fg_id, true)?;
        let (bg_over, bg_count) = compose_chunk(chunks, patterns, bg_id, true)?;
        let above = over(&fg_over, &bg_over);
        let opaque = above.iter().filter(|&&value| value & 0x0F != 0).count();
        priority_pixels += opaque;
        base_tiles.push(over(&fg, &bg));
        over_tiles.push(above);
        let collision_id = if decoded.spec.collision_plane() == Plane::Fg {
            fg_id
        } else {
            bg_id
        };
        entries.push(
            entry(entries.len(), bg_count + fg_count, opaque, collision_id)?
                .with("chunk_id", Json::Null)
                .with("fg_chunk_id", fg_id)
                .with("bg_chunk_id", bg_id),
        );
    }
    let base_png = atlas(&base_tiles, palette, &[])?;
    let over_png = if priority_pixels != 0 || !composite_pairs.is_empty() {
        Some(atlas(&over_tiles, palette, &OVERLAY_TRANSPARENT_INDICES)?)
    } else {
        None
    };
    Ok((base_png, over_png, entries))
}

/// `write_composite_pairs`: the `(fg, bg)` composites a map's resolved layout
/// writes blit.
pub fn write_composite_pairs(effects: &[Json]) -> Result<Vec<(u8, u8)>, PackError> {
    let chunk = |id: i128| {
        u8::try_from(id).map_err(|_| PackError(format!("a layout write names chunk {id}")))
    };
    let mut pairs = BTreeSet::new();
    for effect in effects {
        for path in items(effect, "paths") {
            for write in items(path, "writes") {
                if text(write, "kind") != "layout_write" {
                    continue;
                }
                if let (Some(fg), Some(bg)) = (int(write, "fg_chunk_id"), int(write, "bg_chunk_id"))
                {
                    pairs.insert((chunk(fg)?, chunk(bg)?));
                }
            }
        }
    }
    Ok(pairs.into_iter().collect())
}

/// `index_writes`: point each resolved write at its atlas tile: the composite
/// of the cell's two planes after the write, never the written chunk alone,
/// which would paint a BG stamp over an opaque FG or blank the BG under a
/// transparent FG pixel (#38).
pub fn index_writes(effects: &mut [Json], entries: &[Json]) -> Result<(), PackError> {
    let tile_of: BTreeMap<(i128, i128), i128> = entries
        .iter()
        .filter(|entry| matches!(field(entry, "chunk_id"), Some(Json::Null)))
        .filter_map(|entry| {
            Some((
                (int(entry, "fg_chunk_id")?, int(entry, "bg_chunk_id")?),
                int(entry, "index")?,
            ))
        })
        .collect();
    for effect in effects {
        let Some(Json::Array(paths)) = field_mut(effect, "paths") else {
            continue;
        };
        for path in paths {
            let Some(Json::Array(writes)) = field_mut(path, "writes") else {
                continue;
            };
            for write in writes {
                if text(write, "kind") != "layout_write" {
                    continue;
                }
                let tile = int(write, "fg_chunk_id")
                    .zip(int(write, "bg_chunk_id"))
                    .and_then(|pair| tile_of.get(&pair));
                let Some(&tile) = tile else {
                    return refuse(format!(
                        "no atlas tile for the write at {}",
                        text(write, "at")
                    ));
                };
                write.insert("patch_tile", Json::Int(tile));
            }
        }
    }
    Ok(())
}

/// `index_overworld_patches`: bind composed page-hook tiles.
pub fn index_overworld_patches(patches: &mut [Json], entries: &[Json]) -> Result<(), PackError> {
    let tile_of: BTreeMap<(i128, i128), i128> = entries
        .iter()
        .filter(|entry| field(entry, "chunk_id") == Some(&Json::Null))
        .filter_map(|entry| {
            Some((
                (int(entry, "fg_chunk_id")?, int(entry, "bg_chunk_id")?),
                int(entry, "index")?,
            ))
        })
        .collect();
    for patch in patches {
        let Some(Json::Array(tiles)) = field_mut(patch, "tiles") else {
            continue;
        };
        for tile in tiles {
            let pair = int(tile, "fg_chunk_id").zip(int(tile, "bg_chunk_id"));
            let Some(&index) = pair.and_then(|pair| tile_of.get(&pair)) else {
                return refuse("no atlas tile for an overworld patch".into());
            };
            tile.insert("patch_tile", Json::Int(index));
        }
    }
    Ok(())
}

/// `atlas_json`: the atlas as a map record carries it, with its images'
/// digests.
pub fn atlas_json(
    entries: Vec<Json>,
    base_name: &str,
    base_sha256: &str,
    over_name: Option<&str>,
    over_sha256: Option<&str>,
) -> Json {
    Json::object()
        .with("png", base_name)
        .with("png_sha256", base_sha256)
        .with("png_over", over_name)
        .with("png_over_sha256", over_sha256)
        .with("tile_pixels", ATLAS_TILE_PIXELS)
        .with("count", entries.len())
        .with(
            "note",
            "Blit tile `index` at (chunk_x * 32, chunk_y * 32) over the baked map PNG; the \
             overlay tile of the same index goes above sprites.",
        )
        .with("tiles", entries)
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod retail_tests;

#[cfg(test)]
pub(super) mod scene_tests;
