//! `battle/art/enemy_overlays.json` and the replacement frames: the port of
//! retired `psiv_tools.battle_enemy_overlays`.
//! `EnemySpriteMappingsOffs` lists, per enemy, the descriptors that copy
//! animated Art #2 tiles over a run of the body's Art #3 bank. A frame is the
//! whole body redrawn with one descriptor's tiles replaced, because a
//! replacement tile's colour zero clears the body pixel under it. Pointers
//! with bit 31 set are decoded but not drawn: the init routine disables
//! their sprite slot.

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use std::path::Path;

use super::enemies::{Record, bank, bounds, mapping, records};
use super::{compose, enemy_palette};
use crate::json::Json;
use crate::m68k;
use crate::rom::safe_filename;
use crate::{PackError, png, refuse};

/// `ENEMY_SPRITE_MAPPING_TABLE`.
const TABLE: usize = 0x010FCE;
const DATA_START: usize = 0x011100;
/// Each pinned region is held by its length and SHA-256, not its bytes: the
/// source carries no cartridge content, and the provenance below reports the
/// verified bytes as the ROM holds them.
const TABLE_PIN: (usize, &str) = (
    4,
    "d9f6c61dee63a66347c722a426f939a835a39ca8ccc55eac6a01c90783d8091d",
);
/// `EnemySprites_Animate`, pinned by its first opcodes.
const ANIMATE: usize = 0x040F66;
const ANIMATE_PIN: (usize, &str) = (
    12,
    "b0755648ab3345540abc2326f36cccd1b4e58a97ae328199e6641a8d65364416",
);
/// `Mappings_ZoranBult`, which the tenth entry must reach.
const ZORAN: usize = 0x01190C;
const ZORAN_PIN: (usize, &str) = (
    20,
    "79ec0f5fdadedb652be1147e7a7b93a356722481f307174e81cc19d1d6f619a9",
);
const PNG_DIRECTORY: &str = "battle/art/enemy_overlays";
const DISABLED: u32 = 0x8000_0000;

fn slice<'a>(rom: &'a [u8], at: usize, len: usize, what: &str) -> Result<&'a [u8], PackError> {
    rom.get(at..at + len).ok_or_else(|| {
        PackError(format!(
            "{what} at 0x{at:06X} (+{len}) runs past the end of the ROM"
        ))
    })
}

/// `verify_enemy_overlay_sources`: the table, ZoranBult's entry and the
/// animation routine, pinned before anything is decoded.
fn verify_retail_pins(rom: &[u8]) -> Result<(), PackError> {
    crate::rom::pinned(rom, TABLE, TABLE_PIN, "EnemySpriteMappingsOffs")?;
    let zoran = TABLE + usize::from(m68k::w(rom, TABLE + 10 * 2)?);
    if zoran != ZORAN {
        return refuse(format!(
            "EnemySpriteMappingsOffs ZoranBult entry points to 0x{zoran:06X}, expected \
             0x{ZORAN:06X}"
        ));
    }
    crate::rom::pinned(rom, ZORAN, ZORAN_PIN, "Mappings_ZoranBult")?;
    crate::rom::pinned(rom, ANIMATE, ANIMATE_PIN, "EnemySprites_Animate")?;
    Ok(())
}

/// One descriptor's sequence (`_decode_sequence`).
struct Sequence {
    #[cfg(test)]
    compact: bool,
    #[cfg(test)]
    cadence: Option<u8>,
    sources: Vec<u8>,
    durations: Vec<u8>,
}

fn sequence(rom: &[u8], raw: u32, label: &str) -> Result<Sequence, PackError> {
    let pointer = (raw & 0x7FFF_FFFF) as usize;
    if pointer & 1 != 0 {
        return refuse(format!(
            "{label}: sequence wrapper 0x{pointer:06X} is not even"
        ));
    }
    let data = m68k::l(rom, pointer)? as usize;
    let first = slice(rom, data, 1, &format!("{label} sequence"))?[0];
    if first & 0x80 != 0 {
        let count = usize::from(first & 0x7F);
        if count == 0 {
            return refuse(format!("{label}: compact sequence has zero frames"));
        }
        let durations = slice(rom, data + 1, count, &format!("{label} durations"))?.to_vec();
        let sources = slice(rom, data + 1 + count, count, &format!("{label} sources"))?.to_vec();
        Ok(Sequence {
            #[cfg(test)]
            compact: true,
            #[cfg(test)]
            cadence: None,
            sources,
            durations,
        })
    } else {
        let count = usize::from(first);
        if count == 0 {
            return refuse(format!("{label}: ordinary sequence has zero frames"));
        }
        let cadence = slice(rom, data + 1, 1, &format!("{label} cadence"))?[0];
        let sources = slice(rom, data + 2, count, &format!("{label} sources"))?.to_vec();
        Ok(Sequence {
            #[cfg(test)]
            compact: false,
            #[cfg(test)]
            cadence: Some(cadence),
            durations: vec![cadence; count],
            sources,
        })
    }
}

