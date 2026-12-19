//! Focused tests for heavy-lock wait admission, blocking kernel head wait,
//! displacement/restart races, async raw-ancestor checks, `PROJ_WAIT_DIR`,
//! bounded diagnostic logging, and flock error cleanup.

use super::blocker::lock_blocking;
use super::*;
use crate::admission::{LockClass, MainLockMode, QueueEntryInfo, queue_dir};
use psiv_testkit::scratch_dir;
use std::collections::BTreeSet;
use std::fs::{self, OpenOptions, TryLockError};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;

const TEST_TIMEOUT: Duration = Duration::from_secs(5);
const FAST_POLL: Duration = Duration::from_millis(20);

#[derive(Clone, Default)]
struct CaptureSink {
    buf: Arc<Mutex<Vec<u8>>>,
}

impl CaptureSink {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.buf.lock().unwrap()).into_owned()
    }
}

impl Write for CaptureSink {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.buf.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct BlockingSink {
    entered: mpsc::Sender<()>,
    release: mpsc::Receiver<()>,
}

impl Write for BlockingSink {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let _ = self.entered.send(());
        let _ = self.release.recv();
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn test_refusal(path: &Path, pid: u32) -> String {
    format!(
        "heavy lock {} is already held by your parent pid {pid}",
        path.display()
    )
}

fn hold_raw_lock(lock: &Path, mode: MainLockMode) -> File {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o644)
        .open(lock)
        .unwrap();
    lock_blocking(&file, mode).unwrap();
    file
}

fn queue_entry_names(lock: &Path) -> Vec<String> {
    let dir = queue_dir(lock);
    if !dir.is_dir() {
        return Vec::new();
    }
    let mut names: Vec<String> = fs::read_dir(&dir)
        .unwrap()
        .filter_map(|entry| {
            let name = entry.ok()?.file_name().to_str()?.to_owned();
            QueueEntryInfo::parse(&name).map(|_| name)
        })
        .collect();
    names.sort();
    names
}

fn dir_files(dir: &Path) -> Vec<PathBuf> {
    if !dir.is_dir() {
        return Vec::new();
    }
    let mut files: Vec<PathBuf> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    files.sort();
    files
}

fn file_is_flocked(path: &Path) -> bool {
    let file = File::open(path).unwrap();
    match crate::lock_probe::probe_exclusive(&file) {
        Ok(()) => false,
        Err(TryLockError::WouldBlock) => true,
        Err(err) => panic!("unexpected try_lock error: {err:?}"),
    }
}

fn open_fd_targets(lock: &Path, waits: &Path) -> BTreeSet<PathBuf> {
    let mut paths = BTreeSet::new();
    let lock_prefix = lock.as_os_str().to_string_lossy().into_owned();
    let wait_prefix = waits.as_os_str().to_string_lossy().into_owned();
    for entry in fs::read_dir("/proc/self/fd").unwrap().flatten() {
        if let Ok(target) = fs::read_link(entry.path()) {
            let text = target.to_string_lossy();
            if text.starts_with(&lock_prefix) || text.starts_with(&wait_prefix) {
                paths.insert(target);
            }
        }
    }
    paths
}

fn wait_until(timeout: Duration, mut pred: impl FnMut() -> bool, what: &str) {
    let deadline = Instant::now() + timeout;
    while !pred() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        thread::sleep(Duration::from_millis(10));
    }
}

fn base_runtime(sink: CaptureSink, wait_dir: Option<PathBuf>) -> WaitRuntime {
    WaitRuntime {
        poll_interval: FAST_POLL,
        report_interval: Duration::from_secs(60),
        parent_recheck_interval: Duration::from_secs(60),
        write_timeout: Duration::from_secs(1),
        runner_wait_dir: wait_dir,
        held_here: Box::new(|_| Ok(false)),
        parent_probe: Box::new(|_| Ok(None)),
        blocker_lock: Box::new(|| Box::new(lock_blocking)),
        start_holders_snapshot: Box::new(|_| {
            Snapshot::new_infallible(Vec::new, DEFAULT_REFRESH_INTERVAL)
        }),
        refusal: Box::new(test_refusal),
        make_writer: Box::new(move || BoundedWriter::new(sink)),
        should_stop: Box::new(|| false),
    }
}

