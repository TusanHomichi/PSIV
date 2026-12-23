//! Crash-safe two-file transaction helper for `(slot_N.sram, slot_N.mod_state.json)`.
//!
//! Keeps retail `.sram` bytes and the per-slot mod state sidecar mutually
//! consistent across both runtime I/O errors (rolled back in place) and
//! mid-commit crashes/interruptions (deterministically replayed on next
//! load, save, erase, or read-only probe):
//!
//! 1. Stage `slot_N.sram` bytes to an exclusive `create_new` + `sync_all` temp file.
//! 2. Stage `slot_N.mod_state.json` (when non-empty) to an exclusive `create_new` + `sync_all` temp file.
//! 3. Commit a tiny write-ahead journal `.slot_N.txn` via `create_new` + `sync_all` + `rename`.
//! 4. Rename the staged files into place (or remove the sidecar when empty/erased).
//!    If the sidecar step fails at runtime (e.g., sidecar path is a directory or unwritable),
//!    roll back `slot_N.sram` to its prior bytes (or remove if newly created), clean up staged
//!    temps and journal, and return the error.
//! 5. Remove `.slot_N.txn`.

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use psiv_data::mods::{
    ModSaveStateFile, parse_mod_state_str, read_slot_mod_state, remove_slot_mod_state,
    slot_mod_state_path, stage_slot_mod_state,
};

use crate::save::RuntimeSaveError;

/// Write-ahead commit journal for one slot's paired `.sram` + `.mod_state.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SlotTxn {
    sram_op: SramTxnOp,
    sidecar_tmp: Option<String>,
    remove_sidecar: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum SramTxnOp {
    Put(String),
    Remove,
}

impl SlotTxn {
    fn encode(&self) -> String {
        let sram_line = match &self.sram_op {
            SramTxnOp::Put(name) => format!("put:{name}"),
            SramTxnOp::Remove => "remove".to_owned(),
        };
        let sidecar_line = match (&self.sidecar_tmp, self.remove_sidecar) {
            (Some(name), _) => format!("put:{name}"),
            (None, true) => "remove".to_owned(),
            (None, false) => "keep".to_owned(),
        };
        format!("v1\nsram={sram_line}\nsidecar={sidecar_line}\n")
    }

