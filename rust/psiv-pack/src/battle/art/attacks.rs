//! `battle/art/enemy_attacks.json` and the attack frames: the port of
//! [retired battle_animation_art](https://github.com/TusanHomichi/PSIV/blob/902868b517fd6b8eb0aee15b5dd500623cc7954c/psiv_tools/battle_animation_art.py). Each enemy whose attack composition
//! is exact gets its selected mapping records drawn on one stable canvas
//! around the shared fighter pivot, from its tile bank with the attack PLC
//! patterns laid over it. A body whose presentation only an oracle receipt
//! observed ships no frames (#214): those captures are shared across bodies,
//! so they are not this routine's art.

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::path::Path;

use super::enemies::{attack_bank, bounds, records};
use super::enemy_palette;
use crate::battle::animations::objects::plc_art;
use crate::json::Json;
use crate::rom::hex6;
use crate::rom::safe_filename;
use crate::{PackError, png};
use sha2::{Digest, Sha256};

const BASE_OBJECT_Y: i128 = 0x00D8;
const PNG_DIRECTORY: &str = "battle/art/enemy_attacks";
const RECEIPT_FRAMES_DEFERRED: &str = "oracle receipt frames are shared across routine bodies, \
so they are not this routine's art; deferred until its effect objects render from the ROM";

fn int(value: &Json, key: &str) -> Option<i128> {
    match value.get(key) {
        Some(Json::Int(n)) => Some(*n),
        _ => None,
    }
}

fn string<'a>(value: &'a Json, key: &str) -> Option<&'a str> {
    match value.get(key) {
        Some(Json::Str(s)) => Some(s),
        _ => None,
    }
}

fn list(value: &Json, key: &str) -> Vec<Json> {
    match value.get(key) {
        Some(Json::Array(items)) => items.clone(),
        _ => Vec::new(),
    }
}

fn field(value: &Json, key: &str) -> Json {
    value.get(key).cloned().unwrap_or(Json::Null)
}

/// `_attack_movement_pixels`: the motion contract the Godot layer reads.
fn movement_pixels(movement: &Json) -> Json {
    let runtime = match movement.get("runtime") {
        Some(runtime @ Json::Object(pairs)) if !pairs.is_empty() => runtime,
        _ => {
            return Json::object()
                .with("kind", "static_offset")
                .with("initial_offset_pixels", vec![0u8, 0])
                .with("step_pixels", vec![0u8, 0])
                .with("limit_offset_pixels", Json::Null)
                .with("branches", Vec::<Json>::new());
        }
    };
    let limit = int(runtime, "limit_hardware");
    let axis = string(runtime, "axis");
    let limit_offset = limit.map(|hardware| {
        let offset = hardware - BASE_OBJECT_Y;
        let on = |name: &str| Json::Int(if axis == Some(name) { offset } else { 0 });
        Json::Array(vec![on("x"), on("y")])
    });
    Json::object()
        .with("kind", field(runtime, "kind"))
        .with(
            "initial_offset_pixels",
            field(runtime, "initial_offset_pixels"),
        )
        .with("step_pixels", field(runtime, "step_pixels"))
        .with("limit_hardware", limit.map(Json::Int))
        .with("limit_offset_pixels", limit_offset)
        .with(
            "branches",
            runtime
                .get("branches")
                .cloned()
                .unwrap_or(Json::Array(Vec::new())),
        )
}

/// One sprite of a mapping record, as the renderer reads it.
struct Sprite {
    x: i128,
    y: i128,
    width: i128,
    height: i128,
    tile: i128,
    h_flip: bool,
    v_flip: bool,
    priority: bool,
}

fn sprites(record: &Json) -> Vec<Sprite> {
    list(record, "entries")
        .iter()
        .map(|entry| Sprite {
            x: int(entry, "x").unwrap_or(0),
            y: int(entry, "y").unwrap_or(0),
            width: int(entry, "width_tiles").unwrap_or(0),
            height: int(entry, "height_tiles").unwrap_or(0),
            tile: int(entry, "tile_index").unwrap_or(0),
            h_flip: matches!(entry.get("h_flip"), Some(Json::Bool(true))),
            priority: matches!(entry.get("priority"), Some(Json::Bool(true))),
            v_flip: matches!(entry.get("v_flip"), Some(Json::Bool(true))),
        })
        .collect()
}

