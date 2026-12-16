//! Linux `/proc` filesystem probes for advisory `flock(2)` ownership,
//! ancestor/wrapper detection, and process metadata.
//!
//! Every probe lives on [`ProcEnv`] so callers can run against live `/proc`
//! via [`ProcEnv::live`] or inject synthetic `/proc` fixtures without global
//! state. Errors on admission-relevant reads (`/proc/locks`,
//! `/proc/self/mountinfo`, `/proc/<self>/fdinfo`, ancestor `stat`, non-`NotFound`
//! lock `stat`) propagate as `Err` rather than silently weakening admission.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::{env, fs, io};

use crate::procfs::{self, PROC_ROOT};

use super::parse::{DeviceId, LockMode, ParsedLock, mount_device_from_bytes, parse_lock_lines};

/// Default kernel lock-table path.
pub const PROC_LOCKS_PATH: &str = "/proc/locks";

/// Default process mount table path.
pub const MOUNTINFO_PATH: &str = "/proc/self/mountinfo";

/// Linux `ESRCH` ("No such process") errno value.
const ESRCH: i32 = 3;

/// Where a lock observation originated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LockSource {
    /// Observed via `/proc/<pid>/fdinfo/<fd>` on an open file descriptor.
    Fdinfo,
    /// Observed via `/proc/locks`.
    ProcLocks,
}

/// Policy controlling whether [`ProcEnv::held_locks`] reads `/proc/locks`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ProcLocksRead {
    /// Always read `/proc/locks` in addition to `fdinfo`.
    Always,
    /// Read `/proc/locks` only when `fdinfo` shows no other process holding
    /// the lock file's inode.
    WhenUnseen,
    /// Never read `/proc/locks`; inspect `fdinfo` only.
    Never,
}

/// Whether ancestor queries include the target PID itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AncestorScope {
    /// Include `pid` first, then parents up to root (`raw_flock_parent` before
    /// queueing, or `check-parent`, catching `flock(1)` wrappers that exec'd
    /// or passed an inheritable descriptor).
    IncludeSelf,
    /// Start strictly above `pid` (`ppid` up to root; used by a queued waiter
    /// whose own head handle holds the lock once granted, and by nested
    /// ancestor admission checks).
    ExcludeSelf,
}

/// One observed `flock(2)` holder record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct HeldLock {
    /// Live process holding the lock: the fd-owning PID for
    /// [`LockSource::Fdinfo`], or the kernel `fl_pid` for
    /// [`LockSource::ProcLocks`] (`None` when `/proc/locks` prints `-1`).
    pub pid: Option<u32>,
    /// Kernel `fl_pid` printed in the lock record (original acquirer; may
    /// differ from `pid` for an inherited or orphaned descriptor, or be `None`
    /// when the kernel reports `-1` or fdinfo reports `0`).
    pub lock_pid: Option<u32>,
    pub device: DeviceId,
    pub inode: u64,
    pub mode: LockMode,
    pub source: LockSource,
}

/// An ancestor process confirmed to hold a `flock(2)` on the target lock file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AncestorHolder {
    /// Live ancestor PID holding the lock.
    pub pid: u32,
    /// Kernel `fl_pid` printed in the lock record (may be an exited original
    /// acquirer for an orphaned wrapper, or `None` for `-1`).
    pub lock_pid: Option<u32>,
    pub mode: LockMode,
    pub source: LockSource,
}

/// Configurable `/proc` environment for live queries and synthetic tests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcEnv {
    pub proc_root: PathBuf,
    pub proc_locks: PathBuf,
    pub mountinfo: PathBuf,
    pub self_pid: u32,
}

impl ProcEnv {
    /// Live Linux `/proc` environment for the current process.
    #[must_use]
    pub fn live() -> Self {
        Self {
            proc_root: PathBuf::from(PROC_ROOT),
            proc_locks: PathBuf::from(PROC_LOCKS_PATH),
            mountinfo: PathBuf::from(MOUNTINFO_PATH),
            self_pid: std::process::id(),
        }
    }

