//! Native human diagnostic channels (`stderr`/`stdout`), job-runner wait
//! notification (`PROJ_WAIT_DIR`), and wait-loop reporting state machines.

use super::bounded::BoundedWriter;
use super::format::{QueueSummary, gate_wait_line, still_line, wait_line};
use super::observer::HolderObservation;
use super::snapshot::Snapshot;
use super::{DEFAULT_WAIT_REPORT_INTERVAL, RUNNER_WAIT_ENV};
use std::collections::hash_map::RandomState;
use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::hash::{BuildHasher, Hasher};
#[cfg(unix)]
use std::io::Read;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;

/// Monotonic per-process sequence counter distinguishing wait files created by
/// one process.
static RUNNER_WAIT_SEQ: AtomicU64 = AtomicU64::new(0);

/// Human-facing native output channel routing used by PSIV's lock commands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NativeChannel {
    /// Heavy-lock waits and refusals go to `stderr` so wrapped commands'
    /// `stdout` stays clean and `--log` keeps waits live.
    HeavyWaitStderr,
    /// Gate-lock waits go to `stdout`.
    GateWaitStdout,
    /// Heavy-lock `status` census output goes to `stdout`.
    StatusStdout,
}

impl NativeChannel {
    /// Write and flush a single line to the corresponding standard stream.
    pub fn write_line(self, line: &str) -> io::Result<()> {
        match self {
            Self::HeavyWaitStderr => {
                let mut err = io::stderr().lock();
                writeln!(err, "{line}")?;
                err.flush()
            }
            Self::GateWaitStdout | Self::StatusStdout => {
                let mut out = io::stdout().lock();
                writeln!(out, "{line}")?;
                out.flush()
            }
        }
    }

    /// Create a [`BoundedWriter`] backed by this channel's standard stream so a
    /// blocked pipe or terminal cannot wedge the waiter.
    #[must_use]
    pub fn bounded_writer(self) -> BoundedWriter {
        match self {
            Self::HeavyWaitStderr => BoundedWriter::new(io::stderr()),
            Self::GateWaitStdout | Self::StatusStdout => BoundedWriter::new(io::stdout()),
        }
    }
}

/// Whether `env_key` is the runner wait directory variable that gate child
/// commands must not inherit (their internal waits are the gate's own work).
#[must_use]
pub fn is_runner_wait_env(env_key: &OsStr) -> bool {
    env_key == OsStr::new(RUNNER_WAIT_ENV)
}

/// Platform-dependent filesystem and lock operations for [`RunnerWait`],
/// abstracted so tests can deterministically exercise PID-namespace collisions
/// and best-effort I/O failures.
pub trait RunnerWaitOps {
    fn pid(&self) -> u32;
    fn next_seq(&self) -> u64;
    fn random_token(&self) -> [u8; 4];
    fn create_exclusive(&self, path: &Path) -> io::Result<File>;
    fn try_lock_exclusive(&self, file: &File) -> io::Result<()>;
    fn write_all(&self, file: &mut File, bytes: &[u8]) -> io::Result<()>;
    fn unlink(&self, path: &Path) -> io::Result<()>;
}

/// Default production operations for [`RunnerWait`].
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemRunnerWaitOps;

impl RunnerWaitOps for SystemRunnerWaitOps {
    fn pid(&self) -> u32 {
        std::process::id()
    }

    fn next_seq(&self) -> u64 {
        RUNNER_WAIT_SEQ.fetch_add(1, Ordering::Relaxed)
    }

    fn random_token(&self) -> [u8; 4] {
        #[cfg(unix)]
        if let Ok(mut urandom) = File::open("/dev/urandom") {
            let mut bytes = [0u8; 4];
            if urandom.read_exact(&mut bytes).is_ok() {
                return bytes;
            }
        }
        // Fallback when `/dev/urandom` is unavailable or on non-Unix hosts.
        let mut hasher = RandomState::new().build_hasher();
        hasher.write_u32(self.pid());
        hasher.write_u64(RUNNER_WAIT_SEQ.load(Ordering::Relaxed));
        let mixed = hasher.finish();
        (mixed as u32).to_ne_bytes()
    }

    fn create_exclusive(&self, path: &Path) -> io::Result<File> {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        options.mode(0o644);
        options.open(path)
    }

    fn try_lock_exclusive(&self, file: &File) -> io::Result<()> {
        file.try_lock().map_err(|error| match error {
            TryLockError::WouldBlock => {
                io::Error::new(io::ErrorKind::WouldBlock, "runner wait file already locked")
            }
            TryLockError::Error(io_err) => io_err,
        })
    }

    fn write_all(&self, file: &mut File, bytes: &[u8]) -> io::Result<()> {
        file.write_all(bytes)
    }