/// The canvas: its top-left relative to the body, and its size.
#[derive(Clone, Copy)]
struct Canvas {
    min_x: i128,
    min_y: i128,
    width: i128,
    height: i128,
}

/// `_attack_canvas`: one transparent canvas holding the body and every
/// frame's sprites around the pivot.
fn canvas(records: &[Json], body_width: i128, body_height: i128, pivot: (i128, i128)) -> Canvas {
    let boxes: Vec<(i128, i128, i128, i128)> = records
        .iter()
        .flat_map(sprites)
        .map(|s| (pivot.0 + s.x, pivot.1 + s.y, s.width * 8, s.height * 8))
        .collect();
    if boxes.is_empty() {
        return Canvas {
            min_x: 0,
            min_y: 0,
            width: body_width.max(8),
            height: body_height.max(8),
        };
    }
    let min_x = boxes.iter().map(|b| b.0).min().unwrap_or(0).min(0);
    let min_y = boxes.iter().map(|b| b.1).min().unwrap_or(0).min(0);
    let max_x = boxes
        .iter()
        .map(|b| b.0 + b.2)
        .max()
        .unwrap_or(0)
        .max(body_width);
    let max_y = boxes
        .iter()
        .map(|b| b.1 + b.3)
        .max()
        .unwrap_or(0)
        .max(body_height);
    Canvas {
        min_x,
        min_y,
        width: max_x - min_x,
        height: max_y - min_y,
    }
}

/// Which sprites each frame layer draws: every one, the low-priority ones and
/// the high-priority ones, with the key and file suffix each is written under.
const LAYERS: [(&str, &str); 3] = [
    ("png", ""),
    ("low_priority_png", "_low"),
    ("high_priority_png", "_high"),
];

/// `_render_attack_mapping`: one record's sprites (tiles column-major within a
/// sprite) in each of [`LAYERS`], or empty layers for a hidden frame. A pixel
/// belongs to the first sprite opaque there, whatever its priority, so one
/// pass fills all three.
fn render(
    tiles: &[[u8; 64]],
    record: &Json,
    canvas: Canvas,
    pivot: (i128, i128),
) -> Result<[Vec<u8>; 3], PackError> {
    let size = (canvas.width * canvas.height) as usize;
    let mut layers = [vec![0u8; size], vec![0u8; size], vec![0u8; size]];
    let mut occupied = vec![false; size];
    if !matches!(record.get("hidden"), Some(Json::Bool(true))) {
        for s in sprites(record) {
            let (sx0, sy0) = (pivot.0 + s.x - canvas.min_x, pivot.1 + s.y - canvas.min_y);
            for y in 0..s.height * 8 {
                let source_y = if s.v_flip { s.height * 8 - 1 - y } else { y };
                for x in 0..s.width * 8 {
                    let source_x = if s.h_flip { s.width * 8 - 1 - x } else { x };
                    let index = s.tile + (source_x / 8) * s.height + source_y / 8;
                    let tile = usize::try_from(index)
                        .ok()
                        .and_then(|i| tiles.get(i))
                        .ok_or_else(|| {
                            PackError(format!("attack sprite pattern {index} is outside its bank"))
                        })?;
                    let pixel = tile[((source_y % 8) * 8 + source_x % 8) as usize];
                    if pixel == 0 {
                        continue;
                    }
                    let (target_x, target_y) = (sx0 + x, sy0 + y);
                    if !(0..canvas.width).contains(&target_x)
                        || !(0..canvas.height).contains(&target_y)
                    {
                        return Err(PackError(format!(
                            "attack sprite pixel ({target_x}, {target_y}) is outside its {}x{} \
                             canvas",
                            canvas.width, canvas.height
                        )));
                    }
                    let target = (target_y * canvas.width + target_x) as usize;
                    if !occupied[target] {
                        occupied[target] = true;
                        layers[0][target] = pixel;
                        layers[if s.priority { 2 } else { 1 }][target] = pixel;
                    }
                }
            }
        }
    }
    Ok(layers)
}