/// `_placements`: the body rectangles whose cells name the descriptor's
/// destination run, in any of the four flips.
fn placements(
    words: &[u16],
    columns: usize,
    rows: usize,
    destination: usize,
    count: usize,
) -> Vec<Json> {
    let mut found = Vec::new();
    for height in 1..=rows {
        if !count.is_multiple_of(height) {
            continue;
        }
        let width = count / height;
        if width > columns {
            continue;
        }
        for y in 0..=rows - height {
            for x in 0..=columns - width {
                for flip_v in [false, true] {
                    for flip_h in [false, true] {
                        let mut indices = Vec::new();
                        let matched = (0..height).all(|row| {
                            (0..width).all(|column| {
                                let sx = if flip_h { width - 1 - column } else { column };
                                let sy = if flip_v { height - 1 - row } else { row };
                                let index = (y + row) * columns + x + column;
                                let cell = words[index];
                                let ok = usize::from(cell & 0x07FF)
                                    == destination + sy * width + sx
                                    && (cell & 0x0800 != 0) == flip_h
                                    && (cell & 0x1000 != 0) == flip_v;
                                if ok {
                                    indices.push(index);
                                }
                                ok
                            })
                        });
                        if matched {
                            found.push(
                                Json::object()
                                    .with("offset_cells", vec![x, y])
                                    .with("offset_pixels", vec![x * 8, y * 8])
                                    .with("size_cells", vec![width, height])
                                    .with("size_pixels", vec![width * 8, height * 8])
                                    .with("flip_h", flip_h)
                                    .with("flip_v", flip_v)
                                    .with("cell_indices", indices),
                            );
                        }
                    }
                }
            }
        }
    }
    found
}

/// One decoded descriptor (`OverlayPiece`).
struct Piece {
    index: usize,
    destination: usize,
    count: usize,
    raw: u32,
    sequence: Sequence,
    placements: Vec<Json>,
}

impl Piece {
    fn enabled(&self) -> bool {
        self.raw & DISABLED == 0
    }

    fn initial(&self) -> u8 {
        self.sequence.sources[0]
    }

    fn pack_metadata(&self) -> Json {
        let placements: Vec<Json> = self
            .placements
            .iter()
            .map(|p| {
                Json::object()
                    .with(
                        "offset_pixels",
                        p.get("offset_pixels").cloned().unwrap_or(Json::Null),
                    )
                    .with(
                        "size_pixels",
                        p.get("size_pixels").cloned().unwrap_or(Json::Null),
                    )
            })
            .collect();
        Json::object()
            .with("enabled", self.enabled())
            .with("durations", self.sequence.durations.clone())
            .with("placements", placements)
    }
}

/// One enemy's decode (`DecodedEnemyOverlay`).
struct Enemy {
    id: usize,
    symbol: &'static str,
    columns: usize,
    words: Vec<u16>,
    tiles: Vec<[u8; 64]>,
    art2: (usize, usize),
    holes: Vec<usize>,
    pieces: Vec<Piece>,
}

impl Enemy {
    fn art2_tile(&self, index: usize) -> Option<&[u8; 64]> {
        (index < self.art2.1).then(|| &self.tiles[self.art2.0 + index])
    }
}

/// A descriptor: destination tile, tile count and raw pointer.
type Descriptor = (u8, u8, u32);

