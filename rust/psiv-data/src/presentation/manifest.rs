//! The records of `presentation/panels.json`, as the pack builder writes them
//! and the game reads them: the ROM palettes and panel planes, the opening
//! background, the temporary scene objects, the shopkeeper portrait and the
//! plane-A scene pictures.
//!
//! This is the one type of the file: [`super::ScenePalettes`] reads its
//! palettes and panel layers, the Godot scene layer its images and sheets,
//! and the mod content spec derives the file's schema from it. Fields the
//! builder writes for provenance (ROM offsets, consumed sizes, hashes) are
//! not declared; a root pack keeps them verbatim and a mod cannot set them.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::Deserialize;

use crate::color::IndexLayout;

/// `presentation/panels.json`.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct PanelManifest {
    /// The ROM palettes scenes copy from.
    #[serde(default)]
    pub palettes: Vec<PaletteRecord>,
    /// The panel planes `Panel_Create` draws.
    #[serde(default)]
    pub panels: Vec<PanelRecord>,
    /// The opening narration's background band.
    #[serde(default)]
    pub opening_background: Option<OpeningBackgroundRecord>,
    /// The sprite sheets of objects a scene builds for itself.
    #[serde(default)]
    pub temporary_objects: Vec<TemporaryObjectRecord>,
    /// Portraits scenes show outside the dialogue portrait table.
    #[serde(default)]
    pub portraits: Vec<PortraitRecord>,
    /// The plane-A pictures scenes draw.
    #[serde(default)]
    pub scene_pictures: Vec<ScenePictureRecord>,
}

/// One ROM palette: its address, word count and big-endian words as hex.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct PaletteRecord {
    /// The ROM address, `0x`-prefixed hex.
    pub rom_addr: String,
    /// How many words `raw_hex` holds.
    pub words: usize,
    /// The words, four hex digits each.
    pub raw_hex: String,
}

/// One panel plane and the two layers `Panel_Draw` uploads a palette for.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct PanelRecord {
    /// The panel id `Panel_Create` takes.
    pub id: u16,
    /// The decoded panel image.
    pub png: String,
    /// Layer A's art tile; its palette select is the line A draws from.
    pub art_tile_a: u16,
    /// The ROM palette layer A copies, `0x`-prefixed hex.
    pub palette_a: Option<String>,
    /// Layer B's art tile, `$FFFF` when the panel has one layer.
    pub art_tile_b: u16,
    /// The ROM palette layer B copies, `0x`-prefixed hex.
    pub palette_b: Option<String>,
}

/// The opening narration's background band.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct OpeningBackgroundRecord {
    /// Oracle-measured top of the narration image band in the 320x224 frame,
    /// in pixels.
    pub screen_y: i32,
}

/// A sprite sheet a scene builds an object from.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct TemporaryObjectRecord {
    /// The object's id.
    pub object_id: u16,
    /// The VRAM art tile the scene builds it with.
    pub art_tile: u16,
    /// The sheet image.
    pub png: String,
    /// One frame's width in pixels.
    pub frame_width: i32,
    /// One frame's height in pixels.
    pub frame_height: i32,
    /// The frame origin's x in pixels.
    pub origin_x: i32,
    /// The frame origin's y in pixels.
    pub origin_y: i32,
    /// Animation sequences by name.
    pub sequences: BTreeMap<String, AnimationRecord>,
    /// The sequence the object plays on its own, if any.
    #[serde(default)]
    pub playback_sequence: Option<String>,
    /// Whether that sequence plays once rather than looping.
    #[serde(default)]
    pub playback_once: bool,
    /// The art the scene loads before building the object.
    #[serde(default)]
    pub load_art: Option<LoadArtRecord>,
    /// The sheet's palette.
    #[serde(default)]
    pub palette: Option<SheetPaletteRecord>,
}

impl TemporaryObjectRecord {
    /// How the sheet's palette indices reach the CRAM: its record's line, or
    /// `None` (baked colours only) for a record that names none or a line
    /// the VDP does not have.
    #[must_use]
    pub fn layout(&self) -> Option<IndexLayout> {
        let line = self.palette.as_ref()?.cram_line?;
        (line < 4).then_some(IndexLayout::Line(line))
    }
}

