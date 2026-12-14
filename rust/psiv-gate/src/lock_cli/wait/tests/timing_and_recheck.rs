//! Contested short-wait laziness, longer-period negative control, live
//! `status::holders` still-waiting integration, and multi-recheck raw-parent
//! negative control for `wait::acquire_with`.

use super::super::acquire_with;
use super::diagnostics::{EventSink, Gate, OpenOnDrop};
use super::{
    CaptureSink, FAST_POLL, TEST_TIMEOUT, base_runtime, dir_files, hold_raw_lock, queue_entry_names,
};
use crate::lock_cli::test_holder::RealHolderChild;
use psiv_gate::admission::{LockClass, MainLockMode, Need, QueueRank};
use psiv_gate::lock_reporting::{
    BoundedWriter, DEFAULT_COMMAND_CHARS, DEFAULT_REFRESH_INTERVAL, Snapshot, format_cmdline,
};
use psiv_testkit::scratch_dir;
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::Duration;

fn completed_still_lines(text: &str) -> Vec<&str> {
    text.lines()
        .filter(|line| line.starts_with("still waiting for ") && line.contains("; held by pid "))
        .collect()
}

#[test]
fn initial_heavy_notice_does_not_start_discovery_on_short_contested_wait() {
    let dir = scratch_dir("wait-short-no-discovery");
    let lock = dir.join("heavy.lock");
    let waits = dir.join("waits");
    fs::create_dir(&waits).unwrap();
    let holder = hold_raw_lock(&lock, MainLockMode::Exclusive);

    let sink = EventSink::new();
    let snapshot_starts = Arc::new(AtomicUsize::new(0));
    let starts = Arc::clone(&snapshot_starts);
    let trap_release = Gate::new();
    let _unblock_trap = OpenOnDrop(Arc::clone(&trap_release));

    let mut runtime = base_runtime(CaptureSink::default(), Some(waits.clone()));
    runtime.report_interval = Duration::from_secs(60);
    let sink_for_writer = sink.clone();
    runtime.make_writer = Box::new(move || BoundedWriter::new(sink_for_writer));
    let trap = Arc::clone(&trap_release);
    runtime.start_holders_snapshot = Box::new(move |_| {
        starts.fetch_add(1, Ordering::SeqCst);
        let gate = Arc::clone(&trap);
        Snapshot::new_infallible(
            move || {
                let _ = gate.wait(TEST_TIMEOUT);
                Vec::new()
            },
            DEFAULT_REFRESH_INTERVAL,
        )
    });

    let lock_clone = lock.clone();
    let (done_tx, done_rx) = mpsc::channel();
    let handle = thread::spawn(move || {
        let res = acquire_with(
            &lock_clone,
            Need::of(LockClass::Exclusive, 1, 3, None),
            QueueRank::Normal,
            runtime,
        );
        let _ = done_tx.send(res);
    });

    let initial = sink.wait_for(
        TEST_TIMEOUT,
        |text| text.contains("holder diagnostics pending"),
        "initial pending wait line",
    );
    assert!(
        initial.contains(&format!("waiting for {}", lock.display())),
        "{initial}"
    );
    assert_eq!(snapshot_starts.load(Ordering::SeqCst), 0);

    drop(holder);
    let grant = done_rx
        .recv_timeout(TEST_TIMEOUT)
        .expect("short contested wait did not grant")
        .unwrap();
    handle.join().unwrap();
    grant.release();

    let output = sink.text();
    assert_eq!(
        snapshot_starts.load(Ordering::SeqCst),
        0,
        "initial heavy wait notice must not start holder discovery"
    );
    assert!(!output.contains("still waiting"), "{output}");
    assert!(queue_entry_names(&lock).is_empty());
    assert!(dir_files(&waits).is_empty());
}