/// Pin the USA strike choreography before exposing its palette writes.
fn zoran_state(rom: &[u8], entry: &mut Json) -> Result<(), PackError> {
    for (at, len, digest) in [
        (
            0x010D68,
            26,
            "ba630e95fb3db3b0f2a55c1ea0455d5314fa525ad5d5c430d621685507b3aa92",
        ),
        (
            0x01519A,
            26,
            "e3a77c9ac2f74dbc4462a4d6e0c5164d3f7d204d8416eb625179839b386a0983",
        ),
        (
            0x01528A,
            42,
            "150b528807e1b082448bd3c6bfc455736a2254b42794a371d91cab99524080cd",
        ),
    ] {
        let bytes = rom
            .get(at..at + len)
            .ok_or_else(|| PackError("Zoran attack region outside ROM".into()))?;
        if png::hex(&Sha256::digest(bytes)) != digest {
            return Err(PackError(format!(
                "Zoran attack choreography changed at 0x{at:06X}"
            )));
        }
    }
    let mut overrides = Json::object();
    for (index, at) in [(10, 0x010D72), (11, 0x010D78), (12, 0x010D7E)] {
        overrides.insert(index.to_string(), crate::m68k::w(rom, at)?);
    }
    entry.insert("palette_line", 2u8);
    entry.insert("palette_overrides", overrides);
    Ok(())
}