    fn decode(raw: &str) -> std::io::Result<Self> {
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
            SramTxnOp::Remove
        } else if let Some(name) = sram_val.strip_prefix("put:") {
            SramTxnOp::Put(name.to_owned())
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
        Ok(Self {
            sram_op,
            sidecar_tmp,
            remove_sidecar,
        })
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

fn validate_staged_sibling(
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
    Ok(directory.join(name))
}

/// Writes `bytes` to an exclusive `create_new` + `sync_all` sibling file in
/// `directory` and returns its path. Never overwrites a pre-existing file/link.
pub(crate) fn stage_exclusive_bytes(
    directory: &Path,
    prefix: &str,
    bytes: &[u8],
) -> std::io::Result<PathBuf> {
    static NONCE: AtomicU64 = AtomicU64::new(0);
    let pid = std::process::id();
    loop {
        let seq = NONCE.fetch_add(1, Ordering::Relaxed);
        let tmp = directory.join(format!("{prefix}.{pid}.{seq}"));
        match fs::File::create_new(&tmp) {
            Ok(mut file) => {
                let res = file.write_all(bytes).and_then(|()| file.sync_all());
                drop(file);
                if let Err(err) = res {
                    let _ = fs::remove_file(&tmp);
                    return Err(err);
                }
                return Ok(tmp);
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
}

fn write_atomic_bytes(
    path: &Path,
    directory: &Path,
    prefix: &str,
    bytes: &[u8],
) -> std::io::Result<()> {
    let tmp = stage_exclusive_bytes(directory, prefix, bytes)?;
    if let Err(err) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    Ok(())
}

/// Replays any pending `.slot_N.txn` left behind by an interrupted SAVE or
/// ERASE so `slot_N.sram` and `slot_N.mod_state.json` reach a consistent state.
pub(crate) fn recover_slot_transaction(
    directory: &Path,
    slot: usize,
) -> Result<bool, RuntimeSaveError> {
    let journal = txn_path(directory, slot);
    let raw = match fs::read_to_string(&journal) {
        Ok(raw) => raw,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(err) => return Err(RuntimeSaveError::Io(err)),
    };
    let txn = SlotTxn::decode(&raw)?;

    // Validate every staged filename against this slot's exact staging pattern
    // BEFORE performing any filesystem mutation.
    let sram_tmp = match &txn.sram_op {
        SramTxnOp::Put(name) => Some(validate_staged_sibling(directory, slot, "sram", name)?),
        SramTxnOp::Remove => None,
    };
    let sidecar_tmp = txn
        .sidecar_tmp
        .as_deref()
        .map(|name| validate_staged_sibling(directory, slot, "mod_state", name))
        .transpose()?;

    match sram_tmp {
        Some(tmp) => {
            if tmp.try_exists()? {
                fs::rename(&tmp, sram_path(directory, slot))?;
            }
        }
        None => match fs::remove_file(sram_path(directory, slot)) {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(RuntimeSaveError::Io(err)),
        },
    }
    if let Some(sidecar_tmp) = sidecar_tmp {
        if sidecar_tmp.try_exists()? {
            fs::rename(&sidecar_tmp, slot_mod_state_path(directory, slot))?;
        }
    } else if txn.remove_sidecar {
        remove_slot_mod_state(directory, slot)?;
    }
    remove_txn_file(directory, slot).map_err(RuntimeSaveError::Io)?;
    Ok(true)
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
    let journal = txn_path(directory, slot);
    match fs::read_to_string(&journal) {
        Ok(raw) => {
            let txn = SlotTxn::decode(&raw)?;
            let sram_tmp = match &txn.sram_op {
                SramTxnOp::Put(name) => {
                    Some(validate_staged_sibling(directory, slot, "sram", name)?)
                }
                SramTxnOp::Remove => None,
            };
            let sidecar_tmp = txn
                .sidecar_tmp
                .as_deref()
                .map(|name| validate_staged_sibling(directory, slot, "mod_state", name))
                .transpose()?;
            let sram_bytes = match sram_tmp {
                None => return Ok(None),
                Some(tmp) if tmp.try_exists()? => fs::read(&tmp)?,
                Some(_) => match fs::read(sram_path(directory, slot)) {
                    Ok(b) => b,
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                    Err(err) => return Err(RuntimeSaveError::Io(err)),
                },
            };
            let sidecar = if let Some(sidecar_tmp) = sidecar_tmp {
                if sidecar_tmp.try_exists()? {
                    let text = fs::read_to_string(&sidecar_tmp)?;
                    Some(parse_mod_state_str(&text)?)
                } else {
                    read_slot_mod_state(directory, slot)?
                }
            } else if txn.remove_sidecar {
                None
            } else {
                read_slot_mod_state(directory, slot)?
            };
            return Ok(Some(SlotView {
                sram_bytes,
                sidecar,
            }));
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(RuntimeSaveError::Io(err)),
    }

    let sram_bytes = match fs::read(sram_path(directory, slot)) {
        Ok(b) => b,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(RuntimeSaveError::Io(err)),
    };
    let sidecar = read_slot_mod_state(directory, slot)?;
    Ok(Some(SlotView {
        sram_bytes,
        sidecar,
    }))
}

/// Atomically commits `(sram_bytes, sidecar)` for `slot`:
/// - `sidecar = Some(file)` replaces `slot_N.mod_state.json`.
/// - `sidecar = None` removes any existing `slot_N.mod_state.json`.
pub(crate) fn commit_slot_transaction(
    directory: &Path,
    slot: usize,
    sram_bytes: &[u8],
    sidecar: Option<&ModSaveStateFile>,
) -> Result<PathBuf, RuntimeSaveError> {
    fs::create_dir_all(directory)?;
    recover_slot_transaction(directory, slot)?;

    let live_sram = sram_path(directory, slot);
    let prior_sram = match fs::read(&live_sram) {
        Ok(bytes) => Some(bytes),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
        Err(err) => return Err(RuntimeSaveError::Io(err)),
    };

    // 1. Stage both payloads via exclusive create_new + sync_all before mutating live paths.
    let sram_tmp = stage_exclusive_bytes(
        directory,
        &format!(".slot_{}.sram.tmp", slot + 1),
        sram_bytes,
    )?;
    let sidecar_tmp = match sidecar {
        Some(file) => match stage_slot_mod_state(directory, slot, file) {
            Ok(path) => Some(path),
            Err(err) => {
                let _ = fs::remove_file(&sram_tmp);
                return Err(RuntimeSaveError::ModState(err));
            }
        },
        None => None,
    };

    let sram_tmp_name = sram_tmp
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| std::io::Error::other("non-utf8 staged sram filename"))?
        .to_owned();
    let sidecar_tmp_name = match &sidecar_tmp {
        Some(path) => Some(
            path.file_name()
                .and_then(|n| n.to_str())
                .ok_or_else(|| std::io::Error::other("non-utf8 staged sidecar filename"))?
                .to_owned(),
        ),
        None => None,
    };

    // 2. Write the write-ahead journal atomically.
    let journal = txn_path(directory, slot);
    let txn = SlotTxn {
        sram_op: SramTxnOp::Put(sram_tmp_name),
        sidecar_tmp: sidecar_tmp_name,
        remove_sidecar: sidecar.is_none(),
    };
    if let Err(err) = write_atomic_bytes(
        &journal,
        directory,
        &format!(".slot_{}.txn.tmp", slot + 1),
        txn.encode().as_bytes(),
    ) {
        let _ = fs::remove_file(&sram_tmp);
        if let Some(ref tmp) = sidecar_tmp {
            let _ = fs::remove_file(tmp);
        }
        return Err(RuntimeSaveError::Io(err));
    }

    // 3. Apply live SRAM rename.
    if let Err(err) = fs::rename(&sram_tmp, &live_sram) {
        let _ = fs::remove_file(&journal);
        let _ = fs::remove_file(&sram_tmp);
        if let Some(ref tmp) = sidecar_tmp {
            let _ = fs::remove_file(tmp);
        }
        return Err(RuntimeSaveError::Io(err));
    }

    // 4. Apply live sidecar rename or removal.
    //    On failure, atomically replace the journal with a rollback journal
    //    (`sidecar=keep`) BEFORE restoring/removing `live_sram`, so no crash
    //    or journal-deletion error can ever pair restored SRAM with the forward
    //    sidecar directive.
    let sidecar_result = match &sidecar_tmp {
        Some(tmp) => {
            fs::rename(tmp, slot_mod_state_path(directory, slot)).map_err(RuntimeSaveError::Io)
        }
        None => remove_slot_mod_state(directory, slot).map_err(RuntimeSaveError::ModState),
    };
    if let Err(err) = sidecar_result {
        let rollback_staged = match prior_sram {
            Some(old_bytes) => stage_exclusive_bytes(
                directory,
                &format!(".slot_{}.sram.tmp", slot + 1),
                &old_bytes,
            )
            .ok()
            .and_then(|tmp| {
                let name = tmp.file_name()?.to_str()?.to_owned();
                Some((Some(tmp), SramTxnOp::Put(name)))
            }),
            None => Some((None, SramTxnOp::Remove)),
        };
        if let Some((rollback_tmp, rollback_sram_op)) = rollback_staged {
            let rollback_txn = SlotTxn {
                sram_op: rollback_sram_op,
                sidecar_tmp: None,
                remove_sidecar: false,
            };
            if write_atomic_bytes(
                &journal,
                directory,
                &format!(".slot_{}.txn.tmp", slot + 1),
                rollback_txn.encode().as_bytes(),
            )
            .is_ok()
            {
                // Forward journal is now atomically replaced by rollback (`sidecar=keep`);
                // safe to delete unused staged sidecar and apply the SRAM rollback.
                if let Some(ref tmp) = sidecar_tmp {
                    let _ = fs::remove_file(tmp);
                }
                let applied = match rollback_tmp {
                    Some(tmp) => fs::rename(&tmp, &live_sram),
                    None => match fs::remove_file(&live_sram) {
                        Ok(()) => Ok(()),
                        Err(rm_err) if rm_err.kind() == std::io::ErrorKind::NotFound => Ok(()),
                        Err(rm_err) => Err(rm_err),
                    },
                };
                if applied.is_ok() {
                    let _ = fs::remove_file(&journal);
                }
            } else if let Some(tmp) = rollback_tmp {
                let _ = fs::remove_file(tmp);
            }
        }
        return Err(err);
    }

    // 5. Commit complete; remove journal.
    let _ = fs::remove_file(&journal);
    Ok(live_sram)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn interrupted_overwrite_and_empty_save_recover_atomically() {
        let dir = psiv_testkit::scratch_dir("save-txn-recover");
        fs::create_dir_all(&dir).unwrap();

        // Seed an old slot_1.sram + old sidecar.
        let live_sram = sram_path(&dir, 0);
        let live_sidecar = slot_mod_state_path(&dir, 0);
        fs::write(&live_sram, b"old-sram").unwrap();
        let old_sidecar = ModSaveStateFile::new(
            BTreeMap::from([("story:old".to_owned(), true)]),
            BTreeMap::new(),
        )
        .unwrap();
        psiv_data::mods::write_slot_mod_state_atomic(&dir, 0, &old_sidecar).unwrap();

        // Simulate crash right after SRAM rename while journal + staged sidecar still sit on disk.
        let new_sidecar = ModSaveStateFile::new(
            BTreeMap::from([("story:new".to_owned(), true)]),
            BTreeMap::from([("story:stage".to_owned(), 2)]),
        )
        .unwrap();
        let sidecar_tmp = stage_slot_mod_state(&dir, 0, &new_sidecar).unwrap();
        fs::write(&live_sram, b"new-sram").unwrap();
        let txn = SlotTxn {
            sram_op: SramTxnOp::Put(".slot_1.sram.tmp.1.0".to_owned()),
            sidecar_tmp: Some(
                sidecar_tmp
                    .file_name()
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .to_owned(),
            ),
            remove_sidecar: false,
        };
        fs::write(txn_path(&dir, 0), txn.encode()).unwrap();

        // Read-only probe sees the committed new state without mutating disk.
        let probed = read_slot_view_readonly(&dir, 0).unwrap().unwrap();
        assert_eq!(probed.sram_bytes, b"new-sram");
        assert_eq!(probed.sidecar, Some(new_sidecar.clone()));
        assert!(txn_path(&dir, 0).is_file(), "probe must stay read-only");

        // Recovery replays the pending sidecar rename and deletes the journal.
        recover_slot_transaction(&dir, 0).unwrap();
        assert!(!txn_path(&dir, 0).exists());
        assert_eq!(read_slot_mod_state(&dir, 0).unwrap(), Some(new_sidecar));

        // Simulate crash during empty-state save (remove_sidecar = true) after new SRAM written.
        fs::write(&live_sram, b"empty-mod-sram").unwrap();
        let empty_txn = SlotTxn {
            sram_op: SramTxnOp::Put(".slot_1.sram.tmp.1.1".to_owned()),
            sidecar_tmp: None,
            remove_sidecar: true,
        };
        fs::write(txn_path(&dir, 0), empty_txn.encode()).unwrap();
        let probed_empty = read_slot_view_readonly(&dir, 0).unwrap().unwrap();
        assert_eq!(probed_empty.sidecar, None);
        recover_slot_transaction(&dir, 0).unwrap();
        assert!(
            !live_sidecar.exists(),
            "empty-state recovery removes stale sidecar"
        );

        // Runtime rollback: blocking sidecar path with a directory leaves prior SRAM intact.
        fs::write(&live_sram, b"prior-sram").unwrap();
        fs::create_dir(&live_sidecar).unwrap();
        let res = commit_slot_transaction(&dir, 0, b"blocked-sram", None);
        assert!(res.is_err(), "removing directory as sidecar file must fail");
        assert_eq!(fs::read(&live_sram).unwrap(), b"prior-sram");
        assert!(!txn_path(&dir, 0).exists());
        fs::remove_dir(&live_sidecar).unwrap();

        // Rollback journal recovery (sidecar=keep): crash after rollback journal commit
        // restores old SRAM without touching the existing sidecar.
        psiv_data::mods::write_slot_mod_state_atomic(&dir, 0, &old_sidecar).unwrap();
        let rb_tmp = stage_exclusive_bytes(&dir, ".slot_1.sram.tmp", b"restored-sram").unwrap();
        let rb_txn = SlotTxn {
            sram_op: SramTxnOp::Put(rb_tmp.file_name().unwrap().to_str().unwrap().to_owned()),
            sidecar_tmp: None,
            remove_sidecar: false,
        };
        fs::write(txn_path(&dir, 0), rb_txn.encode()).unwrap();
        recover_slot_transaction(&dir, 0).unwrap();
        assert_eq!(fs::read(&live_sram).unwrap(), b"restored-sram");
        assert_eq!(read_slot_mod_state(&dir, 0).unwrap(), Some(old_sidecar));

        // Spoofed sibling filename targeting slot 2 is rejected BEFORE any mutation.
        let slot2 = sram_path(&dir, 1);
        fs::write(&slot2, b"slot-2-untouched").unwrap();
        let spoof = SlotTxn {
            sram_op: SramTxnOp::Put("slot_2.sram".to_owned()),
            sidecar_tmp: None,
            remove_sidecar: false,
        };
        fs::write(txn_path(&dir, 0), spoof.encode()).unwrap();
        assert!(read_slot_view_readonly(&dir, 0).is_err());
        assert!(recover_slot_transaction(&dir, 0).is_err());
        assert_eq!(fs::read(&slot2).unwrap(), b"slot-2-untouched");

        // Corrupt journal is rejected by read_slot_view_readonly rather than silently falling back.
        fs::write(txn_path(&dir, 0), "corrupt-journal\n").unwrap();
        assert!(read_slot_view_readonly(&dir, 0).is_err());
        assert!(recover_slot_transaction(&dir, 0).is_err());

        let _ = fs::remove_dir_all(&dir);
    }
}
