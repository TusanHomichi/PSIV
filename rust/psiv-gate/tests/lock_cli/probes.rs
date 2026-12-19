//! Independent Linux `flock(2)`, sidecar-file, queue, and `/proc/locks` probes.

use crate::harness::{LOCK_CLASSES, wait_until};
use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockState {
    Absent,
    Free,
    HeldShared,
    HeldExclusive,
}

/// Independently probe the Linux `flock(2)` state of `path` using a fresh open
/// file description without creating or modifying `path`.
pub fn probe_lock_state(path: &Path) -> LockState {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return LockState::Absent,
        Err(err) => panic!("open {} for flock probe: {err}", path.display()),
    };
    match file.try_lock() {
        Ok(()) => {
            file.unlock().expect("release advisory probe");
            LockState::Free
        }
        Err(fs::TryLockError::WouldBlock) => match file.try_lock_shared() {
            Ok(()) => {
                file.unlock().expect("release advisory probe");
                LockState::HeldShared
            }
            Err(fs::TryLockError::WouldBlock) => LockState::HeldExclusive,
            Err(fs::TryLockError::Error(err)) => {
                panic!("try_lock_shared {}: {err}", path.display())
            }
        },
        Err(fs::TryLockError::Error(err)) => panic!("try_lock {}: {err}", path.display()),
    }
}

/// A fork in another test thread can share a CLOEXEC descriptor until exec.
/// Wait for the kernel to release both the main lock and all resources.
pub fn assert_released(lock: &Path) {
    wait_until(
        Duration::from_secs(3),
        "descriptor and resource release",
        || {
            (probe_lock_state(lock) == LockState::Free
                && ["class", "unit", "capture"]
                    .iter()
                    .all(|kind| held_numbered_files(lock, kind).is_empty()))
            .then_some(())
        },
    );
}

pub fn is_flock_held(path: &Path) -> bool {
    matches!(
        probe_lock_state(path),
        LockState::HeldShared | LockState::HeldExclusive
    )
}

/// Sorted filenames of currently flocked `<lock>.<kind><digits>` files.
pub fn held_numbered_files(lock: &Path, kind: &str) -> Vec<String> {
    let Some(parent) = lock.parent() else {
        return Vec::new();
    };
    let Some(base) = lock.file_name().and_then(OsStr::to_str) else {
        return Vec::new();
    };
    let prefix = format!("{base}.{kind}");
    let Ok(entries) = fs::read_dir(parent) else {
        return Vec::new();
    };
    let mut held = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(text) = name.to_str() else {
            continue;
        };
        let Some(suffix) = text.strip_prefix(&prefix) else {
            continue;
        };
        if suffix.is_empty() || !suffix.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        if is_flock_held(&entry.path()) {
            held.push(text.to_owned());
        }
    }
    held.sort();
    held
}

pub fn queue_dir(lock: &Path) -> PathBuf {
    let mut os = lock.as_os_str().to_os_string();
    os.push(".queue");
    PathBuf::from(os)
}

pub fn sidecar_path(lock: &Path, suffix: &str) -> PathBuf {
    let mut os = lock.as_os_str().to_os_string();
    os.push(suffix);
    PathBuf::from(os)
}

/// Queue entry files in `<lock>.queue/` that match `<rank>-<seq>-<pid>-<class>`
/// for `pid` and are currently flocked.
pub fn live_queue_entries_for_pid(lock: &Path, pid: u32) -> Vec<PathBuf> {
    let dir = queue_dir(lock);
    let Ok(entries) = fs::read_dir(&dir) else {
        return Vec::new();
    };
    let pid_text = pid.to_string();
    let mut found = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(text) = name.to_str() else {
            continue;
        };
        let parts: Vec<&str> = text.splitn(4, '-').collect();
        if parts.len() == 4
            && parts[2] == pid_text
            && LOCK_CLASSES.contains(&parts[3])
            && is_flock_held(&entry.path())
        {
            found.push(entry.path());
        }
    }
    found.sort();
    found
}

