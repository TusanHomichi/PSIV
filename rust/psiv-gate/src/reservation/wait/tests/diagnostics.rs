//! Integration-focused `acquire_with` queue-mutex and blocked-observer tests.
//!
//! Covers queue-mutex freedom during wait reporting/discovery, blocked holder
//! discovery, and blocked `process_age`/`cmdline` metadata on both grant and
//! cancellation paths.

use super::super::acquire_with;
use super::super::blocker::lock_blocking;
use super::{
    CaptureSink, TEST_TIMEOUT, base_runtime, dir_files, file_is_flocked, hold_raw_lock,
    open_fd_targets, queue_entry_names, wait_until,
};
use crate::admission::{LockClass, MainLockMode, Need, Queue, QueueRank, mutex_path};
use crate::lock_reporting::{
    BoundedWriter, DEFAULT_COMMAND_CHARS, DEFAULT_REFRESH_INTERVAL, HolderObservation,
    HolderObserver, LockOwner, OwnerReadPolicy, ProcessMetadata, Snapshot,
    observe_holders_excluding,
};
use psiv_testkit::scratch_dir;
use std::fs;
use std::io::{self, Write};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

#[derive(Default)]
pub(super) struct Gate {
    open: Mutex<bool>,
    condvar: Condvar,
}

impl Gate {
    pub(super) fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub(super) fn open(&self) {
        let mut guard = self.open.lock().unwrap();
        *guard = true;
        self.condvar.notify_all();
    }

    pub(super) fn is_open(&self) -> bool {
        *self.open.lock().unwrap()
    }

    pub(super) fn wait(&self, timeout: Duration) -> bool {
        let guard = self.open.lock().unwrap();
        if *guard {
            return true;
        }
        let (guard, _) = self
            .condvar
            .wait_timeout_while(guard, timeout, |ready| !*ready)
            .unwrap();
        *guard
    }
}

pub(super) struct OpenOnDrop(pub(super) Arc<Gate>);

impl Drop for OpenOnDrop {
    fn drop(&mut self) {
        self.0.open();
    }
}

struct EventSinkInner {
    buf: Mutex<Vec<u8>>,
    condvar: Condvar,
    on_write: Option<Box<dyn Fn() + Send + Sync>>,
}

#[derive(Clone)]
pub(super) struct EventSink {
    inner: Arc<EventSinkInner>,
}

impl EventSink {
    pub(super) fn new() -> Self {
        Self {
            inner: Arc::new(EventSinkInner {
                buf: Mutex::new(Vec::new()),
                condvar: Condvar::new(),
                on_write: None,
            }),
        }
    }

    fn with_hook(hook: impl Fn() + Send + Sync + 'static) -> Self {
        Self {
            inner: Arc::new(EventSinkInner {
                buf: Mutex::new(Vec::new()),
                condvar: Condvar::new(),
                on_write: Some(Box::new(hook)),
            }),
        }
    }

    pub(super) fn text(&self) -> String {
        String::from_utf8_lossy(&self.inner.buf.lock().unwrap()).into_owned()
    }

    pub(super) fn wait_for(
        &self,
        timeout: Duration,
        mut pred: impl FnMut(&str) -> bool,
        what: &str,
    ) -> String {
        let deadline = Instant::now() + timeout;
        let mut guard = self.inner.buf.lock().unwrap();
        loop {
            let text = String::from_utf8_lossy(&guard).into_owned();
            if pred(&text) {
                return text;
            }
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                panic!("timed out waiting for {what}; captured={text:?}");
            };
            let (next, _) = self.inner.condvar.wait_timeout(guard, remaining).unwrap();
            guard = next;
        }
    }
}

impl Write for EventSink {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if let Some(hook) = self.inner.on_write.as_ref() {
            hook();
        }
        let mut guard = self.inner.buf.lock().unwrap();
        guard.extend_from_slice(bytes);
        self.inner.condvar.notify_all();
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn pending_still_lines(text: &str) -> usize {
    text.lines()
        .filter(|line| {
            line.starts_with("still waiting for ") && line.contains("holder diagnostics pending")
        })
        .count()
}

struct BlockingDiscoveryObserver {
    entered: Arc<Gate>,
    release: Arc<Gate>,
    done: Arc<Gate>,
    seen_policies: Mutex<Vec<OwnerReadPolicy>>,
}

impl HolderObserver for BlockingDiscoveryObserver {
    type Error = &'static str;