/// `_block_for_enemy`: the block and its six-byte descriptors.
fn block(rom: &[u8], id: usize) -> Result<Vec<Descriptor>, PackError> {
    let block = TABLE + usize::from(m68k::w(rom, TABLE + id * 2)?);
    if block < DATA_START || block & 1 != 0 {
        return refuse(format!(
            "enemy 0x{id:02X}: EnemySpriteMappingsOffs entry reaches invalid block 0x{block:06X}"
        ));
    }
    let count = usize::from(m68k::w(rom, block)?) + 1;
    let mut cursor = block + 2;
    let mut descriptors = Vec::new();
    for index in 0..count {
        let raw = slice(
            rom,
            cursor,
            6,
            &format!("enemy 0x{id:02X} descriptor {index}"),
        )?;
        descriptors.push((
            raw[0],
            raw[1],
            u32::from_be_bytes([raw[2], raw[3], raw[4], raw[5]]),
        ));
        cursor += 6;
    }
    Ok(descriptors)
}

/// Decode one enemy's overlay record and tile placements.
fn decode_enemy(
    rom: &[u8],
    decodes: &crate::decode::Decodes,
    bounds: &BTreeMap<usize, usize>,
    record: &Record,
) -> Result<Enemy, PackError> {
    let id = record.id;
    let (tiles, sources) = bank(rom, decodes, record, bounds)?;
    let (words, _, columns) = mapping(rom, record)?;
    let source = &sources[1];
    let art2 = (source.first_pattern, usize::from(source.tile_count));
    let holes = words
        .iter()
        .enumerate()
        .filter_map(|(index, &w)| {
            let tile = usize::from(w & 0x07FF);
            (tile != 0 && tiles.get(tile) == Some(&[0; 64])).then_some(index)
        })
        .collect();
    let descriptors = block(rom, id)?;
    let mut pieces = Vec::new();
    for (index, (destination, count, raw)) in descriptors.into_iter().enumerate() {
        let label = format!("enemy 0x{id:02X} piece {index}");
        let sequence = sequence(rom, raw, &label)?;
        let (destination, count) = (usize::from(destination), usize::from(count));
        let valid = sequence
            .sources
            .iter()
            .all(|&s| usize::from(s) + count <= art2.1);
        if raw & DISABLED == 0 && !valid {
            return refuse(format!(
                "{label}: active Art #2 source range exceeds its {}-tile blob",
                art2.1
            ));
        }
        if destination + count > tiles.len() {
            return refuse(format!(
                "{label}: destination {destination}+{count} exceeds its {}-tile bank",
                tiles.len()
            ));
        }
        pieces.push(Piece {
            index,
            destination,
            count,
            raw,
            placements: placements(&words, columns, words.len() / columns, destination, count),
            sequence,
        });
    }
    Ok(Enemy {
        id,
        symbol: record.symbol,
        columns,
        words,
        tiles,
        art2,
        holes,
        pieces,
    })
}

/// `decode_enemy_overlay_records`: every enemy.
fn decode(
    rom: &[u8],
    decodes: &crate::decode::Decodes,
    records: &[Record],
    workers: usize,
) -> Result<Vec<Enemy>, PackError> {
    let bounds = bounds(records, rom.len());
    super::par_map(records, workers, |record| {
        decode_enemy(rom, decodes, &bounds, record)
    })
}

/// The enabled pieces whose destination run holds `tile`.
fn covering(enemy: &Enemy, tile: usize) -> impl Iterator<Item = &Piece> {
    enemy
        .pieces
        .iter()
        .filter(move |p| p.enabled() && p.destination <= tile && tile < p.destination + p.count)
}

/// `_coverage`.
fn coverage(enemies: &[Enemy]) -> Json {
    let mut covered_ids = Vec::new();
    let mut all_frame_ids = Vec::new();
    let (mut total_covered, mut total_all_frame, mut remaining) = (0, 0, 0);
    for enemy in enemies {
        let (mut covered, mut all_frame) = (0, 0);
        for &cell in &enemy.holes {
            let tile = usize::from(enemy.words[cell] & 0x07FF);
            let pieces: Vec<&Piece> = covering(enemy, tile).collect();
            if pieces.is_empty() {
                remaining += 1;
                continue;
            }
            covered += 1;
            let every_frame = pieces.iter().any(|piece| {
                let offset = tile - piece.destination;
                let values: Vec<&[u8; 64]> = piece
                    .sequence
                    .sources
                    .iter()
                    .chain([&piece.initial()])
                    .filter_map(|&s| enemy.art2_tile(usize::from(s) + offset))
                    .collect();
                !values.is_empty() && values.iter().all(|v| **v != [0; 64])
            });
            if every_frame {
                all_frame += 1;
            }
        }
        total_covered += covered;
        total_all_frame += all_frame;
        if !enemy.holes.is_empty() && covered == enemy.holes.len() {
            covered_ids.push(enemy.id);
        }
        if !enemy.holes.is_empty() && all_frame == enemy.holes.len() {
            all_frame_ids.push(enemy.id);
        }
    }
    let holed: Vec<usize> = enemies
        .iter()
        .filter(|e| !e.holes.is_empty())
        .map(|e| e.id)
        .collect();
    Json::object()
        .with("holed_enemy_count", holed.len())
        .with("holed_enemy_ids", holed)
        .with("holed_enemies_fully_covered_by_destination", covered_ids)
        .with(
            "holed_enemies_nonblank_in_every_decoded_frame",
            all_frame_ids,
        )
        .with(
            "total_body_holes",
            enemies.iter().map(|e| e.holes.len()).sum::<usize>(),
        )
        .with("total_holes_covered_by_destination", total_covered)
        .with(
            "total_holes_nonblank_in_every_decoded_frame",
            total_all_frame,
        )
        .with("remaining_holes_by_destination", remaining)
}