#[test]
fn longer_report_interval_emits_no_still_waiting_line_across_poll_cycles() {
    let dir = scratch_dir("wait-longer-period");
    let lock = dir.join("heavy.lock");
    let waits = dir.join("waits");
    fs::create_dir(&waits).unwrap();
    let holder = hold_raw_lock(&lock, MainLockMode::Exclusive);

    let sink = EventSink::new();
    let snapshot_starts = Arc::new(AtomicUsize::new(0));
    let starts = Arc::clone(&snapshot_starts);
    let recheck_calls = Arc::new(AtomicUsize::new(0));
    let calls = Arc::clone(&recheck_calls);
    let ticks_elapsed = Gate::new();
    let ticks = Arc::clone(&ticks_elapsed);
    let granted = Gate::new();

    let mut runtime = base_runtime(CaptureSink::default(), Some(waits.clone()));
    runtime.poll_interval = Duration::from_millis(15);
    runtime.report_interval = Duration::from_secs(30);
    runtime.parent_recheck_interval = Duration::from_millis(20);
    let sink_for_writer = sink.clone();
    runtime.make_writer = Box::new(move || BoundedWriter::new(sink_for_writer));
    runtime.start_holders_snapshot = Box::new(move |_| {
        starts.fetch_add(1, Ordering::SeqCst);
        Snapshot::new_infallible(Vec::new, DEFAULT_REFRESH_INTERVAL)
    });
    runtime.parent_probe = Box::new(move |_| {
        if calls.fetch_add(1, Ordering::SeqCst) + 1 >= 4 {
            ticks.open();
        }
        Ok(None)
    });

    let lock_clone = lock.clone();
    let granted_worker = Arc::clone(&granted);
    let (done_tx, done_rx) = mpsc::channel();
    let handle = thread::spawn(move || {
        let res = acquire_with(
            &lock_clone,
            Need::of(LockClass::Exclusive, 1, 3, None),
            QueueRank::Normal,
            runtime,
        );
        if res.is_ok() {
            granted_worker.open();
        }
        let _ = done_tx.send(res);
    });

    sink.wait_for(
        TEST_TIMEOUT,
        |text| text.contains("waiting for "),
        "initial wait line",
    );
    assert!(
        ticks_elapsed.wait(TEST_TIMEOUT),
        "waiter did not traverse multiple poll cycles"
    );
    assert!(
        !granted.is_open(),
        "waiter must stay blocked while holder holds"
    );
    assert_eq!(snapshot_starts.load(Ordering::SeqCst), 0);
    assert!(!sink.text().contains("still waiting"), "{}", sink.text());

    drop(holder);
    let grant = done_rx
        .recv_timeout(TEST_TIMEOUT)
        .expect("waiter did not grant after holder release")
        .unwrap();
    handle.join().unwrap();
    grant.release();

    let output = sink.text();
    assert!(
        output.contains(&format!("waiting for {}", lock.display())),
        "{output}"
    );
    assert!(!output.contains("still waiting"), "{output}");
    assert_eq!(snapshot_starts.load(Ordering::SeqCst), 0);
    assert!(queue_entry_names(&lock).is_empty());
    assert!(dir_files(&waits).is_empty());
}

