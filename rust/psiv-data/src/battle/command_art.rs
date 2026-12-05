//! `battle/art/command_ui.json`: the battle's command icon and cursor tiles,
//! and the mounted battle's window tiles and vehicle panels.
//!
//! `loc_7382` (`ps4.asm:10978`) decompresses two Nemesis streams into VRAM as a
//! battle loads: 30 icon tiles at ROM `$27D860` to tile `$15E` and 8 cursor
//! sprite tiles at ROM `$27DA70` to tile `$17C`. The pack carries each tile as
//! eight rows of eight CRAM indices. `loc_7634` copies `loc_76A4` to CRAM line
//! 3, indices 1-15; that palette lives in the same pack file. The plane word
//! or sprite attribute that draws a tile picks the palette line.
//!
//! With `Vehicle_Index` set, `loc_7382` branches to `loc_740E`
//! (`ps4.asm:11017`) instead, which decompresses ROM `$27D152` to tile `$196`:
//! the nine window tiles every mounted window draws with
//! ([`MountedWindowArt`]), then the machine's own panel
//! ([`VehiclePanelArt`]).

use std::collections::BTreeSet;
use std::path::Path;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::vehicle_panel::{self, VehiclePanelArt};
use crate::error::DataError;
use crate::manifest::PACK_FORMAT_VERSION;

/// Where the file sits inside a pack.
pub const COMMAND_UI_ART_PATH: &str = "battle/art/command_ui.json";
const FIRST_TILE: u16 = 0x15E;
const LAST_TILE: u16 = 0x183;
const REQUIRED_TILES: usize = (LAST_TILE - FIRST_TILE + 1) as usize;
const PALETTE_WORDS: usize = 15;
/// The mounted window tiles: `$196` blue and `$197` red cursor, `$198`
/// corner, `$199` and `$19A` edges, `$19B`-`$19E` the frame-merged marks.
const MOUNTED_FIRST_TILE: u16 = 0x196;
const MOUNTED_LAST_TILE: u16 = 0x19E;

/// One 8x8 pattern, keyed by the VRAM tile the cartridge loads it to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CommandUiTile {
    /// The VRAM tile index (`$15E..$17B` icons, `$17C..$183` cursor).
    pub vram_tile: u16,
    /// Eight rows of eight hex digits, one CRAM index per pixel.
    pub rows: Vec<String>,
}

/// The parsed file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CommandUiArt {
    /// The pack format that wrote it.
    pub format_version: u32,
    /// The declared tile count.
    pub tile_count: usize,
    /// CRAM line 3, indices 1-15, copied from `loc_76A4` by `loc_7634`.
    pub palette_line_3: Vec<u16>,
    /// The tiles, in VRAM order.
    pub tiles: Vec<CommandUiTile>,
    /// The mounted battle's window art. Optional only so that a pack written
    /// before it can be named and refused ([`CommandUiArt::load`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mounted_window: Option<MountedWindowArt>,
    /// Each machine's panel, by `Vehicle_Index`. Optional only so that a pack
    /// written before it can be named and refused ([`CommandUiArt::load`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vehicle_panels: Option<Vec<VehiclePanelArt>>,
}

/// What a mounted battle's windows draw with besides the font and fill.
///
/// `Battle_SetupWindow` (`ps4.asm:311176`) frames every window with the
/// words `$E198`/`$E199`/`$E19A` instead of `$E6E9`/`$E6EA`/`$E6F3` while
/// `Vehicle_Index` is set, and `Battle_UpdateRedCursor` (`ps4.asm:1567`)
/// blinks `$E197`/`$E196`: the tiles `loc_740E` loads. `loc_7634`
/// (`ps4.asm:11212`) also gives CRAM line 2 the mounted fill and ink, which a
/// spent vehicle skill's `$C000` words draw with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MountedWindowArt {
    /// VRAM tiles `$196..$19E`, in VRAM order.
    pub tiles: Vec<CommandUiTile>,
    /// CRAM line 2 index 14 while mounted: the high word of
    /// `move.l #$046008A0, (Palette_Table_Buffer+$5C).w`.
    pub line_2_fill: u16,
    /// CRAM line 2 index 15 while mounted: that instruction's low word.
    pub line_2_ink: u16,
}