/// `render_overlay_piece_frame`: the body with one state's tiles in place,
/// and the image's digest.
fn frame(
    enemy: &Enemy,
    palette: &[[u8; 3]],
    piece: &Piece,
    source: u8,
) -> Result<(Vec<u8>, String), PackError> {
    let source = usize::from(source);
    if source + piece.count > enemy.art2.1 {
        return refuse(format!(
            "enemy 0x{:02X} piece {}: source frame {source}+{} is outside Art #2",
            enemy.id, piece.index, piece.count
        ));
    }
    // `decode` keeps the destination run and Art #2 inside the bank.
    let from = enemy.art2.0 + source;
    let mut tiles = enemy.tiles.clone();
    tiles[piece.destination..piece.destination + piece.count]
        .copy_from_slice(&enemy.tiles[from..from + piece.count]);
    let (width, height, pixels) = compose(&enemy.words, enemy.columns, &tiles, 0)?;
    Ok(png::encode_indexed_with_sha256(
        width as u32,
        height as u32,
        &pixels,
        palette,
        &[0],
    )?)
}

fn write_enemy(rom: &[u8], root: &Path, enemy: &Enemy) -> Result<Json, PackError> {
    let palette = if enemy.pieces.iter().any(Piece::enabled) {
        Some(enemy_palette(rom, enemy.id)?)
    } else {
        None
    };
    let mut pieces = Vec::with_capacity(enemy.pieces.len());
    for piece in &enemy.pieces {
        let mut meta = piece.pack_metadata();
        if !piece.enabled() {
            meta.insert("initial_png", Json::Null);
            meta.insert("frames", Vec::<Json>::new());
            pieces.push(meta);
            continue;
        }
        let palette = palette.as_deref().expect("enabled piece has palette");
        let prefix = format!(
            "{PNG_DIRECTORY}/{:03}_{}_piece{:02}",
            enemy.id,
            safe_filename(enemy.symbol),
            piece.index
        );
        let (initial, initial_sha256) = frame(enemy, palette, piece, piece.initial())?;
        let initial_path = format!("{prefix}_initial.png");
        crate::write_file(root, &initial_path, &initial)?;
        meta.insert("initial_png", initial_path);
        meta.insert("initial_png_sha256", initial_sha256.as_str());
        // A frame is its source state: the initial one is frame 0's, and
        // a sequence may come back to a state.
        let mut drawn = BTreeMap::from([(piece.initial(), (initial, initial_sha256))]);
        let mut frames = Vec::with_capacity(piece.sequence.sources.len());
        for (number, &source) in piece.sequence.sources.iter().enumerate() {
            let (image, image_sha256) = match drawn.entry(source) {
                Entry::Occupied(known) => known.into_mut(),
                Entry::Vacant(new) => new.insert(frame(enemy, palette, piece, source)?),
            };
            let path = format!("{prefix}_frame{number:02}.png");
            crate::write_file(root, &path, image)?;
            frames.push(
                Json::object()
                    .with("png", path)
                    .with("png_sha256", image_sha256.as_str()),
            );
        }
        meta.insert("frames", frames);
        pieces.push(meta);
    }
    Ok(Json::object()
        .with("id", enemy.id)
        .with("symbol", enemy.symbol)
        .with("pieces", pieces))
}

