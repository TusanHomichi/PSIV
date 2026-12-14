//! Shared heavy-lock sidecar inventory and per-process lock evidence.
//!
//! Used by both `reservation::status` (advisory reporting) and
//! `reservation`'s nested-ancestor verification so lock-file discovery,
//! device matching, and recorded-class parsing have one source of truth.

use crate::admission::{
    CLASS_FILE_KIND, GODOT_FILE_KIND, LockClass, MAX_CLASS_UNITS, UNIT_FILE_KIND,
    parse_numbered_index, read_recorded,
};
use crate::flock::{DeviceId, HeldLock, ProcEnv};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum NumberedKind {
    Godot,
    Unit,
    Class,
}

#[derive(Debug, Clone)]
pub(super) struct NumberedFile {
    pub(super) kind: NumberedKind,
    pub(super) canonical_index: Option<usize>,
    pub(super) path: PathBuf,
}

#[derive(Debug)]
pub(super) struct LockInventory {
    pub(super) main_inode: u64,
    pub(super) file_devices: BTreeSet<DeviceId>,
    pub(super) dir_devices: BTreeSet<DeviceId>,
    pub(super) numbered: BTreeMap<u64, NumberedFile>,
}

impl LockInventory {
    pub(super) fn scan(env: &ProcEnv, path: &Path) -> io::Result<Self> {
        let main_inode = path.metadata()?.ino();
        Self::scan_with_main_inode(env, path, main_inode)
    }

    pub(super) fn scan_with_main_inode(
        env: &ProcEnv,
        path: &Path,
        main_inode: u64,
    ) -> io::Result<Self> {
        let file_devices = env.file_devices(path)?;
        let dir_devices = env.lock_devices(path)?;
        let name = path
            .file_name()
            .ok_or_else(|| io::Error::other("missing lock file name"))?;
        let dir = path
            .parent()
            .ok_or_else(|| io::Error::other("missing lock directory"))?;
        let mut numbered = BTreeMap::new();
        for entry in fs::read_dir(dir)? {
            let entry = match entry {
                Ok(entry) => entry,
                Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
                Err(err) => return Err(err),
            };
            let file_name = entry.file_name();
            let matched = [
                (NumberedKind::Godot, GODOT_FILE_KIND),
                (NumberedKind::Unit, UNIT_FILE_KIND),
                (NumberedKind::Class, CLASS_FILE_KIND),
            ]
            .into_iter()
            .find_map(|(kind, label)| {
                parse_numbered_index(name, label, &file_name)
                    .map(|index| (kind, parse_canonical_index(index)))
            });
            let Some((kind, canonical_index)) = matched else {
                continue;
            };
            let metadata = match entry.metadata() {
                Ok(metadata) if metadata.is_file() => metadata,
                Ok(_) => continue,
                Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
                Err(err) => return Err(err),
            };
            numbered.insert(
                metadata.ino(),
                NumberedFile {
                    kind,
                    canonical_index,
                    path: entry.path(),
                },
            );
        }
        Ok(Self {
            main_inode,
            file_devices,
            dir_devices,
            numbered,
        })
    }

    #[must_use]
    pub(super) fn sibling_inodes(&self) -> BTreeSet<u64> {
        self.numbered.keys().copied().collect()
    }
}

