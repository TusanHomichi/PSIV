//! The palette words scenes read from the ROM, from the pack's
//! `presentation/panels.json`: its `palettes` records (address, word count and
//! the big-endian words as hex) and, for each panel record, the line and ROM
//! palette `Panel_Draw` copies for each of its two layers (`ps4.asm:144392`:
//! `move.b (Panel_Art_Tile_1).w, d0` / `andi.w #$70, d0` / sixteen words of
//! `Panel_Palette_Addr_1` to `Palette_Table_Buffer + d0`).
//!
//! The words are cartridge data; they live in the pack, never in source. The
//! runtime's CRAM model reads them through [`GameData::scene_palettes`].
//!
//! [`GameData::scene_palettes`]: crate::GameData::scene_palettes

pub mod credits;

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::Deserialize;

use crate::error::DataError;

/// The pack file the scene palettes come from.
pub const PRESENTATION_FILE: &str = "presentation/panels.json";

/// One layer's palette upload in `Panel_Draw`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PanelPalette {
    /// The layer's `Panel_Art_Tile` word. Its high byte `& $70` is the byte
    /// offset into `Palette_Table_Buffer`.
    pub art_tile: u16,
    /// The ROM palette copied: sixteen words (`move.w #$F, d7` / `trap #1`).
    pub rom_addr: u32,
}

impl PanelPalette {
    /// The first `Palette_Table_Buffer` word the layer's copy writes:
    /// `(art_tile >> 8) & $70` bytes, halved.
    #[must_use]
    pub const fn start(&self) -> usize {
        (((self.art_tile >> 8) & 0x70) / 2) as usize
    }
}

/// The ROM palettes and panel palette uploads a scene can make.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScenePalettes {
    words: BTreeMap<u32, Vec<u16>>,
    panels: BTreeMap<u16, Vec<PanelPalette>>,
}

#[derive(Deserialize, JsonSchema)]
pub(crate) struct File {
    #[serde(default)]
    palettes: Vec<PaletteRecord>,
    #[serde(default)]
    panels: Vec<PanelRecord>,
}

#[derive(Deserialize, JsonSchema)]
struct PaletteRecord {
    rom_addr: String,
    words: usize,
    raw_hex: String,
}

#[derive(Deserialize, JsonSchema)]
pub(crate) struct PanelRecord {
    id: u16,
    art_tile_a: u16,
    palette_a: Option<String>,
    art_tile_b: u16,
    palette_b: Option<String>,
}

fn decode(hex: &str) -> Option<Vec<u16>> {
    if !hex.len().is_multiple_of(4) {
        return None;
    }
    (0..hex.len() / 4)
        .map(|i| u16::from_str_radix(hex.get(i * 4..i * 4 + 4)?, 16).ok())
        .collect()
}

impl ScenePalettes {
    /// Reads [`PRESENTATION_FILE`] under `pack_dir`. Every palette record must
    /// decode to its declared word count, and every panel layer the cartridge
    /// draws (art tile not `$FFFF`) must name a palette the file carries.
    pub(crate) fn load_overlay(
        overlay: &crate::mods::PackOverlay,
    ) -> Result<ScenePalettes, DataError> {
        let path = overlay.logical_path(PRESENTATION_FILE);
        let file: File = overlay.read_json_data(PRESENTATION_FILE)?;
        let fail = |message: String| DataError::Presentation {
            path: path.clone(),
            message,
        };
        let mut words = BTreeMap::new();
        for record in file.palettes {
            let at = crate::hex::parse_prefixed_u32(&record.rom_addr)
                .ok_or_else(|| fail(format!("palette address {:?}", record.rom_addr)))?;
            let decoded = decode(&record.raw_hex)
                .filter(|decoded| decoded.len() == record.words)
                .ok_or_else(|| {
                    fail(format!(
                        "palette {at:#08x} does not decode to {} words",
                        record.words
                    ))
                })?;
            // `Panel_Draw` copies from one address; two records for it would
            // leave which words a panel shows to file order.
            if words.insert(at, decoded).is_some() {
                return Err(fail(format!("palette {at:#08x} is listed twice")));
            }
        }
        let mut panels = BTreeMap::new();
        for panel in file.panels {
            let mut layers = Vec::new();
            for (art_tile, palette) in [
                (panel.art_tile_a, &panel.palette_a),
                (panel.art_tile_b, &panel.palette_b),
            ] {
                if art_tile == 0xFFFF {
                    continue;
                }
                let rom_addr = palette
                    .as_deref()
                    .and_then(crate::hex::parse_prefixed_u32)
                    .ok_or_else(|| {
                        fail(format!("panel {:#05x} names no palette address", panel.id))
                    })?;
                if words.get(&rom_addr).is_none_or(|w: &Vec<u16>| w.len() < 16) {
                    return Err(fail(format!(
                        "panel {:#05x} palette {rom_addr:#08x} has no sixteen-word record",
                        panel.id
                    )));
                }
                layers.push(PanelPalette { art_tile, rom_addr });
            }
            if panels.insert(panel.id, layers).is_some() {
                return Err(fail(format!("panel {:#05x} is listed twice", panel.id)));
            }
        }
        Ok(ScenePalettes { words, panels })
    }

