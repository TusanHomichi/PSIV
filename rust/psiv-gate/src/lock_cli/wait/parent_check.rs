//! Asynchronous raw-`flock(1)` ancestor check for queued waiters.
//!
//! Each check reads `/proc/locks` in addition to ancestor `fdinfo`, which can
//! take seconds under heavy system lock counts (#383). Running it on a
//! background thread lets a queued waiter print its initial line and receive a
//! grant without stalling on `/proc/locks`, while still rechecking every
//! [`PARENT_RECHECK_INTERVAL`]. Neither success nor failure waits for procfs.

use psiv_gate::flock::{self, AncestorScope};
use std::io;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

/// How often a queued waiter rechecks for a raw `flock(1)` ancestor.
pub(super) const PARENT_RECHECK_INTERVAL: Duration = Duration::from_secs(60);

/// Injectable ancestor-lock probe used by [`ParentCheck::start_with`].
pub(super) type ParentProbeFn = Box<dyn FnMut(&Path) -> io::Result<Option<u32>> + Send + 'static>;

/// Live raw-ancestor probe for a queued waiter, excluding the waiter's own
/// process (`AncestorScope::ExcludeSelf`) because its head handle may hold the
/// lock once the kernel grants it.
pub(super) fn live_raw_flock_parent(lock: &Path) -> io::Result<Option<u32>> {
    Ok(flock::raw_flock_parent(lock, AncestorScope::ExcludeSelf)?.map(|holder| holder.pid))
}

struct ParentCheckState {
    stopped: bool,
    outcome: Option<io::Result<u32>>,
}

struct ParentCheckShared {
    state: Mutex<ParentCheckState>,
    condvar: Condvar,
}

/// Background raw-ancestor monitor for a queued waiter.
pub(super) struct ParentCheck {
    shared: Arc<ParentCheckShared>,
}

impl ParentCheck {
    /// Start background ancestor checks immediately and every
    /// `recheck_interval` thereafter until a raw parent is found, an error
    /// occurs, or the check is dropped.
    pub(super) fn start_with(
        lock: PathBuf,
        recheck_interval: Duration,
        probe: ParentProbeFn,
    ) -> io::Result<Self> {
        let shared = Arc::new(ParentCheckShared {
            state: Mutex::new(ParentCheckState {
                stopped: false,
                outcome: None,
            }),
            condvar: Condvar::new(),
        });
        let worker_shared = Arc::clone(&shared);
        thread::Builder::new()
            .name("psiv-lock-parent".to_owned())
            .spawn(move || run_parent_check(lock, recheck_interval, probe, &worker_shared))?;
        Ok(Self { shared })
    }

    /// Non-blocking poll for a detected raw ancestor PID or probe error.
    pub(super) fn poll(&self) -> io::Result<Option<u32>> {
        let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        match state.outcome.as_ref() {
            None => Ok(None),
            Some(Ok(pid)) => Ok(Some(*pid)),
            Some(Err(_)) => match state.outcome.take() {
                Some(Err(err)) => Err(err),
                _ => Ok(None),
            },
        }
    }

    /// Wait up to `timeout` for a raw ancestor or probe error to arrive.
    /// Returns `true` if an outcome is now available.
    pub(super) fn wait_timeout(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        while state.outcome.is_none() && !state.stopped {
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
        state.outcome.is_some()
    }
}

// The observer holds no reservation and may be stalled in a procfs read.
// Signal it to exit after that read, without blocking queue cleanup.
impl Drop for ParentCheck {
    fn drop(&mut self) {
        let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        state.stopped = true;
        self.shared.condvar.notify_all();
    }
}

fn run_parent_check(
    lock: PathBuf,
    recheck_interval: Duration,
    mut probe: ParentProbeFn,
    shared: &ParentCheckShared,
) {
    loop {
        {
            let state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.stopped {
                return;
            }
        }
        let check = match catch_unwind(AssertUnwindSafe(|| probe(&lock))) {
            Ok(result) => result,
            Err(_) => Err(io::Error::other("parent check worker panicked")),
        };
        match check {
            Ok(Some(pid)) => {
                let mut state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
                if state.outcome.is_none() {
                    state.outcome = Some(Ok(pid));
                }
                shared.condvar.notify_all();
                return;
            }
            Err(err) => {
                let mut state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
                if state.outcome.is_none() {
                    state.outcome = Some(Err(err));
                }
                shared.condvar.notify_all();
                return;
            }
            Ok(None) => {}
        }

        let deadline = Instant::now() + recheck_interval;
        let mut state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
        while !state.stopped {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                break;
            };
            let (next, waited) = shared
                .condvar
                .wait_timeout(state, remaining)
                .unwrap_or_else(|e| e.into_inner());
            state = next;
            if waited.timed_out() {
                break;
            }
        }
        if state.stopped {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;

    #[test]
    fn rechecks_periodically_until_parent_appears() {
        let calls = Arc::new(AtomicUsize::new(0));
        let probe_calls = Arc::clone(&calls);
        let check = ParentCheck::start_with(
            PathBuf::from("/tmp/fake.lock"),
            Duration::from_millis(20),
            Box::new(move |_| {
                let n = probe_calls.fetch_add(1, Ordering::SeqCst) + 1;
                if n >= 3 { Ok(Some(4242)) } else { Ok(None) }
            }),
        )
        .unwrap();

        assert!(check.wait_timeout(Duration::from_secs(2)));
        assert_eq!(check.poll().unwrap(), Some(4242));
        assert!(calls.load(Ordering::SeqCst) >= 3);
        drop(check);
    }

    #[test]
    fn propagates_probe_io_errors() {
        let check = ParentCheck::start_with(
            PathBuf::from("/tmp/fake.lock"),
            Duration::from_secs(60),
            Box::new(|_| Err(io::Error::new(io::ErrorKind::PermissionDenied, "no proc"))),
        )
        .unwrap();

        assert!(check.wait_timeout(Duration::from_secs(2)));
        let err = check.poll().unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        drop(check);
    }

    #[test]
    fn stop_without_wait_returns_immediately_even_while_probe_blocks() {
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let check = ParentCheck::start_with(
            PathBuf::from("/tmp/fake.lock"),
            Duration::from_secs(60),
            Box::new(move |_| {
                let _ = entered_tx.send(());
                let _ = release_rx.recv();
                Ok(None)
            }),
        )
        .unwrap();

        entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let start = Instant::now();
        drop(check);
        assert!(
            start.elapsed() < Duration::from_millis(250),
            "dropping the check must not wait on a slow /proc/locks probe"
        );
        let _ = release_tx.send(());
    }
}