pub fn wait_for_queued(lock: &Path, pid: u32, timeout: Duration) -> PathBuf {
    wait_until(
        timeout,
        &format!("pid {pid} to hold a queue entry under {}", lock.display()),
        || live_queue_entries_for_pid(lock, pid).into_iter().next(),
    )
}

fn linux_major_minor(dev: u64) -> (u64, u64) {
    let major = ((dev >> 8) & 0xfff) | ((dev >> 32) & !0xfff);
    let minor = (dev & 0xff) | ((dev >> 12) & !0xff);
    (major, minor)
}

fn unescape_mount_path(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\'
            && i + 3 < bytes.len()
            && bytes[i + 1..i + 4]
                .iter()
                .all(|b| (b'0'..=b'7').contains(b))
        {
            let val =
                ((bytes[i + 1] - b'0') << 6) | ((bytes[i + 2] - b'0') << 3) | (bytes[i + 3] - b'0');
            out.push(val);
            i += 4;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn lock_devices(lock: &Path) -> HashSet<(u64, u64)> {
    let mut devices = HashSet::new();
    let Ok(real) = fs::canonicalize(lock) else {
        return devices;
    };
    if let Ok(meta) = fs::metadata(&real) {
        devices.insert(linux_major_minor(meta.dev()));
    }
    if let Some(parent) = real.parent()
        && let Ok(meta) = fs::metadata(parent)
    {
        devices.insert(linux_major_minor(meta.dev()));
    }
    if let Ok(mountinfo) = fs::read_to_string("/proc/self/mountinfo") {
        let target = real.to_string_lossy();
        let mut best_len = 0usize;
        let mut best_dev = None;
        for line in mountinfo.lines() {
            let fields: Vec<&str> = line.split(' ').collect();
            if fields.len() < 5 {
                continue;
            }
            let mount_point = unescape_mount_path(fields[4]);
            let trimmed = mount_point.trim_end_matches('/');
            let matches = target == mount_point
                || (trimmed.is_empty() && target.starts_with('/'))
                || (!trimmed.is_empty()
                    && target.starts_with(trimmed)
                    && target.as_bytes().get(trimmed.len()) == Some(&b'/'));
            if matches && mount_point.len() >= best_len {
                best_len = mount_point.len();
                best_dev = Some(fields[2].to_owned());
            }
        }
        if let Some(dev_str) = best_dev
            && let Some((maj, min)) = dev_str.split_once(':')
            && let (Ok(maj), Ok(min)) = (maj.parse::<u64>(), min.parse::<u64>())
        {
            devices.insert((maj, min));
        }
    }
    devices
}

/// PIDs currently blocked in `flock(2)` (`->` lines in `/proc/locks`) on `lock`.
pub fn kernel_waiter_pids(lock: &Path) -> Vec<u32> {
    let Ok(meta) = fs::metadata(lock) else {
        return Vec::new();
    };
    let inode = meta.ino();
    let devices = lock_devices(lock);
    let Ok(text) = fs::read_to_string("/proc/locks") else {
        return Vec::new();
    };
    let mut pids = Vec::new();
    for line in text.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() <= 6 || fields[1] != "->" {
            continue;
        }
        let mut parts = fields[6].split(':');
        let (Some(maj), Some(min), Some(node)) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        let (Ok(maj), Ok(min), Ok(node), Ok(pid)) = (
            u64::from_str_radix(maj, 16),
            u64::from_str_radix(min, 16),
            node.parse::<u64>(),
            fields[5].parse::<u32>(),
        ) else {
            continue;
        };
        if node == inode && devices.contains(&(maj, min)) {
            pids.push(pid);
        }
    }
    pids
}

pub fn wait_for_kernel_waiter(lock: &Path, pid: u32, timeout: Duration) {
    wait_until(
        timeout,
        &format!("pid {pid} to block in /proc/locks on {}", lock.display()),
        || kernel_waiter_pids(lock).contains(&pid).then_some(()),
    );
}

pub fn is_effective_root() -> bool {
    let Ok(status) = fs::read_to_string("/proc/self/status") else {
        return false;
    };
    status.lines().any(|line| {
        line.strip_prefix("Uid:")
            .and_then(|rest| rest.split_whitespace().nth(1))
            == Some("0")
    })
}
