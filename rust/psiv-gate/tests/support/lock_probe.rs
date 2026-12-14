//! Independent checks for lock ownership in a threaded test process.

use std::fs::{File, TryLockError};
use std::io;
use std::thread;
use std::time::{Duration, Instant};

// A concurrent fork temporarily duplicates *all* open files, up to exec
// closing CLOEXEC descriptors. Never probe for a final close in that gap.
pub(crate) fn without_fork<T>(body: impl FnOnce() -> T) -> T {
    static SPAWN: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = SPAWN
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    body()
}

pub(crate) fn probe_exclusive(file: &File) -> Result<(), TryLockError> {
    without_fork(|| file.try_lock())
}

/// A descriptor number can be recycled immediately, even in this thread.
/// Check that only our independent probe still refers to this lock file.
pub(crate) fn assert_only_handle(probe: &File) {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::MetadataExt;
    let target = probe.metadata().unwrap();
    let own = probe.as_raw_fd().to_string();
    for entry in std::fs::read_dir("/proc/self/fd").unwrap() {
        let entry = entry.unwrap();
        if entry.file_name() == own.as_str() {
            continue;
        }
        let info = match std::fs::metadata(entry.path()) {
            Ok(info) => info,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => panic!("{}: {e}", entry.path().display()),
        };
        assert_ne!(
            (info.dev(), info.ino()),
            (target.dev(), target.ino()),
            "gate kept a descriptor open at {}",
            entry.path().display()
        );
    }
}

/// Check our descriptor table synchronously at the point of handoff. A
/// concurrent fork or /proc reader can still pin the last file description
/// briefly after close(2), so check kernel exclusion separately.
pub(crate) fn assert_closed(probe: &File) {
    assert_only_handle(probe);
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        match probe_exclusive(probe) {
            Ok(()) => return,
            Err(TryLockError::WouldBlock) if Instant::now() < deadline => thread::yield_now(),
            Err(err) => panic!("gate did not release its lock: {err}"),
        }
    }
}
