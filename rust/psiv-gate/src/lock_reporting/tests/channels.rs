//! Tests for native vs runner channel semantics (`PROJ_WAIT_DIR` / `RunnerWait`)
//! and wait-loop reporting state machines (`HeavyWaitReporter`, `GateWaitReporter`).

use super::super::*;
use super::{FakeClock, Gate, StubObserver, TEST_WAIT_TIMEOUT};
use psiv_testkit::scratch_dir;
use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs::{self, File, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[cfg(unix)]
use std::ffi::OsString;
#[cfg(unix)]
use std::os::unix::ffi::OsStringExt;

fn file_is_flocked(path: &Path) -> bool {
    let file = File::open(path).expect("wait file must be openable");
    match file.try_lock() {
        Ok(()) => false,
        Err(TryLockError::WouldBlock) => true,
        Err(TryLockError::Error(error)) => panic!("unexpected try_lock error: {error}"),
    }
}

fn dir_entries(dir: &Path) -> Vec<PathBuf> {
    let mut entries: Vec<_> = fs::read_dir(dir)
        .expect("read wait dir")
        .map(|entry| entry.expect("dir entry").path())
        .collect();
    entries.sort();
    entries
}

#[test]
fn runner_wait_creates_flocked_file_for_wait_duration_and_cleans_up() {
    let dir = scratch_dir("runner-wait-basic");
    let waits = dir.join("waits");
    fs::create_dir(&waits).unwrap();

    {
        let guard = RunnerWait::enter(Some(&waits), GATE_LOCK_RUNNER_LABEL);
        let files = dir_entries(&waits);
        assert_eq!(files.len(), 1);
        assert_eq!(guard.path(), Some(files[0].as_path()));
        assert_eq!(
            fs::read_to_string(&files[0]).unwrap(),
            "PSIV's gate lock, while another gate runs\n"
        );
        assert!(file_is_flocked(&files[0]));
    }
    assert!(dir_entries(&waits).is_empty());

    // Without directory or with empty directory or nonexistent directory: no-op.
    let none_guard = RunnerWait::enter(None, "PSIV's gate lock");
    assert_eq!(none_guard.path(), None);
    let empty_guard = RunnerWait::enter(Some(Path::new("")), "PSIV's gate lock");
    assert_eq!(empty_guard.path(), None);
    let gone_guard = RunnerWait::enter(Some(&dir.join("gone")), "PSIV's gate lock");
    assert_eq!(gone_guard.path(), None);
    assert!(dir_entries(&waits).is_empty());

    // Runner labels never contain paths; gate child env strips PROJ_WAIT_DIR.
    assert_eq!(
        heavy_lock_runner_label("exclusive"),
        "PSIV's heavy-run lock (exclusive class)"
    );
    assert!(is_runner_wait_env(OsStr::new("PROJ_WAIT_DIR")));
    assert!(!is_runner_wait_env(OsStr::new("HOME")));
    assert_ne!(
        NativeChannel::HeavyWaitStderr,
        NativeChannel::GateWaitStdout
    );
    assert_ne!(NativeChannel::HeavyWaitStderr, NativeChannel::StatusStdout);
}

#[cfg(unix)]
#[test]
fn runner_wait_supports_non_utf8_wait_directory_path() {
    let dir = scratch_dir("runner-wait-nonutf8");
    let non_utf8_dir = dir.join(OsString::from_vec(b"waits-\xff-\xfe".to_vec()));
    fs::create_dir(&non_utf8_dir).unwrap();

    {
        let guard = RunnerWait::enter(Some(&non_utf8_dir), &heavy_lock_runner_label("build"));
        let path = guard.path().expect("wait file created in non-UTF-8 dir");
        assert!(file_is_flocked(path));
        assert_eq!(
            fs::read_to_string(path).unwrap(),
            "PSIV's heavy-run lock (build class)\n"
        );
    }
    assert!(dir_entries(&non_utf8_dir).is_empty());
}

struct FailingOps {
    fail_lock: bool,
    fail_write: bool,
    fail_unlink: bool,
    fixed_pid: Option<u32>,
    fixed_seq: Option<u64>,
}

impl RunnerWaitOps for FailingOps {
    fn pid(&self) -> u32 {
        self.fixed_pid.unwrap_or_else(|| SystemRunnerWaitOps.pid())
    }

    fn next_seq(&self) -> u64 {
        self.fixed_seq
            .unwrap_or_else(|| SystemRunnerWaitOps.next_seq())
    }

    fn random_token(&self) -> [u8; 4] {
        SystemRunnerWaitOps.random_token()
    }

    fn create_exclusive(&self, path: &Path) -> io::Result<File> {
        SystemRunnerWaitOps.create_exclusive(path)
    }

    fn try_lock_exclusive(&self, file: &File) -> io::Result<()> {
        if self.fail_lock {
            Err(io::Error::other("no locks here"))
        } else {
            SystemRunnerWaitOps.try_lock_exclusive(file)
        }
    }

    fn write_all(&self, file: &mut File, bytes: &[u8]) -> io::Result<()> {
        if self.fail_write {
            Err(io::Error::other("disk full"))
        } else {
            SystemRunnerWaitOps.write_all(file, bytes)
        }
    }

    fn unlink(&self, path: &Path) -> io::Result<()> {
        if self.fail_unlink {
            Err(io::Error::new(io::ErrorKind::PermissionDenied, "read-only"))
        } else {
            SystemRunnerWaitOps.unlink(path)
        }
    }
}

#[test]
fn runner_wait_best_effort_failures_never_stop_wait_or_leave_held_files() {
    let dir = scratch_dir("runner-wait-failures");
    let waits = dir.join("waits");
    fs::create_dir(&waits).unwrap();

    // Lock failure + unlink failure: inactive guard, file left unheld.
    let lock_failed = RunnerWait::enter_with_ops(
        Some(&waits),
        "PSIV's gate lock",
        FailingOps {
            fail_lock: true,
            fail_write: false,
            fail_unlink: true,
            fixed_pid: None,
            fixed_seq: None,
        },
    );
    assert_eq!(lock_failed.path(), None);
    let files = dir_entries(&waits);
    assert_eq!(files.len(), 1);
    assert!(!file_is_flocked(&files[0]));
    fs::remove_file(&files[0]).unwrap();

    // Write failure with working unlink: cleans up completely.
    let write_failed = RunnerWait::enter_with_ops(
        Some(&waits),
        "PSIV's gate lock",
        FailingOps {
            fail_lock: false,
            fail_write: true,
            fail_unlink: false,
            fixed_pid: None,
            fixed_seq: None,
        },
    );
    assert_eq!(write_failed.path(), None);
    assert!(dir_entries(&waits).is_empty());

    // Unlink failure on drop: file left behind is unheld and caller error is preserved.
    let caller_result: Result<(), &'static str> = {
        let guard = RunnerWait::enter_with_ops(
            Some(&waits),
            "PSIV's gate lock",
            FailingOps {
                fail_lock: false,
                fail_write: false,
                fail_unlink: true,
                fixed_pid: None,
                fixed_seq: None,
            },
        );
        assert!(guard.path().is_some());
        Err("the wait's own")
    };
    assert_eq!(caller_result, Err("the wait's own"));
    let leftovers = dir_entries(&waits);
    assert_eq!(leftovers.len(), 1);
    assert!(
        !file_is_flocked(&leftovers[0]),
        "unremovable wait file must be released on drop"
    );
}