#[test]
fn channel_routing_uses_stdout_for_gate_and_stderr_otherwise() {
    assert_eq!(channel_for(true), NativeChannel::GateWaitStdout);
    assert_eq!(channel_for(false), NativeChannel::HeavyWaitStderr);
}

#[test]
fn fast_grant_skips_parent_check_runner_wait_and_diagnostics() {
    let dir = scratch_dir("wait-fast-grant");
    let lock = dir.join("heavy.lock");
    let waits = dir.join("waits");
    fs::create_dir(&waits).unwrap();

    let parent_called = Arc::new(AtomicBool::new(false));
    let snapshot_called = Arc::new(AtomicBool::new(false));
    let writer_called = Arc::new(AtomicBool::new(false));

    let p = Arc::clone(&parent_called);
    let s = Arc::clone(&snapshot_called);
    let w = Arc::clone(&writer_called);
    let sink = CaptureSink::default();
    let runtime = WaitRuntime {
        poll_interval: FAST_POLL,
        report_interval: Duration::from_secs(60),
        parent_recheck_interval: Duration::from_secs(60),
        write_timeout: Duration::from_secs(1),
        runner_wait_dir: Some(waits.clone()),
        held_here: Box::new(flock::held_here),
        parent_probe: Box::new(move |_| {
            p.store(true, Ordering::SeqCst);
            Ok(None)
        }),
        blocker_lock: Box::new(|| Box::new(lock_blocking)),
        start_holders_snapshot: Box::new(move |_| {
            s.store(true, Ordering::SeqCst);
            Snapshot::new_infallible(Vec::new, DEFAULT_REFRESH_INTERVAL)
        }),
        refusal: Box::new(test_refusal),
        make_writer: Box::new(move || {
            w.store(true, Ordering::SeqCst);
            BoundedWriter::new(sink)
        }),
        should_stop: Box::new(|| false),
    };

    let grant = acquire_with(
        &lock,
        Need::of(LockClass::Exclusive, 1, 3, None),
        QueueRank::Normal,
        runtime,
    )
    .unwrap();
    assert!(!parent_called.load(Ordering::SeqCst));
    assert!(!snapshot_called.load(Ordering::SeqCst));
    assert!(!writer_called.load(Ordering::SeqCst));
    assert!(dir_files(&waits).is_empty());
    assert!(queue_entry_names(&lock).is_empty());
    grant.release();
}

#[test]
fn self_held_lock_via_hard_link_refuses_without_joining_queue() {
    let dir = scratch_dir("wait-self-held-alias");
    let lock = dir.join("heavy.lock");
    let alias = dir.join("alias.lock");
    let waits = dir.join("waits");
    fs::create_dir(&waits).unwrap();
    File::create(&lock).unwrap();
    fs::hard_link(&lock, &alias).unwrap();

    let held = hold_raw_lock(&alias, MainLockMode::Shared);
    let sink = CaptureSink::default();
    let mut runtime = base_runtime(sink.clone(), Some(waits.clone()));
    runtime.held_here = Box::new(flock::held_here);

    let err = acquire_with(
        &lock,
        Need::of(LockClass::Exclusive, 1, 3, None),
        QueueRank::Normal,
        runtime,
    )
    .unwrap_err();
    assert!(
        err.contains(&format!("parent pid {}", std::process::id())),
        "{err}"
    );
    assert!(queue_entry_names(&lock).is_empty());
    assert!(dir_files(&waits).is_empty());
    assert!(sink.text().is_empty());
    drop(held);
}

