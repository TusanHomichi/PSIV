//! Linux advisory `flock(2)` ownership, device/mount matching, and
//! admission-safe ancestor detection.
//!
//! # Architecture
//! - [`parse`]: pure byte-level parsers for `/proc/locks`,
//!   `/proc/<pid>/fdinfo/<fd>`, and `/proc/self/mountinfo` (including octal
//!   path escapes, raw non-UTF-8 bytes, and unescaped control whitespace).
//! - [`probe`]: [`ProcEnv`] probes that combine `fdinfo`, `/proc/locks`,
//!   `mountinfo`, and [`crate::procfs`] ancestor/metadata readers.
//!
//! # Admission error policy
//! Admission-relevant probes return `io::Result` and propagate failures on
//! `/proc/locks`, `/proc/self/mountinfo`, `/proc/<self>/fdinfo`, ancestor
//! `/proc/<pid>/stat` walks (including cycles and malformed records), and
//! non-`NotFound` `stat(lock)` errors rather than silently returning `false`,
//! `None`, or an empty list.

pub mod parse;
pub mod probe;

use std::collections::BTreeSet;
use std::io;
use std::path::Path;

pub use parse::{
    DeviceId, LockMode, ParsedLock, mount_device_from_bytes, parse_lock_lines, parse_waiter_lines,
    unescape_mountinfo_path,
};
pub use probe::{
    AncestorHolder, AncestorScope, HeldLock, LockSource, MOUNTINFO_PATH, PROC_LOCKS_PATH, ProcEnv,
    ProcLocksRead,
};

/// Devices a `/proc` lock line can name for `lock` and sibling files named
/// after it (its directory's `st_dev` and mount superblock device).
pub fn lock_devices(lock: &Path) -> io::Result<BTreeSet<DeviceId>> {
    ProcEnv::live().lock_devices(lock)
}

/// Devices a `/proc` lock line can name for `lock`'s own file (its `st_dev`
/// and its own mount superblock device, supporting single-file bind mounts and
/// btrfs subvolumes).
pub fn file_devices(lock: &Path) -> io::Result<BTreeSet<DeviceId>> {
    ProcEnv::live().file_devices(lock)
}

/// Every advisory `flock(2)` held through a readable descriptor on `lock` or a
/// file named after it, from `/proc/<pid>/fdinfo/<fd>`.
pub fn fdinfo_locks(lock: &Path) -> io::Result<Vec<HeldLock>> {
    ProcEnv::live().fdinfo_locks(lock)
}

/// Advisory `flock(2)` records held on `lock`'s `(device, inode)` by `pid`
/// via `/proc/<pid>/fdinfo/*` (without reading `/proc/locks` or touching any
/// descriptor target file).
pub fn held_by_pid(pid: u32, lock: &Path) -> io::Result<Vec<HeldLock>> {
    ProcEnv::live().held_by_pid(pid, lock)
}

/// Whether the current process holds an advisory `flock(2)` on `lock`'s file
/// through any open descriptor (including hard links, single-file bind mounts,
/// inherited descriptors, and orphaned descriptors).
pub fn held_here(lock: &Path) -> io::Result<bool> {
    ProcEnv::live().held_here(lock)
}

/// Combined `flock(2)` holders for `lock` and sibling files named after it,
/// merging `fdinfo` with `/proc/locks` according to `read`.
pub fn held_locks(lock: &Path, read: ProcLocksRead) -> io::Result<Vec<HeldLock>> {
    ProcEnv::live().held_locks(lock, read)
}

/// Admission-safe ancestor PIDs of `pid` up to root (`ppid == 0`), nearest
/// first.
pub fn ancestor_pids(pid: u32, scope: AncestorScope) -> io::Result<Vec<u32>> {
    ProcEnv::live().ancestor_pids(pid, scope)
}

/// Ancestors of `pid` (selected by `scope`, nearest first) holding an advisory
/// `flock(2)` on `lock`.
pub fn ancestor_holders(
    lock: &Path,
    pid: u32,
    scope: AncestorScope,
) -> io::Result<Vec<AncestorHolder>> {
    ProcEnv::live().ancestor_holders(lock, pid, scope)
}

/// Nearest ancestor (or self, under [`AncestorScope::IncludeSelf`]) of the
/// current process holding an advisory `flock(2)` on `lock`, or `None`.
pub fn raw_flock_parent(lock: &Path, scope: AncestorScope) -> io::Result<Option<AncestorHolder>> {
    ProcEnv::live().raw_flock_parent(lock, scope)
}

/// Seconds since `pid` started (`/proc/<pid>/stat` field 22), or `None`.
#[must_use]
pub fn process_age(pid: u32) -> Option<f64> {
    ProcEnv::live().process_age(pid)
}

/// `pid`'s command line joined by spaces, or `"?"` when unreadable.
#[must_use]
pub fn cmdline(pid: u32) -> String {
    ProcEnv::live().cmdline(pid)
}
