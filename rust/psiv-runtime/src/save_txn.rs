//! Crash-safe two-file transaction helper for `(slot_N.sram, slot_N.mod_state.json)`
//! powered by [`kit_state`], with fail-closed recovery compatibility for legacy
//! pre-`kit-state` v1 write-ahead journals.

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, Weak};

use kit_state::{
    CommitOutcome, PairedSlotPaths, StateError, StateLimits, commit_paired, read_paired_readonly,
    recover_paired,
};
use psiv_data::mods::{
    ModSaveStateFile, ModStateFileError, parse_mod_state_str, read_slot_mod_state,
    remove_slot_mod_state, slot_mod_state_path,
};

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

fn sram_path(directory: &Path, slot: usize) -> PathBuf {
    directory.join(format!("slot_{}.sram", slot + 1))
}

/// Legacy pre-`kit-state` v1 journal format (`v1\nsram=...\nsidecar=...\n`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct LegacyV1Txn {
    sram_op: LegacySramOp,
    sidecar_tmp: Option<String>,
    remove_sidecar: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum LegacySramOp {
    Put(String),
    Remove,
}

impl LegacyV1Txn {
    fn decode_if_v1(raw: &str) -> std::io::Result<Option<Self>> {
        if !raw.starts_with("v1\n") && raw != "v1" {
            return Ok(None);
        }
        let bad = |msg: &str| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("corrupt save transaction journal: {msg}"),
            )
        };
        let mut lines = raw.lines();
        if lines.next() != Some("v1") {
            return Err(bad("unsupported version"));
        }
        let sram_val = lines
            .next()
            .and_then(|l| l.strip_prefix("sram="))
            .ok_or_else(|| bad("missing sram line"))?;
        let sram_op = if sram_val == "remove" {
            LegacySramOp::Remove
        } else if let Some(name) = sram_val.strip_prefix("put:") {
            LegacySramOp::Put(name.to_owned())
        } else {
            return Err(bad("invalid sram directive"));
        };
        let sidecar_val = lines
            .next()
            .and_then(|l| l.strip_prefix("sidecar="))
            .ok_or_else(|| bad("missing sidecar line"))?;
        if lines.next().is_some() {
            return Err(bad("unexpected trailing lines"));
        }
        let (sidecar_tmp, remove_sidecar) = if sidecar_val == "remove" {
            (None, true)
        } else if sidecar_val == "keep" {
            (None, false)
        } else if let Some(name) = sidecar_val.strip_prefix("put:") {
            (Some(name.to_owned()), false)
        } else {
            return Err(bad("invalid sidecar directive"));
        };
        if matches!(sram_op, LegacySramOp::Remove) && !remove_sidecar {
            return Err(bad("sram=remove requires sidecar=remove"));
        }
        Ok(Some(Self {
            sram_op,
            sidecar_tmp,
            remove_sidecar,
        }))
    }
}

fn validate_legacy_staged_sibling(
    directory: &Path,
    slot: usize,
    kind: &str,
    name: &str,
) -> std::io::Result<PathBuf> {
    let prefix = format!(".slot_{}.{kind}.tmp.", slot + 1);
    let Some(suffix) = name.strip_prefix(&prefix) else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!(
                "invalid staged {kind} filename `{name}` for slot {}",
                slot + 1
            ),
        ));
    };
    let Some((pid, seq)) = suffix.split_once('.') else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("invalid staged {kind} suffix `{name}`"),
        ));
    };
    let valid_digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if !valid_digits(pid) || !valid_digits(seq) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("invalid staged {kind} nonce `{name}`"),
        ));
    }
    let path = directory.join(name);
    if let Ok(meta) = fs::symlink_metadata(&path)
        && !meta.file_type().is_file()
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("staged {kind} path `{name}` is not a regular file"),
        ));
    }
    Ok(path)
}

fn try_read_legacy_v1_journal(
    directory: &Path,
    slot: usize,
) -> Result<Option<LegacyV1Txn>, RuntimeSaveError> {
    let journal = txn_path(directory, slot);
    let meta = match fs::symlink_metadata(&journal) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(RuntimeSaveError::Io(err)),
    };
    if !meta.file_type().is_file() {
        return Err(RuntimeSaveError::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "corrupt save transaction journal: journal is not a regular file",
        )));
    }
    let raw = fs::read_to_string(&journal)?;
    Ok(LegacyV1Txn::decode_if_v1(&raw)?)
}