    fn lock_owners(
        &self,
        _lock: &Path,
        policy: OwnerReadPolicy,
    ) -> Result<Vec<LockOwner>, Self::Error> {
        self.seen_policies.lock().unwrap().push(policy);
        self.entered.open();
        let _ = self.release.wait(TEST_TIMEOUT * 2);
        self.done.open();
        Ok(Vec::new())
    }

    fn process_metadata(&self, _pid: u32) -> ProcessMetadata {
        ProcessMetadata::absent()
    }
}

#[derive(Clone, Copy, Debug)]
enum MetadataField {
    ProcessAge,
    Cmdline,
}

struct BlockingMetadataObserver {
    field: MetadataField,
    entered: Arc<Gate>,
    release: Arc<Gate>,
    done: Arc<Gate>,
    seen_policies: Mutex<Vec<OwnerReadPolicy>>,
}

impl HolderObserver for BlockingMetadataObserver {
    type Error = &'static str;

    fn lock_owners(
        &self,
        _lock: &Path,
        policy: OwnerReadPolicy,
    ) -> Result<Vec<LockOwner>, Self::Error> {
        self.seen_policies.lock().unwrap().push(policy);
        Ok(vec![LockOwner::new(999_999, "exclusive")])
    }

    fn process_metadata(&self, _pid: u32) -> ProcessMetadata {
        let age = match self.field {
            MetadataField::ProcessAge => {
                self.entered.open();
                let _ = self.release.wait(TEST_TIMEOUT * 2);
                self.done.open();
                Some(Duration::from_secs(3))
            }
            MetadataField::Cmdline => Some(Duration::from_secs(3)),
        };
        let cmdline = match self.field {
            MetadataField::ProcessAge => Some("holder worker"),
            MetadataField::Cmdline => {
                self.entered.open();
                let _ = self.release.wait(TEST_TIMEOUT * 2);
                self.done.open();
                Some("holder worker")
            }
        };
        ProcessMetadata::from_text(age, cmdline)
    }
}

#[test]
fn waiter_reports_and_starts_discovery_outside_queue_mutex() {
    let dir = scratch_dir("wait-outside-mutex");
    let lock = dir.join("heavy.lock");
    let waits = dir.join("waits");
    fs::create_dir(&waits).unwrap();
    let holder = hold_raw_lock(&lock, MainLockMode::Exclusive);

    // Negative control: our independent `<lock>.mutex` probe reports `true` while
    // `Queue::lock` holds the mutex and `false` once released.
    let mutex = mutex_path(&lock);
    let queue = Queue::open(&lock).unwrap();
    {
        let _held_mutex = queue.lock().unwrap();
        assert!(
            file_is_flocked(&mutex),
            "independent probe must detect an actively held queue mutex"
        );
        assert!(queue.try_lock().unwrap().is_none());
    }
    assert!(!file_is_flocked(&mutex));

    let make_writer_mutex_held = Arc::new(Mutex::new(Vec::<bool>::new()));
    let write_mutex_held = Arc::new(Mutex::new(Vec::<bool>::new()));
    let snapshot_factory_mutex_held = Arc::new(Mutex::new(Vec::<bool>::new()));
    let scan_entered = Gate::new();
    let scan_release = Gate::new();
    let _unblock_scan = OpenOnDrop(Arc::clone(&scan_release));

    let mutex_for_hook = mutex.clone();
    let write_probe = Arc::clone(&write_mutex_held);
    let probe_seq = Arc::new(AtomicUsize::new(0));
    let seq_for_hook = Arc::clone(&probe_seq);
    let sink = EventSink::with_hook(move || {
        let before = seq_for_hook.load(Ordering::SeqCst);
        let held = file_is_flocked(&mutex_for_hook);
        let after = seq_for_hook.load(Ordering::SeqCst);
        // Ignore a sample that overlapped the test's own `probe_thread` lock.
        if before == after && before.is_multiple_of(2) {
            write_probe.lock().unwrap().push(held);
        }
    });

    let mut runtime = base_runtime(CaptureSink::default(), Some(waits.clone()));
    runtime.poll_interval = Duration::from_millis(15);
    runtime.report_interval = Duration::from_millis(35);

    let mutex_for_writer = mutex.clone();
    let writer_probe = Arc::clone(&make_writer_mutex_held);
    let sink_for_writer = sink.clone();
    runtime.make_writer = Box::new(move || {
        writer_probe
            .lock()
            .unwrap()
            .push(file_is_flocked(&mutex_for_writer));
        BoundedWriter::new(sink_for_writer)
    });

    let mutex_for_snap = mutex.clone();
    let snap_probe = Arc::clone(&snapshot_factory_mutex_held);
    let entered_for_snap = Arc::clone(&scan_entered);
    let release_for_snap = Arc::clone(&scan_release);
    runtime.start_holders_snapshot = Box::new(move |_| {
        snap_probe
            .lock()
            .unwrap()
            .push(file_is_flocked(&mutex_for_snap));
        let entered = Arc::clone(&entered_for_snap);
        let release = Arc::clone(&release_for_snap);
        Snapshot::new_infallible(
            move || {
                entered.open();
                let _ = release.wait(TEST_TIMEOUT * 2);
                vec![HolderObservation::new(
                    5150,
                    "exclusive",
                    Some(Duration::from_secs(7)),
                    "probe-holder",
                )]
            },
            Duration::from_secs(60),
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

    assert!(
        scan_entered.wait(TEST_TIMEOUT),
        "periodic snapshot scan never started"
    );

    // While the background holder scan is blocked, acquiring `<lock>.mutex`
    // independently must succeed promptly without stalling on diagnostics.
    let probe_lock = lock.clone();
    let (mutex_tx, mutex_rx) = mpsc::channel();
    let seq_for_probe = Arc::clone(&probe_seq);
    let probe_thread = thread::spawn(move || {
        let q = Queue::open(&probe_lock).unwrap();
        seq_for_probe.fetch_add(1, Ordering::SeqCst);
        let guard = q.lock().unwrap();
        drop(guard);
        seq_for_probe.fetch_add(1, Ordering::SeqCst);
        let _ = mutex_tx.send(());
    });
    mutex_rx
        .recv_timeout(TEST_TIMEOUT)
        .expect("queue mutex must stay free while holder discovery is blocked");
    probe_thread.join().unwrap();

    scan_release.open();
    sink.wait_for(
        TEST_TIMEOUT,
        |text| {
            text.contains("still waiting for ")
                && text.contains("held by pid 5150 (exclusive, up 7 s): probe-holder")
        },
        "completed still-waiting line after unblocking scan",
    );

    drop(holder);
    let grant = done_rx
        .recv_timeout(TEST_TIMEOUT)
        .expect("waiter did not grant after holder release")
        .unwrap();
    handle.join().unwrap();
    grant.release();

    assert_eq!(*make_writer_mutex_held.lock().unwrap(), vec![false]);
    assert_eq!(*snapshot_factory_mutex_held.lock().unwrap(), vec![false]);
    let writes = write_mutex_held.lock().unwrap();
    assert!(writes.len() >= 2, "expected wait + still lines: {writes:?}");
    assert!(
        writes.iter().all(|&held| !held),
        "formatting/writing ran under queue mutex: {writes:?}"
    );
    assert!(queue_entry_names(&lock).is_empty());
    assert!(dir_files(&waits).is_empty());
}

#[test]
fn real_grant_and_periodic_notices_continue_during_blocked_discovery() {
    let dir = scratch_dir("wait-blocked-discovery");
    let lock = dir.join("heavy.lock");
    let waits = dir.join("waits");
    fs::create_dir(&waits).unwrap();
    let holder = hold_raw_lock(&lock, MainLockMode::Exclusive);

    let entered = Gate::new();
    let release = Gate::new();
    let scan_done = Gate::new();
    let _unblock_scan = OpenOnDrop(Arc::clone(&release));
    let observer = Arc::new(BlockingDiscoveryObserver {
        entered: Arc::clone(&entered),
        release: Arc::clone(&release),
        done: Arc::clone(&scan_done),
        seen_policies: Mutex::new(Vec::new()),
    });

    let sink = EventSink::new();
    let granted = Gate::new();
    let mut runtime = base_runtime(CaptureSink::default(), Some(waits.clone()));
    runtime.poll_interval = Duration::from_millis(10);
    runtime.report_interval = Duration::from_millis(25);
    let sink_for_writer = sink.clone();
    runtime.make_writer = Box::new(move || BoundedWriter::new(sink_for_writer));
    let obs_for_snap = Arc::clone(&observer);
    runtime.start_holders_snapshot = Box::new(move |target| {
        let obs = Arc::clone(&obs_for_snap);
        let path = target.to_path_buf();
        Snapshot::new(
            move || {
                observe_holders_excluding(
                    obs.as_ref(),
                    &path,
                    std::process::id(),
                    DEFAULT_COMMAND_CHARS,
                )
            },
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

    assert!(entered.wait(TEST_TIMEOUT), "discovery observer never ran");
    sink.wait_for(
        TEST_TIMEOUT,
        |text| pending_still_lines(text) >= 2,
        "at least two pending still-waiting lines during blocked discovery",
    );
    assert!(
        !granted.is_open(),
        "blocked discovery cannot bypass a real lock holder"
    );

    drop(holder);
    let grant = done_rx
        .recv_timeout(TEST_TIMEOUT)
        .expect("blocked discovery must not delay a real grant")
        .unwrap();
    assert!(
        !release.is_open(),
        "grant must complete before discovery unblocks"
    );
    let output = sink.text();
    assert!(output.contains("holder diagnostics pending"), "{output}");
    assert!(pending_still_lines(&output) >= 2, "{output}");
    assert_eq!(
        *observer.seen_policies.lock().unwrap(),
        vec![OwnerReadPolicy::WhenUnseen]
    );
    assert!(queue_entry_names(&lock).is_empty());
    assert!(dir_files(&waits).is_empty());

    grant.release();
    release.open();
    handle.join().unwrap();
    assert!(
        scan_done.wait(TEST_TIMEOUT),
        "blocked discovery worker never exited after release"
    );
}

fn exercise_blocked_metadata(field: MetadataField, cancel: bool) {
    let dir = scratch_dir(&format!("wait-meta-{field:?}-{cancel}"));
    let lock = dir.join("heavy.lock");
    let waits = dir.join("waits");
    fs::create_dir(&waits).unwrap();
    let mut holder = Some(hold_raw_lock(&lock, MainLockMode::Exclusive));
    let before_fds = open_fd_targets(&lock, &waits);

    let entered = Gate::new();
    let release = Gate::new();
    let metadata_done = Gate::new();
    let kernel_done = Gate::new();
    let _unblock_metadata = OpenOnDrop(Arc::clone(&release));
    let observer = Arc::new(BlockingMetadataObserver {
        field,
        entered: Arc::clone(&entered),
        release: Arc::clone(&release),
        done: Arc::clone(&metadata_done),
        seen_policies: Mutex::new(Vec::new()),
    });

    let sink = EventSink::new();
    let finished = Gate::new();
    let (abort_tx, abort_rx) = mpsc::channel::<io::Result<Option<u32>>>();
    let abort_rx = Arc::new(Mutex::new(abort_rx));

    let mut runtime = base_runtime(CaptureSink::default(), Some(waits.clone()));
    runtime.poll_interval = Duration::from_millis(10);
    runtime.report_interval = Duration::from_millis(25);
    let sink_for_writer = sink.clone();
    runtime.make_writer = Box::new(move || BoundedWriter::new(sink_for_writer));
    let obs_for_snap = Arc::clone(&observer);
    runtime.start_holders_snapshot = Box::new(move |target| {
        let obs = Arc::clone(&obs_for_snap);
        let path = target.to_path_buf();
        Snapshot::new(
            move || {
                observe_holders_excluding(
                    obs.as_ref(),
                    &path,
                    std::process::id(),
                    DEFAULT_COMMAND_CHARS,
                )
            },
            DEFAULT_REFRESH_INTERVAL,
        )
    });
    let kernel_done_factory = Arc::clone(&kernel_done);
    runtime.blocker_lock = Box::new(move || {
        let done = Arc::clone(&kernel_done_factory);
        Box::new(move |file, mode| {
            let _notify = OpenOnDrop(done);
            lock_blocking(file, mode)
        })
    });
    if cancel {
        let rx = Arc::clone(&abort_rx);
        runtime.parent_probe = Box::new(move |_| {
            rx.lock()
                .unwrap()
                .recv_timeout(TEST_TIMEOUT * 2)
                .unwrap_or(Ok(None))
        });
    }

    let lock_clone = lock.clone();
    let finished_worker = Arc::clone(&finished);
    let (done_tx, done_rx) = mpsc::channel();
    let handle = thread::spawn(move || {
        let res = acquire_with(
            &lock_clone,
            Need::of(LockClass::Exclusive, 1, 3, None),
            QueueRank::Normal,
            runtime,
        );
        finished_worker.open();
        let _ = done_tx.send(res);
    });

    assert!(
        entered.wait(TEST_TIMEOUT),
        "blocked metadata lookup for {field:?} never ran"
    );
    sink.wait_for(
        TEST_TIMEOUT,
        |text| pending_still_lines(text) >= 2,
        "at least two pending still-waiting lines while metadata is blocked",
    );
    assert!(
        !finished.is_open(),
        "waiter must remain blocked while holder holds"
    );

    if cancel {
        abort_tx.send(Ok(Some(8888))).unwrap();
        let err = done_rx
            .recv_timeout(TEST_TIMEOUT)
            .expect("cancellation must not wait for blocked metadata")
            .unwrap_err();
        assert!(
            !release.is_open(),
            "cancellation must return before metadata unblocks"
        );
        assert!(err.contains("parent pid 8888"), "{err}");
        let output = sink.text();
        assert!(pending_still_lines(&output) >= 2, "{output}");
        assert!(queue_entry_names(&lock).is_empty());
        assert!(dir_files(&waits).is_empty());

        drop(holder.take());
        assert!(
            kernel_done.wait(TEST_TIMEOUT),
            "abandoned kernel blocker never exited after holder release"
        );
        // `run_blocker` drops its `File` immediately after `lock_blocking` returns.
        let mut expected_fds = before_fds;
        expected_fds.remove(&lock);
        wait_until(
            TEST_TIMEOUT,
            || !file_is_flocked(&lock) && open_fd_targets(&lock, &waits).is_subset(&expected_fds),
            "abandoned kernel blocker to release lock and close descriptor",
        );
    } else {
        drop(holder.take());
        let grant = done_rx
            .recv_timeout(TEST_TIMEOUT)
            .expect("grant must not wait for blocked metadata")
            .unwrap();
        assert!(
            !release.is_open(),
            "grant must return before metadata unblocks"
        );
        let output = sink.text();
        assert!(pending_still_lines(&output) >= 2, "{output}");
        assert!(queue_entry_names(&lock).is_empty());
        assert!(dir_files(&waits).is_empty());
        assert!(kernel_done.wait(TEST_TIMEOUT));
        grant.release();
    }

    assert_eq!(
        *observer.seen_policies.lock().unwrap(),
        vec![OwnerReadPolicy::WhenUnseen]
    );
    release.open();
    handle.join().unwrap();
    assert!(
        metadata_done.wait(TEST_TIMEOUT),
        "blocked metadata worker for {field:?} never exited after release"
    );
}

#[test]
fn grants_and_periodic_notices_survive_blocked_metadata_fields() {
    for field in [MetadataField::ProcessAge, MetadataField::Cmdline] {
        exercise_blocked_metadata(field, false);
    }
}

#[test]
fn cancellation_survives_blocked_metadata_fields_and_cleans_up() {
    for field in [MetadataField::ProcessAge, MetadataField::Cmdline] {
        exercise_blocked_metadata(field, true);
    }
}
