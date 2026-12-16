//! Strongly typed JSON receipts and persistence invariant checks for PSIV
//! Bevy host controls.

use std::fmt;
use std::path::Path;

use psiv_core::{Direction, RETAIL_SLOT_COUNT, RetailSlot};
use psiv_runtime::{Runtime, TitleWindow};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

pub use kit_bevy_host::{AdapterBackend, AdapterDeviceType, AdapterPolicy, AdapterReceipt};

use crate::isolation::{read_regular_non_symlink_bytes, sha256_hex, write_new_file};

/// Whether a control proves valid behavior or a fail-closed refusal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ControlKind {
    Positive,
    Negative,
}

impl fmt::Display for ControlKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Positive => f.write_str("positive"),
            Self::Negative => f.write_str("negative"),
        }
    }
}

/// Machine-readable summary of one executed control.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControlVerdict {
    pub name: String,
    pub kind: ControlKind,
    pub passed: bool,
    pub detail: String,
}

/// Persistent PSIV state snapshot captured directly from `Runtime` and its
/// retail-shaped `RetailSlot` SRAM encoding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedStateReceipt {
    pub map_id: u16,
    pub map_symbol: String,
    pub cell: [u16; 2],
    pub facing: String,
    pub party_members: Vec<u8>,
    pub money: u32,
    pub vehicle_index: u16,
    pub message_speed: u16,
    pub battle_speed: u16,
    pub game_cleared: bool,
    pub inventory_sha256: String,
    pub flags_sha256: String,
    pub snapshot_sha256: String,
    pub payload_sha256: String,
    pub slot_bytes_sha256: String,
    pub checksum: u16,
}

impl SavedStateReceipt {
    /// Captures persistent state and exact retail SRAM digests for `slot`.
    ///
    /// # Errors
    ///
    /// Returns an error if `Runtime::slot_bytes` or `RetailSlot` validation fails.
    pub fn capture(runtime: &Runtime, slot: usize) -> Result<Self, String> {
        let slot_bytes = runtime
            .slot_bytes(slot)
            .map_err(|e| format!("Runtime::slot_bytes({slot}) failed: {e}"))?;
        let encoded = RetailSlot::from_bytes(&slot_bytes, slot)
            .map_err(|e| format!("RetailSlot::from_bytes({slot}) failed: {e}"))?;
        let checksum = encoded
            .checksum(slot)
            .map_err(|e| format!("RetailSlot::checksum({slot}) failed: {e}"))?;
        let snapshot = runtime.game().snapshot();
        let mut flags_buf = Vec::with_capacity(
            snapshot.event_flags.len() + snapshot.temp_flags.len() + snapshot.town_flags.len(),
        );
        flags_buf.extend_from_slice(&snapshot.event_flags);
        flags_buf.extend_from_slice(&snapshot.temp_flags);
        flags_buf.extend_from_slice(&snapshot.town_flags);
        let flags_sha256 = sha256_hex(&flags_buf);
        let snapshot_payload = snapshot.to_retail_payload();
        let logical_payload = encoded.logical_payload();
        let field = runtime.state();
        let map_symbol = runtime
            .map_record()
            .map(|record| record.label())
            .unwrap_or_default();

        Ok(Self {
            map_id: runtime.map_id().0,
            map_symbol,
            cell: [field.cell().x, field.cell().y],
            facing: direction_name(field.facing()).to_owned(),
            party_members: runtime
                .game()
                .party_members()
                .into_iter()
                .map(|id| id.0)
                .collect(),
            money: runtime.game().money(),
            vehicle_index: runtime.game().vehicle_index(),
            message_speed: runtime.game().message_speed(),
            battle_speed: runtime.game().battle_speed(),
            game_cleared: runtime.game_cleared(),
            inventory_sha256: sha256_hex(&snapshot.inventory),
            flags_sha256,
            snapshot_sha256: sha256_hex(&snapshot_payload),
            payload_sha256: sha256_hex(&logical_payload),
            slot_bytes_sha256: sha256_hex(&slot_bytes),
            checksum,
        })
    }
}

/// Expected outcome for a fresh `continue-reader` process.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ContinueExpectation {
    LoadAndWalk,
    /// Compare slot 1 with the loaded session before any step can change it.
    LoadExact,
    RefuseAtTitle,
}