fn legacy_slot_mutex(lock_path: &Path) -> Arc<Mutex<()>> {
    static LOCKS: LazyLock<Mutex<BTreeMap<PathBuf, Weak<Mutex<()>>>>> =
        LazyLock::new(|| Mutex::new(BTreeMap::new()));
    let key = lock_path
        .parent()
        .and_then(|p| fs::canonicalize(p).ok())
        .map_or_else(
            || lock_path.to_path_buf(),
            |p| p.join(lock_path.file_name().unwrap_or_default()),
        );
    let mut table = LOCKS.lock().unwrap_or_else(|e| e.into_inner());
    if table.len() > 64 {
        table.retain(|_, weak| weak.strong_count() > 0);
    }
    if let Some(existing) = table.get(&key).and_then(Weak::upgrade) {
        return existing;
    }
    let fresh = Arc::new(Mutex::new(()));
    table.insert(key, Arc::downgrade(&fresh));
    fresh
}

fn open_legacy_lock_exclusive(paths: &PairedSlotPaths) -> Result<File, RuntimeSaveError> {
    let lock_path = paths.lock_path();
    if let Ok(meta) = fs::symlink_metadata(&lock_path)
        && !meta.file_type().is_file()
    {
        return Err(RuntimeSaveError::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "slot lock path is not a regular file",
        )));
    }
    let mut opts = OpenOptions::new();
    opts.read(true).write(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let file = opts.open(&lock_path)?;
    if !file.metadata()?.file_type().is_file() {
        return Err(RuntimeSaveError::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "slot lock path is not a regular file",
        )));
    }
    file.lock()?;
    Ok(file)
}

fn with_legacy_exclusive_lock<T>(
    paths: &PairedSlotPaths,
    f: impl FnOnce() -> Result<T, RuntimeSaveError>,
) -> Result<T, RuntimeSaveError> {
    let mutex = legacy_slot_mutex(&paths.lock_path());
    let _proc = mutex.lock().unwrap_or_else(|e| e.into_inner());
    let _file = open_legacy_lock_exclusive(paths)?;
    f()
}

fn with_legacy_shared_lock<T>(
    paths: &PairedSlotPaths,
    f: impl FnOnce() -> Result<T, RuntimeSaveError>,
) -> Result<T, RuntimeSaveError> {
    let mutex = legacy_slot_mutex(&paths.lock_path());
    let _proc = mutex.lock().unwrap_or_else(|e| e.into_inner());
    let lock_path = paths.lock_path();
    let _file = match fs::symlink_metadata(&lock_path) {
        Ok(meta) if meta.file_type().is_file() => {
            let file = OpenOptions::new().read(true).open(&lock_path)?;
            file.lock_shared()?;
            Some(file)
        }
        Ok(_) => {
            return Err(RuntimeSaveError::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "slot lock path is not a regular file",
            )));
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
        Err(err) => return Err(RuntimeSaveError::Io(err)),
    };
    f()
}

