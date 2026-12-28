//! Crash-safe two-file transaction helper for `(slot_N.sram, slot_N.mod_state.json)`
//! powered by [`kit_state`].
//!
//! Delegates write-ahead journaling, per-slot locking, symlink rejection,
//! digest-checked crash recovery, rollback on sidecar failure, and atomic
//! `StateLimits` enforcement to `kit-state`.

use std::fs;
use std::path::{Path, PathBuf};

use kit_state::{
    PairedSlotPaths, StateError, StateLimits, commit_paired, read_paired_readonly, recover_paired,
};
use psiv_data::mods::{ModSaveStateFile, ModStateFileError};

use crate::save::RuntimeSaveError;

fn slot_paths(directory: &Path, slot: usize) -> Result<PairedSlotPaths, RuntimeSaveError> {
    PairedSlotPaths::for_slot(directory, &format!("slot_{}", slot + 1), "sram")
        .map_err(map_state_error)
}

fn map_state_error(err: StateError) -> RuntimeSaveError {
    match err {
        StateError::Io(io) => RuntimeSaveError::Io(io),
        StateError::CorruptJournal(msg) => {
            RuntimeSaveError::Io(std::io::Error::new(std::io::ErrorKind::InvalidData, msg))
        }
        other => RuntimeSaveError::ModState(ModStateFileError::from(other)),
    }
}

pub(crate) fn txn_path(directory: &Path, slot: usize) -> PathBuf {
    directory.join(format!(".slot_{}.txn", slot + 1))
}

pub(crate) fn has_txn_file(directory: &Path, slot: usize) -> bool {
    txn_path(directory, slot).exists()
}

pub(crate) fn remove_txn_file(directory: &Path, slot: usize) -> std::io::Result<()> {
    match fs::remove_file(txn_path(directory, slot)) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
    }
}

/// Replays any pending `.slot_N.txn` left behind by an interrupted SAVE or
/// ERASE so `slot_N.sram` and `slot_N.mod_state.json` reach a consistent state.
pub(crate) fn recover_slot_transaction(
    directory: &Path,
    slot: usize,
) -> Result<bool, RuntimeSaveError> {
    if !has_txn_file(directory, slot) {
        return Ok(false);
    }
    let paths = slot_paths(directory, slot)?;
    recover_paired(&paths, &StateLimits::default()).map_err(map_state_error)
}

/// Read-only logical slot contents returned by [`read_slot_view_readonly`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SlotView {
    pub(crate) sram_bytes: Vec<u8>,
    pub(crate) sidecar: Option<ModSaveStateFile>,
}

/// Read-only view of a slot's logical `(sram_bytes, sidecar)` accounting for
/// any uncommitted-but-journaled transaction without writing to disk.
pub(crate) fn read_slot_view_readonly(
    directory: &Path,
    slot: usize,
) -> Result<Option<SlotView>, RuntimeSaveError> {
    let paths = slot_paths(directory, slot)?;
    let Some(view) =
        read_paired_readonly(&paths, &StateLimits::default()).map_err(map_state_error)?
    else {
        return Ok(None);
    };
    Ok(Some(SlotView {
        sram_bytes: view.primary_bytes,
        sidecar: view.sidecar.map(ModSaveStateFile::from_kit_state_file),
    }))
}

/// Atomically commits `(sram_bytes, sidecar)` for `slot` via `kit-state`:
/// - `sidecar = Some(file)` validates against [`StateLimits::default`] and
///   replaces `slot_N.mod_state.json`.
/// - `sidecar = None` removes any existing `slot_N.mod_state.json`.
pub(crate) fn commit_slot_transaction(
    directory: &Path,
    slot: usize,
    sram_bytes: &[u8],
    sidecar: Option<&ModSaveStateFile>,
) -> Result<PathBuf, RuntimeSaveError> {
    let paths = slot_paths(directory, slot)?;
    let kit_sidecar = sidecar
        .map(ModSaveStateFile::to_kit_state_file)
        .transpose()?;
    let _outcome = commit_paired(
        &paths,
        sram_bytes,
        kit_sidecar.as_ref(),
        &StateLimits::default(),
    )
    .map_err(map_state_error)?;
    Ok(paths.primary_path())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn commit_roundtrip_and_sidecar_removal_via_kit_state() {
        let dir = psiv_testkit::scratch_dir("save-txn-kit-state-rt");
        let mut flags = BTreeMap::new();
        flags.insert("story:started".to_owned(), true);
        let mut vars = BTreeMap::new();
        vars.insert("story:chapter".to_owned(), 2);
        let sidecar = ModSaveStateFile::new(flags, vars).unwrap();

        commit_slot_transaction(&dir, 0, b"SRAM-V1", Some(&sidecar)).unwrap();
        let view = read_slot_view_readonly(&dir, 0).unwrap().unwrap();
        assert_eq!(view.sram_bytes, b"SRAM-V1");
        assert_eq!(view.sidecar, Some(sidecar));
        assert!(!has_txn_file(&dir, 0));

        // Removing sidecar atomically on overwrite with None.
        commit_slot_transaction(&dir, 0, b"SRAM-V2", None).unwrap();
        let view = read_slot_view_readonly(&dir, 0).unwrap().unwrap();
        assert_eq!(view.sram_bytes, b"SRAM-V2");
        assert_eq!(view.sidecar, None);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn failed_sidecar_rename_rolls_back_prior_sram() {
        let dir = psiv_testkit::scratch_dir("save-txn-kit-state-rollback");
        let mut old_flags = BTreeMap::new();
        old_flags.insert("story:old".to_owned(), true);
        let old_sidecar = ModSaveStateFile::new(old_flags, BTreeMap::new()).unwrap();
        commit_slot_transaction(&dir, 0, b"OLD-SRAM", Some(&old_sidecar)).unwrap();

        // Replace sidecar path with a non-empty directory to force rename failure.
        let sidecar_path = dir.join("slot_1.mod_state.json");
        fs::remove_file(&sidecar_path).unwrap();
        fs::create_dir(&sidecar_path).unwrap();
        fs::write(sidecar_path.join("blocker"), b"x").unwrap();

        let mut new_flags = BTreeMap::new();
        new_flags.insert("story:new".to_owned(), true);
        let new_sidecar = ModSaveStateFile::new(new_flags, BTreeMap::new()).unwrap();
        assert!(commit_slot_transaction(&dir, 0, b"NEW-SRAM", Some(&new_sidecar)).is_err());

        // Prior SRAM bytes stay intact.
        assert_eq!(fs::read(dir.join("slot_1.sram")).unwrap(), b"OLD-SRAM");
        assert!(!has_txn_file(&dir, 0));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_journal_is_reported_as_invalid_data() {
        let dir = psiv_testkit::scratch_dir("save-txn-kit-state-corrupt");
        fs::create_dir_all(&dir).unwrap();
        fs::write(txn_path(&dir, 0), "not a valid journal").unwrap();
        let err = recover_slot_transaction(&dir, 0).unwrap_err();
        assert!(matches!(
            err,
            RuntimeSaveError::Io(ref io) if io.kind() == std::io::ErrorKind::InvalidData
        ));
        let _ = fs::remove_dir_all(&dir);
    }
}