/// A sheet's `palette` block ([retired emit](https://github.com/TusanHomichi/PSIV/blob/902868b517fd6b8eb0aee15b5dd500623cc7954c/psiv_tools/sprites/emit.py), `sheet_json`).
#[derive(Debug, Deserialize, JsonSchema)]
pub struct SheetPaletteRecord {
    /// The CRAM line the object's pixels draw from: the line its sprite
    /// pieces select when the scene builds it.
    #[serde(default)]
    pub cram_line: Option<u8>,
}

/// One animation sequence.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct AnimationRecord {
    /// Its frames in order.
    pub frames: Vec<AnimationFrameRecord>,
}

/// One frame of a sequence.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct AnimationFrameRecord {
    /// The sheet frame shown.
    pub index: i32,
    /// How many ticks it shows for.
    pub duration_ticks: u32,
}

/// Art a scene loads to VRAM before building an object.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct LoadArtRecord {
    /// The ROM address of the art, `0x`-prefixed hex.
    pub source_rom_addr: String,
    /// The VRAM tile it loads to, `0x`-prefixed hex.
    pub destination_tile: String,
}

/// A portrait a scene shows outside the dialogue portrait table.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct PortraitRecord {
    /// The portrait's name (`shopkeeper_2` is the generic shopkeeper).
    pub id: String,
    /// The portrait image.
    pub png: String,
}

/// A plane-A picture a scene draws itself ([retired presentation_pack](https://github.com/TusanHomichi/PSIV/blob/902868b517fd6b8eb0aee15b5dd500623cc7954c/psiv_tools/presentation_pack.py),
/// `decode_scene_picture`), keyed by the `LoadSceneAsset` source of its cells.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct ScenePictureRecord {
    /// The ROM address of its cells, `0x`-prefixed hex.
    pub source_rom_addr: String,
    /// The decoded picture.
    pub png: String,
    /// The `LoadArt` source its cells index into, `0x`-prefixed hex.
    pub art: String,
    /// Its VRAM tile, including any palette/priority bits from the Enigma
    /// base word.
    pub art_tile: u16,
    /// Its x on screen in pixels.
    #[serde(default)]
    pub screen_x: i32,
    /// Its y on screen in pixels.
    #[serde(default)]
    pub screen_y: i32,
}

impl ScenePictureRecord {
    /// The VRAM tile its cells index from: `art_tile` without the Enigma
    /// base word's priority, palette and flip bits (`& $07FF`).
    #[must_use]
    pub const fn tile_index(&self) -> u16 {
        self.art_tile & 0x07FF
    }
}

#[cfg(test)]
mod tests {
    use super::{ScenePictureRecord, TemporaryObjectRecord};
    use crate::color::IndexLayout;

    fn record(palette: &str) -> TemporaryObjectRecord {
        serde_json::from_str(&format!(
            r#"{{"object_id": 392, "art_tile": 933, "png": "t.png",
                "frame_width": 32, "frame_height": 32, "origin_x": 16,
                "origin_y": 32, "sequences": {{}} {palette}}}"#
        ))
        .expect("record parses")
    }

    #[test]
    fn a_temporary_object_draws_on_its_record_line() {
        let line = |n| record(&format!(r#", "palette": {{"cram_line": {n}}}"#)).layout();
        assert_eq!(line(3), Some(IndexLayout::Line(3)));
        assert_eq!(line(0), Some(IndexLayout::Line(0)));
        // No line, or one the VDP has no line for: baked colours only.
        assert_eq!(line(4), None);
        assert_eq!(record("").layout(), None);
        assert_eq!(record(r#", "palette": {}"#).layout(), None);
    }

    #[test]
    fn a_scene_picture_masks_its_enigma_base_word_and_reads_its_screen_offset() {
        let pd: ScenePictureRecord = serde_json::from_str(
            r#"{
                "source_rom_addr": "0x1DE03A",
                "png": "presentation/scene_pictures/picture_1de03a.png",
                "art": "0x1DD566",
                "art_tile": 25102,
                "screen_x": 96,
                "screen_y": 24
            }"#,
        )
        .expect("profound darkness record parses");
        assert_eq!(pd.tile_index(), 0x020E);
        assert_eq!((pd.screen_x, pd.screen_y), (96, 24));
        let legacy: ScenePictureRecord = serde_json::from_str(
            r#"{
                "source_rom_addr": "0x1DDE0A",
                "png": "presentation/scene_pictures/picture_1dde0a.png",
                "art": "0x1DB2C8",
                "art_tile": 608
            }"#,
        )
        .expect("legacy record without screen_x/screen_y parses");
        assert_eq!((legacy.screen_x, legacy.screen_y), (0, 0));
    }
}