/// Typed JSON receipt written by `save-writer` into its isolated scratch dir.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SaveWriterReceipt {
    pub pid: u32,
    pub slot: usize,
    pub slot_file: String,
    pub disk_bytes_len: usize,
    pub disk_sha256: String,
    pub pack_sha256: String,
    pub adapter: AdapterReceipt,
    pub steps: u64,
    pub render_uploads: u64,
    pub camp_rgb_sha256: String,
    pub saved_state: SavedStateReceipt,
}

/// Typed JSON receipt written by `continue-reader` into its isolated scratch dir.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContinueReaderReceipt {
    pub pid: u32,
    pub expectation: ContinueExpectation,
    pub title_window: String,
    pub title_slots: [bool; RETAIL_SLOT_COUNT],
    pub seeded_sha256: Option<String>,
    pub pack_sha256: String,
    pub adapter: AdapterReceipt,
    pub steps: u64,
    pub render_uploads: u64,
    pub title_rgb_sha256: String,
    pub loaded_state: Option<SavedStateReceipt>,
    pub walked_state: Option<SavedStateReceipt>,
    pub loaded_rgb_sha256: Option<String>,
    pub walked_rgb_sha256: Option<String>,
}

/// Typed JSON receipt written by `save-continue` tying together the distinct
/// writer and reader OS processes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SaveContinueRoundtripReceipt {
    pub orchestrator_pid: u32,
    pub writer: SaveWriterReceipt,
    pub reader: ContinueReaderReceipt,
    pub pack_sha256: String,
}

/// Typed JSON receipt written by `neg-save-mutations` covering missing,
/// corrupt, and wrong-slot fresh-process refusals.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SaveMutationsReceipt {
    pub orchestrator_pid: u32,
    pub missing_reader: ContinueReaderReceipt,
    pub corrupt_writer: SaveWriterReceipt,
    pub corrupt_reader: ContinueReaderReceipt,
    pub wrong_slot_writer: SaveWriterReceipt,
    pub wrong_slot_reader: ContinueReaderReceipt,
    pub pack_sha256: String,
}

/// Top-level JSON receipt written by `verify-all`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SuiteReceipt {
    pub pack: String,
    pub pack_sha256: String,
    pub adapter: AdapterReceipt,
    pub all_passed: bool,
    pub verdicts: Vec<ControlVerdict>,
}

#[must_use]
pub const fn direction_name(dir: Direction) -> &'static str {
    match dir {
        Direction::Up => "Up",
        Direction::Down => "Down",
        Direction::Left => "Left",
        Direction::Right => "Right",
    }
}

#[must_use]
pub const fn title_window_name(window: TitleWindow) -> &'static str {
    match window {
        TitleWindow::None => "None",
        TitleWindow::NoSave => "NoSave",
        TitleWindow::SaveOptions => "SaveOptions",
        TitleWindow::Slots => "Slots",
        TitleWindow::EraseConfirm => "EraseConfirm",
        TitleWindow::SoundTest => "SoundTest",
    }
}