fn parse_canonical_index(raw: &str) -> Option<usize> {
    if raw.len() > 1 && raw.starts_with('0') {
        return None;
    }
    raw.parse::<usize>().ok()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RecordedSidecar {
    cap: Option<usize>,
    class: Option<LockClass>,
}

fn read_recorded_sidecar(path: &Path) -> Option<RecordedSidecar> {
    let record = read_recorded(path).ok()?;
    let class = record
        .lock_class
        .as_deref()
        .and_then(|label| label.parse::<LockClass>().ok())
        .filter(|label| !label.is_exclusive());
    Some(RecordedSidecar {
        cap: record.cap,
        class,
    })
}

#[derive(Debug, Default)]
pub(super) struct PidEvidence {
    pub(super) main_read: bool,
    pub(super) main_write: bool,
    pub(super) godot_slots_any: bool,
    pub(super) shared_class: Option<LockClass>,
    /// Distinct canonical `.godotN` indices held exclusively (`LOCK_EX`),
    /// grouped by recorded cap (`cap >= 1` and `index < cap`).
    exclusive_godot_slots: BTreeMap<usize, BTreeSet<usize>>,
    /// Distinct canonical `.unitN` indices held exclusively (`LOCK_EX`),
    /// grouped by `(class, cap)` (`cap >= MAX_CLASS_UNITS` and `index < cap`).
    exclusive_units: HashMap<(LockClass, usize), BTreeSet<usize>>,
    /// Non-exclusive classes recorded on canonical `.classN` files held
    /// exclusively (`LOCK_EX`) with no numeric cap (`"none <class>"`).
    exclusive_class_files: HashSet<LockClass>,
}

impl PidEvidence {
    #[must_use]
    pub(super) const fn holds_main(&self) -> bool {
        self.main_read || self.main_write
    }

    #[must_use]
    pub(super) const fn status_label(&self) -> &'static str {
        if self.main_write {
            "exclusive"
        } else if self.godot_slots_any {
            "godot"
        } else if let Some(class) = self.shared_class {
            class.as_str()
        } else {
            "shared"
        }
    }

    /// Whether this single process holds kernel lock evidence satisfying a
    /// nested `outer` reservation (`slots` out of `limit`, and `budget`).
    #[must_use]
    pub(super) fn satisfies_nested(
        &self,
        outer: LockClass,
        slots: usize,
        limit: usize,
        budget: Option<usize>,
    ) -> bool {
        if self.main_write {
            return true;
        }
        if outer.is_exclusive() || !self.main_read {
            return false;
        }
        if outer == LockClass::Godot {
            if slots == 0 || slots > limit {
                return false;
            }
            let held_slots = self
                .exclusive_godot_slots
                .get(&limit)
                .map_or(0, BTreeSet::len);
            if held_slots < slots {
                return false;
            }
        }
        let Some(per_holder) = outer.units_per_holder() else {
            return false;
        };
        let required_units = match outer {
            LockClass::Godot => per_holder.saturating_mul(slots),
            _ => per_holder,
        };
        match budget {
            Some(cap) => self
                .exclusive_units
                .get(&(outer, cap))
                .is_some_and(|indices| indices.len() >= required_units),
            None => {
                self.exclusive_class_files.contains(&outer)
                    || self
                        .exclusive_units
                        .iter()
                        .any(|(&(class, _cap), indices)| {
                            class == outer && indices.len() >= required_units
                        })
            }
        }
    }
}

#[derive(Debug, Default)]
pub(super) struct LockEvidence {
    pub(super) by_pid: BTreeMap<u32, PidEvidence>,
    pub(super) units: BTreeSet<u64>,
}

impl LockEvidence {
    #[must_use]
    pub(super) fn collect(inventory: &LockInventory, held: &[HeldLock]) -> Self {
        let mut evidence = Self::default();
        let mut recorded_cache: BTreeMap<u64, Option<RecordedSidecar>> = BTreeMap::new();

        for lock in held {
            if lock.inode == inventory.main_inode && inventory.file_devices.contains(&lock.device) {
                if let Some(pid) = lock.pid {
                    let entry = evidence.by_pid.entry(pid).or_default();
                    if lock.mode.is_write() {
                        entry.main_write = true;
                    } else {
                        entry.main_read = true;
                    }
                }
                continue;
            }
            let Some(sidecar) = inventory.numbered.get(&lock.inode) else {
                continue;
            };
            if !inventory.dir_devices.contains(&lock.device) {
                continue;
            }
            if sidecar.kind == NumberedKind::Unit {
                evidence.units.insert(lock.inode);
            }
            let Some(pid) = lock.pid else { continue };
            let entry = evidence.by_pid.entry(pid).or_default();
            let recorded = *recorded_cache
                .entry(lock.inode)
                .or_insert_with(|| read_recorded_sidecar(&sidecar.path));

            match sidecar.kind {
                NumberedKind::Godot => {
                    entry.godot_slots_any = true;
                    if lock.mode.is_write()
                        && let Some(index) = sidecar.canonical_index
                        && let Some(rec) = recorded
                        && let Some(cap) = rec.cap
                        && cap >= 1
                        && index < cap
                    {
                        entry
                            .exclusive_godot_slots
                            .entry(cap)
                            .or_default()
                            .insert(index);
                    }
                }
                NumberedKind::Unit => {
                    if let Some(rec) = recorded
                        && let Some(label) = rec.class
                    {
                        entry.shared_class = Some(label);
                        if lock.mode.is_write()
                            && let Some(index) = sidecar.canonical_index
                            && let Some(cap) = rec.cap
                            && cap >= MAX_CLASS_UNITS
                            && index < cap
                        {
                            entry
                                .exclusive_units
                                .entry((label, cap))
                                .or_default()
                                .insert(index);
                        }
                    }
                }
                NumberedKind::Class => {
                    if let Some(rec) = recorded
                        && let Some(label) = rec.class
                    {
                        entry.shared_class = Some(label);
                        if lock.mode.is_write()
                            && sidecar.canonical_index.is_some()
                            && rec.cap.is_none()
                        {
                            entry.exclusive_class_files.insert(label);
                        }
                    }
                }
            }
        }
        evidence
    }
}
