//! `battle/art/` file schemas for enemy bodies, character poses,
//! battle backgrounds, dynamic tile overlays, and enemy attack sheets.
//!
//! Shared between the Godot battle renderer and `psiv-pack` schema checks
//! so both layers speak the same field names and serde defaults.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// `battle/art/enemies.json`: enemy body sheets and their CRAM layout.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct EnemyArtFile {
    /// One record per enemy body.
    pub enemies: Vec<EnemyArtEntry>,
    /// Fixed, table, UI, and line-dependent CRAM slots for enemies.
    pub palette_layout: EnemyPaletteFileLayout,
}

/// One enemy entry in `battle/art/enemies.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct EnemyArtEntry {
    /// Retail enemy record id (`0..153`).
    pub id: u16,
    /// Cartridge half-width cell anchor stored in the enemy art record.
    pub half_width_cells: u16,
    /// Full body width in 8px cells (`2 * half_width_cells`).
    pub width_cells: u16,
    /// Body height in 8px cells.
    pub height_cells: u16,
    /// Pack-relative path to the enemy body PNG.
    pub png: String,
    /// Eleven hex-encoded CRAM colour words (`"0x...."`) loaded from ROM.
    pub palette_words: Vec<String>,
}

/// CRAM slot assignments shared across enemy body renders.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct EnemyPaletteFileLayout {
    /// First CRAM index filled by the enemy's 11-word table (`3`).
    pub first_table_index: usize,
    /// Fixed CRAM entries keyed by stringified palette index (`"0"`, `"1"`, ...).
    pub fixed_colors: BTreeMap<String, String>,
    /// Hex-encoded CRAM word placed at index 14 on enemy lines.
    pub ui_color_14: String,
    /// Hex-encoded CRAM word at index 15 keyed by CRAM line (`"1"`, `"2"`).
    pub index_15_by_cram_line: BTreeMap<String, String>,
}

/// `battle/art/characters.json`: playable fighter pose sheets and mounted palettes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CharacterArtFile {
    /// Back-pose sprite records per fighter id.
    pub characters: Vec<CharacterArtEntry>,
    /// Line-3 CRAM palette tables across on-foot and vehicle states.
    pub palette: CharacterPaletteFile,
}

/// CRAM line-3 variant table in `battle/art/characters.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CharacterPaletteFile {
    /// One 15-word variant per `Vehicle_Index` (`0` = on foot).
    pub variants: Vec<CharacterPaletteVariant>,
}

/// One `Vehicle_Index` palette entry for character/status art.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CharacterPaletteVariant {
    /// `Vehicle_Index` value selecting this variant.
    pub vehicle_index: u16,
    /// Fifteen hex-encoded CRAM words for indices `1..=15`.
    pub words: Vec<String>,
}

/// One character's pose sheet list in `battle/art/characters.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CharacterArtEntry {
    /// Art extractor character id (1-based fighter block index in retail, or 0 in sandbox).
    pub id: u8,
    /// Individual battle pose images for this fighter.
    pub poses: Vec<CharacterPoseEntry>,
}

/// One pose PNG entry for a battle character.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CharacterPoseEntry {
    /// Zero-based pose index.
    pub pose: u8,
    /// Pack-relative path to the pose PNG.
    pub png: String,
}

/// `battle/art/backgrounds.json` background image list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BackgroundArtFile {
    /// Indexed background entries keyed by table index.
    pub backgrounds: Vec<BackgroundArtEntry>,
}

/// One background PNG entry in `battle/art/backgrounds.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BackgroundArtEntry {
    /// Zero-based entry in `BATTLE_BG_TABLE`.
    pub index: u8,
    /// Pack-relative path to the background PNG.
    pub png: String,
}

/// `battle/art/enemy_overlays.json`: dynamic tile replacement descriptors.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct EnemyOverlayFile {
    /// Overlay descriptors grouped by enemy id.
    pub enemies: Vec<EnemyOverlayEntry>,
}

/// One enemy's animated tile replacement pieces.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct EnemyOverlayEntry {
    /// Enemy id owning these pieces.
    pub id: u16,
    /// Replacement descriptors in overlay order.
    pub pieces: Vec<EnemyOverlayPiece>,
}

/// One animated region of an enemy body backed by VDP pattern replacement.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct EnemyOverlayPiece {
    /// Whether the piece animates at runtime.
    pub enabled: bool,
    /// Pack-relative path to the initial body-sized frame PNG, if proven.
    pub initial_png: Option<String>,
    /// Frame PNGs indexed by the animation sequence.
    pub frames: Vec<EnemyOverlayFrame>,
    /// Duration byte (`n` keeps the frame for `n + 1` updates) per frame.
    pub durations: Vec<u8>,
    /// Body-relative rectangles overwritten when this piece advances.
    pub placements: Vec<EnemyOverlayPlacement>,
}

/// One frame image for an [`EnemyOverlayPiece`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct EnemyOverlayFrame {
    /// Pack-relative path to the rendered frame PNG.
    pub png: String,
}

/// One destination rectangle inside the enemy body for an overlay piece.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct EnemyOverlayPlacement {
    /// Top-left offset in pixels relative to the body image.
    pub offset_pixels: [i32; 2],
    /// Rectangle size in pixels.
    pub size_pixels: [i32; 2],
}

/// `battle/art/enemy_attacks.json`: exact attack-object frame sheets.
/// The index also carries partial/deferred enemies with no frame paths, so a
/// missing asset cannot silently become a guessed animation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct EnemyAttackArtFile {
    /// Attack art entries ordered by enemy id.
    pub enemies: Vec<EnemyAttackArtEntry>,
}