fn recover_legacy_v1(
    directory: &Path,
    slot: usize,
    txn: &LegacyV1Txn,
) -> Result<bool, RuntimeSaveError> {
    // Validate the ENTIRE legacy transaction before mutating or renaming any
    // live file so a corrupt staged sidecar can never leave live SRAM mutated.
    let sram_tmp = match &txn.sram_op {
        LegacySramOp::Put(name) => Some(validate_legacy_staged_sibling(
            directory, slot, "sram", name,
        )?),
        LegacySramOp::Remove => None,
    };
    let sidecar_tmp = txn
        .sidecar_tmp
        .as_deref()
        .map(|name| validate_legacy_staged_sibling(directory, slot, "mod_state", name))
        .transpose()?;

    let sram_tmp_exists = match &sram_tmp {
        Some(tmp) => {
            let exists = tmp.try_exists()?;
            if exists {
                let bytes = fs::read(tmp)?;
                psiv_core::RetailSlot::validate_staged_image(&bytes, slot)
                    .map_err(RuntimeSaveError::Format)?;
            } else if !sram_path(directory, slot).try_exists()? {
                return Err(RuntimeSaveError::Io(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "inconsistent legacy v1 journal: staged and live SRAM are both missing",
                )));
            }
            exists
        }
        None => false,
    };
    let sidecar_tmp_exists = match &sidecar_tmp {
        Some(tmp) => {
            let exists = tmp.try_exists()?;
            if exists {
                let text = fs::read_to_string(tmp)?;
                let parsed = parse_mod_state_str(&text)?;
                let kit_file = parsed.to_kit_state_file()?;
                kit_file
                    .validate(&StateLimits::default())
                    .map_err(map_state_error)?;
            } else if !slot_mod_state_path(directory, slot).try_exists()? {
                return Err(RuntimeSaveError::Io(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "inconsistent legacy v1 journal: staged and live sidecar are both missing",
                )));
            }
            exists
        }
        None => false,
    };

    // Every staged file and schema check succeeded — now apply renames/removals.
    match (&sram_tmp, sram_tmp_exists) {
        (Some(tmp), true) => {
            fs::rename(tmp, sram_path(directory, slot))?;
        }
        (Some(_), false) => {}
        (None, _) => match fs::remove_file(sram_path(directory, slot)) {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(RuntimeSaveError::Io(err)),
        },
    }
    if let (Some(sidecar_tmp), true) = (&sidecar_tmp, sidecar_tmp_exists) {
        fs::rename(sidecar_tmp, slot_mod_state_path(directory, slot))?;
    } else if sidecar_tmp.is_none() && txn.remove_sidecar {
        remove_slot_mod_state(directory, slot)?;
    }
    remove_txn_file(directory, slot)?;
    Ok(true)
}

fn read_legacy_v1_readonly(
    directory: &Path,
    slot: usize,
    txn: &LegacyV1Txn,
) -> Result<Option<SlotView>, RuntimeSaveError> {
    let sram_tmp = match &txn.sram_op {
        LegacySramOp::Put(name) => Some(validate_legacy_staged_sibling(
            directory, slot, "sram", name,
        )?),
        LegacySramOp::Remove => None,
    };
    let sidecar_tmp = txn
        .sidecar_tmp
        .as_deref()
        .map(|name| validate_legacy_staged_sibling(directory, slot, "mod_state", name))
        .transpose()?;

    let sram_bytes = match sram_tmp {
        None => return Ok(None),
        Some(tmp) if tmp.try_exists()? => {
            let bytes = fs::read(&tmp)?;
            psiv_core::RetailSlot::validate_staged_image(&bytes, slot)
                .map_err(RuntimeSaveError::Format)?;
            bytes
        }
        Some(_) => match fs::read(sram_path(directory, slot)) {
            Ok(b) => b,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Err(RuntimeSaveError::Io(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "inconsistent legacy v1 journal: staged and live SRAM are both missing",
                )));
            }
            Err(err) => return Err(RuntimeSaveError::Io(err)),
        },
    };
    let sidecar = if let Some(sidecar_tmp) = sidecar_tmp {
        if sidecar_tmp.try_exists()? {
            let text = fs::read_to_string(&sidecar_tmp)?;
            Some(parse_mod_state_str(&text)?)
        } else {
            let existing = read_slot_mod_state(directory, slot)?;
            if existing.is_none() {
                return Err(RuntimeSaveError::Io(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "inconsistent legacy v1 journal: staged and live sidecar are both missing",
                )));
            }
            existing
        }
    } else if txn.remove_sidecar {
        None
    } else {
        read_slot_mod_state(directory, slot)?
    };
    Ok(Some(SlotView {
        sram_bytes,
        sidecar,
    }))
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
    let recovered_legacy = with_legacy_exclusive_lock(&paths, || {
        if let Some(legacy) = try_read_legacy_v1_journal(directory, slot)? {
            return recover_legacy_v1(directory, slot, &legacy);
        }
        Ok(false)
    })?;
    if recovered_legacy {
        return Ok(true);
    }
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
    if has_txn_file(directory, slot) {
        let legacy_view = with_legacy_shared_lock(&paths, || {
            if let Some(legacy) = try_read_legacy_v1_journal(directory, slot)? {
                return Ok(Some(read_legacy_v1_readonly(directory, slot, &legacy)?));
            }
            Ok(None)
        })?;
        if let Some(view) = legacy_view {
            return Ok(view);
        }
    }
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
    if has_txn_file(directory, slot) {
        let _ = with_legacy_exclusive_lock(&paths, || {
            if let Some(legacy) = try_read_legacy_v1_journal(directory, slot)? {
                return recover_legacy_v1(directory, slot, &legacy);
            }
            Ok(false)
        })?;
    }
    let kit_sidecar = sidecar
        .map(ModSaveStateFile::to_kit_state_file)
        .transpose()?;
    match commit_paired(
        &paths,
        sram_bytes,
        kit_sidecar.as_ref(),
        &StateLimits::default(),
    )
    .map_err(map_state_error)?
    {
        CommitOutcome::Committed => {}
        CommitOutcome::CommittedWithWarning(warning) => {
            eprintln!(
                "psiv-runtime: slot {} committed with durability warning: {warning}",
                slot + 1
            );
        }
        _ => {}
    }
    Ok(paths.primary_path())
}