impl CommandUiArt {
    /// Reads and validates `battle/art/command_ui.json` under `pack_dir`.
    ///
    /// # Errors
    /// [`DataError`] for an unreadable or malformed file, a format-version
    /// mismatch, a missing required VRAM tile, an invalid palette word, or a
    /// row that is not eight hex digits. A pack written before the mounted
    /// window art or the vehicle panels is refused with
    /// [`DataError::ManifestMismatch`] naming `"rebuild the pack"`: drawing
    /// mounted windows from the on-foot tiles (or none), and the on-foot
    /// status strip in place of the machine's panel, is what they replace.
    pub fn load(pack_dir: &Path) -> Result<CommandUiArt, DataError> {
        Self::load_overlay(&crate::mods::PackOverlay::base(pack_dir))
    }

    /// Reads and validates `battle/art/command_ui.json` through a [`crate::PackOverlay`].
    pub fn load_overlay(overlay: &crate::mods::PackOverlay) -> Result<CommandUiArt, DataError> {
        let path = overlay.logical_path(COMMAND_UI_ART_PATH);
        let art: CommandUiArt = overlay.read_json_data(COMMAND_UI_ART_PATH)?;
        if art.format_version != PACK_FORMAT_VERSION {
            return Err(DataError::FormatVersion {
                found: art.format_version,
                expected: PACK_FORMAT_VERSION,
            });
        }
        art.validate(&path)?;
        Ok(art)
    }

    fn validate(&self, path: &Path) -> Result<(), DataError> {
        let invalid =
            |field: &'static str, manifest: String, record: String| DataError::ManifestMismatch {
                path: path.to_path_buf(),
                field,
                manifest,
                record,
            };
        if self.tile_count != REQUIRED_TILES || self.tiles.len() != REQUIRED_TILES {
            return Err(invalid(
                "tile_count",
                REQUIRED_TILES.to_string(),
                format!("declared {}, actual {}", self.tile_count, self.tiles.len()),
            ));
        }
        if self.palette_line_3.len() != PALETTE_WORDS {
            return Err(invalid(
                "palette_line_3",
                format!("{PALETTE_WORDS} CRAM words for indices 1-15"),
                self.palette_line_3.len().to_string(),
            ));
        }
        for (index, word) in self.palette_line_3.iter().enumerate() {
            if word & !0x0EEE != 0 {
                return Err(invalid(
                    "palette_line_3",
                    "a 12-bit Mega Drive CRAM word".into(),
                    format!("index {} has ${word:04X}", index + 1),
                ));
            }
        }
        // `loc_76A4`'s last word is the visible window ink used by the icon
        // art. A zeroed palette is a partial pack even if its length is right.
        if self.palette_line_3[14] == 0 {
            return Err(invalid(
                "palette_line_3",
                "nonzero CRAM index 15 ink".into(),
                "index 15 is zero".into(),
            ));
        }
        validate_tiles(path, &self.tiles, FIRST_TILE, LAST_TILE)?;
        let Some(mounted) = self.mounted_window.as_ref() else {
            return Err(invalid(
                "mounted_window",
                format!(
                    "the mounted window tiles ${MOUNTED_FIRST_TILE:X}..${MOUNTED_LAST_TILE:X} \
                     and line 2 words; rebuild the pack"
                ),
                "absent; rebuild the pack".into(),
            ));
        };
        for (name, word) in [
            ("line_2_fill", mounted.line_2_fill),
            ("line_2_ink", mounted.line_2_ink),
        ] {
            if word & !0x0EEE != 0 {
                return Err(invalid(
                    "mounted_window",
                    "12-bit Mega Drive CRAM words".into(),
                    format!("{name} is ${word:04X}"),
                ));
            }
        }
        validate_tiles(path, &mounted.tiles, MOUNTED_FIRST_TILE, MOUNTED_LAST_TILE)?;
        vehicle_panel::validate(path, self.vehicle_panels.as_deref())
    }

    /// The pattern the cartridge loads to `vram_tile`, as CRAM indices.
    #[must_use]
    pub fn tile(&self, vram_tile: u16) -> Option<[[u8; 8]; 8]> {
        lookup_tile(&self.tiles, FIRST_TILE, vram_tile)
    }

    /// The panel `loc_740E` draws for `vehicle_index`.
    #[must_use]
    pub fn vehicle_panel(&self, vehicle_index: u16) -> Option<&VehiclePanelArt> {
        self.vehicle_panels
            .as_ref()?
            .iter()
            .find(|panel| panel.vehicle_index == vehicle_index)
    }

    /// The mounted window pattern at `vram_tile` (`$196..$19E`), as CRAM
    /// indices.
    #[must_use]
    pub fn mounted_tile(&self, vram_tile: u16) -> Option<[[u8; 8]; 8]> {
        lookup_tile(
            &self.mounted_window.as_ref()?.tiles,
            MOUNTED_FIRST_TILE,
            vram_tile,
        )
    }
}

