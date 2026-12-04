//! The eleven STATUS portraits: the port of [retired status_portraits](https://github.com/TusanHomichi/PSIV/blob/902868b517fd6b8eb0aee15b5dd500623cc7954c/psiv_tools/status_portraits.py).
//! Each is a Nemesis art blob drawn through its own 10x10 Plane mapping on
//! CRAM line 2, and the ages sit in their own word table.

use std::path::Path;

use crate::decode::nemesis;
use crate::json::Json;
use crate::sprites::field::pal_init_line_3;
use crate::{PackError, gfx, png};

const ART_TABLE: usize = 0x5D548;
const MAP_TABLE: usize = 0x5D574;
const AGE_TABLE: usize = 0x2A8E12;
const PORTRAITS: usize = 11;
const COLUMNS: usize = 10;
const CELLS: usize = COLUMNS * COLUMNS;
/// The VRAM tile the art is loaded at, which the mapping words name.
const ART_VRAM_TILE: u16 = 0x580;
const LINE: u16 = 2;

/// `character_age`: zero is the original unknown-age marker.
pub fn age(rom: &[u8], character: usize) -> Result<u16, PackError> {
    Ok(crate::m68k::w(rom, AGE_TABLE + character * 2)?)
}

/// `planes.compose` over one portrait's cells: each word's pattern, flipped as
/// it says, on its CRAM line; pattern index 0 shows the backdrop.
fn compose(words: &[u16], tiles: &[[u8; 64]]) -> Result<Vec<u8>, PackError> {
    let width = COLUMNS * 8;
    let mut pixels = vec![0u8; width * (words.len() / COLUMNS) * 8];
    for (index, &word) in words.iter().enumerate() {
        let tile = word & 0x07FF;
        let art = tile
            .checked_sub(ART_VRAM_TILE)
            .map(usize::from)
            .and_then(|i| tiles.get(i))
            .ok_or_else(|| {
                PackError(format!(
                    "Cell {index} references VRAM tile 0x{tile:03X}, which is outside the \
                     {}-pattern blob loaded at VRAM tile 0x{ART_VRAM_TILE:03X}",
                    tiles.len()
                ))
            })?;
        let (h_flip, v_flip) = (word & 0x0800 != 0, word & 0x1000 != 0);
        let line = ((word >> 13) & 3) as u8 * 16;
        let (ox, oy) = ((index % COLUMNS) * 8, (index / COLUMNS) * 8);
        for y in 0..8 {
            for x in 0..8 {
                let sx = if h_flip { 7 - x } else { x };
                let sy = if v_flip { 7 - y } else { y };
                let p = art[sy * 8 + sx];
                pixels[(oy + y) * width + ox + x] = if p == 0 { 0 } else { line + p };
            }
        }
    }
    Ok(pixels)
}