    fn unlink(&self, path: &Path) -> io::Result<()> {
        fs::remove_file(path)
    }
}

/// RAII guard for a job-runner wait file in `PROJ_WAIT_DIR`.
///
/// While alive, holds one flocked file containing `"{what}\n"` so a job runner
/// pauses its timeout clock. Unlinks the file before closing/unlocking it on
/// drop. All errors are best-effort: missing variables, missing directories,
/// lock/write failures, or unlink failures never stop a wait or hide a wait's
/// own error.
#[must_use = "the runner wait notice ends as soon as this guard drops"]
pub struct RunnerWait<O: RunnerWaitOps = SystemRunnerWaitOps> {
    active: Option<(PathBuf, File)>,
    ops: O,
}

impl RunnerWait<SystemRunnerWaitOps> {
    /// Enter a runner wait using `PROJ_WAIT_DIR` from the process environment.
    ///
    /// Never put a filesystem path in `what`; use [`super::heavy_lock_runner_label`]
    /// or [`super::GATE_LOCK_RUNNER_LABEL`].
    pub fn enter_from_env(what: &str) -> Self {
        let dir = std::env::var_os(RUNNER_WAIT_ENV)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from);
        Self::enter(dir.as_deref(), what)
    }

    /// Enter a runner wait using an explicit optional wait directory.
    pub fn enter(dir: Option<&Path>, what: &str) -> Self {
        Self::enter_with_ops(dir, what, SystemRunnerWaitOps)
    }
}

impl<O: RunnerWaitOps> RunnerWait<O> {
    /// Enter a runner wait using custom [`RunnerWaitOps`].
    pub fn enter_with_ops(dir: Option<&Path>, what: &str, ops: O) -> Self {
        let Some(folder) = dir.filter(|path| !path.as_os_str().is_empty()) else {
            return Self { active: None, ops };
        };
        let token = ops.random_token();
        let filename = format!(
            "psiv-{}-{}-{:02x}{:02x}{:02x}{:02x}",
            ops.pid(),
            ops.next_seq(),
            token[0],
            token[1],
            token[2],
            token[3],
        );
        let path = folder.join(filename);
        let Ok(mut file) = ops.create_exclusive(&path) else {
            // Not our file to remove.
            return Self { active: None, ops };
        };
        let payload = format!("{what}\n");
        if ops.try_lock_exclusive(&file).is_err()
            || ops.write_all(&mut file, payload.as_bytes()).is_err()
        {
            // Best-effort cleanup: unlink before closing so no unheld stub
            // remains when the directory is writable.
            let _ = ops.unlink(&path);
            drop(file);
            return Self { active: None, ops };
        }
        Self {
            active: Some((path, file)),
            ops,
        }
    }

    /// Path of the active wait file, or `None` when inactive.
    #[must_use]
    pub fn path(&self) -> Option<&Path> {
        self.active.as_ref().map(|(path, _)| path.as_path())
    }
}

impl<O: RunnerWaitOps> Drop for RunnerWait<O> {
    fn drop(&mut self) {
        if let Some((path, file)) = self.active.take() {
            // Unlink before releasing the lock/closing the descriptor: if
            // unlink fails, dropping `file` still releases the flock so the
            // runner stops counting the wait immediately.
            let _ = self.ops.unlink(&path);
            drop(file);
        }
    }
}

/// Stateful wait-line and still-waiting-line emitter for a heavy-lock waiter.
///
/// Emits the initial `waiting for ...; holder diagnostics pending; ...` line
/// without starting holder discovery, re-emits `wait_line` whenever queue
/// counts or completed holder observations change (resetting the periodic
/// timer), and starts [`Snapshot`] lazily on the first periodic tick
/// (`report_interval`) to emit `still_line` from completed observations only.
pub struct HeavyWaitReporter {
    lock: PathBuf,
    description: String,
    report_interval: Duration,
    began: Instant,
    reported: Instant,
    shown: Option<String>,
    snapshot: Option<Snapshot<Vec<HolderObservation>>>,
    start_snapshot: Box<dyn FnMut() -> Snapshot<Vec<HolderObservation>>>,
}

impl HeavyWaitReporter {
    /// Construct a reporter starting at `began` with an injectable `Snapshot`
    /// factory.
    #[must_use]
    pub fn new<F>(
        lock: PathBuf,
        description: impl Into<String>,
        began: Instant,
        report_interval: Duration,
        start_snapshot: F,
    ) -> Self
    where
        F: FnMut() -> Snapshot<Vec<HolderObservation>> + 'static,
    {
        Self {
            lock,
            description: description.into(),
            report_interval,
            began,
            reported: began,
            shown: None,
            snapshot: None,
            start_snapshot: Box::new(start_snapshot),
        }
    }