/// The pattern at `vram_tile` among `tiles`, which a file of `battle/art/`
/// holds in VRAM order from `first`: slot `vram_tile - first` is tried before
/// a scan, so a validated file answers without one.
pub(super) fn lookup_tile(
    tiles: &[CommandUiTile],
    first: u16,
    vram_tile: u16,
) -> Option<[[u8; 8]; 8]> {
    vram_tile
        .checked_sub(first)
        .and_then(|offset| tiles.get(usize::from(offset)))
        .filter(|tile| tile.vram_tile == vram_tile)
        .or_else(|| tiles.iter().find(|tile| tile.vram_tile == vram_tile))
        .and_then(CommandUiTile::pixels)
}

/// Every VRAM tile `first..=last` exactly once, each eight rows of eight hex
/// digits: the shape every tile file of `battle/art/` shares.
pub(super) fn validate_tiles(
    path: &Path,
    tiles: &[CommandUiTile],
    first: u16,
    last: u16,
) -> Result<(), DataError> {
    let invalid = |manifest: String, record: String| DataError::ManifestMismatch {
        path: path.to_path_buf(),
        field: "tiles",
        manifest,
        record,
    };
    let mut seen = BTreeSet::new();
    for tile in tiles {
        if !(first..=last).contains(&tile.vram_tile) {
            return Err(invalid(
                format!("every VRAM tile ${first:X}..${last:X}"),
                format!("out-of-range ${:X}", tile.vram_tile),
            ));
        }
        if !seen.insert(tile.vram_tile) {
            return Err(invalid(
                "unique vram_tile".into(),
                format!("${:X} appears twice", tile.vram_tile),
            ));
        }
        if tile.pixels().is_none() {
            return Err(invalid(
                "eight rows of eight hex digits".into(),
                format!("${:X}", tile.vram_tile),
            ));
        }
    }
    if let Some(missing) = (first..=last).find(|tile| !seen.contains(tile)) {
        return Err(invalid(
            format!("every VRAM tile ${first:X}..${last:X}"),
            format!("missing ${missing:X}"),
        ));
    }
    Ok(())
}

impl CommandUiTile {
    /// The rows as CRAM indices, or `None` for a malformed row.
    #[must_use]
    pub fn pixels(&self) -> Option<[[u8; 8]; 8]> {
        if self.rows.len() != 8 {
            return None;
        }
        let mut out = [[0u8; 8]; 8];
        for (pixels, row) in out.iter_mut().zip(&self.rows) {
            if row.len() != 8 {
                return None;
            }
            for (pixel, &digit) in pixels.iter_mut().zip(row.as_bytes()) {
                *pixel = hex_digit(digit)?;
            }
        }
        Some(out)
    }
}

