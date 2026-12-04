//! `Event_PickingFifthCharacter`'s tables, as the pack carries them
//! ([retired fifth_pack](https://github.com/TusanHomichi/PSIV/blob/902868b517fd6b8eb0aee15b5dd500623cc7954c/psiv_tools/fifth_pack.py)): the five friends waiting at the Mota Spaceport
//! and the records the routine refills.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{DataError, RomHash};

/// How many friends the table holds.
pub const FIFTH_ROWS: usize = 5;

/// Where the pack keeps the table's JSON.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FifthFile {
    /// Relative JSON path.
    pub path: String,
    /// Extractor's provenance digest.
    pub sha256: String,
}

/// One row of `loc_72182`, without its art byte.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
pub struct FifthRowRecord {
    /// Where the friend stands: X in pixels.
    pub x: u16,
    /// Y in pixels.
    pub y: u16,
    /// The character id.
    pub character: u8,
    /// The first of the friend's dialogue lines.
    pub first_line: u8,
    /// The `EventFlag_*Picked` set while this friend is the fifth.
    pub picked_flag: u8,
}

#[derive(Deserialize, JsonSchema)]
pub(crate) struct FifthJson {
    format_version: u32,
    kind: String,
    rom_sha256: RomHash,
    rows: Vec<FifthRowRecord>,
    records: Vec<u8>,
}

/// The routine's tables.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FifthTable {
    /// `loc_72182`, in the order of the friends' objects.
    pub rows: [FifthRowRecord; FIFTH_ROWS],
    /// `loc_721B8`: the character records refilled, as ids.
    pub records: [u8; FIFTH_ROWS],
}

impl FifthTable {
    pub(crate) fn load_overlay(
        overlay: &crate::mods::PackOverlay,
        file: &FifthFile,
        rom: &RomHash,
    ) -> Result<FifthTable, DataError> {
        let json: FifthJson = overlay.read_json_data(&file.path)?;
        let refuse = |field, manifest: String, record: String| DataError::ManifestMismatch {
            path: overlay.logical_path(&file.path),
            field,
            manifest,
            record,
        };
        crate::guild::check_identity(
            &json.kind,
            json.format_version,
            &json.rom_sha256,
            "fifth",
            rom,
        )
        .map_err(|(field, manifest, record)| refuse(field, manifest, record))?;
        let count = |field, found: usize| refuse(field, format!("{FIFTH_ROWS}"), found.to_string());
        let (rows, records) = (json.rows.len(), json.records.len());
        Ok(FifthTable {
            rows: json.rows.try_into().map_err(|_| count("rows", rows))?,
            records: json
                .records
                .try_into()
                .map_err(|_| count("records", records))?,
        })
    }
}
