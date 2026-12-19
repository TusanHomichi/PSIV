//! Heavy-run lock grant and priority-queue admission.
//!
//! This Linux-only module owns:
//! - On-disk queue serialization (`<lock>.queue/<rank>-<seq>-<pid>-<class>`
//!   under `<lock>.mutex`), FIFO arrival fairness, priority/gate ranks, and
//!   dead-waiter pruning ([`queue`]).
//! - Exclusive vs shared main-lock grants, capture slot caps (`<lock>.captureN`),
//!   shared memory budgets (`<lock>.unitN`), no-budget class files
//!   (`<lock>.classN`), and cap-mismatch refusal ([`grant`]).
//! - High-level `own` / `wait` / `retry` / `release` admission primitives
//!   ([`try_own_or_wait`], [`Waiter`], [`Grant`]) that accept external holder
//!   facts via [`HolderObservation`] instead of scanning `/proc`.

pub mod config;
mod flock;
pub mod grant;
pub mod queue;

#[cfg(test)]
mod tests;

pub use config::{
    CAPTURE_FILE_KIND, CAPTURE_SLOTS_ENV, CLASS_FILE_KIND, ConfigError, DEFAULT_CAPTURE_SLOTS,
    HEAVY_LOCK_NAME, LockClass, MAX_CLASS_UNITS, MainLockMode, NO_BUDGET, QueueRank, RecordedFile,
    ResourceKind, UNIT_FILE_KIND, UNIT_MB, UNITS_ENV, mutex_path, numbered_path,
    parse_capture_slots, parse_lock_units, parse_numbered_index, parse_recorded_text, queue_dir,
    read_recorded, suffixed_path,
};
pub use grant::{
    Grant, Need, SlotCapMismatch, TakenResources, check_cap, take_class_file, take_files, try_grant,
};
pub use queue::{LockedQueue, Queue, QueueEntry, QueueEntryInfo, QueuePosition};

use std::fmt;
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};

/// External holder facts discovered by the flock-discovery layer and passed
/// into admission without coupling this module to `/proc` reads.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HolderObservation {
    /// Whether this process itself already holds a flock on the lock file
    /// (for example after being exec'd under raw `flock(1)`).
    pub held_by_self: bool,
    /// PID of an unmarked ancestor holding the lock file, if observed.
    pub raw_flock_parent: Option<u32>,
}

/// Errors produced by heavy-lock grant and queue admission.
#[derive(Debug)]
pub enum AdmissionError {
    /// Another holder holds a slot or unit file with a conflicting cap.
    CapMismatch(SlotCapMismatch),
    /// An unmarked ancestor (or this process itself under raw `flock(1)`)
    /// already holds the lock file.
    HeldByParent(u32),
    /// A live waiter's queue entry disappeared unexpectedly before it left.
    QueueEntryMissing(String),
    /// Underlying OS or filesystem failure.
    Io(io::Error),
}

impl fmt::Display for AdmissionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::CapMismatch(mismatch) => mismatch.fmt(f),
            Self::HeldByParent(pid) => {
                write!(f, "heavy lock is already held by parent pid {pid}")
            }
            Self::QueueEntryMissing(name) => {
                write!(f, "queue entry {name} disappeared while waiting")
            }
            Self::Io(err) => err.fmt(f),
        }
    }
}

impl std::error::Error for AdmissionError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::CapMismatch(mismatch) => Some(mismatch),
            Self::Io(err) => Some(err),
            Self::HeldByParent(_) | Self::QueueEntryMissing(_) => None,
        }
    }
}

impl From<io::Error> for AdmissionError {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}

impl From<SlotCapMismatch> for AdmissionError {
    fn from(mismatch: SlotCapMismatch) -> Self {
        Self::CapMismatch(mismatch)
    }
}

/// Result of [`try_own_or_wait`]: either immediate ownership or a queued
/// [`Waiter`] positioned in `<lock>.queue/`.
#[derive(Debug)]
pub enum Admission {
    Owned(Grant),
    Waiting(Waiter, QueuePosition),
}

