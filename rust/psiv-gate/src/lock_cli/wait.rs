//! Queue-fair heavy-lock acquisition, blocking kernel head wait, async
//! raw-ancestor checks, `PROJ_WAIT_DIR` notices, and bounded wait diagnostics.

mod blocker;
mod parent_check;

#[cfg(test)]
mod tests;

use self::blocker::{Blocker, LockFn, lock_blocking};
use self::parent_check::{
    PARENT_RECHECK_INTERVAL, ParentCheck, ParentProbeFn, live_raw_flock_parent,
};
use psiv_gate::admission::{
    Admission, AdmissionError, Grant, HeadRetryOutcome, HolderObservation as AdmissionObservation,
    Need, Queue, QueuePosition, QueueRank, RetryOutcome, Waiter, try_own_or_wait,
};
use psiv_gate::flock;
use psiv_gate::lock_reporting::{
    BoundedWriter, DEFAULT_REFRESH_INTERVAL, DEFAULT_WAIT_REPORT_INTERVAL, DEFAULT_WRITE_TIMEOUT,
    HeavyWaitReporter, HolderObservation as ReportedHolder, NativeChannel, QueueSummary,
    RUNNER_WAIT_ENV, RunnerWait, Snapshot, WaitRank, heavy_lock_runner_label, waiter_description,
};
use std::env;
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The outer gate lock follows the same EINTR policy as a heavy queue head.
pub(super) fn lock_exclusive(file: &std::fs::File) -> io::Result<()> {
    lock_blocking(file, psiv_gate::admission::MainLockMode::Exclusive)
}

/// Poll interval for queue displacement, async parent-check polling, and
/// shared-resource retries.
const POLL_INTERVAL: Duration = Duration::from_millis(200);
const CANCEL_SLEEP_STEP: Duration = Duration::from_millis(25);

/// Failure modes for cancellable heavy-lock acquisition.
#[derive(Debug)]
pub(crate) enum WaitError {
    Refused(String),
    Cancelled,
}

type HeldHereFn = Box<dyn Fn(&Path) -> io::Result<bool> + Send>;
type BlockerFactoryFn = Box<dyn FnMut() -> LockFn + Send>;
type SnapshotFactoryFn = Box<dyn FnMut(&Path) -> Snapshot<Vec<ReportedHolder>> + Send>;
type RefusalFn = Box<dyn Fn(&Path, u32) -> String + Send>;
type WriterFactoryFn = Box<dyn FnOnce() -> BoundedWriter + Send>;
type ShouldStopFn = Box<dyn Fn() -> bool + Send>;

/// Acquire `path` in `need`'s class and `rank`, preserving queue fairness,
/// blocking kernel `flock(2)` waiting for a contested head, async raw-ancestor
/// detection, `PROJ_WAIT_DIR` runner notices, and bounded diagnostics.
///
/// Preconditions enforced by the caller: `path` is absolute, its parent
/// directory exists, environment caps are validated, and nested-hold handling
/// (`PSIV_HEAVY_LOCK_HELD`) has already run.
pub(crate) fn acquire_with_channel(
    path: &Path,
    need: Need,
    rank: QueueRank,
    channel: NativeChannel,
    should_stop: ShouldStopFn,
) -> Result<Grant, WaitError> {
    let runner_wait_dir = env::var_os(RUNNER_WAIT_ENV)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from);
    let runtime = WaitRuntime {
        poll_interval: POLL_INTERVAL,
        report_interval: DEFAULT_WAIT_REPORT_INTERVAL,
        parent_recheck_interval: PARENT_RECHECK_INTERVAL,
        write_timeout: DEFAULT_WRITE_TIMEOUT,
        runner_wait_dir,
        held_here: Box::new(flock::held_here),
        parent_probe: Box::new(live_raw_flock_parent),
        blocker_lock: Box::new(|| Box::new(lock_blocking)),
        start_holders_snapshot: Box::new(|lock: &Path| {
            let target = lock.to_path_buf();
            Snapshot::new(
                move || super::status::holders(target.as_path()),
                DEFAULT_REFRESH_INTERVAL,
            )
        }),
        refusal: Box::new(super::refusal),
        make_writer: Box::new(move || channel.bounded_writer()),
        should_stop,
    };
    acquire_cancellable(path, need, rank, runtime)
}

pub(super) const fn channel_for(gate: bool) -> NativeChannel {
    if gate {
        NativeChannel::GateWaitStdout
    } else {
        NativeChannel::HeavyWaitStderr
    }
}

