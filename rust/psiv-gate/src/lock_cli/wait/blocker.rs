//! Blocking kernel `flock(2)` waiter for the heavy-lock queue head.
//!
//! The queue head waits in `flock(2)` on a dedicated background thread so the
//! kernel wakes it alongside any raw `flock(1)` waiter when the holder
//! releases, while the main wait loop can still wake periodically to detect
//! displacement, raw-parent refusals, and diagnostic ticks.

use psiv_gate::admission::MainLockMode;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::unix::fs::OpenOptionsExt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const LOCK_FILE_MODE: u32 = 0o644;

/// Injectable blocking flock operation used by [`Blocker::start_with`].
pub(super) type LockFn = Box<dyn FnOnce(&File, MainLockMode) -> io::Result<()> + Send + 'static>;

/// Acquire a blocking `flock(2)` in `mode`, retrying `EINTR`.
pub(super) fn lock_blocking(file: &File, mode: MainLockMode) -> io::Result<()> {
    loop {
        let attempt = match mode {
            MainLockMode::Exclusive => file.lock(),
            MainLockMode::Shared => file.lock_shared(),
        };
        match attempt {
            Ok(()) => return Ok(()),
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        }
    }
}

enum BlockerState {
    Pending { abandoned: bool },
    Ready(io::Result<File>),
    Consumed,
}

struct BlockerShared {
    state: Mutex<BlockerState>,
    condvar: Condvar,
}

/// Background thread blocked in kernel `flock(2)` on its own open file
/// description of the lock file.
///
/// Dropping a `Blocker` abandons it: if the flock already completed, its
/// descriptor is closed immediately; if still blocked, the worker closes the
/// descriptor as soon as `flock(2)` returns.
pub(super) struct Blocker {
    shared: Arc<BlockerShared>,
}

impl Blocker {
    /// Open `lock` and block in `flock(2)` for `mode` on a background thread.
    pub(super) fn start_with(lock: &Path, mode: MainLockMode, lock_fn: LockFn) -> io::Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(LOCK_FILE_MODE)
            .open(lock)?;
        let shared = Arc::new(BlockerShared {
            state: Mutex::new(BlockerState::Pending { abandoned: false }),
            condvar: Condvar::new(),
        });
        let worker_shared = Arc::clone(&shared);
        thread::Builder::new()
            .name("psiv-lock-wait".to_owned())
            .spawn(move || run_blocker(file, mode, lock_fn, &worker_shared))?;
        Ok(Self { shared })
    }

    /// Whether the blocking flock has returned (grant or error) and has not
    /// been consumed or abandoned.
    #[must_use]
    pub(super) fn is_done(&self) -> bool {
        let state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        matches!(*state, BlockerState::Ready(_))
    }

    /// Sleep on the condition variable until the blocking flock finishes or
    /// `timeout` elapses. Returns `true` if a result is ready.
    pub(super) fn wait_timeout(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        while matches!(*state, BlockerState::Pending { abandoned: false }) {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                break;
            };
            let (next, waited) = self
                .shared
                .condvar
                .wait_timeout(state, remaining)
                .unwrap_or_else(|e| e.into_inner());
            state = next;
            if waited.timed_out() {
                break;
            }
        }
        matches!(*state, BlockerState::Ready(_))
    }

    /// Take the completed grant handle or flock error once [`Self::is_done`]
    /// is true.
    pub(super) fn take_ready(&mut self) -> Option<io::Result<File>> {
        let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        if matches!(*state, BlockerState::Ready(_)) {
            match std::mem::replace(&mut *state, BlockerState::Consumed) {
                BlockerState::Ready(result) => Some(result),
                _ => None,
            }
        } else {
            None
        }
    }

    /// Give up the lock handle now (if already acquired) or as soon as
    /// `flock(2)` returns.
    pub(super) fn abandon(self) {
        self.abandon_in_place();
    }

    fn abandon_in_place(&self) {
        let dropped = {
            let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            match &mut *state {
                BlockerState::Pending { abandoned } => {
                    *abandoned = true;
                    None
                }
                BlockerState::Ready(_) => {
                    match std::mem::replace(&mut *state, BlockerState::Consumed) {
                        BlockerState::Ready(result) => Some(result),
                        _ => None,
                    }
                }
                BlockerState::Consumed => None,
            }
        };
        drop(dropped);
    }
}

impl Drop for Blocker {
    fn drop(&mut self) {
        self.abandon_in_place();
    }
}