    /// Synthetic `/proc` environment rooted at `proc_root` with simulated
    /// current PID `self_pid`.
    #[must_use]
    pub fn synthetic(proc_root: impl Into<PathBuf>, self_pid: u32) -> Self {
        let proc_root = proc_root.into();
        let proc_locks = proc_root.join("locks");
        let mountinfo = proc_root.join("self").join("mountinfo");
        Self {
            proc_root,
            proc_locks,
            mountinfo,
            self_pid,
        }
    }

    /// Override the `/proc/locks` path used by this environment.
    #[must_use]
    pub fn with_proc_locks(mut self, path: impl Into<PathBuf>) -> Self {
        self.proc_locks = path.into();
        self
    }

    /// Override the `mountinfo` path used by this environment.
    #[must_use]
    pub fn with_mountinfo(mut self, path: impl Into<PathBuf>) -> Self {
        self.mountinfo = path.into();
        self
    }

    /// Override the simulated current process ID used by this environment.
    #[must_use]
    pub const fn with_self_pid(mut self, pid: u32) -> Self {
        self.self_pid = pid;
        self
    }

    /// Devices a `/proc` lock line can print for `lock` and sibling files
    /// named after it: its directory's `st_dev` and its mount's superblock
    /// device from `mountinfo`.
    ///
    /// Returns an empty set when the directory does not exist (`NotFound`).
    /// Propagates permission/I/O errors and `mountinfo` read/parse failures.
    pub fn lock_devices(&self, lock: &Path) -> io::Result<BTreeSet<DeviceId>> {
        let abs = absolute_path(lock)?;
        let dir = abs.parent().unwrap_or_else(|| Path::new("/"));
        self.devices_for_path(dir)
    }

    /// Devices a `/proc` lock line can print for `lock`'s own file: its
    /// `st_dev` and the superblock device of the mount holding the file itself
    /// (supporting single-file bind mounts and btrfs subvolumes).
    ///
    /// Returns an empty set when `lock` does not exist (`NotFound`).
    /// Propagates permission/I/O errors and `mountinfo` read/parse failures.
    pub fn file_devices(&self, lock: &Path) -> io::Result<BTreeSet<DeviceId>> {
        self.devices_for_path(lock)
    }

    fn devices_for_path(&self, path: &Path) -> io::Result<BTreeSet<DeviceId>> {
        let resolved = match fs::canonicalize(path) {
            Ok(p) => p,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(BTreeSet::new()),
            Err(err) => return Err(err),
        };
        let meta = match fs::metadata(&resolved) {
            Ok(m) => m,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(BTreeSet::new()),
            Err(err) => return Err(err),
        };
        let mut devices = BTreeSet::new();
        devices.insert(DeviceId::from_raw_dev(stat_dev(&meta)?));
        let mountinfo_bytes = fs::read(&self.mountinfo)?;
        if let Some(mounted) = mount_device_from_bytes(path_bytes(&resolved)?, &mountinfo_bytes)? {
            devices.insert(mounted);
        }
        Ok(devices)
    }

    /// Every advisory `flock(2)` held through a readable descriptor on `lock`
    /// or a file named after it (`readlink` prefix match against resolved
    /// `lock`), read from `<proc_root>/<pid>/fdinfo/<fd>`.
    ///
    /// Never calls `stat` or `open` on any descriptor's target file, so a hung
    /// mount elsewhere cannot stall the scan. Each returned [`HeldLock`]
    /// records the live fd-owning `pid` alongside the kernel's `lock_pid`.
    pub fn fdinfo_locks(&self, lock: &Path) -> io::Result<Vec<HeldLock>> {
        let prefix = realpath_best_effort(lock)?;
        let prefix_bytes = path_bytes(&prefix)?;
        let mut pids = Vec::new();
        for entry in fs::read_dir(&self.proc_root)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(name_str) = name.to_str() else {
                continue;
            };
            if name_str.is_empty() || !name_str.bytes().all(|b| b.is_ascii_digit()) {
                continue;
            }
            if let Ok(pid) = name_str.parse::<u32>()
                && pid > 0
            {
                pids.push(pid);
            }
        }
        pids.sort_unstable();

