//! The mounted machine's panel in `battle/art/command_ui.json`.
//!
//! With `Vehicle_Index` set, `loc_740E` (`ps4.asm:11017`) draws the machine's
//! own panel where the party bodies and the status strip go on foot. It reads
//! `loc_748A`'s pair for the vehicle (`ps4.asm:11046`): a Nemesis stream it
//! decompresses to VRAM tile `$19F`, and an Enigma map it decodes with base
//! word `$E19F` and copies, 40 cells by 13, to `$FFFF8780` (plane row 15,
//! column 0) through `PlaneMapToRAM`. Every word of the three retail maps
//! draws a tile of its own vehicle's art in CRAM line 3 with the priority bit
//! set. The HP readout `Battle_DrawVehicleCommandIcons` writes over row 19 is
//! not part of the map: it is drawn from the battle's view every frame.

use std::collections::BTreeSet;
use std::path::Path;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::command_art::{CommandUiTile, lookup_tile, validate_tiles};
use crate::error::DataError;

/// The VRAM tile the art loads to: `move.l #$73E00000, (a6)` (VRAM `$33E0`).
pub const VEHICLE_PANEL_FIRST_TILE: u16 = 0x19F;
/// The map's width in cells: `moveq #$28, d1`.
pub const VEHICLE_PANEL_COLUMNS: usize = 40;
/// The map's height in cells: `moveq #$D, d2`.
pub const VEHICLE_PANEL_ROWS: usize = 13;
/// The `Vehicle_Index` values `loc_748A` has a pair for: Land Rover, Ice
/// Digger, Hydrofoil.
pub const VEHICLE_PANEL_INDICES: [u16; 3] = [1, 2, 3];
/// The last tile the art may load to: the window art starts at `$680`.
const LAST_PANEL_TILE: u16 = 0x67F;
/// A plane word's priority bit and its two CRAM line bits, all set: drawn
/// over the sprites in line 3.
const PRIORITY_LINE_3: u16 = 0xE000;
const TILE_MASK: u16 = 0x07FF;

/// One machine's panel: its art and the plane words that draw it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct VehiclePanelArt {
    /// The `Vehicle_Index` the panel belongs to (1-3).
    pub vehicle_index: u16,
    /// The art, VRAM tile `$19F` upward, in VRAM order.
    pub tiles: Vec<CommandUiTile>,
    /// The plane words, 13 rows of 40 from plane row 15, column 0: priority,
    /// CRAM line 3, the flip bits and a tile of [`Self::tiles`].
    pub tilemap: Vec<Vec<u16>>,
}

impl VehiclePanelArt {
    /// The pattern at `vram_tile`, as CRAM indices.
    #[must_use]
    pub fn tile(&self, vram_tile: u16) -> Option<[[u8; 8]; 8]> {
        lookup_tile(&self.tiles, VEHICLE_PANEL_FIRST_TILE, vram_tile)
    }

    /// The last VRAM tile the art loads, or `None` for no art.
    fn last_tile(&self) -> Option<u16> {
        let count = u16::try_from(self.tiles.len()).ok()?;
        VEHICLE_PANEL_FIRST_TILE.checked_add(count.checked_sub(1)?)
    }
}

/// Checks a pack's panels: one for each of [`VEHICLE_PANEL_INDICES`], each
/// with its art from `$19F` and a 40x13 map whose every word draws one of
/// those tiles in line 3 over the sprites, as the retail maps do. A pack
/// written before the panels is refused and asked to rebuild.
pub(super) fn validate(path: &Path, panels: Option<&[VehiclePanelArt]>) -> Result<(), DataError> {
    let invalid = |manifest: String, record: String| DataError::ManifestMismatch {
        path: path.to_path_buf(),
        field: "vehicle_panels",
        manifest,
        record,
    };
    let Some(panels) = panels else {
        return Err(invalid(
            "a panel for each Vehicle_Index 1-3; rebuild the pack".into(),
            "absent; rebuild the pack".into(),
        ));
    };
    let indices: Vec<u16> = panels.iter().map(|panel| panel.vehicle_index).collect();
    let unique: BTreeSet<u16> = indices.iter().copied().collect();
    if indices.len() != VEHICLE_PANEL_INDICES.len()
        || !unique.iter().copied().eq(VEHICLE_PANEL_INDICES)
    {
        return Err(invalid(
            format!("one panel for each Vehicle_Index {VEHICLE_PANEL_INDICES:?}"),
            format!("{indices:?}"),
        ));
    }
    for panel in panels {
        let vehicle = panel.vehicle_index;
        let last = panel
            .last_tile()
            .filter(|last| *last <= LAST_PANEL_TILE)
            .ok_or_else(|| {
                invalid(
                    format!(
                        "Vehicle_Index {vehicle}: art from ${VEHICLE_PANEL_FIRST_TILE:X} \
                         below ${:X}",
                        LAST_PANEL_TILE + 1
                    ),
                    format!("{} tiles", panel.tiles.len()),
                )
            })?;
        validate_tiles(path, &panel.tiles, VEHICLE_PANEL_FIRST_TILE, last)?;
        if panel.tilemap.len() != VEHICLE_PANEL_ROWS
            || panel
                .tilemap
                .iter()
                .any(|row| row.len() != VEHICLE_PANEL_COLUMNS)
        {
            return Err(invalid(
                format!(
                    "Vehicle_Index {vehicle}: {VEHICLE_PANEL_ROWS} rows of \
                     {VEHICLE_PANEL_COLUMNS} words"
                ),
                format!(
                    "rows of {:?}",
                    panel.tilemap.iter().map(Vec::len).collect::<Vec<_>>()
                ),
            ));
        }
        for (row, words) in panel.tilemap.iter().enumerate() {
            for (column, &word) in words.iter().enumerate() {
                let tile = word & TILE_MASK;
                if word & PRIORITY_LINE_3 != PRIORITY_LINE_3
                    || !(VEHICLE_PANEL_FIRST_TILE..=last).contains(&tile)
                {
                    return Err(invalid(
                        format!(
                            "Vehicle_Index {vehicle}: priority, line 3 and a tile \
                             ${VEHICLE_PANEL_FIRST_TILE:X}..${last:X}"
                        ),
                        format!("row {row} column {column} is ${word:04X}"),
                    ));
                }
            }
        }
    }
    Ok(())
}