/// One enemy's attack sheet and motion contract.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct EnemyAttackArtEntry {
    /// Enemy id owning this attack entry.
    pub id: u16,
    /// Extraction proof status (`"exact"`, `"partial"`, or `"deferred"`).
    pub status: String,
    /// Attack sprite movement contract.
    pub movement: EnemyAttackMovement,
    /// Fixed CRAM line override when the attack does not inherit the slot line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub palette_line: Option<u8>,
    /// Per-index CRAM word overrides during the attack.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub palette_overrides: BTreeMap<usize, u16>,
    /// Attack canvas origin relative to the enemy body top-left, in pixels.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_pixels: Option<[i32; 2]>,
    /// Exact low/high priority attack animation frames.
    #[serde(default)]
    pub frames: Vec<EnemyAttackFrame>,
}

/// Attack sprite motion track paired with its proof status.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct EnemyAttackMovement {
    /// Proof status (`"exact"` or `"none"`/`"deferred"`).
    pub status: String,
    /// Normalized pixel offsets and step deltas.
    pub runtime: EnemyAttackRuntimeMotion,
}

/// Normalized runtime parameters for an attack sprite's movement.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct EnemyAttackRuntimeMotion {
    /// Motion kind (`"static"`, `"linear"`, `"static_offset"`, ...).
    pub kind: String,
    /// Initial pixel offset from resting position.
    pub initial_offset_pixels: [i32; 2],
    /// Per-step pixel velocity.
    pub step_pixels: [i32; 2],
    /// Optional stop offset in pixels relative to the body baseline.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit_offset_pixels: Option<[i32; 2]>,
}

/// One rendered frame of an exact enemy attack animation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct EnemyAttackFrame {
    /// Zero-based frame index.
    pub index: usize,
    /// Pack-relative path to the low-priority sprite layer PNG.
    pub low_priority_png: String,
    /// Pack-relative path to the high-priority sprite layer PNG.
    pub high_priority_png: String,
    /// Frame duration in ticks.
    pub duration: u8,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn battle_art_dtos_round_trip_through_serde() {
        let enemies = EnemyArtFile {
            enemies: vec![EnemyArtEntry {
                id: 10,
                half_width_cells: 2,
                width_cells: 4,
                height_cells: 4,
                png: "battle/art/enemies/10.png".into(),
                palette_words: vec!["0x0EEE".into(); 11],
            }],
            palette_layout: EnemyPaletteFileLayout {
                first_table_index: 3,
                fixed_colors: BTreeMap::from([("1".into(), "0x0EEE".into())]),
                ui_color_14: "0x0600".into(),
                index_15_by_cram_line: BTreeMap::from([("1".into(), "0x0CC4".into())]),
            },
        };
        assert_eq!(
            serde_json::from_str::<EnemyArtFile>(&serde_json::to_string(&enemies).unwrap())
                .unwrap(),
            enemies
        );

        let chars = CharacterArtFile {
            characters: vec![CharacterArtEntry {
                id: 1,
                poses: vec![CharacterPoseEntry {
                    pose: 0,
                    png: "battle/art/characters/p0.png".into(),
                }],
            }],
            palette: CharacterPaletteFile {
                variants: vec![CharacterPaletteVariant {
                    vehicle_index: 0,
                    words: vec!["0x0EEE".into(); 15],
                }],
            },
        };
        assert_eq!(
            serde_json::from_str::<CharacterArtFile>(&serde_json::to_string(&chars).unwrap())
                .unwrap(),
            chars
        );

        let bgs = BackgroundArtFile {
            backgrounds: vec![BackgroundArtEntry {
                index: 0,
                png: "battle/art/backgrounds/00.png".into(),
            }],
        };
        assert_eq!(
            serde_json::from_str::<BackgroundArtFile>(&serde_json::to_string(&bgs).unwrap())
                .unwrap(),
            bgs
        );

        let overlays = EnemyOverlayFile {
            enemies: vec![EnemyOverlayEntry {
                id: 10,
                pieces: vec![EnemyOverlayPiece {
                    enabled: true,
                    initial_png: Some("init.png".into()),
                    frames: vec![EnemyOverlayFrame {
                        png: "f0.png".into(),
                    }],
                    durations: vec![4],
                    placements: vec![EnemyOverlayPlacement {
                        offset_pixels: [8, 16],
                        size_pixels: [8, 8],
                    }],
                }],
            }],
        };
        assert_eq!(
            serde_json::from_str::<EnemyOverlayFile>(&serde_json::to_string(&overlays).unwrap())
                .unwrap(),
            overlays
        );

        let attacks = EnemyAttackArtFile {
            enemies: vec![EnemyAttackArtEntry {
                id: 10,
                status: "exact".into(),
                movement: EnemyAttackMovement {
                    status: "exact".into(),
                    runtime: EnemyAttackRuntimeMotion {
                        kind: "linear".into(),
                        initial_offset_pixels: [0, 0],
                        step_pixels: [2, 0],
                        limit_offset_pixels: Some([16, 0]),
                    },
                },
                palette_line: Some(1),
                palette_overrides: BTreeMap::from([(15, 0x0EEE)]),
                origin_pixels: Some([-8, -8]),
                frames: vec![EnemyAttackFrame {
                    index: 0,
                    low_priority_png: "low.png".into(),
                    high_priority_png: "high.png".into(),
                    duration: 4,
                }],
            }],
        };
        assert_eq!(
            serde_json::from_str::<EnemyAttackArtFile>(&serde_json::to_string(&attacks).unwrap())
                .unwrap(),
            attacks
        );
    }
}
