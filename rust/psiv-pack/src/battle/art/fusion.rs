//! The port of [retired battle_fusion_art](https://github.com/TusanHomichi/PSIV/blob/902868b517fd6b8eb0aee15b5dd500623cc7954c/psiv_tools/battle_fusion_art.py): the Zol slugs' Fusion
//! sprites, `BattleObj_Fusion`'s five mapping records drawn in the casting
//! slug's palette. That module cites the routines it checks.

use std::path::Path;

use super::enemy_palette;
use crate::battle::animations::mapping::{decode_record, entries_of};
use crate::decode::nemesis;
use crate::json::Json;
use crate::{PackError, png};

/// `BattleObj_Fusion`, its first-run test and `jsr loc_12618`, pinned by
/// length and SHA-256 (#461).
const ROUTINE: usize = 0x01A090;
const HEAD_PIN: crate::rom::Pin = (
    6,
    "ccb19f04532517769af7b2b8aeb4c536c06c60e7772a77f77f713d54f21e1ad6",
);
const TAIL_PIN: crate::rom::Pin = (
    6,
    "bb2b841da0e3c5b77ccd43f827dd6f1c1971fc92bd13cf989c77b6810242efc6",
);
/// `BattleObj_Fusion2`, where the first object's code ends.
const ROUTINE_BOUND: usize = 0x01A300;
/// `loc_10796`'s `lea (art).l, a0` / `jsr (NemDecomp).l`.
const ART_LEA: usize = 0x0107A0;
const MAPPING_FIELD: u16 = 0x000C;
/// The Zol slug, whose turn this is and whose palette the pieces use.
const ZOL_SLUG: usize = 34;
const PNG_DIRECTORY: &str = "battle/art/fusion";

fn refuse<T>(message: String) -> Result<T, PackError> {
    Err(PackError(message))
}

fn hex6(value: usize) -> String {
    format!("0x{value:06X}")
}

fn word(rom: &[u8], at: usize) -> Result<u16, PackError> {
    Ok(crate::m68k::w(rom, at)?)
}

/// `fusion_mappings`: the distinct records `move.l #record,$C(a4)` selects.
fn mappings(rom: &[u8]) -> Result<Vec<usize>, PackError> {
    let tail = ROUTINE + HEAD_PIN.0 + 2;
    if !crate::rom::matches_pin(rom, ROUTINE, HEAD_PIN)
        || !crate::rom::matches_pin(rom, tail, TAIL_PIN)
    {
        return refuse(format!(
            "BattleObj_Fusion at {} does not start with its first-run test and loc_12618 call",
            hex6(ROUTINE)
        ));
    }
    let mut found = Vec::new();
    for at in (ROUTINE..ROUTINE_BOUND - 7).step_by(2) {
        if word(rom, at)? != 0x297C || word(rom, at + 6)? != MAPPING_FIELD {
            continue;
        }
        let pointer = crate::m68k::l(rom, at + 2)? as usize;
        if !found.contains(&pointer) {
            found.push(pointer);
        }
    }
    if found.len() != 5 {
        return refuse(format!(
            "BattleObj_Fusion selects {} mapping records, not 5",
            found.len()
        ));
    }
    Ok(found)
}

/// `fusion_art_offset`: the Nemesis stream `loc_10796` loads.
fn art_offset(rom: &[u8]) -> Result<usize, PackError> {
    if word(rom, ART_LEA)? != 0x41F9 || word(rom, ART_LEA + 6)? != 0x4EB9 {
        return refuse(format!(
            "loc_10796 at {} is not `lea (art).l, a0` / `jsr (NemDecomp).l`",
            hex6(ART_LEA)
        ));
    }
    Ok(crate::m68k::l(rom, ART_LEA + 2)? as usize)
}

