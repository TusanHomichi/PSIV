//! The Hunter's Guild job board, as the pack carries it
//! ([retired guild_pack](https://github.com/TusanHomichi/PSIV/blob/902868b517fd6b8eb0aee15b5dd500623cc7954c/psiv_tools/guild_pack.py)): the job names, the list window's record and
//! the colour lines `Event_HuntersGuild` draws them in.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{DataError, RomHash, ShipWindow};

/// How many jobs the board lists.
pub const GUILD_JOBS: usize = 8;

/// Where the pack keeps the board's JSON.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct GuildFile {
    /// Relative JSON path.
    pub path: String,
    /// Extractor's provenance digest.
    pub sha256: String,
}

/// One 16-colour palette line, as RGB.
pub type GuildLine = Vec<[u8; 3]>;

#[derive(Deserialize, JsonSchema)]
pub(crate) struct GuildJson {
    format_version: u32,
    kind: String,
    rom_sha256: RomHash,
    window: ShipWindow,
    names: Vec<String>,
    pending: String,
    rows: Vec<[u8; 8]>,
    money: Vec<u8>,
    font_line: GuildLine,
    done_line: GuildLine,
    closed_line: GuildLine,
}

/// The board's data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuildBoard {
    /// The list window (`WinGroup_Event` record `$B`).
    pub window: ShipWindow,
    /// The job names, top to bottom.
    pub names: Vec<String>,
    /// `GuildText_ListingPending`, the row of a job not yet offered.
    pub pending: String,
    /// `HuntersGuildData`'s rows, byte for byte.
    pub rows: Vec<[u8; 8]>,
    /// `HuntersGuildMoneyTbl`, thousands of meseta.
    pub money: Vec<u8>,
    /// Line 2: the colours the window font is drawn in.
    pub font_line: GuildLine,
    /// Line 1: a finished job's row (`$A000`).
    pub done_line: GuildLine,
    /// Line 3: a job that is not open (`$E000`).
    pub closed_line: GuildLine,
}

/// A versioned table's identity: format 1, its `kind`, and the ROM the pack
/// was built from. The first that disagrees, as `(field, expected, found)`.
pub(crate) fn check_identity(
    kind: &str,
    format_version: u32,
    rom_sha256: &RomHash,
    expected_kind: &str,
    rom: &RomHash,
) -> Result<(), (&'static str, String, String)> {
    if format_version != 1 {
        return Err(("format_version", "1".into(), format_version.to_string()));
    }
    if kind != expected_kind {
        return Err(("kind", format!("{expected_kind:?}"), format!("{kind:?}")));
    }
    if rom_sha256 != rom {
        return Err((
            "rom_sha256",
            format!("the pack's ROM {rom}"),
            rom_sha256.to_string(),
        ));
    }
    Ok(())
}

impl GuildBoard {
    pub(crate) fn load_overlay(
        overlay: &crate::mods::PackOverlay,
        file: &GuildFile,
        rom: &RomHash,
    ) -> Result<GuildBoard, DataError> {
        let json: GuildJson = overlay.read_json_data(&file.path)?;
        let refuse = |field, manifest: String, record: String| DataError::ManifestMismatch {
            path: overlay.logical_path(&file.path),
            field,
            manifest,
            record,
        };
        check_identity(
            &json.kind,
            json.format_version,
            &json.rom_sha256,
            "guild",
            rom,
        )
        .map_err(|(field, manifest, record)| refuse(field, manifest, record))?;
        for (field, count) in [
            ("names", json.names.len()),
            ("rows", json.rows.len()),
            ("money", json.money.len()),
        ] {
            if count != GUILD_JOBS {
                return Err(refuse(
                    field,
                    format!("{GUILD_JOBS} jobs"),
                    count.to_string(),
                ));
            }
        }
        for (field, line) in [
            ("font_line", &json.font_line),
            ("done_line", &json.done_line),
            ("closed_line", &json.closed_line),
        ] {
            if line.len() != 16 {
                return Err(refuse(field, "16 colours".into(), line.len().to_string()));
            }
        }
        Ok(GuildBoard {
            window: json.window,
            names: json.names,
            pending: json.pending,
            rows: json.rows,
            money: json.money,
            font_line: json.font_line,
            done_line: json.done_line,
            closed_line: json.closed_line,
        })
    }
}