#[test]
fn runner_wait_same_pid_and_seq_waiters_neither_block_nor_remove_each_other() {
    let dir = scratch_dir("runner-wait-same-pid");
    let waits = dir.join("waits");
    fs::create_dir(&waits).unwrap();

    let first = RunnerWait::enter_with_ops(
        Some(&waits),
        "PSIV's gate lock",
        FailingOps {
            fail_lock: false,
            fail_write: false,
            fail_unlink: false,
            fixed_pid: Some(3),
            fixed_seq: Some(0),
        },
    );
    let first_path = first.path().expect("first wait active").to_path_buf();
    assert!(file_is_flocked(&first_path));

    {
        let second = RunnerWait::enter_with_ops(
            Some(&waits),
            "PSIV's heavy-run lock",
            FailingOps {
                fail_lock: false,
                fail_write: false,
                fail_unlink: false,
                fixed_pid: Some(3),
                fixed_seq: Some(0),
            },
        );
        let second_path = second.path().expect("second wait active").to_path_buf();
        assert_ne!(first_path, second_path);
        let files = dir_entries(&waits);
        assert_eq!(files.len(), 2);
        assert!(files.iter().all(|path| file_is_flocked(path)));
    }

    assert_eq!(dir_entries(&waits), vec![first_path.clone()]);
    assert!(file_is_flocked(&first_path));
    drop(first);
    assert!(dir_entries(&waits).is_empty());
}