#[test]
fn raw_parent_found_on_recheck_refuses_and_cleans_queue_and_runner_wait() {
    let dir = scratch_dir("wait-raw-parent-recheck");
    let lock = dir.join("heavy.lock");
    let waits = dir.join("waits");
    fs::create_dir(&waits).unwrap();
    let holder = hold_raw_lock(&lock, MainLockMode::Exclusive);

    let sink = CaptureSink::default();
    let calls = Arc::new(AtomicUsize::new(0));
    let probe_calls = Arc::clone(&calls);
    let mut runtime = base_runtime(sink.clone(), Some(waits.clone()));
    runtime.parent_recheck_interval = Duration::from_millis(25);
    runtime.parent_probe = Box::new(move |_| {
        if probe_calls.fetch_add(1, Ordering::SeqCst) >= 1 {
            Ok(Some(7777))
        } else {
            Ok(None)
        }
    });

    let err = acquire_with(
        &lock,
        Need::of(LockClass::Exclusive, 1, 3, None),
        QueueRank::Normal,
        runtime,
    )
    .unwrap_err();
    assert!(err.contains("parent pid 7777"), "{err}");
    assert!(queue_entry_names(&lock).is_empty());
    assert!(dir_files(&waits).is_empty());
    assert!(sink.text().contains("holder diagnostics pending"));
    drop(holder);
}

#[test]
fn parent_check_error_aborts_wait_and_leaves_queue_clean() {
    let dir = scratch_dir("wait-parent-check-err");
    let lock = dir.join("heavy.lock");
    let waits = dir.join("waits");
    fs::create_dir(&waits).unwrap();
    let holder = hold_raw_lock(&lock, MainLockMode::Exclusive);

    let sink = CaptureSink::default();
    let mut runtime = base_runtime(sink, Some(waits.clone()));
    runtime.parent_probe = Box::new(|_| {
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "proc denied",
        ))
    });

    let err = acquire_with(
        &lock,
        Need::of(LockClass::Exclusive, 1, 3, None),
        QueueRank::Normal,
        runtime,
    )
    .unwrap_err();
    assert!(err.contains("proc denied"), "{err}");
    assert!(queue_entry_names(&lock).is_empty());
    assert!(dir_files(&waits).is_empty());
    drop(holder);
}

#[test]
fn slow_parent_check_delays_neither_wait_line_nor_grant() {
    let dir = scratch_dir("wait-slow-parent-check");
    let lock = dir.join("heavy.lock");
    let waits = dir.join("waits");
    fs::create_dir(&waits).unwrap();
    let holder = hold_raw_lock(&lock, MainLockMode::Exclusive);

    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let sink = CaptureSink::default();
    let mut runtime = base_runtime(sink.clone(), Some(waits.clone()));
    runtime.parent_probe = Box::new(move |_| {
        let _ = entered_tx.send(());
        let _ = release_rx.recv();
        Ok(None)
    });

    let lock_clone = lock.clone();
    let handle = thread::spawn(move || {
        acquire_with(
            &lock_clone,
            Need::of(LockClass::Exclusive, 1, 3, None),
            QueueRank::Normal,
            runtime,
        )
    });

    entered_rx.recv_timeout(TEST_TIMEOUT).unwrap();
    wait_until(
        TEST_TIMEOUT,
        || sink.text().contains("holder diagnostics pending"),
        "initial wait line while parent check is blocked",
    );
    wait_until(
        TEST_TIMEOUT,
        || {
            let files = dir_files(&waits);
            files.len() == 1
                && file_is_flocked(&files[0])
                && fs::read_to_string(&files[0]).unwrap_or_default()
                    == "PSIV's heavy-run lock (exclusive class)\n"
        },
        "active runner wait file",
    );

    drop(holder);
    let grant = handle.join().unwrap().unwrap();
    assert!(queue_entry_names(&lock).is_empty());
    assert!(dir_files(&waits).is_empty());
    grant.release();
    let _ = release_tx.send(());
}