/// One hex digit's value: a pixel's CRAM index.
fn hex_digit(digit: u8) -> Option<u8> {
    match digit {
        b'0'..=b'9' => Some(digit - b'0'),
        b'a'..=b'f' => Some(digit - b'a' + 10),
        b'A'..=b'F' => Some(digit - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempArt {
        dir: psiv_testkit::TempDir,
    }

    impl TempArt {
        fn new() -> Self {
            let dir = psiv_testkit::scratch_dir("command-ui");
            std::fs::create_dir_all(dir.join("battle/art")).expect("temporary art directory");
            Self { dir }
        }

        fn load(&self, art: &CommandUiArt) -> Result<CommandUiArt, DataError> {
            std::fs::write(
                self.dir.join(COMMAND_UI_ART_PATH),
                serde_json::to_vec(art).expect("serialize command art"),
            )
            .expect("write command art");
            CommandUiArt::load(&self.dir)
        }
    }

    fn complete_art() -> CommandUiArt {
        let tile = |vram_tile| CommandUiTile {
            vram_tile,
            rows: vec!["00000000".into(); 8],
        };
        CommandUiArt {
            format_version: PACK_FORMAT_VERSION,
            tile_count: REQUIRED_TILES,
            palette_line_3: {
                let mut words = vec![0; PALETTE_WORDS];
                words[14] = 0x0002;
                words
            },
            tiles: (FIRST_TILE..=LAST_TILE).map(tile).collect(),
            mounted_window: Some(MountedWindowArt {
                tiles: (MOUNTED_FIRST_TILE..=MOUNTED_LAST_TILE).map(tile).collect(),
                line_2_fill: 0x0460,
                line_2_ink: 0x08A0,
            }),
            vehicle_panels: Some(vehicle_panel::synthetic_panels()),
        }
    }

    fn assert_rejected(pack: &TempArt, art: &CommandUiArt, field: &str) {
        let error = pack.load(art).expect_err("corrupt art must not load");
        assert!(error.to_string().contains(field), "{error}");
    }

    fn tile(rows: &[&str]) -> CommandUiTile {
        CommandUiTile {
            vram_tile: 0x15E,
            rows: rows.iter().map(|row| (*row).to_string()).collect(),
        }
    }

    #[test]
    fn a_tile_reads_as_cram_indices() {
        let rows = ["01234567"; 8];
        assert_eq!(tile(&rows).pixels().unwrap()[3], [0, 1, 2, 3, 4, 5, 6, 7]);
    }

    #[test]
    fn malformed_rows_are_refused() {
        assert!(tile(&["01234567"; 7]).pixels().is_none(), "seven rows");
        let mut rows = ["01234567"; 8];
        rows[2] = "0123456";
        assert!(tile(&rows).pixels().is_none(), "a short row");
        rows[2] = "0123456G";
        assert!(tile(&rows).pixels().is_none(), "a non-hex digit");
        rows[2] = "0123456\u{e9}";
        assert!(
            tile(&rows).pixels().is_none(),
            "eight characters, nine bytes"
        );
        rows[2] = "89abcdeF";
        assert_eq!(
            tile(&rows).pixels().unwrap()[2],
            [8, 9, 10, 11, 12, 13, 14, 15]
        );
    }

    #[test]
    fn a_tile_is_found_in_its_slot_or_by_scanning() {
        let at = |vram_tile: u16, digit: &str| CommandUiTile {
            vram_tile,
            rows: vec![digit.repeat(8); 8],
        };
        let in_order = [at(0x15E, "1"), at(0x15F, "2")];
        let shuffled = [at(0x15F, "2"), at(0x15E, "1")];
        for tiles in [&in_order[..], &shuffled[..]] {
            assert_eq!(lookup_tile(tiles, 0x15E, 0x15E).unwrap()[0][0], 1);
            assert_eq!(lookup_tile(tiles, 0x15E, 0x15F).unwrap()[0][0], 2);
            assert!(
                lookup_tile(tiles, 0x15E, 0x15D).is_none(),
                "before the first"
            );
            assert!(lookup_tile(tiles, 0x15E, 0x160).is_none(), "past the last");
        }
    }

    #[test]
    fn public_load_requires_every_vram_tile_and_the_palette() {
        let pack = TempArt::new();
        let valid = complete_art();
        assert_eq!(pack.load(&valid).unwrap(), valid);

        let mut art = valid.clone();
        art.tile_count = 0;
        art.tiles.clear();
        assert_rejected(&pack, &art, "tile_count");

        let mut art = valid.clone();
        art.tiles.remove(12);
        art.tile_count = art.tiles.len();
        assert_rejected(&pack, &art, "tile_count");

        let mut art = valid.clone();
        art.tiles[12].vram_tile = FIRST_TILE;
        assert_rejected(&pack, &art, "tiles");

        let mut art = valid.clone();
        art.tiles[12].vram_tile = LAST_TILE + 1;
        assert_rejected(&pack, &art, "tiles");

        let mut art = valid.clone();
        art.palette_line_3.pop();
        assert_rejected(&pack, &art, "palette_line_3");

        let mut art = valid.clone();
        art.palette_line_3[0] = 0x0EEF;
        assert_rejected(&pack, &art, "palette_line_3");

        let mut art = valid.clone();
        art.palette_line_3[14] = 0;
        assert_rejected(&pack, &art, "palette_line_3");

        let mut art = valid;
        art.tiles[12].rows.pop();
        assert_rejected(&pack, &art, "tiles");
    }

    /// A pack written before the mounted window art, in the shape the
    /// extractor wrote then: icons, cursor and palette, no `mounted_window`.
    /// It must ask for a rebuild rather than load, so a mounted battle can
    /// never draw with the on-foot tiles, or no tiles, in their place.
    #[test]
    fn a_pack_without_the_mounted_window_art_asks_for_a_rebuild() {
        let pack = TempArt::new();
        let mut palette = vec![0u16; PALETTE_WORDS];
        palette[14] = 0x0EEE;
        let rows = vec!["00000000"; 8];
        let tiles: Vec<_> = (FIRST_TILE..=LAST_TILE)
            .map(|vram_tile| serde_json::json!({"vram_tile": vram_tile, "rows": rows}))
            .collect();
        let old = serde_json::json!({
            "kind": "battle_command_ui_art",
            "format_version": PACK_FORMAT_VERSION,
            "tile_count": REQUIRED_TILES,
            "palette_line_3": palette,
            "tiles": tiles,
        });
        std::fs::write(
            pack.dir.join(COMMAND_UI_ART_PATH),
            serde_json::to_vec(&old).expect("serialize the old shape"),
        )
        .expect("write command art");
        let error = CommandUiArt::load(&pack.dir).expect_err("an old pack must not load");
        assert!(
            matches!(
                &error,
                DataError::ManifestMismatch { field: "mounted_window", record, .. }
                    if record.contains("rebuild the pack")
            ),
            "{error:?}"
        );
        assert!(error.to_string().contains("rebuild the pack"), "{error}");
    }

    /// A pack written after the mounted window art but before the panels
    /// (#857's shape): it must ask for a rebuild rather than load, so a
    /// mounted battle never draws the on-foot status strip in the panel's
    /// place.
    #[test]
    fn a_pack_without_the_vehicle_panels_asks_for_a_rebuild() {
        let pack = TempArt::new();
        let mut old = serde_json::to_value(complete_art()).expect("serialize the art");
        old.as_object_mut()
            .expect("an object")
            .remove("vehicle_panels")
            .expect("complete art has panels");
        std::fs::write(
            pack.dir.join(COMMAND_UI_ART_PATH),
            serde_json::to_vec(&old).expect("serialize the old shape"),
        )
        .expect("write command art");
        let error = CommandUiArt::load(&pack.dir).expect_err("an old pack must not load");
        assert!(
            matches!(
                &error,
                DataError::ManifestMismatch { field: "vehicle_panels", record, .. }
                    if record.contains("rebuild the pack")
            ),
            "{error:?}"
        );
        assert!(error.to_string().contains("rebuild the pack"), "{error}");
        let art = pack
            .load(&complete_art())
            .expect("the same art with panels");
        assert_eq!(
            art.vehicle_panel(3).map(|panel| panel.vehicle_index),
            Some(3)
        );
        assert!(art.vehicle_panel(0).is_none() && art.vehicle_panel(4).is_none());
    }

    #[test]
    fn public_load_requires_every_mounted_window_tile_and_cram_words() {
        let pack = TempArt::new();
        let valid = complete_art();
        fn mounted(art: &mut CommandUiArt) -> &mut MountedWindowArt {
            art.mounted_window
                .as_mut()
                .expect("complete art is mounted")
        }

        let mut art = valid.clone();
        mounted(&mut art).tiles.remove(4);
        assert_rejected(&pack, &art, "missing $19A");

        let mut art = valid.clone();
        mounted(&mut art).tiles[0].vram_tile = MOUNTED_LAST_TILE + 1;
        assert_rejected(&pack, &art, "out-of-range $19F");

        let mut art = valid.clone();
        mounted(&mut art).tiles[8].rows[3] = "0000000".into();
        assert_rejected(&pack, &art, "eight rows of eight hex digits");

        let mut art = valid.clone();
        mounted(&mut art).line_2_ink = 0x08A1;
        assert_rejected(&pack, &art, "line_2_ink");

        let mut art = valid;
        mounted(&mut art).line_2_fill = 0x1460;
        assert_rejected(&pack, &art, "line_2_fill");
    }

    #[test]
    fn a_mounted_window_tile_is_read_apart_from_the_command_art() {
        let mut art = complete_art();
        let mounted = art
            .mounted_window
            .as_mut()
            .expect("complete art is mounted");
        mounted.tiles[1].rows = vec!["2FFFFFF2".into(); 8];
        assert_eq!(
            art.mounted_tile(0x197).unwrap()[0],
            [2, 15, 15, 15, 15, 15, 15, 2]
        );
        assert_eq!(art.mounted_tile(0x196).unwrap()[0], [0; 8]);
        assert!(art.mounted_tile(0x195).is_none(), "before the first");
        assert!(art.mounted_tile(0x19F).is_none(), "past the last");
        assert!(art.tile(0x197).is_none(), "not command art");
        art.mounted_window = None;
        assert!(art.mounted_tile(0x197).is_none());
    }

    #[test]
    fn public_load_names_a_missing_file() {
        let pack = TempArt::new();
        let error = CommandUiArt::load(&pack.dir).expect_err("missing art must not load");
        assert!(error.to_string().contains(COMMAND_UI_ART_PATH), "{error}");
    }
}