/// `emit_status_portraits`: write the eleven PNGs; each record goes on its
/// character as `status_portrait`.
pub fn write(rom: &[u8], root: &Path) -> Result<Vec<Json>, PackError> {
    let mut palette = vec![[0u8; 3]; 32];
    palette.extend(pal_init_line_3(rom)?);
    palette.extend([[0u8; 3]; 16]);
    (0..PORTRAITS)
        .map(|character| {
            let art = crate::m68k::l(rom, ART_TABLE + character * 4)? as usize;
            let mapping = crate::m68k::l(rom, MAP_TABLE + character * 4)? as usize;
            let (raw, consumed) = nemesis::decompress(rom, art)?;
            let words = (mapping..mapping + CELLS * 2)
                .step_by(2)
                .map(|at| crate::m68k::w(rom, at))
                .collect::<Result<Vec<_>, _>>()?;
            if words.iter().any(|word| (word >> 13) & 3 != LINE) {
                return Err(PackError(format!(
                    "STATUS portrait {character} uses an unexpected palette"
                )));
            }
            let pixels = compose(&words, &gfx::decode_tiles(&raw)?)?;
            let (width, height) = (COLUMNS * 8, CELLS / COLUMNS * 8);
            let (image, image_sha256) = png::encode_indexed_with_sha256(
                width as u32,
                height as u32,
                &pixels,
                &palette,
                &[0],
            )?;
            let relative = format!("battle/status_portraits/{character:02x}.png");
            crate::write_file(root, &relative, &image)?;
            Ok(Json::object()
                .with("png", relative)
                .with("png_sha256", image_sha256)
                .with("art", format!("0x{art:06X}"))
                .with("mapping", format!("0x{mapping:06X}"))
                .with("source_consumed", consumed)
                .with("size_pixels", vec![width, height])
                .with("screen_pixels", vec![24u8, 16])
                .with("cram_line", LINE))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::battle::image_tests::{Output, assert_png, palette, plane, word};
    use crate::test_support::retail_rom;

    #[test]
    fn all_retail_portraits_have_distinct_content_ages_geometry_and_palette() {
        let Some(rom) = retail_rom("STATUS images") else {
            return;
        };
        let rom = rom.bytes();
        let root = Output::new("status-images");
        let records = write(rom, &root.0).unwrap();
        assert_eq!(records.len(), 11);
        let mut distinct = std::collections::BTreeSet::new();
        let mut colors = vec![[0; 3]; 64];
        colors[32..48].copy_from_slice(&palette(rom, 0x296300, 16));
        for (character, record) in records.iter().enumerate() {
            let record = serde_json::Value::try_from(record).unwrap();
            assert_eq!(
                age(rom, character).unwrap(),
                word(rom, 0x2A8E12 + character * 2)
            );
            assert_eq!(record["size_pixels"], serde_json::json!([80, 80]));
            assert_eq!(record["screen_pixels"], serde_json::json!([24, 16]));
            assert_eq!(record["cram_line"], 2);
            let art = crate::m68k::l(rom, 0x5D548 + character * 4).unwrap() as usize;
            let mapping = crate::m68k::l(rom, 0x5D574 + character * 4).unwrap() as usize;
            let raw = nemesis::decompress(rom, art).unwrap().0;
            let words: Vec<_> = (0..100).map(|i| word(rom, mapping + i * 2)).collect();
            let expected = plane(&words, 10, &raw, 0x580);
            assert!(expected.iter().any(|&p| p != 0));
            assert!(
                distinct.insert(expected.clone()),
                "duplicate portrait {character}"
            );
            let bytes = std::fs::read(root.0.join(record["png"].as_str().unwrap())).unwrap();
            assert_png(&bytes, (80, 80), &expected, &colors);
            assert_eq!(record["png_sha256"], png::image_sha256(&bytes).unwrap());
        }
    }

    #[test]
    fn a_status_mapping_with_a_different_palette_is_refused() {
        let Some(rom) = retail_rom("STATUS palette refusal") else {
            return;
        };
        let mut rom = rom.bytes().to_vec();
        let mapping = crate::m68k::l(&rom, 0x5D574).unwrap() as usize;
        rom[mapping] ^= 0x20;
        let root = Output::new("status-wrong-palette");
        let error = write(&rom, &root.0).unwrap_err();
        assert!(error.0.contains("unexpected palette"), "{error}");
    }

    #[test]
    fn a_cell_lands_on_its_line_flipped_and_zero_stays_backdrop() {
        let mut tile = [0u8; 64];
        tile[0] = 5;
        tile[7] = 1;
        let mut words = vec![0x4580u16; CELLS];
        words[1] = 0x4580 | 0x0800;
        let pixels = compose(&words, &[tile]).unwrap();
        let width = COLUMNS * 8;
        assert_eq!(pixels[0], 37);
        assert_eq!(pixels[7], 33);
        assert_eq!(pixels[1], 0);
        assert_eq!((pixels[8], pixels[15]), (33, 37));
        assert_eq!(pixels.len(), width * 80);
    }

    #[test]
    fn a_cell_outside_the_blob_refuses() {
        let words = vec![0x4581u16; CELLS];
        assert!(compose(&words, &[[0; 64]]).is_err());
        let below = vec![0x457Fu16; CELLS];
        assert!(compose(&below, &[[0; 64]]).is_err());
    }
}