#[cfg(test)]
mod tests {
    use super::*;
    use psiv_data::mods::{stage_slot_mod_state, write_slot_mod_state_atomic};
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

        commit_slot_transaction(&dir, 0, b"SRAM-V2", None).unwrap();
        let view = read_slot_view_readonly(&dir, 0).unwrap().unwrap();
        assert_eq!(view.sram_bytes, b"SRAM-V2");
        assert_eq!(view.sidecar, None);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_v1_interrupted_overwrite_empty_sidecar_rollback_and_spoof_recovery() {
        let dir = psiv_testkit::scratch_dir("save-txn-legacy-v1-recover");
        fs::create_dir_all(&dir).unwrap();

        let live_sram = sram_path(&dir, 0);
        let live_sidecar = slot_mod_state_path(&dir, 0);
        fs::write(&live_sram, b"old-sram").unwrap();
        let old_sidecar = ModSaveStateFile::new(
            BTreeMap::from([("story:old".to_owned(), true)]),
            BTreeMap::new(),
        )
        .unwrap();
        write_slot_mod_state_atomic(&dir, 0, &old_sidecar).unwrap();

        // 1. Interrupted v1 forward journal after SRAM already renamed (sram tmp gone).
        let new_sidecar = ModSaveStateFile::new(
            BTreeMap::from([("story:new".to_owned(), true)]),
            BTreeMap::from([("story:stage".to_owned(), 2)]),
        )
        .unwrap();
        let sidecar_tmp = stage_slot_mod_state(&dir, 0, &new_sidecar).unwrap();
        let sidecar_tmp_name = sidecar_tmp
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .to_owned();
        fs::write(&live_sram, b"new-sram").unwrap();
        fs::write(
            txn_path(&dir, 0),
            format!("v1\nsram=put:.slot_1.sram.tmp.1.0\nsidecar=put:{sidecar_tmp_name}\n"),
        )
        .unwrap();

        let probed = read_slot_view_readonly(&dir, 0).unwrap().unwrap();
        assert_eq!(probed.sram_bytes, b"new-sram");
        assert_eq!(probed.sidecar, Some(new_sidecar.clone()));
        assert!(txn_path(&dir, 0).is_file(), "probe must stay read-only");

        recover_slot_transaction(&dir, 0).unwrap();
        assert!(!txn_path(&dir, 0).exists());
        assert_eq!(read_slot_mod_state(&dir, 0).unwrap(), Some(new_sidecar));

        // 2. Interrupted v1 empty-sidecar save (sidecar=remove) after SRAM renamed.
        fs::write(&live_sram, b"empty-mod-sram").unwrap();
        fs::write(
            txn_path(&dir, 0),
            "v1\nsram=put:.slot_1.sram.tmp.1.1\nsidecar=remove\n",
        )
        .unwrap();
        let probed_empty = read_slot_view_readonly(&dir, 0).unwrap().unwrap();
        assert_eq!(probed_empty.sram_bytes, b"empty-mod-sram");
        assert_eq!(probed_empty.sidecar, None);
        recover_slot_transaction(&dir, 0).unwrap();
        assert!(
            !live_sidecar.exists(),
            "empty-state recovery removes stale sidecar"
        );

        // 3. Rollback v1 journal (sidecar=keep) restores old valid SRAM and preserves sidecar.
        let valid_restored = valid_test_sram(0, 777);
        write_slot_mod_state_atomic(&dir, 0, &old_sidecar).unwrap();
        let rb_tmp = dir.join(".slot_1.sram.tmp.99.7");
        fs::write(&rb_tmp, &valid_restored).unwrap();
        fs::write(
            txn_path(&dir, 0),
            "v1\nsram=put:.slot_1.sram.tmp.99.7\nsidecar=keep\n",
        )
        .unwrap();
        recover_slot_transaction(&dir, 0).unwrap();
        assert_eq!(fs::read(&live_sram).unwrap(), valid_restored);
        assert_eq!(read_slot_mod_state(&dir, 0).unwrap(), Some(old_sidecar));

        // 4. Spoofed sibling filename targeting slot 2 is rejected BEFORE any mutation.
        let slot2 = sram_path(&dir, 1);
        fs::write(&slot2, b"slot-2-untouched").unwrap();
        fs::write(
            txn_path(&dir, 0),
            "v1\nsram=put:slot_2.sram\nsidecar=keep\n",
        )
        .unwrap();
        assert!(read_slot_view_readonly(&dir, 0).is_err());
        assert!(recover_slot_transaction(&dir, 0).is_err());
        assert_eq!(fs::read(&slot2).unwrap(), b"slot-2-untouched");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn failed_sidecar_rename_rolls_back_prior_sram() {
        let dir = psiv_testkit::scratch_dir("save-txn-kit-state-rollback");
        let mut old_flags = BTreeMap::new();
        old_flags.insert("story:old".to_owned(), true);
        let old_sidecar = ModSaveStateFile::new(old_flags, BTreeMap::new()).unwrap();
        commit_slot_transaction(&dir, 0, b"OLD-SRAM", Some(&old_sidecar)).unwrap();

        let sidecar_path = dir.join("slot_1.mod_state.json");
        fs::remove_file(&sidecar_path).unwrap();
        fs::create_dir(&sidecar_path).unwrap();
        fs::write(sidecar_path.join("blocker"), b"x").unwrap();

        let mut new_flags = BTreeMap::new();
        new_flags.insert("story:new".to_owned(), true);
        let new_sidecar = ModSaveStateFile::new(new_flags, BTreeMap::new()).unwrap();
        assert!(commit_slot_transaction(&dir, 0, b"NEW-SRAM", Some(&new_sidecar)).is_err());

        assert_eq!(fs::read(dir.join("slot_1.sram")).unwrap(), b"OLD-SRAM");
        assert!(!has_txn_file(&dir, 0));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_journal_is_reported_as_invalid_data() {
        let dir = psiv_testkit::scratch_dir("save-txn-kit-state-corrupt");
        fs::create_dir_all(&dir).unwrap();
        fs::write(txn_path(&dir, 0), "not a valid journal").unwrap();
        assert!(read_slot_view_readonly(&dir, 0).is_err());
        let err = recover_slot_transaction(&dir, 0).unwrap_err();
        assert!(matches!(
            err,
            RuntimeSaveError::Io(ref io) if io.kind() == std::io::ErrorKind::InvalidData
        ));
        let _ = fs::remove_dir_all(&dir);
    }

    fn valid_test_sram(slot: usize, money: u32) -> Vec<u8> {
        let mut game = psiv_core::GameState::new();
        game.set_money(money);
        let save = psiv_core::RetailSave {
            snapshot: game.snapshot(),
            location: psiv_core::RetailLocation {
                world_index: 0,
                map_index_2: 0x0010,
                map_index: 0x0010,
                char_x: 0x0080,
                char_y: 0x0080,
            },
        };
        psiv_core::RetailSlot::encode(&save, slot)
            .unwrap()
            .as_bytes()
            .to_vec()
    }

    #[test]
    fn legacy_v1_corrupt_staged_sidecar_leaves_live_sram_untouched() {
        let dir = psiv_testkit::scratch_dir("save-txn-legacy-v1-corrupt-sidecar");
        fs::create_dir_all(&dir).unwrap();
        let live_sram = sram_path(&dir, 0);
        let live_bytes = valid_test_sram(0, 100);
        let staged_bytes = valid_test_sram(0, 200);
        fs::write(&live_sram, &live_bytes).unwrap();

        let sram_tmp = dir.join(".slot_1.sram.tmp.42.1");
        let sidecar_tmp = dir.join(".slot_1.mod_state.tmp.42.1");
        fs::write(&sram_tmp, &staged_bytes).unwrap();
        fs::write(&sidecar_tmp, b"{ not valid json").unwrap();
        fs::write(
            txn_path(&dir, 0),
            "v1\nsram=put:.slot_1.sram.tmp.42.1\nsidecar=put:.slot_1.mod_state.tmp.42.1\n",
        )
        .unwrap();

        assert!(recover_slot_transaction(&dir, 0).is_err());
        assert_eq!(
            fs::read(&live_sram).unwrap(),
            live_bytes,
            "corrupt staged sidecar must fail before mutating live SRAM"
        );
        assert!(sram_tmp.is_file(), "staged sram must remain unrenamed");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_v1_truncated_staged_sram_and_impossible_journals_leave_live_sram_untouched() {
        let dir = psiv_testkit::scratch_dir("save-txn-legacy-v1-bad-sram");
        fs::create_dir_all(&dir).unwrap();
        let live_sram = sram_path(&dir, 0);
        let live_bytes = valid_test_sram(0, 500);
        fs::write(&live_sram, &live_bytes).unwrap();

        let valid_sidecar = ModSaveStateFile::new(
            BTreeMap::from([("story:ok".to_owned(), true)]),
            BTreeMap::new(),
        )
        .unwrap();
        let sidecar_tmp = stage_slot_mod_state(&dir, 0, &valid_sidecar).unwrap();
        let sidecar_tmp_name = sidecar_tmp.file_name().unwrap().to_str().unwrap();

        // 1. Truncated staged SRAM + valid staged sidecar must fail BEFORE mutating live SRAM.
        let sram_tmp = dir.join(".slot_1.sram.tmp.42.2");
        fs::write(&sram_tmp, b"truncated-sram").unwrap();
        fs::write(
            txn_path(&dir, 0),
            format!("v1\nsram=put:.slot_1.sram.tmp.42.2\nsidecar=put:{sidecar_tmp_name}\n"),
        )
        .unwrap();
        assert!(recover_slot_transaction(&dir, 0).is_err());
        assert_eq!(
            fs::read(&live_sram).unwrap(),
            live_bytes,
            "truncated staged SRAM must not overwrite live SRAM"
        );
        assert!(
            !slot_mod_state_path(&dir, 0).exists(),
            "sidecar must not be promoted when staged SRAM is invalid"
        );

        // 2. Legitimately erased staged SRAM (valid header + zeroed payload) is accepted.
        let erased = psiv_core::RetailSlot::erase_physical_payload(&live_bytes, 0).unwrap();
        fs::write(&sram_tmp, erased.as_bytes()).unwrap();
        fs::write(
            txn_path(&dir, 0),
            "v1\nsram=put:.slot_1.sram.tmp.42.2\nsidecar=remove\n",
        )
        .unwrap();
        recover_slot_transaction(&dir, 0).unwrap();
        assert_eq!(fs::read(&live_sram).unwrap(), erased.as_bytes());

        // 3. Impossible journal (`sram=remove` + `sidecar=keep`) is rejected.
        fs::write(&live_sram, &live_bytes).unwrap();
        fs::write(txn_path(&dir, 0), "v1\nsram=remove\nsidecar=keep\n").unwrap();
        assert!(recover_slot_transaction(&dir, 0).is_err());
        assert_eq!(fs::read(&live_sram).unwrap(), live_bytes);

        // 4. Missing both staged and live SRAM is rejected as inconsistent.
        fs::remove_file(&live_sram).unwrap();
        fs::write(
            txn_path(&dir, 0),
            "v1\nsram=put:.slot_1.sram.tmp.99.9\nsidecar=remove\n",
        )
        .unwrap();
        assert!(recover_slot_transaction(&dir, 0).is_err());
        assert!(read_slot_view_readonly(&dir, 0).is_err());

        let _ = fs::remove_dir_all(&dir);
    }
}