        let mut held = Vec::new();
        let mut seen = HashSet::new();
        for pid in pids {
            let fd_dir = self.proc_root.join(pid.to_string()).join("fd");
            let fds = match fs::read_dir(&fd_dir) {
                Ok(iter) => iter,
                Err(err) if pid != self.self_pid && is_ignorable_proc_error(&err, true) => {
                    continue;
                }
                Err(err) => return Err(err),
            };
            let fdinfo_dir = self.proc_root.join(pid.to_string()).join("fdinfo");
            for entry in fds {
                let entry = match entry {
                    Ok(e) => e,
                    Err(err) if is_ignorable_proc_error(&err, pid != self.self_pid) => continue,
                    Err(err) => return Err(err),
                };
                let target = match fs::read_link(entry.path()) {
                    Ok(t) => t,
                    Err(err) if is_ignorable_proc_error(&err, pid != self.self_pid) => continue,
                    Err(err) => return Err(err),
                };
                if !path_bytes(&target)?.starts_with(prefix_bytes) {
                    continue;
                }
                let fdinfo_path = fdinfo_dir.join(entry.file_name());
                let bytes = match fs::read(&fdinfo_path) {
                    Ok(b) => b,
                    Err(err) if is_ignorable_proc_error(&err, pid != self.self_pid) => continue,
                    Err(err) => return Err(err),
                };
                for parsed in parse_lock_lines(&bytes, b"lock:", None) {
                    let key = (Some(pid), parsed.device, parsed.inode, parsed.mode);
                    if seen.insert(key) {
                        held.push(HeldLock {
                            pid: Some(pid),
                            lock_pid: parsed.lock_pid,
                            device: parsed.device,
                            inode: parsed.inode,
                            mode: parsed.mode,
                            source: LockSource::Fdinfo,
                        });
                    }
                }
            }
        }
        Ok(held)
    }

    /// Advisory `flock(2)` records held on `lock`'s own `(device, inode)`
    /// through open descriptors of `pid`, read solely from
    /// `<proc_root>/<pid>/fdinfo/*`.
    ///
    /// Matches hard links, single-file bind mounts, btrfs subvolumes,
    /// inherited descriptors, orphaned descriptors (where `fl_pid` is dead),
    /// and cross-namespace `-1` locks without touching any descriptor's target
    /// file or reading `/proc/locks`.
    pub fn held_by_pid(&self, pid: u32, lock: &Path) -> io::Result<Vec<HeldLock>> {
        if pid == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "pid must be non-zero",
            ));
        }
        let Some(inode) = stat_inode_if_exists(lock)? else {
            return Ok(Vec::new());
        };
        let devices = self.file_devices(lock)?;
        self.pid_fdinfo_locks_on(pid, inode, &devices)
    }

    /// Check only a command's immediate parent before a compatible grant.
    /// The kernel can hide another user's descriptors, and a parent can
    /// exit before fdinfo is read. In those cases use the visible lock
    /// owners, as for the queued ancestor scan. A readable fdinfo is
    /// sufficient and also identifies inherited locks with a dead owner.
    pub(crate) fn command_parent_holds(&self, pid: u32, lock: &Path) -> io::Result<bool> {
        // getppid returns zero for a parent outside the PID namespace.
        if pid == 0 {
            return Ok(false);
        }
        let Some(inode) = stat_inode_if_exists(lock)? else {
            return Ok(false);
        };
        let devices = self.file_devices(lock)?;
        match self.pid_fdinfo_locks_on(pid, inode, &devices) {
            Ok(held) => Ok(!held.is_empty()),
            Err(e) if is_ignorable_proc_error(&e, true) => Ok(self
                .kernel_locks_on(inode, &devices)?
                .any(|record| record.lock_pid == Some(pid))),
            Err(e) => Err(e),
        }
    }

    fn kernel_locks_on(
        &self,
        inode: u64,
        devices: &BTreeSet<DeviceId>,
    ) -> io::Result<impl Iterator<Item = ParsedLock>> {
        let bytes = fs::read(&self.proc_locks)?;
        Ok(parse_lock_lines(&bytes, b"", Some(devices))
            .into_iter()
            .filter(move |record| record.inode == inode))
    }

    fn pid_fdinfo_locks_on(
        &self,
        pid: u32,
        inode: u64,
        devices: &BTreeSet<DeviceId>,
    ) -> io::Result<Vec<HeldLock>> {
        self.pid_fdinfo_locks_matching(pid, |dev, ino| ino == inode && devices.contains(&dev))
    }

    fn pid_fdinfo_locks_matching<F>(&self, pid: u32, mut matches: F) -> io::Result<Vec<HeldLock>>
    where
        F: FnMut(DeviceId, u64) -> bool,
    {
        let fdinfo_dir = self.proc_root.join(pid.to_string()).join("fdinfo");
        let mut found = Vec::new();
        let mut seen = HashSet::new();
        for entry in fs::read_dir(&fdinfo_dir)? {
            let entry = match entry {
                Ok(e) => e,
                Err(err) if is_closed_fd_error(&err) => continue,
                Err(err) => return Err(err),
            };
            let bytes = match fs::read(entry.path()) {
                Ok(b) => b,
                Err(err) if is_closed_fd_error(&err) => continue,
                Err(err) => return Err(err),
            };
            for parsed in parse_lock_lines(&bytes, b"lock:", None) {
                if !matches(parsed.device, parsed.inode) {
                    continue;
                }
                let key = (parsed.device, parsed.inode, parsed.mode);
                if seen.insert(key) {
                    found.push(HeldLock {
                        pid: Some(pid),
                        lock_pid: parsed.lock_pid,
                        device: parsed.device,
                        inode: parsed.inode,
                        mode: parsed.mode,
                        source: LockSource::Fdinfo,
                    });
                }
            }
        }
        Ok(found)
    }

    /// Whether this process (`self.self_pid`) holds an advisory `flock(2)` on
    /// `lock`'s file through any open descriptor (under any hard-link name or
    /// inherited/orphaned descriptor).
    ///
    /// Never touches `/proc/self/fd/*` target files and never reads
    /// `/proc/locks`.
    pub fn held_here(&self, lock: &Path) -> io::Result<bool> {
        Ok(!self.held_by_pid(self.self_pid, lock)?.is_empty())
    }

    /// Combined `flock(2)` holders for `lock` and sibling files named after
    /// it, merging `fdinfo` with `/proc/locks` according to `read`.
    ///
    /// - [`ProcLocksRead::Never`]: returns `fdinfo` observations only.
    /// - [`ProcLocksRead::WhenUnseen`]: reads `/proc/locks` only if `fdinfo`
    ///   found no other process (`pid != self.self_pid`) holding `lock`'s
    ///   inode.
    /// - [`ProcLocksRead::Always`]: always reads `/proc/locks`.
    ///
    /// When `/proc/locks` is consulted, any read error propagates as `Err`.
    /// Orphaned locks whose original acquirer exited are attributed to the
    /// live `fdinfo` holder without duplicating the dead `fl_pid`.
    pub fn held_locks(&self, lock: &Path, read: ProcLocksRead) -> io::Result<Vec<HeldLock>> {
        let mut held = self.fdinfo_locks(lock)?;
        if read == ProcLocksRead::Never {
            return Ok(held);
        }
        let lock_inode = stat_inode_if_exists(lock)?;
        let own_devices = if lock_inode.is_some() {
            self.file_devices(lock)?
        } else {
            BTreeSet::new()
        };
        // Directory sidecars share the prefix. Neither a sidecar nor a
        // colliding inode on another mount establishes a visible holder.
        if read == ProcLocksRead::WhenUnseen
            && let Some(inode) = lock_inode
            && held.iter().any(|entry| {
                entry.inode == inode
                    && own_devices.contains(&entry.device)
                    && entry.pid != Some(self.self_pid)
            })
        {
            return Ok(held);
        }
        let dir_devices = self.lock_devices(lock)?;
        let proc_locks_bytes = fs::read(&self.proc_locks)?;

        let mut seen_holders: HashSet<(Option<u32>, DeviceId, u64, LockMode)> = held
            .iter()
            .map(|h| (h.pid, h.device, h.inode, h.mode))
            .collect();
        let fdinfo_by_lock_pid: HashSet<(u32, DeviceId, u64, LockMode)> = held
            .iter()
            .filter_map(|h| h.lock_pid.map(|lp| (lp, h.device, h.inode, h.mode)))
            .collect();

        for parsed in parse_lock_lines(&proc_locks_bytes, b"", None) {
            let device_matches = dir_devices.contains(&parsed.device)
                || (lock_inode == Some(parsed.inode) && own_devices.contains(&parsed.device));
            if !device_matches {
                continue;
            }
            if let Some(lp) = parsed.lock_pid
                && fdinfo_by_lock_pid.contains(&(lp, parsed.device, parsed.inode, parsed.mode))
                && !self.proc_root.join(lp.to_string()).exists()
            {
                // Original acquirer exited while a live orphan still holds the
                // inherited descriptor (already reported via fdinfo above).
                continue;
            }
            let key = (parsed.lock_pid, parsed.device, parsed.inode, parsed.mode);
            if seen_holders.insert(key) {
                held.push(HeldLock {
                    pid: parsed.lock_pid,
                    lock_pid: parsed.lock_pid,
                    device: parsed.device,
                    inode: parsed.inode,
                    mode: parsed.mode,
                    source: LockSource::ProcLocks,
                });
            }
        }
        Ok(held)
    }

    /// Admission-safe ancestor PIDs of `pid` up to root (`ppid == 0`), nearest
    /// first. Errors on unreadable, malformed, missing, or cyclic `stat`
    /// records.
    pub fn ancestor_pids(&self, pid: u32, scope: AncestorScope) -> io::Result<Vec<u32>> {
        procfs::ancestor_chain(
            pid,
            &self.proc_root,
            matches!(scope, AncestorScope::IncludeSelf),
        )
    }

    /// Ancestors of `pid` (selected by `scope`, ordered nearest first) that
    /// hold an advisory `flock(2)` on `lock`.
    ///
    /// Checks each ancestor's `fdinfo` (catching hard links, single-file bind
    /// mounts, btrfs subvolumes, inherited descriptors, and orphaned parent
    /// wrappers whose `fl_pid` exited) and always checks `/proc/locks`
    /// (catching other-user ancestors whose `fdinfo` returns `EACCES`).
    ///
    /// Errors on `stat(lock)` (other than `NotFound`), `mountinfo`, ancestor
    /// chain resolution, own `fdinfo`, or `/proc/locks` propagate as `Err`
    /// instead of silently weakening admission.
    pub fn ancestor_holders(
        &self,
        lock: &Path,
        pid: u32,
        scope: AncestorScope,
    ) -> io::Result<Vec<AncestorHolder>> {
        if pid == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "pid must be non-zero",
            ));
        }
        let Some(inode) = stat_inode_if_exists(lock)? else {
            return Ok(Vec::new());
        };
        let devices = self.file_devices(lock)?;
        let ancestors = self.ancestor_pids(pid, scope)?;
        if ancestors.is_empty() {
            return Ok(Vec::new());
        }

        let mut by_pid_mode: HashMap<(u32, LockMode), AncestorHolder> = HashMap::new();
        for &anc in &ancestors {
            match self.pid_fdinfo_locks_on(anc, inode, &devices) {
                Ok(locks) => {
                    for lock_entry in locks {
                        by_pid_mode
                            .entry((anc, lock_entry.mode))
                            .or_insert(AncestorHolder {
                                pid: anc,
                                lock_pid: lock_entry.lock_pid,
                                mode: lock_entry.mode,
                                source: LockSource::Fdinfo,
                            });
                    }
                }
                Err(err) if anc != self.self_pid && is_ignorable_proc_error(&err, true) => {
                    continue;
                }
                Err(err) => return Err(err),
            }
        }

        let ancestor_set: HashSet<u32> = ancestors.iter().copied().collect();
        for parsed in self.kernel_locks_on(inode, &devices)? {
            if let Some(lp) = parsed.lock_pid
                && ancestor_set.contains(&lp)
            {
                by_pid_mode
                    .entry((lp, parsed.mode))
                    .or_insert(AncestorHolder {
                        pid: lp,
                        lock_pid: Some(lp),
                        mode: parsed.mode,
                        source: LockSource::ProcLocks,
                    });
            }
        }

        let mut ordered = Vec::new();
        for anc in ancestors {
            for mode in [LockMode::Write, LockMode::Read] {
                if let Some(holder) = by_pid_mode.remove(&(anc, mode)) {
                    ordered.push(holder);
                }
            }
        }
        Ok(ordered)
    }

    /// Advisory `flock(2)` records held by ancestors of `pid` (selected by
    /// `scope`) on either the main lock file `(file_devices, main_inode)` or
    /// any numbered sibling inode in `sibling_inodes` on `dir_devices`.
    ///
    /// Reads each ancestor's `/proc/<anc>/fdinfo/*` directly so hard links,
    /// single-file bind mounts, btrfs subvolumes, FD transfers whose `fl_pid`
    /// exited, and cross-PID-namespace descriptors (`fl_pid` `0` or `-1`) are
    /// attributed to the live holding ancestor. Consults `/proc/locks` only
    /// for ancestors whose `fdinfo` returned `PermissionDenied` (such as
    /// another-user ancestors), preventing stale `fl_pid` entries for
    /// descriptors an ancestor handed off and closed from spoofing live
    /// ownership.
    pub fn ancestor_locks_on_targets(
        &self,
        pid: u32,
        scope: AncestorScope,
        main_inode: u64,
        file_devices: &BTreeSet<DeviceId>,
        sibling_inodes: &BTreeSet<u64>,
        dir_devices: &BTreeSet<DeviceId>,
    ) -> io::Result<Vec<HeldLock>> {
        if pid == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "pid must be non-zero",
            ));
        }
        let ancestors = self.ancestor_pids(pid, scope)?;
        if ancestors.is_empty() {
            return Ok(Vec::new());
        }

        let matches = |dev: DeviceId, ino: u64| {
            (ino == main_inode && file_devices.contains(&dev))
                || (sibling_inodes.contains(&ino) && dir_devices.contains(&dev))
        };

        let mut held = Vec::new();
        let mut unreadable = HashSet::new();
        for &anc in &ancestors {
            match self.pid_fdinfo_locks_matching(anc, matches) {
                Ok(locks) => held.extend(locks),
                Err(err)
                    if anc != self.self_pid && err.kind() == io::ErrorKind::PermissionDenied =>
                {
                    unreadable.insert(anc);
                }
                Err(err) if anc != self.self_pid && is_closed_fd_error(&err) => continue,
                Err(err) => return Err(err),
            }
        }

        if !unreadable.is_empty() {
            let proc_locks_bytes = fs::read(&self.proc_locks)?;
            let mut seen = HashSet::new();
            for parsed in parse_lock_lines(&proc_locks_bytes, b"", None) {
                if !matches(parsed.device, parsed.inode) {
                    continue;
                }
                if let Some(lp) = parsed.lock_pid
                    && unreadable.contains(&lp)
                    && seen.insert((lp, parsed.device, parsed.inode, parsed.mode))
                {
                    held.push(HeldLock {
                        pid: Some(lp),
                        lock_pid: Some(lp),
                        device: parsed.device,
                        inode: parsed.inode,
                        mode: parsed.mode,
                        source: LockSource::ProcLocks,
                    });
                }
            }
        }

        Ok(held)
    }

    /// Nearest ancestor (or self, under [`AncestorScope::IncludeSelf`]) of
    /// `self.self_pid` holding a `flock(2)` on `lock`, or `None`.
    pub fn raw_flock_parent(
        &self,
        lock: &Path,
        scope: AncestorScope,
    ) -> io::Result<Option<AncestorHolder>> {
        Ok(self
            .ancestor_holders(lock, self.self_pid, scope)?
            .into_iter()
            .next())
    }

    /// Seconds since `pid` started (`/proc/<pid>/stat` field 22), or `None`.
    #[must_use]
    pub fn process_age(&self, pid: u32) -> Option<f64> {
        procfs::process_age_in(pid, &self.proc_root)
    }

    /// `pid`'s command line joined by spaces, or `"?"` when unreadable.
    #[must_use]
    pub fn cmdline(&self, pid: u32) -> String {
        procfs::cmdline_in(pid, &self.proc_root).unwrap_or_else(|| "?".to_owned())
    }
}