/// Three synthetic panels the validator accepts: two tiles each, every word
/// the first.
#[cfg(test)]
pub(super) fn synthetic_panels() -> Vec<VehiclePanelArt> {
    VEHICLE_PANEL_INDICES
        .into_iter()
        .map(|vehicle_index| VehiclePanelArt {
            vehicle_index,
            tiles: (VEHICLE_PANEL_FIRST_TILE..VEHICLE_PANEL_FIRST_TILE + 2)
                .map(|vram_tile| CommandUiTile {
                    vram_tile,
                    rows: vec!["00000000".into(); 8],
                })
                .collect(),
            tilemap: vec![
                vec![PRIORITY_LINE_3 | VEHICLE_PANEL_FIRST_TILE; VEHICLE_PANEL_COLUMNS];
                VEHICLE_PANEL_ROWS
            ],
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rejected(panels: &[VehiclePanelArt], needle: &str) {
        let error = validate(Path::new("command_ui.json"), Some(panels))
            .expect_err("a broken panel must not load");
        assert!(error.to_string().contains(needle), "{needle}: {error}");
    }

    #[test]
    fn the_synthetic_panels_load() {
        validate(Path::new("command_ui.json"), Some(&synthetic_panels())).unwrap();
    }

    #[test]
    fn no_panels_asks_for_a_rebuild() {
        let error = validate(Path::new("command_ui.json"), None).unwrap_err();
        assert!(
            matches!(
                &error,
                DataError::ManifestMismatch { field: "vehicle_panels", record, .. }
                    if record.contains("rebuild the pack")
            ),
            "{error:?}"
        );
    }

    #[test]
    fn each_vehicle_needs_exactly_one_panel() {
        let mut panels = synthetic_panels();
        panels.pop();
        rejected(&panels, "[1, 2]");
        let mut panels = synthetic_panels();
        panels[2].vehicle_index = 2;
        rejected(&panels, "[1, 2, 2]");
        let mut panels = synthetic_panels();
        panels.push(panels[0].clone());
        rejected(&panels, "[1, 2, 3, 1]");
    }

    #[test]
    fn the_art_starts_at_its_vram_tile_and_has_no_gap() {
        let mut panels = synthetic_panels();
        panels[0].tiles.clear();
        rejected(&panels, "0 tiles");
        let mut panels = synthetic_panels();
        panels[1].tiles[0].vram_tile = 0x19E;
        rejected(&panels, "out-of-range $19E");
        let mut panels = synthetic_panels();
        panels[1].tiles[1].rows[0] = "0000000".into();
        rejected(&panels, "eight rows of eight hex digits");
        let mut panels = synthetic_panels();
        let tile = panels[2].tiles[0].clone();
        panels[2].tiles = (0..0x4E2).map(|_| tile.clone()).collect();
        rejected(&panels, "below $680");
    }

    #[test]
    fn the_map_is_forty_by_thirteen() {
        let mut panels = synthetic_panels();
        panels[0].tilemap.pop();
        rejected(&panels, "13 rows of 40 words");
        let mut panels = synthetic_panels();
        let word = panels[1].tilemap[4][0];
        panels[1].tilemap[4].push(word);
        rejected(&panels, "13 rows of 40 words");
    }

    #[test]
    fn every_word_draws_its_own_art_in_line_3_over_the_sprites() {
        // Past the art, before it, no priority, line 2.
        for word in [0xE1A1, 0xE19E, 0x619F, 0xC19F] {
            let mut panels = synthetic_panels();
            panels[1].tilemap[12][39] = word;
            rejected(&panels, &format!("row 12 column 39 is ${word:04X}"));
        }
        let mut panels = synthetic_panels();
        // The flip bits are the map's own: both are drawn.
        panels[0].tilemap[0][0] = 0xF9A0;
        validate(Path::new("command_ui.json"), Some(&panels)).unwrap();
    }

    #[test]
    fn a_panel_tile_is_read_from_its_own_art() {
        let mut panels = synthetic_panels();
        panels[0].tiles[1].rows = vec!["0123456F".into(); 8];
        let panel = &panels[0];
        assert_eq!(panel.tile(0x1A0).unwrap()[0], [0, 1, 2, 3, 4, 5, 6, 15]);
        assert_eq!(panel.tile(0x19F).unwrap()[0], [0; 8]);
        assert!(panel.tile(0x19E).is_none(), "before the art");
        assert!(panel.tile(0x1A1).is_none(), "past the art");
    }
}