#[test]
fn real_status_holders_reports_still_waiting_pid_age_and_cmdline() {
    let dir = scratch_dir("wait-real-status-holders");
    let base = fs::canonicalize(dir.path()).unwrap();
    let lock = base.join("continuation-heavy.lock");
    let mut holder = RealHolderChild::spawn(&lock);
    let holder_pid = holder.pid();
    let raw_cmdline = fs::read(format!("/proc/{holder_pid}/cmdline")).unwrap();
    let expected_cmd = format_cmdline(Some(&raw_cmdline), DEFAULT_COMMAND_CHARS);
    assert_ne!(expected_cmd, "?");

    let sink = EventSink::new();
    let granted = Gate::new();
    let mut runtime = base_runtime(CaptureSink::default(), None);
    runtime.poll_interval = FAST_POLL;
    runtime.report_interval = Duration::from_millis(80);
    let sink_for_writer = sink.clone();
    runtime.make_writer = Box::new(move || BoundedWriter::new(sink_for_writer));
    runtime.start_holders_snapshot = Box::new(|target: &Path| {
        let path = target.to_path_buf();
        Snapshot::new(
            move || super::super::super::status::holders(path.as_path()),
            DEFAULT_REFRESH_INTERVAL,
        )
    });

    let lock_clone = lock.clone();
    let granted_worker = Arc::clone(&granted);
    let (done_tx, done_rx) = mpsc::channel();
    let handle = thread::spawn(move || {
        let res = acquire_with(
            &lock_clone,
            Need::of(LockClass::Exclusive, 1, 3, None),
            QueueRank::Normal,
            runtime,
        );
        if res.is_ok() {
            granted_worker.open();
        }
        let _ = done_tx.send(res);
    });

    let output = sink.wait_for(
        Duration::from_secs(10),
        |text| completed_still_lines(text).len() >= 2,
        "at least two completed still-waiting lines from real status::holders",
    );
    assert!(
        !granted.is_open(),
        "waiter must stay blocked while real holder holds"
    );

    holder.release_ok(TEST_TIMEOUT);
    let grant = done_rx
        .recv_timeout(TEST_TIMEOUT)
        .expect("waiter did not grant after real holder exited")
        .unwrap();
    handle.join().unwrap();
    grant.release();

    assert!(
        output.contains(&format!(
            "waiting for {}; holder diagnostics pending",
            lock.display()
        )),
        "{output}"
    );
    let completed = completed_still_lines(&output);
    assert!(completed.len() >= 2, "{output}");
    assert!(
        completed[0].contains(&format!("still waiting for {} after ", lock.display())),
        "{}",
        completed[0]
    );
    assert!(
        completed[0].contains(&format!("held by pid {holder_pid} (exclusive, up ")),
        "{}",
        completed[0]
    );
    assert!(completed[0].contains(" s): "), "{}", completed[0]);
    assert!(
        completed[0].ends_with(&format!("): {expected_cmd}")),
        "expected command {expected_cmd:?} in {:?}",
        completed[0]
    );
    assert!(queue_entry_names(&lock).is_empty());
}

#[test]
fn multi_recheck_without_raw_parent_stays_queued_and_then_grants() {
    let dir = scratch_dir("wait-parent-recheck-control");
    let lock = dir.join("heavy.lock");
    let waits = dir.join("waits");
    fs::create_dir(&waits).unwrap();
    let holder = hold_raw_lock(&lock, MainLockMode::Exclusive);

    let sink = EventSink::new();
    let calls = Arc::new(AtomicUsize::new(0));
    let probe_calls = Arc::clone(&calls);
    let five_checks = Gate::new();
    let checks_done = Arc::clone(&five_checks);
    let granted = Gate::new();

    let mut runtime = base_runtime(CaptureSink::default(), Some(waits.clone()));
    runtime.poll_interval = FAST_POLL;
    runtime.parent_recheck_interval = Duration::from_millis(20);
    let sink_for_writer = sink.clone();
    runtime.make_writer = Box::new(move || BoundedWriter::new(sink_for_writer));
    runtime.parent_probe = Box::new(move |_| {
        if probe_calls.fetch_add(1, Ordering::SeqCst) + 1 >= 5 {
            checks_done.open();
        }
        Ok(None)
    });

    let lock_clone = lock.clone();
    let granted_worker = Arc::clone(&granted);
    let (done_tx, done_rx) = mpsc::channel();
    let handle = thread::spawn(move || {
        let res = acquire_with(
            &lock_clone,
            Need::of(LockClass::Exclusive, 1, 3, None),
            QueueRank::Normal,
            runtime,
        );
        if res.is_ok() {
            granted_worker.open();
        }
        let _ = done_tx.send(res);
    });

    sink.wait_for(
        TEST_TIMEOUT,
        |text| text.contains("waiting for "),
        "initial wait line before parent rechecks",
    );
    assert!(
        five_checks.wait(TEST_TIMEOUT),
        "parent_probe did not complete 5 periodic Ok(None) rechecks"
    );
    assert!(
        !granted.is_open(),
        "waiter must stay queued while holder holds"
    );
    assert_eq!(queue_entry_names(&lock).len(), 1);
    assert_eq!(dir_files(&waits).len(), 1);

    drop(holder);
    let grant = done_rx
        .recv_timeout(TEST_TIMEOUT)
        .expect("waiter did not grant after holder release")
        .unwrap();
    handle.join().unwrap();
    grant.release();

    assert!(calls.load(Ordering::SeqCst) >= 5);
    assert!(queue_entry_names(&lock).is_empty());
    assert!(dir_files(&waits).is_empty());
}