    /// Construct a reporter with the default 60-second periodic interval.
    #[must_use]
    pub fn with_default_interval<F>(
        lock: PathBuf,
        description: impl Into<String>,
        began: Instant,
        start_snapshot: F,
    ) -> Self
    where
        F: FnMut() -> Snapshot<Vec<HolderObservation>> + 'static,
    {
        Self::new(
            lock,
            description,
            began,
            DEFAULT_WAIT_REPORT_INTERVAL,
            start_snapshot,
        )
    }

    /// Evaluate the next diagnostic line to print (if any) at `now`.
    pub fn poll(&mut self, queue: QueueSummary, now: Instant) -> Option<String> {
        let observation = self.snapshot.as_ref().and_then(Snapshot::value);
        let line = wait_line(&self.lock, &self.description, queue, observation.as_deref());
        if self.shown.as_deref() != Some(line.as_str()) {
            self.shown = Some(line.clone());
            self.reported = now;
            return Some(line);
        }
        if now.saturating_duration_since(self.reported) >= self.report_interval {
            let snap = self.snapshot.get_or_insert_with(&mut self.start_snapshot);
            let obs = snap.value();
            self.reported = now;
            return Some(still_line(
                &self.lock,
                Some(now.saturating_duration_since(self.began)),
                obs.as_deref(),
            ));
        }
        None
    }

    /// Whether background holder discovery has been started.
    #[must_use]
    pub fn discovery_started(&self) -> bool {
        self.snapshot.is_some()
    }

    /// Stop background discovery without waiting for an in-flight scan.
    pub fn close(&mut self) {
        if let Some(snapshot) = self.snapshot.as_ref() {
            snapshot.close();
        }
    }

    #[cfg(test)]
    pub(crate) fn snapshot(&self) -> Option<&Snapshot<Vec<HolderObservation>>> {
        self.snapshot.as_ref()
    }
}

impl Drop for HeavyWaitReporter {
    fn drop(&mut self) {
        self.close();
    }
}

/// Stateful wait-line and still-waiting-line emitter for a gate waiting on its
/// lock (`--wait`).
///
/// Emits `gate: waiting for <lock>; holder diagnostics pending` immediately
/// without discovery, then lazily starts [`Snapshot`] and emits `still_line`
/// every `report_interval`.
pub struct GateWaitReporter {
    lock: PathBuf,
    report_interval: Duration,
    began: Instant,
    reported: Instant,
    initial_emitted: bool,
    snapshot: Option<Snapshot<Vec<HolderObservation>>>,
    start_snapshot: Box<dyn FnMut() -> Snapshot<Vec<HolderObservation>>>,
}

impl GateWaitReporter {
    /// Construct a gate wait reporter starting at `began`.
    #[must_use]
    pub fn new<F>(
        lock: PathBuf,
        began: Instant,
        report_interval: Duration,
        start_snapshot: F,
    ) -> Self
    where
        F: FnMut() -> Snapshot<Vec<HolderObservation>> + 'static,
    {
        Self {
            lock,
            report_interval,
            began,
            reported: began,
            initial_emitted: false,
            snapshot: None,
            start_snapshot: Box::new(start_snapshot),
        }
    }

    /// Time left until the next report, accounting for time spent
    /// writing the previous one. The kernel grant wakes the caller sooner.
    #[must_use]
    pub fn until_next_report(&self, now: Instant) -> Duration {
        if self.initial_emitted {
            self.report_interval
                .saturating_sub(now.saturating_duration_since(self.reported))
        } else {
            Duration::ZERO
        }
    }

    /// Evaluate the next gate wait line to print (if any) at `now`.
    pub fn poll(&mut self, now: Instant) -> Option<String> {
        if !self.initial_emitted {
            self.initial_emitted = true;
            self.reported = now;
            return Some(gate_wait_line(&self.lock));
        }
        if self.until_next_report(now).is_zero() {
            let snap = self.snapshot.get_or_insert_with(&mut self.start_snapshot);
            let obs = snap.value();
            self.reported = now;
            return Some(still_line(
                &self.lock,
                Some(now.saturating_duration_since(self.began)),
                obs.as_deref(),
            ));
        }
        None
    }

    /// Whether background holder discovery has been started.
    #[must_use]
    pub fn discovery_started(&self) -> bool {
        self.snapshot.is_some()
    }

    /// Stop background discovery without waiting for an in-flight scan.
    pub fn close(&mut self) {
        if let Some(snapshot) = self.snapshot.as_ref() {
            snapshot.close();
        }
    }

    #[cfg(test)]
    pub(crate) fn snapshot(&self) -> Option<&Snapshot<Vec<HolderObservation>>> {
        self.snapshot.as_ref()
    }
}

impl Drop for GateWaitReporter {
    fn drop(&mut self) {
        self.close();
    }
}