/// `emit_enemy_overlays`: write every enabled piece's frames and return the
/// index.
pub(super) fn write(
    rom: &[u8],
    decodes: &crate::decode::Decodes,
    _rom_sha256: &str,
    root: &Path,
    workers: usize,
) -> Result<Json, PackError> {
    verify_retail_pins(rom)?;
    let records = records(rom)?;
    let enemies = decode(rom, decodes, &records, workers)?;
    super::ensure_dir(root, PNG_DIRECTORY)?;
    let entries = super::par_map(&enemies, workers, |enemy| write_enemy(rom, root, enemy))?;
    Ok(Json::object()
        .with("format_version", crate::PACK_FORMAT_VERSION)
        .with("kind", "battle_enemy_overlay_art")
        .with(
            "piece_count",
            enemies.iter().map(|e| e.pieces.len()).sum::<usize>(),
        )
        .with(
            "enabled_piece_count",
            enemies
                .iter()
                .flat_map(|e| &e.pieces)
                .filter(|p| p.enabled())
                .count(),
        )
        .with("coverage", coverage(&enemies))
        .with("enemies", entries))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pinned_region_must_match_its_digest() {
        let rom = [1u8, 2, 3, 4];
        let pin = (
            2,
            "a12871fee210fb8619291eaea194581cbd2531e4b23759d225f6806923f63222",
        );
        assert_eq!(crate::rom::pinned(&rom, 0, pin, "x").unwrap(), [1, 2]);
        let error = crate::rom::pinned(&rom, 1, pin, "x").err().unwrap();
        // The refusal names what is there by digest, never by its bytes.
        assert_eq!(
            error.0,
            "x at 0x000001: retail digest mismatch (got sha256 ee9040f65c341855e070ff438eb0ea9d5b831b2a2c270fb7ef592d750408e3b3)"
        );
        assert!(crate::rom::pinned(&rom, 3, pin, "x").is_err());
    }

    #[test]
    fn a_placement_finds_the_run_in_any_flip() {
        // A 4x1 body: tiles 5,6 then 6,5 mirrored.
        let words = [5u16, 6, 0x0800 | 6, 0x0800 | 5];
        let found = placements(&words, 4, 1, 5, 2);
        let found: Vec<serde_json::Value> = found
            .iter()
            .map(|v| serde_json::Value::try_from(v).unwrap())
            .collect();
        assert_eq!(found.len(), 2);
        assert_eq!(found[0]["offset_cells"], serde_json::json!([0, 0]));
        assert_eq!(found[1]["flip_h"], true);
        assert_eq!(found[1]["cell_indices"], serde_json::json!([2, 3]));
    }

    #[test]
    fn a_compact_sequence_carries_its_own_durations() {
        let mut rom = vec![0u8; 0x40];
        rom[0x10..0x14].copy_from_slice(&0x20u32.to_be_bytes());
        rom[0x20..0x25].copy_from_slice(&[0x82, 3, 7, 1, 2]);
        let s = sequence(&rom, 0x8000_0010, "test").unwrap();
        assert!(s.compact && s.cadence.is_none());
        assert_eq!((s.durations, s.sources), (vec![3, 7], vec![1, 2]));
        rom[0x20..0x24].copy_from_slice(&[2, 5, 4, 9]);
        let s = sequence(&rom, 0x10, "test").unwrap();
        assert_eq!(
            (s.cadence, s.durations, s.sources),
            (Some(5), vec![5, 5], vec![4, 9])
        );
        rom[0x20] = 0x80;
        assert!(sequence(&rom, 0x10, "test").is_err());
        assert!(sequence(&rom, 0x11, "test").is_err());
    }

    #[test]
    fn a_vertically_flipped_run_is_found_bottom_up() {
        // A 1x2 body: tile 6 above tile 5, both v-flipped.
        let words = [0x1000 | 6u16, 0x1000 | 5];
        let found = placements(&words, 1, 2, 5, 2);
        let found: Vec<serde_json::Value> = found
            .iter()
            .map(|v| serde_json::Value::try_from(v).unwrap())
            .collect();
        assert_eq!(found.len(), 1);
        assert_eq!(
            (found[0]["flip_v"].clone(), found[0]["flip_h"].clone()),
            (true.into(), false.into())
        );
        assert_eq!(found[0]["cell_indices"], serde_json::json!([0, 1]));
    }
}