struct WaitRuntime {
    poll_interval: Duration,
    report_interval: Duration,
    parent_recheck_interval: Duration,
    write_timeout: Duration,
    runner_wait_dir: Option<PathBuf>,
    held_here: HeldHereFn,
    parent_probe: ParentProbeFn,
    blocker_lock: BlockerFactoryFn,
    start_holders_snapshot: SnapshotFactoryFn,
    refusal: RefusalFn,
    make_writer: WriterFactoryFn,
    should_stop: ShouldStopFn,
}

enum HeadLock {
    /// Not currently waiting in kernel `flock(2)` or holding the main lock.
    None,
    /// Queue head sleeping in kernel `flock(2)` on a background thread.
    Blocking(Blocker),
    /// Queue head holding the main lock file while waiting for shared slots or
    /// budget units to free.
    Held(File),
}

#[cfg(test)]
fn acquire_with(
    path: &Path,
    need: Need,
    rank: QueueRank,
    runtime: WaitRuntime,
) -> Result<Grant, String> {
    acquire_cancellable(path, need, rank, runtime).map_err(|err| match err {
        WaitError::Refused(msg) => msg,
        WaitError::Cancelled => "cancelled".into(),
    })
}

fn acquire_cancellable(
    path: &Path,
    need: Need,
    rank: QueueRank,
    mut runtime: WaitRuntime,
) -> Result<Grant, WaitError> {
    if (runtime.should_stop)() {
        return Err(WaitError::Cancelled);
    }
    // Check own fdinfo only (never `/proc/locks`) so uncontested fast grants
    // never stall on the kernel lock table while self-held locks still refuse
    // without joining the queue.
    let held_by_self =
        (runtime.held_here)(path).map_err(|err| WaitError::Refused(err.to_string()))?;
    let initial = AdmissionObservation {
        held_by_self,
        raw_flock_parent: None,
    };
    let (mut waiter, mut position) = match try_own_or_wait(path, need, rank, initial) {
        Ok(Admission::Owned(grant)) => {
            if (runtime.should_stop)() {
                drop(grant);
                return Err(WaitError::Cancelled);
            }
            return Ok(grant);
        }
        Ok(Admission::Waiting(waiter, position)) => (waiter, position),
        Err(err) => {
            return Err(WaitError::Refused(format_admission_error(
                path,
                err,
                &*runtime.refusal,
            )));
        }
    };

    let _runner_wait = RunnerWait::enter(
        runtime.runner_wait_dir.as_deref(),
        &heavy_lock_runner_label(need.lock_class.as_str()),
    );
    let queue = match Queue::open(path) {
        Ok(queue) => queue,
        Err(err) => {
            let _ = waiter.release();
            return Err(WaitError::Refused(err.to_string()));
        }
    };
    let parent_check = match ParentCheck::start_with(
        path.to_path_buf(),
        runtime.parent_recheck_interval,
        runtime.parent_probe,
    ) {
        Ok(check) => check,
        Err(err) => {
            let _ = waiter.release();
            return Err(WaitError::Refused(err.to_string()));
        }
    };
    let writer = (runtime.make_writer)();
    let began = Instant::now();
    let description = waiter_description(need.lock_class.as_str(), wait_rank(rank));
    let mut start_snapshot = runtime.start_holders_snapshot;
    let snapshot_path = path.to_path_buf();
    let mut reporter = HeavyWaitReporter::new(
        path.to_path_buf(),
        description,
        began,
        runtime.report_interval,
        move || start_snapshot(&snapshot_path),
    );
    let mut head_lock = HeadLock::None;
    let mut initial_turn = true;

    loop {
        if (runtime.should_stop)() {
            return cancel_wait(head_lock, Some(waiter), parent_check, &mut reporter);
        }
        if initial_turn {
            initial_turn = false;
            if position.is_head() {
                match Blocker::start_with(path, waiter.main_lock_mode(), (runtime.blocker_lock)()) {
                    Ok(blocker) => {
                        let done = blocker.is_done();
                        head_lock = HeadLock::Blocking(blocker);
                        if done {
                            continue;
                        }
                    }
                    Err(err) => {
                        return fail_wait(
                            head_lock,
                            Some(waiter),
                            parent_check,
                            &mut reporter,
                            err.to_string(),
                        );
                    }
                }
            }
        } else {
            match parent_check.poll() {
                Ok(Some(parent_pid)) => {
                    let message = (runtime.refusal)(path, parent_pid);
                    return fail_wait(
                        head_lock,
                        Some(waiter),
                        parent_check,
                        &mut reporter,
                        message,
                    );
                }
                Err(err) => {
                    return fail_wait(
                        head_lock,
                        Some(waiter),
                        parent_check,
                        &mut reporter,
                        err.to_string(),
                    );
                }
                Ok(None) => {}
            }

            match std::mem::replace(&mut head_lock, HeadLock::None) {
                HeadLock::Held(main) => {
                    match handle_head_lock(path, waiter, main, &*runtime.refusal) {
                        HeadStep::Granted(grant) => {
                            return finish_grant(
                                head_lock,
                                parent_check,
                                &mut reporter,
                                grant,
                                &*runtime.should_stop,
                            );
                        }
                        HeadStep::Continue {
                            waiter: next_waiter,
                            position: next_pos,
                            head_lock: next_head,
                        } => {
                            waiter = next_waiter;
                            position = next_pos;
                            head_lock = next_head;
                        }
                        HeadStep::Failed(message) => {
                            return fail_wait(
                                head_lock,
                                None,
                                parent_check,
                                &mut reporter,
                                message,
                            );
                        }
                    }
                }
                HeadLock::Blocking(mut blocker) if blocker.is_done() => {
                    let ready = blocker
                        .take_ready()
                        .expect("blocker reported done before take_ready");
                    match ready {
                        Ok(main) => match handle_head_lock(path, waiter, main, &*runtime.refusal) {
                            HeadStep::Granted(grant) => {
                                return finish_grant(
                                    head_lock,
                                    parent_check,
                                    &mut reporter,
                                    grant,
                                    &*runtime.should_stop,
                                );
                            }
                            HeadStep::Continue {
                                waiter: next_waiter,
                                position: next_pos,
                                head_lock: next_head,
                            } => {
                                waiter = next_waiter;
                                position = next_pos;
                                head_lock = next_head;
                            }
                            HeadStep::Failed(message) => {
                                return fail_wait(
                                    head_lock,
                                    None,
                                    parent_check,
                                    &mut reporter,
                                    message,
                                );
                            }
                        },
                        Err(flock_err) => {
                            let displaced_pos = queue
                                .snapshot()
                                .ok()
                                .and_then(|waiting| {
                                    QueuePosition::of(&waiting, &waiter.entry().name)
                                })
                                .filter(|pos| !pos.is_head());
                            if let Some(next_pos) = displaced_pos {
                                position = next_pos;
                            } else {
                                return fail_wait(
                                    head_lock,
                                    Some(waiter),
                                    parent_check,
                                    &mut reporter,
                                    flock_err.to_string(),
                                );
                            }
                        }
                    }
                }
                HeadLock::Blocking(blocker) => match queue.snapshot() {
                    Ok(waiting) => {
                        let Some(next_pos) = QueuePosition::of(&waiting, &waiter.entry().name)
                        else {
                            let name = waiter.entry().name.clone();
                            return fail_wait(
                                HeadLock::Blocking(blocker),
                                Some(waiter),
                                parent_check,
                                &mut reporter,
                                AdmissionError::QueueEntryMissing(name).to_string(),
                            );
                        };
                        position = next_pos;
                        if !position.is_head() {
                            blocker.abandon();
                        } else if blocker.is_done() {
                            head_lock = HeadLock::Blocking(blocker);
                            continue;
                        } else {
                            head_lock = HeadLock::Blocking(blocker);
                        }
                    }
                    Err(err) => {
                        return fail_wait(
                            HeadLock::Blocking(blocker),
                            Some(waiter),
                            parent_check,
                            &mut reporter,
                            err.to_string(),
                        );
                    }
                },
                HeadLock::None => match waiter.retry(AdmissionObservation::default()) {
                    Ok(RetryOutcome::Owned(grant)) => {
                        return finish_grant(
                            head_lock,
                            parent_check,
                            &mut reporter,
                            grant,
                            &*runtime.should_stop,
                        );
                    }
                    Ok(RetryOutcome::Waiting(next_waiter, next_pos)) => {
                        waiter = next_waiter;
                        position = next_pos;
                        if position.is_head() {
                            match Blocker::start_with(
                                path,
                                waiter.main_lock_mode(),
                                (runtime.blocker_lock)(),
                            ) {
                                Ok(blocker) => {
                                    let done = blocker.is_done();
                                    head_lock = HeadLock::Blocking(blocker);
                                    if done {
                                        continue;
                                    }
                                }
                                Err(err) => {
                                    return fail_wait(
                                        head_lock,
                                        Some(waiter),
                                        parent_check,
                                        &mut reporter,
                                        err.to_string(),
                                    );
                                }
                            }
                        }
                    }
                    Err(err) => {
                        let message = format_admission_error(path, err, &*runtime.refusal);
                        return fail_wait(head_lock, None, parent_check, &mut reporter, message);
                    }
                },
            }
        }

        // Formatting and bounded publication always run outside `<lock>.mutex`
        // and consume only completed observations.
        if let Some(line) = reporter.poll(queue_summary(&position), Instant::now()) {
            let _ = writer.write_line_bounded(&line, runtime.write_timeout);
        }

        let wake_by = Instant::now() + runtime.poll_interval;
        while !(runtime.should_stop)() {
            let Some(remaining) = wake_by.checked_duration_since(Instant::now()) else {
                break;
            };
            let step = remaining.min(CANCEL_SLEEP_STEP);
            let ready = match &head_lock {
                HeadLock::Blocking(blocker) => blocker.wait_timeout(step),
                HeadLock::None | HeadLock::Held(_) => parent_check.wait_timeout(step),
            };
            if ready {
                break;
            }
        }
    }
}