fn run_blocker(file: File, mode: MainLockMode, lock_fn: LockFn, shared: &BlockerShared) {
    let outcome = catch_unwind(AssertUnwindSafe(|| lock_fn(&file, mode)));
    // Close the file descriptor before waking the waiter on any error so error
    // returns never observe a still-open blocker descriptor.
    let result = match outcome {
        Ok(Ok(())) => Ok(file),
        Ok(Err(err)) => {
            drop(file);
            Err(err)
        }
        Err(_) => {
            drop(file);
            Err(io::Error::other("blocking flock worker panicked"))
        }
    };
    let rejected = {
        let mut state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
        match *state {
            BlockerState::Pending { abandoned: false } => {
                *state = BlockerState::Ready(result);
                shared.condvar.notify_all();
                None
            }
            BlockerState::Pending { abandoned: true }
            | BlockerState::Ready(_)
            | BlockerState::Consumed => {
                *state = BlockerState::Consumed;
                Some(result)
            }
        }
    };
    drop(rejected);
}

#[cfg(test)]
mod tests {
    use super::*;
    use psiv_testkit::scratch_dir;
    use std::fs::TryLockError;
    use std::sync::mpsc;

    fn try_exclusive(path: &Path) -> bool {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(LOCK_FILE_MODE)
            .open(path)
            .unwrap();
        match crate::lock_cli::test_holder::probe_exclusive(&file) {
            Ok(()) => true,
            Err(TryLockError::WouldBlock) => false,
            Err(TryLockError::Error(err)) => panic!("unexpected try_lock error: {err}"),
        }
    }

    #[test]
    fn blocking_flock_wakes_promptly_when_holder_releases() {
        let dir = scratch_dir("wait-blocker-wake");
        let lock = dir.join("heavy.lock");
        let holder = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(LOCK_FILE_MODE)
            .open(&lock)
            .unwrap();
        holder.lock().unwrap();

        let mut blocker =
            Blocker::start_with(&lock, MainLockMode::Exclusive, Box::new(lock_blocking)).unwrap();
        assert!(!blocker.wait_timeout(Duration::from_millis(40)));
        assert!(!blocker.is_done());

        drop(holder);
        assert!(blocker.wait_timeout(Duration::from_secs(2)));
        let granted = blocker.take_ready().unwrap().unwrap();
        assert!(!try_exclusive(&lock), "granted handle must hold LOCK_EX");
        drop(granted);
        assert!(try_exclusive(&lock), "dropping handle must release LOCK_EX");
    }

    #[test]
    fn flock_error_closes_descriptor_before_waking_waiter() {
        let dir = scratch_dir("wait-blocker-enolck");
        let lock = dir.join("heavy.lock");
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();

        let mut blocker = Blocker::start_with(
            &lock,
            MainLockMode::Exclusive,
            Box::new(move |_file, _mode| {
                entered_tx.send(()).unwrap();
                release_rx.recv().unwrap();
                Err(io::Error::from_raw_os_error(37)) // ENOLCK on Linux
            }),
        )
        .unwrap();

        entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        release_tx.send(()).unwrap();
        assert!(blocker.wait_timeout(Duration::from_secs(2)));
        let err = blocker.take_ready().unwrap().unwrap_err();
        assert_eq!(err.raw_os_error(), Some(37));
        assert!(try_exclusive(&lock));
    }

    #[test]
    fn abandon_before_completion_releases_lock_when_worker_finishes() {
        let dir = scratch_dir("wait-blocker-abandon-pending");
        let lock = dir.join("heavy.lock");
        let holder = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(LOCK_FILE_MODE)
            .open(&lock)
            .unwrap();
        holder.lock().unwrap();

        let blocker =
            Blocker::start_with(&lock, MainLockMode::Exclusive, Box::new(lock_blocking)).unwrap();
        assert!(!blocker.wait_timeout(Duration::from_millis(30)));
        blocker.abandon();

        drop(holder);
        let deadline = Instant::now() + Duration::from_secs(2);
        while !try_exclusive(&lock) {
            assert!(
                Instant::now() < deadline,
                "abandoned blocker never released lock"
            );
            thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn abandon_after_completion_releases_lock_immediately() {
        let dir = scratch_dir("wait-blocker-abandon-ready");
        let lock = dir.join("heavy.lock");

        let blocker =
            Blocker::start_with(&lock, MainLockMode::Exclusive, Box::new(lock_blocking)).unwrap();
        assert!(blocker.wait_timeout(Duration::from_secs(2)));
        assert!(!try_exclusive(&lock), "ready blocker must hold LOCK_EX");

        blocker.abandon();
        assert!(
            try_exclusive(&lock),
            "abandoning a completed blocker must close its handle immediately"
        );
    }

    #[test]
    fn worker_panic_surfaces_as_error_instead_of_hanging() {
        let dir = scratch_dir("wait-blocker-panic");
        let lock = dir.join("heavy.lock");

        let mut blocker = Blocker::start_with(
            &lock,
            MainLockMode::Shared,
            Box::new(|_file, _mode| panic!("simulated flock panic")),
        )
        .unwrap();
        assert!(blocker.wait_timeout(Duration::from_secs(2)));
        let err = blocker.take_ready().unwrap().unwrap_err();
        assert!(err.to_string().contains("panicked"), "{err}");
    }
}