/// Result of a non-blocking [`Waiter::retry`].
#[derive(Debug)]
pub enum RetryOutcome {
    Owned(Grant),
    Waiting(Waiter, QueuePosition),
}

/// Result of [`Waiter::retry_with_head_lock`] when an external kernel blocker
/// already acquired the main lock file for the queue head.
#[derive(Debug)]
pub enum HeadRetryOutcome {
    /// Still head and all slots/units (or class file) were acquired; queue
    /// entry removed under `<lock>.mutex`.
    Owned(Grant),
    /// Still head, but required slots or budget units are not all free yet.
    /// `main` is returned so the head keeps holding it until resources free or
    /// it is displaced.
    ResourcesBusy {
        waiter: Waiter,
        position: QueuePosition,
        main: File,
    },
    /// A higher-rank waiter arrived ahead of this waiter. `main` has already
    /// been closed before returning so the new head is not blocked.
    Displaced(Waiter, QueuePosition),
}

/// Try to own `lock` immediately if no live waiters are queued; otherwise join
/// `<lock>.queue/` at `rank` under `<lock>.mutex`.
///
/// Refuses with [`AdmissionError::HeldByParent`] without joining when
/// `observation` reports an unmarked parent or self-hold.
pub fn try_own_or_wait(
    lock: impl AsRef<Path>,
    need: Need,
    rank: QueueRank,
    observation: HolderObservation,
) -> Result<Admission, AdmissionError> {
    if let Some(parent) = observation.raw_flock_parent {
        return Err(AdmissionError::HeldByParent(parent));
    }
    // A second shared flock can succeed on the same inode. Check raw
    // ownership before the non-blocking grant, even with no queue.
    if observation.held_by_self {
        return Err(AdmissionError::HeldByParent(std::process::id()));
    }
    let lock_path = lock.as_ref().to_path_buf();
    let queue = Queue::open(&lock_path)?;
    let mut locked = queue.lock()?;
    let waiting = locked.entries()?;
    if waiting.is_empty()
        && let Some(grant) = try_grant(&lock_path, &need)?
    {
        return Ok(Admission::Owned(grant));
    }
    let entry = locked.join(rank, need.lock_class, &waiting)?;
    let info = entry.info().clone();
    let updated = locked.entries()?;
    let Some(position) = QueuePosition::of(&updated, &info.name) else {
        let _ = locked.leave(entry);
        return Err(AdmissionError::QueueEntryMissing(info.name));
    };
    drop(locked);
    Ok(Admission::Waiting(
        Waiter {
            lock: lock_path,
            queue,
            need,
            info,
            entry: Some(entry),
        },
        position,
    ))
}

/// A live queued waiter holding an exclusively flocked entry in `<lock>.queue/`.
///
/// Consumed on ownership (`retry` / `retry_with_head_lock`), explicit
/// cancellation (`release`), or fatal error (parent refusal / cap mismatch),
/// removing the queue entry under `<lock>.mutex` in every normal path.
#[derive(Debug)]
pub struct Waiter {
    lock: PathBuf,
    queue: Queue,
    need: Need,
    info: QueueEntryInfo,
    entry: Option<QueueEntry>,
}

impl Waiter {
    /// Lock file path this waiter is queued for.
    #[must_use]
    pub fn lock_path(&self) -> &Path {
        &self.lock
    }

    /// Resource need this waiter requests upon becoming head.
    #[must_use]
    pub const fn need(&self) -> &Need {
        &self.need
    }

    /// Main lock mode (`Exclusive` or `Shared`) for an external head blocker.
    #[must_use]
    pub const fn main_lock_mode(&self) -> MainLockMode {
        self.need.main_lock_mode()
    }

    /// Parsed metadata of this waiter's queue entry.
    #[must_use]
    pub fn entry(&self) -> &QueueEntryInfo {
        &self.info
    }