enum HeadStep {
    Granted(Grant),
    Continue {
        waiter: Waiter,
        position: QueuePosition,
        head_lock: HeadLock,
    },
    Failed(String),
}

fn handle_head_lock(
    path: &Path,
    waiter: Waiter,
    main: File,
    refusal: &dyn Fn(&Path, u32) -> String,
) -> HeadStep {
    match waiter.retry_with_head_lock(AdmissionObservation::default(), main) {
        Ok(HeadRetryOutcome::Owned(grant)) => HeadStep::Granted(grant),
        Ok(HeadRetryOutcome::ResourcesBusy {
            waiter,
            position,
            main,
        }) => HeadStep::Continue {
            waiter,
            position,
            head_lock: HeadLock::Held(main),
        },
        Ok(HeadRetryOutcome::Displaced(waiter, position)) => HeadStep::Continue {
            waiter,
            position,
            head_lock: HeadLock::None,
        },
        Err(err) => HeadStep::Failed(format_admission_error(path, err, refusal)),
    }
}

fn finish_grant(
    head_lock: HeadLock,
    parent_check: ParentCheck,
    reporter: &mut HeavyWaitReporter,
    grant: Grant,
    should_stop: &dyn Fn() -> bool,
) -> Result<Grant, WaitError> {
    drop(head_lock);
    reporter.close();
    // Do not wait on a slow `/proc/locks` check once the lock is granted.
    drop(parent_check);
    if should_stop() {
        drop(grant);
        return Err(WaitError::Cancelled);
    }
    Ok(grant)
}

