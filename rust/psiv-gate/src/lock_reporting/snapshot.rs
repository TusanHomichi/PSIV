//! Non-blocking background diagnostic snapshots (`Snapshot`).
//!
//! A kernel lock-table or `/proc` read can stall under load. Discovery runs at
//! most once at a time on its own background thread; callers read the latest
//! completed snapshot or report it as pending. Closing stops further scans and
//! suppresses late publication without waiting for an uninterruptible scan.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

struct SnapshotState<T> {
    closed: bool,
    in_flight: bool,
    value: Option<T>,
    finished_at: Option<Instant>,
    active_thread: Option<JoinHandle<()>>,
}

struct Shared<T> {
    state: Mutex<SnapshotState<T>>,
    condvar: Condvar,
    refresh_interval: Duration,
    scan: Arc<dyn Fn() -> Option<T> + Send + Sync>,
    clock: Arc<dyn Fn() -> Instant + Send + Sync>,
}

/// One background observation at a time, refreshed only when requested.
///
/// Starts an initial background scan upon construction and returns `None`
/// while the initial scan is pending or after a scan fails, keeping
/// unavailable diagnostics unknown. Keeps returning the last completed
/// observation while a refresh scan is in flight. Closing suppresses late
/// publication and new scans, and `Drop` closes without waiting for an
/// in-flight scan.
pub struct Snapshot<T: Clone + Send + 'static> {
    shared: Arc<Shared<T>>,
}

impl<T: Clone + Send + 'static> Snapshot<T> {
    /// Start a snapshot using `scan` and the monotonic system clock.
    ///
    /// A scan returning `Err(_)` (or panicking) records `None` so unavailable
    /// diagnostics remain unknown rather than appearing as an empty holder list.
    #[must_use]
    pub fn new<F, E>(scan: F, refresh_interval: Duration) -> Self
    where
        F: Fn() -> Result<T, E> + Send + Sync + 'static,
    {
        Self::with_clock(scan, refresh_interval, Instant::now)
    }

    /// Start a snapshot with an explicit monotonic clock for deterministic
    /// refresh-interval tests.
    #[must_use]
    pub fn with_clock<F, E, C>(scan: F, refresh_interval: Duration, clock: C) -> Self
    where
        F: Fn() -> Result<T, E> + Send + Sync + 'static,
        C: Fn() -> Instant + Send + Sync + 'static,
    {
        let wrapped = move || -> Option<T> { scan().ok() };
        Self::from_option_scan(wrapped, refresh_interval, clock)
    }

    /// Start a snapshot whose scan always yields a value unless it panics.
    #[must_use]
    pub fn new_infallible<F>(scan: F, refresh_interval: Duration) -> Self
    where
        F: Fn() -> T + Send + Sync + 'static,
    {
        Self::from_option_scan(move || Some(scan()), refresh_interval, Instant::now)
    }

    fn from_option_scan<F, C>(scan: F, refresh_interval: Duration, clock: C) -> Self
    where
        F: Fn() -> Option<T> + Send + Sync + 'static,
        C: Fn() -> Instant + Send + Sync + 'static,
    {
        let snapshot = Self {
            shared: Arc::new(Shared {
                state: Mutex::new(SnapshotState {
                    closed: false,
                    in_flight: false,
                    value: None,
                    finished_at: None,
                    active_thread: None,
                }),
                condvar: Condvar::new(),
                refresh_interval,
                scan: Arc::new(scan),
                clock: Arc::new(clock),
            }),
        };
        let _ = snapshot.value();
        snapshot
    }

    /// Return the latest completed observation, triggering a background scan
    /// when open, idle, and past the refresh interval.
    #[must_use]
    pub fn value(&self) -> Option<T> {
        let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.closed {
            return state.value.clone();
        }
        let now = (self.shared.clock)();
        let should_scan = !state.in_flight
            && state.finished_at.is_none_or(|finished| {
                now.saturating_duration_since(finished) >= self.shared.refresh_interval
            });
        if should_scan {
            state.in_flight = true;
            // Drop any completed previous handle before starting a new worker.
            let _ = state.active_thread.take();
            let shared = Arc::clone(&self.shared);
            match thread::Builder::new()
                .name("psiv-lock-diag".to_owned())
                .spawn(move || run_scan(&shared))
            {
                Ok(handle) => {
                    state.active_thread = Some(handle);
                }
                Err(_) => {
                    // Thread creation failure is a diagnostic failure, never a
                    // lock-granting failure.
                    state.value = None;
                    state.finished_at = Some(now);
                    state.in_flight = false;
                    self.shared.condvar.notify_all();
                }
            }
        }
        state.value.clone()
    }

    /// Whether a background discovery scan is currently running.
    #[must_use]
    pub fn is_scanning(&self) -> bool {
        let state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        state.in_flight
    }

    /// Whether discovery has been closed.
    #[must_use]
    pub fn is_closed(&self) -> bool {
        let state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        state.closed
    }

    /// Stop further discovery and suppress late publication without waiting
    /// for an in-flight scan.
    pub fn close(&self) {
        let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        state.closed = true;
        self.shared.condvar.notify_all();
    }

    /// Close discovery and wait for any in-flight scan thread to exit.
    ///
    /// Callers that own a deliberately blocked scan in tests release it before
    /// calling this method; production callers should use [`Self::close`] or
    /// drop the snapshot so an uninterruptible scan never delays shutdown.
    pub fn close_and_wait(&self) {
        let handle = {
            let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            state.closed = true;
            self.shared.condvar.notify_all();
            state.active_thread.take()
        };
        if let Some(handle) = handle {
            let _ = handle.join();
        }
    }

    /// Wait up to `timeout` for any currently running scan to complete.
    /// Returns `true` if no scan is running when it returns.
    #[must_use]
    pub fn wait_for_idle(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        while state.in_flight {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return false;
            };
            let (next, wait_res) = self
                .shared
                .condvar
                .wait_timeout(state, remaining)
                .unwrap_or_else(|e| e.into_inner());
            state = next;
            if wait_res.timed_out() && state.in_flight {
                return false;
            }
        }
        true
    }
}

impl<T: Clone + Send + 'static> Drop for Snapshot<T> {
    fn drop(&mut self) {
        self.close();
    }
}

fn run_scan<T: Clone + Send + 'static>(shared: &Shared<T>) {
    {
        let mut state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.closed {
            state.in_flight = false;
            shared.condvar.notify_all();
            return;
        }
    }

    // Discovery cannot change a kernel lock verdict. A panicking or
    // unavailable scan stays unknown; it must never masquerade as no holder.
    let result: Option<T> = catch_unwind(AssertUnwindSafe(|| (shared.scan)())).unwrap_or_default();

    let finished = (shared.clock)();
    let mut state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
    if !state.closed {
        state.value = result;
    }
    state.finished_at = Some(finished);
    state.in_flight = false;
    shared.condvar.notify_all();
}