fn is_closed_fd_error(err: &io::Error) -> bool {
    err.kind() == io::ErrorKind::NotFound || err.raw_os_error() == Some(ESRCH)
}

fn is_ignorable_proc_error(err: &io::Error, allow_permission_denied: bool) -> bool {
    is_closed_fd_error(err)
        || (allow_permission_denied && err.kind() == io::ErrorKind::PermissionDenied)
}

fn stat_inode_if_exists(path: &Path) -> io::Result<Option<u64>> {
    match fs::metadata(path) {
        Ok(meta) => Ok(Some(stat_ino(&meta)?)),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err),
    }
}

fn absolute_path(path: &Path) -> io::Result<PathBuf> {
    if path.is_absolute() {
        Ok(path.to_path_buf())
    } else {
        Ok(env::current_dir()?.join(path))
    }
}

/// Resolve symlinks along the deepest existing prefix of `path` so lock paths
/// resolve when the file does not yet exist under an existing parent
/// directory.
fn realpath_best_effort(path: &Path) -> io::Result<PathBuf> {
    match fs::canonicalize(path) {
        Ok(resolved) => return Ok(resolved),
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => return Err(err),
    }
    let abs = normalize_lexical(&absolute_path(path)?);
    let mut probe = abs.as_path();
    let mut tail = Vec::new();
    loop {
        match fs::canonicalize(probe) {
            Ok(mut base) => {
                for segment in tail.into_iter().rev() {
                    base.push(segment);
                }
                return Ok(base);
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                let Some(name) = probe.file_name() else {
                    return Ok(abs);
                };
                tail.push(name.to_os_string());
                match probe.parent() {
                    Some(parent) => probe = parent,
                    None => return Ok(abs),
                }
            }
            Err(err) => return Err(err),
        }
    }
}

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

#[cfg(unix)]
fn stat_dev(meta: &fs::Metadata) -> io::Result<u64> {
    use std::os::unix::fs::MetadataExt;
    Ok(meta.dev())
}

#[cfg(not(unix))]
fn stat_dev(_meta: &fs::Metadata) -> io::Result<u64> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "flock procfs inspection requires Unix",
    ))
}

#[cfg(unix)]
fn stat_ino(meta: &fs::Metadata) -> io::Result<u64> {
    use std::os::unix::fs::MetadataExt;
    Ok(meta.ino())
}

#[cfg(not(unix))]
fn stat_ino(_meta: &fs::Metadata) -> io::Result<u64> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "flock procfs inspection requires Unix",
    ))
}

#[cfg(unix)]
fn path_bytes(path: &Path) -> io::Result<&[u8]> {
    use std::os::unix::ffi::OsStrExt;
    Ok(path.as_os_str().as_bytes())
}

#[cfg(not(unix))]
fn path_bytes(_path: &Path) -> io::Result<&[u8]> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "raw Unix path bytes require Unix",
    ))
}