fn fail_wait(
    head_lock: HeadLock,
    waiter: Option<Waiter>,
    parent_check: ParentCheck,
    reporter: &mut HeavyWaitReporter,
    message: String,
) -> Result<Grant, WaitError> {
    drop(head_lock);
    if let Some(waiter) = waiter {
        let _ = waiter.release();
    }
    reporter.close();
    drop(parent_check);
    Err(WaitError::Refused(message))
}

fn cancel_wait(
    head_lock: HeadLock,
    waiter: Option<Waiter>,
    parent_check: ParentCheck,
    reporter: &mut HeavyWaitReporter,
) -> Result<Grant, WaitError> {
    drop(head_lock);
    if let Some(waiter) = waiter {
        let _ = waiter.release();
    }
    reporter.close();
    drop(parent_check);
    Err(WaitError::Cancelled)
}

fn format_admission_error(
    path: &Path,
    err: AdmissionError,
    refusal: &dyn Fn(&Path, u32) -> String,
) -> String {
    match err {
        AdmissionError::HeldByParent(pid) => refusal(path, pid),
        other => other.to_string(),
    }
}

const fn wait_rank(rank: QueueRank) -> WaitRank {
    match rank {
        QueueRank::Gate => WaitRank::Gate,
        QueueRank::Priority => WaitRank::Priority,
        QueueRank::Normal => WaitRank::Normal,
    }
}

const fn queue_summary(position: &QueuePosition) -> QueueSummary {
    QueueSummary::new(position.ahead, position.priority_ahead, position.gate_ahead)
}