    /// Builds the table from parts, for tests and synthetic packs.
    #[must_use]
    pub fn from_parts(
        words: BTreeMap<u32, Vec<u16>>,
        panels: BTreeMap<u16, Vec<PanelPalette>>,
    ) -> ScenePalettes {
        ScenePalettes { words, panels }
    }

    /// The words the pack carries for the ROM palette at `rom_addr`.
    #[must_use]
    pub fn words(&self, rom_addr: u32) -> Option<&[u16]> {
        self.words.get(&rom_addr).map(Vec::as_slice)
    }

    /// A big-endian longword in a private packed table, indexed by longword.
    /// Used by loc_64550's world-palette selection without compiled ROM rows.
    #[must_use]
    pub fn longword(&self, table: u32, index: usize) -> Option<u32> {
        let start = index.checked_mul(2)?;
        let words = self.words(table)?.get(start..start.checked_add(2)?)?;
        Some((u32::from(words[0]) << 16) | u32::from(words[1]))
    }

    /// Every ROM palette the pack carries, by address.
    pub fn all(&self) -> impl Iterator<Item = (u32, &[u16])> {
        self.words.iter().map(|(&at, words)| (at, words.as_slice()))
    }

    /// The palette uploads `Panel_Create` makes for panel `id`, layer A
    /// first; `None` for a panel the pack does not carry.
    #[must_use]
    pub fn panel(&self, id: u16) -> Option<&[PanelPalette]> {
        self.panels.get(&id).map(Vec::as_slice)
    }

    /// Whether any presentation panels were loaded from `presentation/panels.json`.
    #[must_use]
    pub fn has_panels(&self) -> bool {
        !self.panels.is_empty()
    }

    /// Every loaded presentation panel ID in ascending order.
    pub fn panel_ids(&self) -> impl Iterator<Item = u16> + '_ {
        self.panels.keys().copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_layer_line_is_the_art_tiles_high_byte_masked_with_70() {
        // $8100 -> high byte $81 & $70 = 0; $A100 -> $20 bytes, word 16;
        // $E000 -> $60 bytes, word 48; $3000 -> $30 bytes, word 24 (the
        // vertical-flip bit is in the mask, as the cartridge has it).
        let at = |art_tile| {
            PanelPalette {
                art_tile,
                rom_addr: 0,
            }
            .start()
        };
        assert_eq!(at(0x8100), 0);
        assert_eq!(at(0xA100), 16);
        assert_eq!(at(0xE000), 48);
        assert_eq!(at(0x3000), 24);
    }

    fn load_value(name: &str, value: &serde_json::Value) -> Result<ScenePalettes, DataError> {
        let dir = psiv_testkit::scratch_dir(&format!("panels-{name}"));
        std::fs::create_dir_all(dir.join("presentation")).unwrap();
        std::fs::write(dir.join(PRESENTATION_FILE), value.to_string()).unwrap();
        ScenePalettes::load_overlay(&crate::mods::PackOverlay::base(&dir))
    }

    #[test]
    fn a_palette_or_panel_listed_twice_is_refused() {
        let words = "0eee".repeat(16);
        let palette = serde_json::json!({"rom_addr": "0x296300", "words": 16, "raw_hex": words});
        let panel = serde_json::json!({"id": 5, "art_tile_a": 0x8100, "palette_a": "0x296300",
                                       "art_tile_b": 0xFFFF, "palette_b": null});
        let good = serde_json::json!({"palettes": [palette], "panels": [panel]});
        let loaded = load_value("good", &good).unwrap();
        assert_eq!(loaded.panel(5).map(<[PanelPalette]>::len), Some(1));

        let twice = serde_json::json!({"palettes": [palette, palette], "panels": [panel]});
        let err = load_value("palette-twice", &twice).unwrap_err().to_string();
        assert!(err.contains("palette 0x296300"), "{err}");

        let twice = serde_json::json!({"palettes": [palette], "panels": [panel, panel]});
        let err = load_value("panel-twice", &twice).unwrap_err().to_string();
        assert!(err.contains("panel 0x005"), "{err}");
    }

    #[test]
    fn hex_decodes_big_endian_words() {
        assert_eq!(decode("0eee0000"), Some(vec![0x0EEE, 0]));
        assert_eq!(decode("0eee0"), None);
        assert_eq!(crate::hex::parse_prefixed_u32("0x296300"), Some(0x29_6300));
        assert_eq!(crate::hex::parse_prefixed_u32("296300"), None);
    }

    #[test]
    fn packed_longwords_preserve_order_width_and_bounds() {
        let words = BTreeMap::from([(0x100, vec![0x1234, 0x5678, 0xFEDC, 0xBA98, 0xFFFF])]);
        let palettes = ScenePalettes::from_parts(words, BTreeMap::new());
        assert_eq!(palettes.longword(0x100, 0), Some(0x12345678));
        assert_eq!(palettes.longword(0x100, 1), Some(0xFEDCBA98));
        assert_eq!(palettes.longword(0x100, 2), None, "incomplete longword");
        assert_eq!(palettes.longword(0x100, usize::MAX), None);
        assert_eq!(palettes.longword(0x200, 0), None, "absent table");
    }
}