#[test]
fn heavy_wait_reporter_defers_discovery_survives_blocked_metadata_and_updates_when_ready() {
    let clock = FakeClock::new();
    let entered = Gate::new();
    let release = Gate::new();
    let observer = Arc::new(StubObserver {
        owners: Mutex::new(Ok(vec![LockOwner::new(999_999, "exclusive")])),
        metadata: Mutex::new(HashMap::from([(
            999_999,
            ProcessMetadata::from_text(Some(Duration::from_secs(3)), Some("holder worker")),
        )])),
        seen_policies: Mutex::new(Vec::new()),
        metadata_gate: Some((Arc::clone(&entered), Arc::clone(&release))),
    });

    let lock = PathBuf::from("/tmp/heavy.lock");
    let observer_for_snap = Arc::clone(&observer);
    let lock_for_snap = lock.clone();
    let clock_for_snap = Arc::clone(&clock);
    let mut reporter = HeavyWaitReporter::new(
        lock,
        waiter_description("exclusive", WaitRank::Normal),
        clock.now(),
        Duration::from_secs(60),
        move || {
            let obs = Arc::clone(&observer_for_snap);
            let path = lock_for_snap.clone();
            let clk = Arc::clone(&clock_for_snap);
            Snapshot::with_clock(
                move || observe_holders_excluding(obs.as_ref(), &path, 1, DEFAULT_COMMAND_CHARS),
                DEFAULT_REFRESH_INTERVAL,
                move || clk.now(),
            )
        },
    );

    // Initial line does not start discovery.
    let first = reporter
        .poll(QueueSummary::new(0, 0, 0), clock.now())
        .expect("initial wait line");
    assert_eq!(
        first,
        "waiting for /tmp/heavy.lock; holder diagnostics pending; 0 waiter(s) ahead, 0 of them priority, 0 gate(s); this waiter: exclusive"
    );
    assert!(!reporter.discovery_started());
    assert!(!entered.is_open());

    // Queue change reprints immediately without starting discovery.
    clock.advance(Duration::from_secs(10));
    let changed = reporter
        .poll(QueueSummary::new(1, 1, 0), clock.now())
        .expect("queue change reprints");
    assert!(changed.contains("1 waiter(s) ahead, 1 of them priority, 0 gate(s)"));
    assert!(!reporter.discovery_started());

    // Before report_interval: no line emitted (negative control).
    clock.advance(Duration::from_secs(59));
    assert_eq!(reporter.poll(QueueSummary::new(1, 1, 0), clock.now()), None);

    // At report_interval: starts discovery lazily; metadata blocks, so still_line stays pending.
    clock.advance(Duration::from_secs(1));
    let still_1 = reporter
        .poll(QueueSummary::new(1, 1, 0), clock.now())
        .expect("first periodic still line");
    assert!(reporter.discovery_started());
    assert_eq!(
        still_1,
        "still waiting for /tmp/heavy.lock after 1 min; holder diagnostics pending"
    );
    assert!(entered.wait(TEST_WAIT_TIMEOUT));

    // Another period passes while metadata is still blocked: still_line progresses cleanly.
    clock.advance(Duration::from_secs(60));
    let still_2 = reporter
        .poll(QueueSummary::new(1, 1, 0), clock.now())
        .expect("second periodic still line");
    assert_eq!(
        still_2,
        "still waiting for /tmp/heavy.lock after 2 min; holder diagnostics pending"
    );

    // Release blocked metadata and wait deterministically for the snapshot to finish.
    release.open();
    assert!(
        reporter
            .snapshot()
            .expect("snapshot started")
            .wait_for_idle(TEST_WAIT_TIMEOUT)
    );
    let updated = reporter
        .poll(QueueSummary::new(1, 1, 0), clock.now())
        .expect("updated wait line once observation finishes");
    assert_eq!(
        updated,
        "waiting for /tmp/heavy.lock; held by pid 999999 (exclusive); 1 waiter(s) ahead, 1 of them priority, 0 gate(s); this waiter: exclusive"
    );

    // Next periodic still line includes the completed holder age and command line.
    clock.advance(Duration::from_secs(60));
    let still_3 = reporter
        .poll(QueueSummary::new(1, 1, 0), clock.now())
        .expect("completed still line");
    assert_eq!(
        still_3,
        "still waiting for /tmp/heavy.lock after 3 min; held by pid 999999 (exclusive, up 3 s): holder worker"
    );
    reporter.close();
}