/// `emit_enemy_attack_art`: write the frames and return the index, from the
/// enemy-animation file this pack writes beside it.
pub fn write(rom: &[u8], root: &Path, animations: &Json) -> Result<Json, PackError> {
    let records = records(rom)?;
    let bounds = bounds(&records, rom.len());
    let mut entries = Vec::new();
    let mut frame_total = 0;
    for animation in list(animations, "animations") {
        let id = int(&animation, "enemy_id")
            .and_then(|id| usize::try_from(id).ok())
            .ok_or_else(|| PackError("an enemy animation has no enemy id".into()))?;
        let composition = field(&animation, "composition");
        let movement = field(&animation, "movement");
        let mut entry = Json::object()
            .with("id", id)
            .with("symbol", field(&animation, "symbol"))
            .with("status", field(&composition, "status"))
            .with("reason", field(&composition, "reason"))
            .with(
                "movement",
                Json::object()
                    .with("status", field(&movement, "status"))
                    .with("reason", field(&movement, "reason"))
                    .with("runtime", movement_pixels(&movement))
                    .with("writes", field(&movement, "writes")),
            )
            .with("frames", Vec::<Json>::new())
            .with(
                "source",
                Json::object()
                    .with("enemy_art_record", hex6(0x27F3AE + id * 20))
                    .with("mapping_consumer", "Battle_FillSpriteAttributes")
                    .with("grand_cross", 0u8),
            );
        if string(&composition, "status") != Some("exact") {
            entries.push(entry);
            continue;
        }
        let sequence = field(&animation, "frame_sequence");
        if let Some(receipt @ Json::Object(_)) = animation.get("oracle_receipt")
            && string(&sequence, "timing_model") == Some("observed")
        {
            let mut source = field(&entry, "source");
            source.insert(
                "oracle_receipt",
                Json::object()
                    .with("routine_offset", field(receipt, "routine_offset"))
                    .with(
                        "representative_enemy_id",
                        field(receipt, "representative_enemy_id"),
                    )
                    .with("presentation", field(receipt, "presentation"))
                    .with("action_frame", field(receipt, "action_frame"))
                    .with("receipt", field(receipt, "receipt")),
            );
            entry.insert("source", source);
            entry.insert("status", "deferred");
            entry.insert("reason", RECEIPT_FRAMES_DEFERRED);
            entries.push(entry);
            continue;
        }
        let record = &records[id];
        let (mut tiles, sources) = attack_bank(rom, record, &bounds)?;
        if string(&animation, "routine_offset") == Some("0x010D68") {
            zoran_state(rom, &mut entry)?;
        }
        let plc = field(&animation, "attack_plc");
        let ranges = list(&plc, "ranges");
        let plc_tiles = plc_art(rom, &list(&plc, "loads")).tiles();
        if !plc_tiles.is_empty() {
            if tiles.len() < plc_tiles.len() {
                tiles.resize(plc_tiles.len(), [0; 64]);
            }
            for range in &ranges {
                let (first, last) = (
                    int(range, "first_pattern").unwrap_or(0),
                    int(range, "last_pattern_exclusive").unwrap_or(0),
                );
                for pattern in first..last {
                    if let Ok(i) = usize::try_from(pattern)
                        && i < plc_tiles.len()
                    {
                        tiles[i] = plc_tiles[i];
                    }
                }
            }
        }
        let (words, _, columns) = super::enemies::mapping(rom, record)?;
        let body_width = columns as i128 * 8;
        let rows = (words.len() / columns) as i128;
        let body_top = (15 - rows) * 8;
        let pivot = (body_width / 2, BASE_OBJECT_Y - 0x80 - body_top);
        let mapping_records = list(&sequence, "mapping_records");
        let canvas = canvas(&mapping_records, body_width, rows * 8, pivot);
        let palette = enemy_palette(rom, id)?;
        let durations = list(&sequence, "frame_durations");
        let symbol = string(&animation, "symbol").unwrap_or_default().to_owned();
        let mut frames = Vec::new();
        // Frames and layers often draw the same pixels (an empty high layer,
        // a low layer that is the whole frame): encode each picture once.
        let mut encoded: HashMap<Vec<u8>, (Vec<u8>, String)> = HashMap::new();
        for (index, mapping_record) in mapping_records.iter().enumerate() {
            let stem = format!(
                "{PNG_DIRECTORY}/{id:03}_{}_frame{index:02}",
                safe_filename(&symbol)
            );
            let mut frame = Json::object()
                .with("index", index)
                .with("mapping_rom_offset", field(mapping_record, "rom_offset"))
                .with(
                    "duration",
                    durations.get(index).cloned().unwrap_or(Json::Null),
                );
            let layers = render(&tiles, mapping_record, canvas, pivot)?;
            for ((key, suffix), pixels) in LAYERS.into_iter().zip(layers) {
                let (image, image_sha256) = match encoded.entry(pixels) {
                    Entry::Occupied(known) => known.into_mut(),
                    Entry::Vacant(new) => {
                        let picture = png::encode_indexed_with_sha256(
                            canvas.width as u32,
                            canvas.height as u32,
                            new.key(),
                            &palette,
                            &[0],
                        )?;
                        new.insert(picture)
                    }
                };
                let path = format!("{stem}{suffix}.png");
                crate::write_file(root, &path, image)?;
                frame.insert(key, path);
                frame.insert(format!("{key}_sha256"), image_sha256.as_str());
            }
            frame_total += 1;
            frames.push(frame);
        }
        let mut art: Vec<Json> = sources
            .iter()
            .map(|s| {
                Json::object()
                    .with("field", format!("+0x{:02X}", 2 + 4 * s.field))
                    .with("rom_offset", hex6(s.offset))
                    .with("first_pattern", s.first_pattern)
                    .with("pattern_count", s.tile_count)
            })
            .collect();
        art.extend(ranges.iter().map(|range| {
            Json::object()
                .with("field", "attack_plc")
                .with("plc_id", field(range, "plc_id"))
                .with("call_rom_offset", field(range, "call_rom_offset"))
                .with("record_rom_offset", field(range, "record_rom_offset"))
                .with("stream_rom_offset", field(range, "stream_rom_offset"))
                .with("first_pattern", field(range, "first_pattern"))
                .with("pattern_count", field(range, "pattern_count"))
        }));
        entry.insert("frames", frames);
        entry.insert(
            "origin_pixels",
            vec![Json::Int(canvas.min_x), Json::Int(canvas.min_y)],
        );
        entry.insert("width_pixels", Json::Int(canvas.width));
        entry.insert("height_pixels", Json::Int(canvas.height));
        entry.insert("frame_duration", field(&sequence, "frame_duration"));
        entry.insert("total_frames", field(&sequence, "total_frames"));
        entry.insert("art", art);
        entries.push(entry);
    }
    let count = |status: &str| {
        entries
            .iter()
            .filter(|e| string(e, "status") == Some(status))
            .count()
    };
    let census = Json::object()
        .with("enemies", entries.len())
        .with("exact", count("exact"))
        .with("partial", count("partial"))
        .with("deferred", count("deferred"))
        .with("frames", frame_total)
        .with("priority_pngs", frame_total * 2);
    let rom_sha256 = animations
        .get("source")
        .map(|s| field(s, "rom_sha256"))
        .unwrap_or(Json::Null);
    Ok(Json::object()
        .with("format_version", crate::PACK_FORMAT_VERSION)
        .with("kind", "battle_enemy_attack_art")
        .with("count", entries.len())
        .with(
            "source",
            Json::object()
                .with("enemy_attack_table", "0x00D0A4")
                .with("enemy_art_table", "0x27F3AE")
                .with("mapping_consumer", "Battle_FillSpriteAttributes")
                .with("mapping_header_bytes", 1u8)
                .with("mapping_entry_bytes", 6u8)
                .with("art_bank_order", vec![1u8])
                .with("rom_sha256", rom_sha256)
                .with("grand_cross", 0u8),
        )
        .with("census", census)
        .with("enemies", entries))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(x: i128, y: i128, w: u8, h: u8) -> Json {
        Json::object().with(
            "entries",
            vec![
                Json::object()
                    .with("x", Json::Int(x))
                    .with("y", Json::Int(y))
                    .with("width_tiles", w)
                    .with("height_tiles", h)
                    .with("tile_index", 0u8)
                    .with("h_flip", false)
                    .with("v_flip", false),
            ],
        )
    }

    #[test]
    fn the_canvas_holds_the_body_and_every_sprite() {
        let c = canvas(&[record(-40, -8, 1, 1)], 32, 24, (32, 10));
        assert_eq!((c.min_x, c.min_y, c.width, c.height), (-8, 0, 40, 24));
        let empty = canvas(&[], 0, 0, (0, 0));
        assert_eq!((empty.width, empty.height), (8, 8));
    }

    #[test]
    fn a_sprite_reads_its_tiles_column_major_and_a_hidden_frame_is_empty() {
        let mut tiles = [[0u8; 64]; 2];
        tiles[0][0] = 1;
        tiles[1][0] = 2;
        let c = Canvas {
            min_x: 0,
            min_y: 0,
            width: 16,
            height: 8,
        };
        let [all, ..] = render(&tiles, &record(0, 0, 2, 1), c, (0, 0)).unwrap();
        assert_eq!((all[0], all[8]), (1, 2));
        let hidden = record(0, 0, 2, 1).with("hidden", true);
        let layers = render(&tiles, &hidden, c, (0, 0)).unwrap();
        assert!(layers.iter().flatten().all(|&p| p == 0));
    }

    #[test]
    fn column_order_flips_and_priority_obey_first_opaque_sprite() {
        let tiles = [[1u8; 64], [2u8; 64], [3u8; 64], [4u8; 64]];
        let c = Canvas {
            min_x: 0,
            min_y: 0,
            width: 16,
            height: 16,
        };
        for (h, v, expected) in [
            (false, false, [1, 3, 2, 4]),
            (true, false, [3, 1, 4, 2]),
            (false, true, [2, 4, 1, 3]),
            (true, true, [4, 2, 3, 1]),
        ] {
            let sprite = Json::object()
                .with("x", 0u8)
                .with("y", 0u8)
                .with("width_tiles", 2u8)
                .with("height_tiles", 2u8)
                .with("tile_index", 0u8)
                .with("h_flip", h)
                .with("v_flip", v);
            let r = Json::object().with("entries", vec![sprite]);
            let [p, ..] = render(&tiles, &r, c, (0, 0)).unwrap();
            assert_eq!([p[0], p[8], p[128], p[136]], expected);
        }
        let sprite = |tile: u8, priority| {
            Json::object()
                .with("x", 0u8)
                .with("y", 0u8)
                .with("width_tiles", 1u8)
                .with("height_tiles", 1u8)
                .with("tile_index", tile)
                .with("priority", priority)
        };
        for (first, second) in [(false, true), (true, false)] {
            let r = Json::object().with("entries", vec![sprite(0, first), sprite(1, second)]);
            let layers = render(&tiles, &r, c, (0, 0)).unwrap();
            for (priority, p) in [None, Some(false), Some(true)].into_iter().zip(layers) {
                assert_eq!(
                    p[0],
                    if priority.is_none_or(|p| p == first) {
                        1
                    } else {
                        0
                    }
                );
            }
        }
        let r = Json::object().with("entries", vec![sprite(0, false), sprite(1, true)]);
        let mut transparent = tiles;
        transparent[0] = [0; 64];
        let [_, _, high] = render(&transparent, &r, c, (0, 0)).unwrap();
        assert_eq!(high[0], 2);
    }

    #[test]
    fn a_sprite_outside_its_canvas_is_refused() {
        let tiles = [[1u8; 64]];
        let c = Canvas {
            min_x: 0,
            min_y: 0,
            width: 8,
            height: 8,
        };
        for (x, y) in [(4, 0), (-4, 0), (0, 4)] {
            let error = render(&tiles, &record(x, y, 1, 1), c, (0, 0)).unwrap_err();
            assert!(error.0.contains("outside its 8x8 canvas"), "{}", error.0);
        }
    }

    #[test]
    fn zoran_choreography_rejects_missing_and_changed_regions() {
        assert!(zoran_state(&[], &mut Json::object()).is_err());
        assert!(zoran_state(&vec![0; 0x16000], &mut Json::object()).is_err());
    }

    #[test]
    fn retail_zoran_palette_and_each_choreography_anchor() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Phantasy Star IV (USA).md");
        let Ok(rom) = std::fs::read(path) else {
            eprintln!("local ROM absent: Zoran retail test skipped");
            return;
        };
        let mut entry = Json::object();
        zoran_state(&rom, &mut entry).unwrap();
        assert_eq!(int(&entry, "palette_line"), Some(2));
        for (index, at) in [(10, 0x010D72), (11, 0x010D78), (12, 0x010D7E)] {
            assert_eq!(
                int(&field(&entry, "palette_overrides"), &index.to_string()),
                Some(i128::from(crate::m68k::w(&rom, at).unwrap()))
            );
        }
        for at in [0x010D68, 0x01519A, 0x01528A] {
            let mut changed = rom.clone();
            changed[at] ^= 1;
            assert!(zoran_state(&changed, &mut Json::object()).is_err());
        }
    }

    #[test]
    fn a_linear_runtime_names_its_limit_on_its_axis() {
        let movement = Json::object().with(
            "runtime",
            Json::object()
                .with("kind", "linear")
                .with("axis", "x")
                .with("limit_hardware", 0xE0u16)
                .with("initial_offset_pixels", vec![8u8, 0])
                .with("step_pixels", vec![1u8, 0]),
        );
        let out = serde_json::Value::try_from(&movement_pixels(&movement)).unwrap();
        assert_eq!(out["limit_offset_pixels"], serde_json::json!([8, 0]));
        assert_eq!(out["branches"], serde_json::json!([]));
        let none = serde_json::Value::try_from(&movement_pixels(&Json::object())).unwrap();
        assert!(none["limit_offset_pixels"].is_null());
        assert!(none.get("limit_hardware").is_none());
    }
}

#[cfg(test)]
mod mapping_regressions;