/// `_tile_pixels`: whole tiles only, two pixels per byte.
fn tile_pixels(data: &[u8]) -> Vec<[u8; 64]> {
    data.as_chunks::<32>()
        .0
        .iter()
        .map(|tile| {
            let mut out = [0u8; 64];
            for (i, byte) in tile.iter().enumerate() {
                out[i * 2] = byte >> 4;
                out[i * 2 + 1] = byte & 0x0F;
            }
            out
        })
        .collect()
}

/// `vdp_size`: (columns, rows), horizontal count in bits 3-2.
fn vdp_size(size: i128) -> (i128, i128) {
    (((size >> 2) & 3) + 1, (size & 3) + 1)
}

/// One sprite of a record, as `render_record` reads it.
struct Sprite {
    x: i128,
    y: i128,
    columns: i128,
    rows: i128,
    tile: i128,
    h_flip: bool,
    v_flip: bool,
    valid: bool,
    rom_offset: String,
}

fn sprite(entry: &Json) -> Sprite {
    let int = |key: &str| match entry.get(key) {
        Some(Json::Int(n)) => *n,
        _ => 0,
    };
    let flag = |key: &str| matches!(entry.get(key), Some(Json::Bool(true)));
    let (columns, rows) = vdp_size(int("size"));
    Sprite {
        x: int("x"),
        y: int("y"),
        columns,
        rows,
        tile: int("tile_index"),
        h_flip: flag("h_flip"),
        v_flip: flag("v_flip"),
        valid: flag("attributes_valid"),
        rom_offset: match entry.get("rom_offset") {
            Some(Json::Str(s)) => s.clone(),
            _ => String::new(),
        },
    }
}

/// A rendered record: its origin, its size and its indexed pixels.
type Rendered = ([i128; 2], [i128; 2], Vec<u8>);

/// `render_record`: a record as an indexed image (tiles run down each
/// column first), its origin and its size.
fn render(tiles: &[[u8; 64]], sprites: &[Sprite]) -> Result<Rendered, PackError> {
    let left = sprites.iter().map(|s| s.x).min().unwrap_or(0);
    let top = sprites.iter().map(|s| s.y).min().unwrap_or(0);
    let right = sprites
        .iter()
        .map(|s| s.x + s.columns * 8)
        .max()
        .unwrap_or(0);
    let bottom = sprites.iter().map(|s| s.y + s.rows * 8).max().unwrap_or(0);
    let (width, height) = (right - left, bottom - top);
    let mut pixels = vec![0u8; (width * height) as usize];
    for s in sprites {
        if !s.valid || s.tile + s.columns * s.rows > tiles.len() as i128 {
            return refuse(format!("mapping entry {} is outside the art", s.rom_offset));
        }
        for y in 0..s.rows * 8 {
            let sy = if s.v_flip { s.rows * 8 - 1 - y } else { y };
            for x in 0..s.columns * 8 {
                let sx = if s.h_flip { s.columns * 8 - 1 - x } else { x };
                let tile = &tiles[(s.tile + (sx / 8) * s.rows + sy / 8) as usize];
                let pixel = tile[((sy % 8) * 8 + sx % 8) as usize];
                if pixel != 0 {
                    pixels[((s.y - top + y) * width + s.x - left + x) as usize] = pixel;
                }
            }
        }
    }
    Ok(([left, top], [width, height], pixels))
}

