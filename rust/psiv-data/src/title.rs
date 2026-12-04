//! `title/palette_cycle.json`: title CRAM replay keyframes and Press Start cycle
//! (`DoPressStartButtonCyclingPal`, `TitleRoutine_PressStartButton`, `ps4.asm`).

use std::collections::BTreeMap;
use std::path::Path;

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize};

use crate::error::DataError;

/// Pack-relative path of the title palette cycle and CRAM replay manifest.
pub const TITLE_PALETTE_CYCLE_FILE: &str = "title/palette_cycle.json";

/// Title asset whose presence indicates a non-synthetic title-bearing pack.
const PRESS_START_PNG: &str = "title/press_start.png";

/// Derived Press Start prompt CRAM cycling schedule (`DoPressStartButtonCyclingPal`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PressStartCycle {
    /// Delay frames before the title main loop begins relative to `elapsed`.
    pub main_frame_offset: u32,
    /// Main frames between consecutive CRAM words (`subq.w #1`, reload `3` => 4 frames).
    pub step_frames: u32,
    /// Sequence of Genesis CRAM words cycled into palette line 2 entry 5.
    pub cram_words: Vec<u16>,
}

impl PressStartCycle {
    /// Mirrors `DoPressStartButtonCyclingPal`: advance one CRAM word every
    /// `step_frames` main frames after `main_frame_offset`, wrapping across
    /// the packed `cram_words` table.
    #[must_use]
    pub fn index(&self, title_frame: u32) -> Option<usize> {
        if self.step_frames == 0 || self.cram_words.is_empty() {
            return None;
        }
        let main_frame = title_frame.saturating_sub(self.main_frame_offset);
        Some(((main_frame / self.step_frames) as usize) % self.cram_words.len())
    }
}

/// Validated `title/palette_cycle.json` data consumed by the title shell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TitlePaletteCycle {
    /// Sorted frame indices at which `title/replay/frame_<n>/` PNGs exist.
    pub replay_frames: Vec<u32>,
    /// Press Start prompt palette cycle derived by `psiv-pack` from the ROM.
    pub press_start: PressStartCycle,
}

/// `title/palette_cycle.json` as a mod patches it: the replay keyframes and
/// the Press Start cycle. The packer's provenance fields beside them are
/// carried through untouched.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, JsonSchema)]
pub struct TitlePaletteCycleFile {
    /// Replay keyframes by title frame number: `title/replay/frame_<n>/`
    /// holds the surfaces re-encoded for frame `n`.
    #[serde(deserialize_with = "frame_numbers")]
    #[schemars(schema_with = "frame_numbers_schema")]
    pub frames: BTreeMap<u32, serde_json::Value>,
    /// The Press Start prompt cycle; a pack without one must be rebuilt.
    #[serde(default)]
    pub press_start: Option<PressStartCycle>,
}

/// Reads `frames`, whose keys must each be a frame number written the one
/// way `psiv-pack` writes it: decimal, no sign, no leading zero. A key in any
/// other form would name a replay directory no frame ever reaches.
fn frame_numbers<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<BTreeMap<u32, serde_json::Value>, D::Error> {
    BTreeMap::<String, serde_json::Value>::deserialize(deserializer)?
        .into_iter()
        .map(|(key, value)| {
            let frame = key
                .parse::<u32>()
                .ok()
                .filter(|frame| frame.to_string() == key)
                .ok_or_else(|| {
                    D::Error::custom(format!(
                        "frames key {key:?} is not a frame number (decimal, no sign or \
                         leading zero, at most {})",
                        u32::MAX
                    ))
                })?;
            Ok((frame, value))
        })
        .collect()
}

fn frame_numbers_schema(_generator: &mut SchemaGenerator) -> Schema {
    json_schema!({
        "type": "object",
        "description": "Replay keyframes by title frame number (decimal, no sign or leading zero).",
        "propertyNames": { "pattern": "^(0|[1-9][0-9]*)$" },
        "additionalProperties": true
    })
}

impl TitlePaletteCycle {
    /// Reads and validates `title/palette_cycle.json` under `pack_dir`.
    ///
    /// Returns `Ok(None)` only for synthetic packs that contain neither
    /// [`TITLE_PALETTE_CYCLE_FILE`] nor `title/press_start.png`.
    pub fn load(pack_dir: &Path) -> Result<Option<Self>, DataError> {
        Self::load_overlay(&crate::mods::PackOverlay::base(pack_dir))
    }

    /// Reads and validates `title/palette_cycle.json` through a
    /// [`crate::PackOverlay`].
    ///
    /// Returns `Err(DataError::ManifestMismatch)` with `"rebuild the pack"`
    /// when title art is present or `title/palette_cycle.json` lacks a valid
    /// `press_start` schedule (for instance, an older v2 pack predating Press
    /// Start cycle extraction).
    pub fn load_overlay(overlay: &crate::mods::PackOverlay) -> Result<Option<Self>, DataError> {
        let path = overlay.logical_path(TITLE_PALETTE_CYCLE_FILE);
        if !overlay.is_file(TITLE_PALETTE_CYCLE_FILE) {
            if overlay.is_file(PRESS_START_PNG) {
                return Err(DataError::ManifestMismatch {
                    path,
                    field: "press_start",
                    manifest: "present; rebuild the pack".into(),
                    record: format!("{TITLE_PALETTE_CYCLE_FILE} absent; rebuild the pack"),
                });
            }
            return Ok(None);
        }
        let file: TitlePaletteCycleFile = overlay.read_json_data(TITLE_PALETTE_CYCLE_FILE)?;
        let Some(press_start) = file.press_start else {
            return Err(DataError::ManifestMismatch {
                path,
                field: "press_start",
                manifest: "present with step_frames > 0 and non-empty cram_words; rebuild the pack"
                    .into(),
                record: "absent; rebuild the pack".into(),
            });
        };
        if press_start.step_frames == 0 || press_start.cram_words.is_empty() {
            return Err(DataError::ManifestMismatch {
                path,
                field: "press_start",
                manifest: "step_frames > 0 and non-empty cram_words; rebuild the pack".into(),
                record: format!(
                    "step_frames={}, {} cram words",
                    press_start.step_frames,
                    press_start.cram_words.len()
                ),
            });
        }
        let replay_frames = file.frames.into_keys().collect();
        Ok(Some(TitlePaletteCycle {
            replay_frames,
            press_start,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::PressStartCycle;

    #[test]
    fn press_start_cycle_uses_manifest_phase_and_table_length() {
        let retail = PressStartCycle {
            main_frame_offset: 93,
            step_frames: 4,
            cram_words: vec![0; 32],
        };
        assert_eq!(retail.index(500), Some(5));
        assert_eq!(retail.index(550), Some(18));
        assert_eq!(retail.index(600), Some(30));

        let modded = PressStartCycle {
            main_frame_offset: 100,
            step_frames: 8,
            cram_words: vec![1, 2, 3, 4],
        };
        assert_eq!(modded.index(100), Some(0));
        assert_eq!(modded.index(108), Some(1));
        assert_eq!(modded.index(132), Some(0));

        assert_eq!(
            PressStartCycle {
                main_frame_offset: 0,
                step_frames: 0,
                cram_words: vec![1],
            }
            .index(10),
            None
        );
        assert_eq!(
            PressStartCycle {
                main_frame_offset: 0,
                step_frames: 4,
                cram_words: Vec::new(),
            }
            .index(10),
            None
        );
    }
}