/// Verifies PSIV's documented retail CONTINUE persistence invariants between
/// the writer's saved state and the fresh reader's loaded state.
///
/// Per `psiv-runtime/src/save.rs` (`Runtime::from_save`), retail SRAM persists
/// map, cell, party, flags, inventory, money, vehicle index, speeds, character
/// records, macros, vehicles, and game-cleared state, while facing is not
/// stored in `$F100..$FB00` and always restores to `Direction::Down`.
///
/// # Errors
///
/// Returns an error naming the first mismatched persisted field or digest.
pub fn verify_continue_invariants(
    saved: &SavedStateReceipt,
    loaded: &SavedStateReceipt,
) -> Result<(), String> {
    if loaded.map_id != saved.map_id || loaded.map_symbol != saved.map_symbol {
        return Err(format!(
            "CONTINUE map mismatch: loaded {:#x} ({}), expected {:#x} ({})",
            loaded.map_id, loaded.map_symbol, saved.map_id, saved.map_symbol
        ));
    }
    if loaded.cell != saved.cell {
        return Err(format!(
            "CONTINUE cell mismatch: loaded {:?}, expected {:?}",
            loaded.cell, saved.cell
        ));
    }
    if loaded.facing != "Down" {
        return Err(format!(
            "CONTINUE facing invariant violated: expected retail default Down, got {}",
            loaded.facing
        ));
    }
    if loaded.party_members != saved.party_members {
        return Err(format!(
            "CONTINUE party mismatch: loaded {:?}, expected {:?}",
            loaded.party_members, saved.party_members
        ));
    }
    if loaded.money != saved.money {
        return Err(format!(
            "CONTINUE money mismatch: loaded {}, expected {}",
            loaded.money, saved.money
        ));
    }
    if loaded.vehicle_index != saved.vehicle_index {
        return Err(format!(
            "CONTINUE vehicle_index mismatch: loaded {}, expected {}",
            loaded.vehicle_index, saved.vehicle_index
        ));
    }
    if loaded.message_speed != saved.message_speed || loaded.battle_speed != saved.battle_speed {
        return Err(format!(
            "CONTINUE speed mismatch: loaded msg/bat={}/{}, expected {}/{}",
            loaded.message_speed, loaded.battle_speed, saved.message_speed, saved.battle_speed
        ));
    }
    if loaded.game_cleared != saved.game_cleared {
        return Err(format!(
            "CONTINUE game_cleared mismatch: loaded {}, expected {}",
            loaded.game_cleared, saved.game_cleared
        ));
    }
    if loaded.inventory_sha256 != saved.inventory_sha256 {
        return Err("CONTINUE inventory digest mismatch".into());
    }
    if loaded.flags_sha256 != saved.flags_sha256 {
        return Err("CONTINUE flags digest mismatch".into());
    }
    if loaded.snapshot_sha256 != saved.snapshot_sha256 {
        return Err("CONTINUE StateSnapshot digest mismatch".into());
    }
    if loaded.payload_sha256 != saved.payload_sha256 {
        return Err("CONTINUE retail logical payload digest mismatch".into());
    }
    if loaded.slot_bytes_sha256 != saved.slot_bytes_sha256 || loaded.checksum != saved.checksum {
        return Err(format!(
            "CONTINUE slot bytes/checksum mismatch: loaded {} ({:#06x}), expected {} ({:#06x})",
            loaded.slot_bytes_sha256, loaded.checksum, saved.slot_bytes_sha256, saved.checksum
        ));
    }
    Ok(())
}

/// Verifies that walking after CONTINUE moved to `expected_cell` facing
/// `expected_facing`, mutated serialized location bytes, and preserved all
/// non-location game state (`StateSnapshot`).
///
/// # Errors
///
/// Returns an error if movement failed or non-location state drifted.
pub fn verify_post_walk_invariants(
    loaded: &SavedStateReceipt,
    walked: &SavedStateReceipt,
    expected_cell: [u16; 2],
    expected_facing: &str,
) -> Result<(), String> {
    if walked.map_id != loaded.map_id {
        return Err(format!(
            "post-CONTINUE walk changed map: {:#x} -> {:#x}",
            loaded.map_id, walked.map_id
        ));
    }
    if walked.cell != expected_cell {
        return Err(format!(
            "post-CONTINUE walk landed at {:?}, expected {:?}",
            walked.cell, expected_cell
        ));
    }
    if walked.facing != expected_facing {
        return Err(format!(
            "post-CONTINUE walk facing {}, expected {expected_facing}",
            walked.facing
        ));
    }
    if walked.slot_bytes_sha256 == loaded.slot_bytes_sha256
        || walked.payload_sha256 == loaded.payload_sha256
    {
        return Err("post-CONTINUE walk did not mutate serialized SRAM location bytes".into());
    }
    if walked.snapshot_sha256 != loaded.snapshot_sha256
        || walked.party_members != loaded.party_members
        || walked.money != loaded.money
        || walked.message_speed != loaded.message_speed
        || walked.battle_speed != loaded.battle_speed
        || walked.inventory_sha256 != loaded.inventory_sha256
        || walked.flags_sha256 != loaded.flags_sha256
    {
        return Err("post-CONTINUE walk unexpectedly altered persistent StateSnapshot".into());
    }
    Ok(())
}

/// Serializes `value` as pretty JSON to `path`.
///
/// # Errors
///
/// Returns an error if serialization or file creation fails.
pub fn write_json_receipt<T: Serialize>(path: &Path, value: &T) -> Result<(), String> {
    let json = serde_json::to_vec_pretty(value)
        .map_err(|e| format!("cannot serialize receipt {}: {e}", path.display()))?;
    write_new_file(path, &json)
}

/// Reads and deserializes a typed JSON receipt from `path`.
///
/// # Errors
///
/// Returns an error if the file cannot be read or parsed as `T`.
pub fn read_json_receipt<T: DeserializeOwned>(path: &Path) -> Result<T, String> {
    let bytes = read_regular_non_symlink_bytes(path, "receipt")?;
    serde_json::from_slice(&bytes)
        .map_err(|e| format!("cannot parse receipt {}: {e}", path.display()))
}