/// `emit_fusion_art`: write the frames and return the file.
pub fn write(rom: &[u8], root: &Path) -> Result<Json, PackError> {
    let art = art_offset(rom)?;
    let (data, _) = nemesis::decompress(rom, art)?;
    let tiles = tile_pixels(&data);
    let palette = enemy_palette(rom, ZOL_SLUG)?;
    let mut frames = Vec::new();
    for (index, mapping) in mappings(rom)?.into_iter().enumerate() {
        let record = decode_record(rom, mapping).map_err(PackError)?;
        let sprites: Vec<Sprite> = entries_of(&record).iter().map(sprite).collect();
        let (origin, size, pixels) = render(&tiles, &sprites)?;
        let name = format!("{PNG_DIRECTORY}/{mapping:06X}.png");
        let image = png::encode_indexed(size[0] as u32, size[1] as u32, &pixels, &palette, &[0])?;
        crate::write_file(root, &name, &image)?;
        frames.push(
            Json::object()
                .with("index", index)
                .with("mapping", hex6(mapping))
                .with(
                    "sprites",
                    record.get("sprite_count").cloned().unwrap_or(Json::Null),
                )
                .with("png", name)
                .with(
                    "origin",
                    origin.iter().map(|&v| Json::Int(v)).collect::<Vec<_>>(),
                )
                .with(
                    "size",
                    size.iter().map(|&v| Json::Int(v)).collect::<Vec<_>>(),
                ),
        );
    }
    Ok(Json::object()
        .with("kind", "battle_fusion_art")
        .with(
            "source",
            Json::object()
                .with("routine", "BattleObj_Fusion")
                .with("rom_offset", hex6(ROUTINE))
                .with("art", "loc_10796")
                .with("art_rom_offset", hex6(art))
                .with("tiles", tiles.len()),
        )
        .with("palette_enemy_id", ZOL_SLUG)
        .with("count", frames.len())
        .with("frames", frames))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::battle::image_tests::{Output, assert_png, palette};
    use crate::test_support::retail_rom;

    #[test]
    fn asymmetric_vdp_sizes_and_multi_column_flips() {
        assert_eq!(vdp_size(0x09), (3, 2));
        assert_eq!(vdp_size(0x06), (2, 3));
        assert_eq!(vdp_size(0x0F), (4, 4));
        assert_eq!(vdp_size(0), (1, 1));
        let tiles: Vec<_> = (1..=6).map(|v| [v; 64]).collect();
        let (_, size, pixels) = render(&tiles, &[at(0, 0, 0x09, 0, false)]).unwrap();
        assert_eq!(size, [24, 16]);
        let corners: Vec<_> = [(0, 0), (0, 8), (8, 0), (8, 8), (16, 0), (16, 8)]
            .map(|(x, y)| pixels[y * 24 + x])
            .into();
        assert_eq!(corners, [1, 2, 3, 4, 5, 6]);
        let (_, _, flipped) = render(&tiles, &[at(0, 0, 0x09, 0, true)]).unwrap();
        assert_eq!((flipped[0], flipped[16]), (5, 1));
        assert!(render(&tiles[..5], &[at(0, 0, 0x09, 0, false)]).is_err());
    }

    #[test]
    fn retail_fusion_frames_keep_their_geometry_source_palette_and_pixels() {
        let Some(rom) = retail_rom("Fusion images") else {
            return;
        };
        let rom = rom.bytes();
        assert_eq!(
            mappings(rom).unwrap(),
            [0x1AA5A, 0x1AA74, 0x1AA82, 0x1AAA8, 0x1AACE]
        );
        assert_eq!(art_offset(rom).unwrap(), 0x209766);
        let mut moved = rom.to_vec();
        moved[0x1A090] ^= 0xff;
        assert!(mappings(&moved).is_err());
        let root = Output::new("fusion-images");
        let output = serde_json::Value::try_from(&write(rom, &root.0).unwrap()).unwrap();
        assert_eq!(output["count"], 5);
        assert_eq!(output["frames"].as_array().unwrap().len(), 5);
        assert_eq!(output["palette_enemy_id"], 34);
        let raw = nemesis::decompress(rom, 0x209766).unwrap().0;
        let mut colors = vec![[0; 3]; 16];
        colors[1] = crate::gfx::Color::decode(0xEEE).rgb();
        colors[3..14].copy_from_slice(&palette(rom, 0x27FFA2 + 34 * 22, 11));
        colors[14] = crate::gfx::Color::decode(0x600).rgb();
        for ((mapping, frame), (width, height)) in mappings(rom)
            .unwrap()
            .iter()
            .zip(output["frames"].as_array().unwrap())
            .zip([(48, 32), (48, 16), (48, 40), (64, 56), (80, 64)])
        {
            assert_eq!(frame["size"], serde_json::json!([width, height]));
            let (left, top) = (-(width as i128) / 2, -(height as i128));
            assert_eq!(frame["origin"], serde_json::json!([left, top]));
            let record = decode_record(rom, *mapping).unwrap();
            let sprites: Vec<_> = entries_of(&record).iter().map(sprite).collect();
            // For each destination pixel, find the last nonzero sprite pixel.
            // This reads packed nibbles rather than render()'s tile arrays.
            let mut expected = Vec::new();
            for y in top..0 {
                for x in left..left + width as i128 {
                    let p = sprites
                        .iter()
                        .rev()
                        .find_map(|s| {
                            let (dx, dy) = (x - s.x, y - s.y);
                            if dx < 0 || dy < 0 || dx >= s.columns * 8 || dy >= s.rows * 8 {
                                return None;
                            }
                            let sx = if s.h_flip { s.columns * 8 - 1 - dx } else { dx } as usize;
                            let sy = if s.v_flip { s.rows * 8 - 1 - dy } else { dy } as usize;
                            let tile = s.tile as usize + (sx / 8) * s.rows as usize + sy / 8;
                            let b = raw[tile * 32 + sy % 8 * 4 + sx % 8 / 2];
                            let p = (b >> (4 * (1 - sx % 2))) & 15;
                            (p != 0).then_some(p)
                        })
                        .unwrap_or(0);
                    expected.push(p);
                }
            }
            assert!(expected.iter().any(|&p| p != 0));
            let bytes = std::fs::read(root.0.join(frame["png"].as_str().unwrap())).unwrap();
            assert_png(&bytes, (width, height), &expected, &colors);
        }
    }

    fn tile(value: u8) -> [u8; 64] {
        let mut t = [0u8; 64];
        t[0] = value;
        t
    }

    fn at(x: i128, y: i128, size: i128, index: i128, h_flip: bool) -> Sprite {
        let (columns, rows) = vdp_size(size);
        Sprite {
            x,
            y,
            columns,
            rows,
            tile: index,
            h_flip,
            v_flip: false,
            valid: true,
            rom_offset: "0x000000".into(),
        }
    }

    #[test]
    fn a_sprite_runs_down_each_column_first() {
        // Size 0b0101: two columns, two rows; tiles 0,1 fill the first column.
        let tiles = [tile(1), tile(2), tile(3), tile(4)];
        let (origin, size, pixels) = render(&tiles, &[at(-8, -16, 0b0101, 0, false)]).unwrap();
        assert_eq!((origin, size), ([-8, -16], [16, 16]));
        assert_eq!((pixels[0], pixels[8 * 16], pixels[8]), (1, 2, 3));
    }

    #[test]
    fn a_flipped_sprite_reads_its_tiles_mirrored_and_one_past_the_art_refuses() {
        let tiles = [tile(1)];
        let (_, _, pixels) = render(&tiles, &[at(0, 0, 0, 0, true)]).unwrap();
        assert_eq!((pixels[0], pixels[7]), (0, 1));
        assert!(render(&tiles, &[at(0, 0, 0, 1, false)]).is_err());
    }

    #[test]
    fn a_vertically_flipped_sprite_reads_its_rows_bottom_up() {
        let mut flipped = at(0, 0, 0b0001, 0, false);
        flipped.v_flip = true;
        // One column, two rows: tile 0 on top, tile 1 below, then flipped.
        let (_, size, pixels) = render(&[tile(1), tile(2)], &[flipped]).unwrap();
        assert_eq!(size, [8, 16]);
        assert_eq!((pixels[15 * 8], pixels[7 * 8]), (1, 2));
    }
}