#[test]
fn gate_wait_reporter_defers_discovery_and_emits_pending_then_completed_still_lines() {
    let clock = FakeClock::new();
    let entered = Gate::new();
    let release = Gate::new();
    let entered_scan = Arc::clone(&entered);
    let release_scan = Arc::clone(&release);

    let mut reporter = GateWaitReporter::new(
        PathBuf::from("/tmp/gate.lock"),
        clock.now(),
        Duration::from_secs(60),
        move || {
            let enter = Arc::clone(&entered_scan);
            let rel = Arc::clone(&release_scan);
            Snapshot::new(
                move || -> Result<Vec<HolderObservation>, &'static str> {
                    enter.open();
                    let _ = rel.wait(TEST_WAIT_TIMEOUT);
                    Ok(vec![HolderObservation::new(
                        4242,
                        "exclusive",
                        Some(Duration::from_secs(12)),
                        "python3 tools/gate.py",
                    )])
                },
                DEFAULT_REFRESH_INTERVAL,
            )
        },
    );

    assert_eq!(
        reporter.poll(clock.now()).as_deref(),
        Some("gate: waiting for /tmp/gate.lock; holder diagnostics pending")
    );
    assert!(!reporter.discovery_started());

    // Negative control: before report_interval, no still line.
    clock.advance(Duration::from_secs(59));
    assert_eq!(reporter.poll(clock.now()), None);

    // A long write or an early wake must not restart a whole interval.
    assert_eq!(
        reporter.until_next_report(clock.now()),
        Duration::from_secs(1)
    );

    // First periodic tick starts discovery and reports pending while blocked.
    clock.advance(Duration::from_secs(1));
    assert_eq!(
        reporter.poll(clock.now()).as_deref(),
        Some("still waiting for /tmp/gate.lock after 1 min; holder diagnostics pending")
    );
    assert!(entered.wait(TEST_WAIT_TIMEOUT));

    // Unblock scan, wait deterministically for completion, and verify next tick.
    release.open();
    assert!(
        reporter
            .snapshot()
            .expect("snapshot started")
            .wait_for_idle(TEST_WAIT_TIMEOUT)
    );
    clock.advance(Duration::from_secs(60));
    let completed = reporter.poll(clock.now()).expect("completed still line");
    assert_eq!(
        completed,
        "still waiting for /tmp/gate.lock after 2 min; held by pid 4242 (exclusive, up 12 s): python3 tools/gate.py"
    );
    reporter.close();
}

#[test]
fn dropping_reporters_while_discovery_is_wedged_returns_immediately() {
    let entered = Gate::new();
    let release = Gate::new();
    let entered_scan = Arc::clone(&entered);
    let release_scan = Arc::clone(&release);
    let clock = FakeClock::new();

    {
        let mut reporter = GateWaitReporter::new(
            PathBuf::from("/tmp/wedged.lock"),
            clock.now(),
            Duration::from_secs(1),
            move || {
                let enter = Arc::clone(&entered_scan);
                let rel = Arc::clone(&release_scan);
                Snapshot::new(
                    move || -> Result<Vec<HolderObservation>, &'static str> {
                        enter.open();
                        let _ = rel.wait(TEST_WAIT_TIMEOUT);
                        Ok(Vec::new())
                    },
                    DEFAULT_REFRESH_INTERVAL,
                )
            },
        );
        let _ = reporter.poll(clock.now());
        clock.advance(Duration::from_secs(1));
        let _ = reporter.poll(clock.now());
        assert!(entered.wait(TEST_WAIT_TIMEOUT));
        let began = Instant::now();
        drop(reporter);
        assert!(
            began.elapsed() < Duration::from_secs(1),
            "dropping a reporter must never block on a wedged scan"
        );
    }
    release.open();
}