#[test]
fn blocking_flock_error_aborts_head_cleans_queue_and_leaks_no_descriptors() {
    let dir = scratch_dir("wait-flock-enolck");
    let lock = dir.join("heavy.lock");
    let waits = dir.join("waits");
    fs::create_dir(&waits).unwrap();
    let holder = hold_raw_lock(&lock, MainLockMode::Exclusive);
    let before = open_fd_targets(&lock, &waits);

    let sink = CaptureSink::default();
    let mut runtime = base_runtime(sink, Some(waits.clone()));
    runtime.blocker_lock = Box::new(|| {
        Box::new(|_file, _mode| Err(io::Error::from_raw_os_error(37))) // ENOLCK
    });

    let err = acquire_with(
        &lock,
        Need::of(LockClass::Exclusive, 1, 3, None),
        QueueRank::Normal,
        runtime,
    )
    .unwrap_err();
    assert!(!err.is_empty());
    assert!(queue_entry_names(&lock).is_empty());
    assert!(dir_files(&waits).is_empty());
    assert_eq!(
        open_fd_targets(&lock, &waits),
        before,
        "failed blocking flock must not leak lock, queue, or wait descriptors"
    );
    drop(holder);
}

#[test]
fn displaced_head_yields_to_higher_rank_and_restarts_blocker() {
    let dir = scratch_dir("wait-displaced-restart");
    let lock = dir.join("heavy.lock");
    let waits = dir.join("waits");
    fs::create_dir(&waits).unwrap();
    let holder = hold_raw_lock(&lock, MainLockMode::Exclusive);

    let order = Arc::new(Mutex::new(Vec::<&'static str>::new()));
    let normal_sink = CaptureSink::default();
    let normal_order = Arc::clone(&order);
    let normal_lock = lock.clone();
    let normal_waits = waits.clone();
    let normal_thread = thread::spawn(move || {
        let runtime = base_runtime(normal_sink.clone(), Some(normal_waits));
        let grant = acquire_with(
            &normal_lock,
            Need::of(LockClass::Exclusive, 1, 3, None),
            QueueRank::Normal,
            runtime,
        )
        .unwrap();
        normal_order.lock().unwrap().push("normal");
        grant.release();
        normal_sink.text()
    });

    wait_until(
        TEST_TIMEOUT,
        || queue_entry_names(&lock).len() == 1,
        "normal waiter to queue as head",
    );

    let prio_sink = CaptureSink::default();
    let prio_order = Arc::clone(&order);
    let prio_lock = lock.clone();
    let prio_thread = thread::spawn(move || {
        let runtime = base_runtime(prio_sink.clone(), None);
        let grant = acquire_with(
            &prio_lock,
            Need::of(LockClass::Exclusive, 1, 3, None),
            QueueRank::Priority,
            runtime,
        )
        .unwrap();
        prio_order.lock().unwrap().push("priority");
        thread::sleep(Duration::from_millis(40));
        grant.release();
        prio_sink.text()
    });

    wait_until(
        TEST_TIMEOUT,
        || queue_entry_names(&lock).len() == 2,
        "priority waiter to join ahead of normal waiter",
    );
    // Let normal observe displacement and abandon its blocker before release.
    thread::sleep(Duration::from_millis(60));
    drop(holder);

    let prio_out = prio_thread.join().unwrap();
    let normal_out = normal_thread.join().unwrap();
    assert_eq!(*order.lock().unwrap(), vec!["priority", "normal"]);
    assert!(
        prio_out.contains("this waiter: exclusive, priority"),
        "{prio_out}"
    );
    assert!(
        normal_out.contains("0 waiter(s) ahead, 0 of them priority, 0 gate(s)"),
        "{normal_out}"
    );
    assert!(
        normal_out.contains("1 waiter(s) ahead, 1 of them priority, 0 gate(s)"),
        "{normal_out}"
    );
    assert!(queue_entry_names(&lock).is_empty());
    assert!(dir_files(&waits).is_empty());
}

#[test]
fn displaced_head_winning_kernel_wake_race_yields_main_lock_to_gate() {
    let dir = scratch_dir("wait-displaced-wake-race");
    let lock = dir.join("heavy.lock");
    let holder = hold_raw_lock(&lock, MainLockMode::Exclusive);

    let (normal_started_tx, normal_started_rx) = mpsc::channel();
    let (normal_allow_tx, normal_allow_rx) = mpsc::channel();
    let (normal_locked_tx, normal_locked_rx) = mpsc::channel();
    let (gate_allow_tx, gate_allow_rx) = mpsc::channel();
    let normal_allow_rx = Arc::new(Mutex::new(normal_allow_rx));
    let gate_allow_rx = Arc::new(Mutex::new(gate_allow_rx));
    let blocker_calls = Arc::new(AtomicUsize::new(0));
    let order = Arc::new(Mutex::new(Vec::<&'static str>::new()));

    let normal_order = Arc::clone(&order);
    let normal_lock = lock.clone();
    let normal_calls = Arc::clone(&blocker_calls);
    let normal_thread = thread::spawn(move || {
        let mut runtime = base_runtime(CaptureSink::default(), None);
        runtime.poll_interval = Duration::from_millis(150);
        let started_tx = normal_started_tx;
        let allow_rx = Arc::clone(&normal_allow_rx);
        let locked_tx = normal_locked_tx;
        runtime.blocker_lock = Box::new(move || {
            let attempt = normal_calls.fetch_add(1, Ordering::SeqCst);
            let tx = started_tx.clone();
            let rx = Arc::clone(&allow_rx);
            let ltx = locked_tx.clone();
            Box::new(move |file, mode| {
                if attempt == 0 {
                    let _ = tx.send(());
                    let _ = rx.lock().unwrap().recv();
                    lock_blocking(file, mode)?;
                    let _ = ltx.send(());
                    return Ok(());
                }
                lock_blocking(file, mode)
            })
        });
        let grant = acquire_with(
            &normal_lock,
            Need::of(LockClass::Exclusive, 1, 3, None),
            QueueRank::Normal,
            runtime,
        )
        .unwrap();
        normal_order.lock().unwrap().push("normal");
        grant.release();
    });

    normal_started_rx.recv_timeout(TEST_TIMEOUT).unwrap();

    // Enqueue a gate waiter ahead of normal, delaying gate's blocker until
    // normal's stale blocker deterministically acquires LOCK_EX first.
    let gate_order = Arc::clone(&order);
    let gate_lock = lock.clone();
    let gate_thread = thread::spawn(move || {
        let mut runtime = base_runtime(CaptureSink::default(), None);
        let allow_rx = Arc::clone(&gate_allow_rx);
        runtime.blocker_lock = Box::new(move || {
            let rx = Arc::clone(&allow_rx);
            Box::new(move |file, mode| {
                let _ = rx.lock().unwrap().recv();
                lock_blocking(file, mode)
            })
        });
        let grant = acquire_with(
            &gate_lock,
            Need::of(LockClass::Exclusive, 1, 3, None),
            QueueRank::Gate,
            runtime,
        )
        .unwrap();
        gate_order.lock().unwrap().push("gate");
        grant.release();
    });

    wait_until(
        TEST_TIMEOUT,
        || queue_entry_names(&lock).len() == 2,
        "gate waiter queued ahead of normal",
    );
    drop(holder);
    normal_allow_tx.send(()).unwrap();
    normal_locked_rx.recv_timeout(TEST_TIMEOUT).unwrap();
    gate_allow_tx.send(()).unwrap();

    gate_thread.join().unwrap();
    normal_thread.join().unwrap();
    assert_eq!(*order.lock().unwrap(), vec!["gate", "normal"]);
    assert!(queue_entry_names(&lock).is_empty());
}

#[test]
fn shared_resources_busy_holds_main_until_displaced_by_gate_then_grants() {
    let dir = scratch_dir("wait-shared-resources-busy");
    let lock = dir.join("heavy.lock");
    let capture_need = Need::of(LockClass::Capture, 1, 1, None);
    let initial = acquire_with(
        &lock,
        capture_need,
        QueueRank::Normal,
        base_runtime(CaptureSink::default(), None),
    )
    .unwrap();

    let order = Arc::new(Mutex::new(Vec::<&'static str>::new()));
    let capture_sink = CaptureSink::default();
    let capture_order = Arc::clone(&order);
    let capture_lock = lock.clone();
    let capture_thread = thread::spawn(move || {
        let grant = acquire_with(
            &capture_lock,
            capture_need,
            QueueRank::Normal,
            base_runtime(capture_sink.clone(), None),
        )
        .unwrap();
        capture_order.lock().unwrap().push("capture");
        grant.release();
        capture_sink.text()
    });

    wait_until(
        TEST_TIMEOUT,
        || queue_entry_names(&lock).len() == 1,
        "second capture waiter queued at head with ResourcesBusy",
    );
    // Allow the second capture waiter to enter `HeadLock::Held(main)`.
    thread::sleep(Duration::from_millis(60));

    let gate_order = Arc::clone(&order);
    let gate_lock = lock.clone();
    let gate_thread = thread::spawn(move || {
        let grant = acquire_with(
            &gate_lock,
            Need::of(LockClass::Exclusive, 1, 1, None),
            QueueRank::Gate,
            base_runtime(CaptureSink::default(), None),
        )
        .unwrap();
        gate_order.lock().unwrap().push("gate");
        grant.release();
    });

    wait_until(
        TEST_TIMEOUT,
        || queue_entry_names(&lock).len() == 2,
        "gate waiter queued ahead of capture waiter",
    );
    // Wait for capture waiter to be displaced and drop its LOCK_SH head handle,
    // then release the initial capture holder.
    thread::sleep(Duration::from_millis(60));
    initial.release();

    gate_thread.join().unwrap();
    let capture_out = capture_thread.join().unwrap();
    assert_eq!(*order.lock().unwrap(), vec!["gate", "capture"]);
    assert!(
        capture_out.contains("1 waiter(s) ahead, 0 of them priority, 1 gate(s)"),
        "{capture_out}"
    );
    assert!(queue_entry_names(&lock).is_empty());
}

#[test]
fn slot_cap_mismatch_refuses_and_leaves_queue_clean() {
    let dir = scratch_dir("wait-cap-mismatch");
    let lock = dir.join("heavy.lock");
    let waits = dir.join("waits");
    fs::create_dir(&waits).unwrap();

    // Hold capture slot 0 with cap = 4.
    let holder = acquire_with(
        &lock,
        Need::of(LockClass::Capture, 1, 4, None),
        QueueRank::Normal,
        base_runtime(CaptureSink::default(), None),
    )
    .unwrap();

    let err = acquire_with(
        &lock,
        Need::of(LockClass::Capture, 1, 2, None),
        QueueRank::Normal,
        base_runtime(CaptureSink::default(), Some(waits.clone())),
    )
    .unwrap_err();
    assert!(err.contains("PSIV_CAPTURE_SLOTS=4"), "{err}");
    assert!(queue_entry_names(&lock).is_empty());
    assert!(dir_files(&waits).is_empty());
    holder.release();
}

#[test]
fn periodic_still_waiting_reports_completed_holders_lazily() {
    let dir = scratch_dir("wait-still-line");
    let lock = dir.join("heavy.lock");
    let holder = hold_raw_lock(&lock, MainLockMode::Exclusive);

    let sink = CaptureSink::default();
    let snapshot_starts = Arc::new(AtomicUsize::new(0));
    let starts = Arc::clone(&snapshot_starts);
    let mut runtime = base_runtime(sink.clone(), None);
    runtime.report_interval = Duration::from_millis(60);
    runtime.start_holders_snapshot = Box::new(move |_| {
        starts.fetch_add(1, Ordering::SeqCst);
        Snapshot::new_infallible(
            || {
                vec![ReportedHolder::new(
                    1234,
                    "exclusive",
                    Some(Duration::from_secs(5)),
                    "fake-holder --run",
                )]
            },
            Duration::from_secs(60),
        )
    });

    let lock_clone = lock.clone();
    let handle = thread::spawn(move || {
        acquire_with(
            &lock_clone,
            Need::of(LockClass::Exclusive, 1, 3, None),
            QueueRank::Normal,
            runtime,
        )
    });

    wait_until(
        TEST_TIMEOUT,
        || {
            let text = sink.text();
            text.contains("still waiting for")
                && text.contains("held by pid 1234 (exclusive, up 5 s): fake-holder --run")
        },
        "periodic still-waiting line with completed holder diagnostics",
    );
    assert_eq!(snapshot_starts.load(Ordering::SeqCst), 1);

    drop(holder);
    let grant = handle.join().unwrap().unwrap();
    grant.release();
}

#[test]
fn wedged_diagnostic_writer_does_not_block_lock_grant() {
    let dir = scratch_dir("wait-wedged-writer");
    let lock = dir.join("heavy.lock");
    let holder = hold_raw_lock(&lock, MainLockMode::Exclusive);

    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let mut runtime = base_runtime(CaptureSink::default(), None);
    runtime.write_timeout = Duration::from_millis(30);
    runtime.make_writer = Box::new(move || {
        BoundedWriter::new(BlockingSink {
            entered: entered_tx,
            release: release_rx,
        })
    });

    let lock_clone = lock.clone();
    let handle = thread::spawn(move || {
        acquire_with(
            &lock_clone,
            Need::of(LockClass::Exclusive, 1, 3, None),
            QueueRank::Normal,
            runtime,
        )
    });

    entered_rx.recv_timeout(TEST_TIMEOUT).unwrap();
    drop(holder);
    let grant = handle.join().unwrap().unwrap();
    assert!(queue_entry_names(&lock).is_empty());
    grant.release();
    let _ = release_tx.send(());
}

#[test]
fn displaced_head_ignores_stale_blocker_flock_error() {
    let dir = scratch_dir("wait-displaced-stale-enolck");
    let lock = dir.join("heavy.lock");
    let holder = hold_raw_lock(&lock, MainLockMode::Exclusive);

    let (started_tx, started_rx) = mpsc::channel();
    let (fail_tx, fail_rx) = mpsc::channel();
    let fail_rx = Arc::new(Mutex::new(fail_rx));
    let attempts = Arc::new(AtomicUsize::new(0));

    let lock_clone = lock.clone();
    let normal_attempts = Arc::clone(&attempts);
    let normal_thread = thread::spawn(move || {
        let mut runtime = base_runtime(CaptureSink::default(), None);
        runtime.poll_interval = Duration::from_millis(150);
        runtime.blocker_lock = Box::new(move || {
            let attempt = normal_attempts.fetch_add(1, Ordering::SeqCst);
            let tx = started_tx.clone();
            let rx = Arc::clone(&fail_rx);
            Box::new(move |file, mode| {
                if attempt == 0 {
                    let _ = tx.send(());
                    let _ = rx.lock().unwrap().recv();
                    return Err(io::Error::from_raw_os_error(37)); // ENOLCK
                }
                lock_blocking(file, mode)
            })
        });
        acquire_with(
            &lock_clone,
            Need::of(LockClass::Exclusive, 1, 3, None),
            QueueRank::Normal,
            runtime,
        )
    });

    started_rx.recv_timeout(TEST_TIMEOUT).unwrap();

    // Displace normal with a priority waiter before releasing the stale ENOLCK.
    let prio_lock = lock.clone();
    let prio_thread = thread::spawn(move || {
        acquire_with(
            &prio_lock,
            Need::of(LockClass::Exclusive, 1, 3, None),
            QueueRank::Priority,
            base_runtime(CaptureSink::default(), None),
        )
    });

    wait_until(
        TEST_TIMEOUT,
        || queue_entry_names(&lock).len() == 2,
        "priority waiter displacing normal before stale ENOLCK",
    );
    fail_tx.send(()).unwrap();
    // Wait briefly so normal processes the stale ENOLCK while still displaced.
    thread::sleep(Duration::from_millis(50));
    drop(holder);

    let prio_grant = prio_thread.join().unwrap().unwrap();
    prio_grant.release();
    let normal_grant = normal_thread.join().unwrap().unwrap();
    normal_grant.release();
    assert!(queue_entry_names(&lock).is_empty());
}

#[test]
fn kernel_failure_does_not_wait_for_a_stalled_parent_lookup() {
    let dir = scratch_dir("gate-lock-failed-stalled");
    let lock = dir.join("heavy.lock");
    let waits = dir.join("waits");
    fs::create_dir(&waits).unwrap();
    let _holder = hold_raw_lock(&lock, MainLockMode::Exclusive);
    let mut runtime = base_runtime(CaptureSink::default(), Some(waits.clone()));
    let (started, waiting) = mpsc::channel();
    let (finish, release) = mpsc::channel();
    runtime.parent_probe = Box::new(move |_| {
        started.send(()).unwrap();
        let _ = release.recv();
        Ok(None)
    });
    let mut waiting = Some(waiting);
    runtime.blocker_lock = Box::new(move || {
        let waiting = waiting.take().unwrap();
        Box::new(move |_, _| {
            waiting.recv_timeout(TEST_TIMEOUT).unwrap();
            Err(io::Error::from_raw_os_error(nix::libc::ENOLCK))
        })
    });
    let path = lock.clone();
    let (done, result) = mpsc::channel();
    let task = thread::spawn(move || {
        let res = acquire_with(
            &path,
            Need::of(LockClass::Exclusive, 1, 3, None),
            QueueRank::Normal,
            runtime,
        );
        done.send(res.unwrap_err()).unwrap();
    });
    let answer = result.recv_timeout(TEST_TIMEOUT);
    // Always release the observer before a failing assertion.
    let _ = finish.send(());
    task.join().unwrap();
    let error = answer.expect("a failed flock must not join an unresponsive procfs reader");
    assert!(
        error.contains(&io::Error::from_raw_os_error(nix::libc::ENOLCK).to_string()),
        "{error}"
    );
    assert!(queue_entry_names(&lock).is_empty());
    assert!(dir_files(&waits).is_empty());
}

#[test]
fn cancelling_a_queued_wait_leaves_queue_and_drops_runner_notice() {
    let dir = scratch_dir("wait-cancel");
    let lock = dir.join("heavy.lock");
    let waits = dir.join("waits");
    fs::create_dir(&waits).unwrap();
    let holder = hold_raw_lock(&lock, MainLockMode::Exclusive);

    let stop = Arc::new(AtomicBool::new(false));
    let stop_check = Arc::clone(&stop);
    let mut runtime = base_runtime(CaptureSink::default(), Some(waits.clone()));
    runtime.should_stop = Box::new(move || stop_check.load(Ordering::SeqCst));

    let path = lock.clone();
    let worker = thread::spawn(move || {
        acquire_cancellable(
            &path,
            Need::of(LockClass::Exclusive, 1, 3, None),
            QueueRank::Gate,
            runtime,
        )
    });

    wait_until(
        TEST_TIMEOUT,
        || !queue_entry_names(&lock).is_empty() && !dir_files(&waits).is_empty(),
        "waiter never entered queue and runner wait dir",
    );
    let began = Instant::now();
    stop.store(true, Ordering::SeqCst);
    let err = worker.join().unwrap().unwrap_err();
    assert!(matches!(err, WaitError::Cancelled), "{err:?}");
    assert!(began.elapsed() < Duration::from_secs(2));
    assert!(queue_entry_names(&lock).is_empty());
    assert!(dir_files(&waits).is_empty());

    drop(holder);
    let probe = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&lock)
        .unwrap();
    wait_until(
        TEST_TIMEOUT,
        || crate::lock_probe::probe_exclusive(&probe).is_ok(),
        "abandoned head blocker leaked main lock",
    );
}

mod diagnostics;
mod timing_and_recheck;