    /// Re-check queue position under `<lock>.mutex` and, when at the head,
    /// perform a non-blocking [`try_grant`].
    ///
    /// On [`HolderObservation::raw_flock_parent`] or fatal grant error, leaves
    /// the queue cleanly under `<lock>.mutex` before returning `Err`.
    pub fn retry(mut self, observation: HolderObservation) -> Result<RetryOutcome, AdmissionError> {
        if let Some(parent) = observation.raw_flock_parent {
            self.leave_under_mutex()?;
            return Err(AdmissionError::HeldByParent(parent));
        }
        let mut locked = self.queue.lock()?;
        let waiting = match locked.entries() {
            Ok(waiting) => waiting,
            Err(err) => {
                leave_entry(&mut self.entry, &mut locked);
                return Err(err.into());
            }
        };
        let Some(position) = QueuePosition::of(&waiting, &self.info.name) else {
            leave_entry(&mut self.entry, &mut locked);
            return Err(AdmissionError::QueueEntryMissing(self.info.name.clone()));
        };
        if position.is_head() {
            match try_grant(&self.lock, &self.need) {
                Ok(Some(grant)) => {
                    if let Some(entry) = self.entry.take() {
                        locked.leave(entry)?;
                    }
                    return Ok(RetryOutcome::Owned(grant));
                }
                Ok(None) => {}
                Err(err) => {
                    leave_entry(&mut self.entry, &mut locked);
                    return Err(err);
                }
            }
        }
        drop(locked);
        Ok(RetryOutcome::Waiting(self, position))
    }

    /// Re-check queue position under `<lock>.mutex` with a `main` lock
    /// descriptor already acquired by an external kernel blocker.
    ///
    /// - If displaced from head, closes `main` immediately and returns
    ///   [`HeadRetryOutcome::Displaced`].
    /// - If still head and [`Need::take`] succeeds, removes the queue entry
    ///   under `<lock>.mutex` and returns [`HeadRetryOutcome::Owned`].
    /// - If still head and slots/units are busy, returns `main` inside
    ///   [`HeadRetryOutcome::ResourcesBusy`].
    /// - On parent refusal or cap mismatch, closes `main` and leaves the queue
    ///   under `<lock>.mutex`.
    pub fn retry_with_head_lock(
        mut self,
        observation: HolderObservation,
        main: File,
    ) -> Result<HeadRetryOutcome, AdmissionError> {
        if let Some(parent) = observation.raw_flock_parent {
            drop(main);
            self.leave_under_mutex()?;
            return Err(AdmissionError::HeldByParent(parent));
        }
        let mut locked = self.queue.lock()?;
        let waiting = match locked.entries() {
            Ok(waiting) => waiting,
            Err(err) => {
                drop(main);
                leave_entry(&mut self.entry, &mut locked);
                return Err(err.into());
            }
        };
        let Some(position) = QueuePosition::of(&waiting, &self.info.name) else {
            drop(main);
            leave_entry(&mut self.entry, &mut locked);
            return Err(AdmissionError::QueueEntryMissing(self.info.name.clone()));
        };
        if !position.is_head() {
            drop(main);
            drop(locked);
            return Ok(HeadRetryOutcome::Displaced(self, position));
        }
        match self.need.take(&self.lock) {
            Ok(Some(resources)) => {
                if let Some(entry) = self.entry.take() {
                    locked.leave(entry)?;
                }
                Ok(HeadRetryOutcome::Owned(Grant::from_head(
                    self.lock.clone(),
                    &self.need,
                    main,
                    resources,
                )))
            }
            Ok(None) => {
                drop(locked);
                Ok(HeadRetryOutcome::ResourcesBusy {
                    waiter: self,
                    position,
                    main,
                })
            }
            Err(err) => {
                drop(main);
                leave_entry(&mut self.entry, &mut locked);
                Err(err)
            }
        }
    }

    /// Leave the queue cleanly under `<lock>.mutex` without acquiring the lock.
    pub fn release(mut self) -> io::Result<()> {
        self.leave_under_mutex()
    }

    fn leave_under_mutex(&mut self) -> io::Result<()> {
        if let Some(entry) = self.entry.take() {
            self.queue.leave(entry)?;
        }
        Ok(())
    }
}

fn leave_entry(slot: &mut Option<QueueEntry>, locked: &mut LockedQueue<'_>) {
    if let Some(entry) = slot.take() {
        let _ = locked.leave(entry);
    }
}
