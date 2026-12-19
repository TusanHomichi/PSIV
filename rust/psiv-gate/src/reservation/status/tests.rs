//! Injectable unit and live-churn tests for `reservation::status`:
//! bounded status timeouts, zero partial reports, `WhenUnseen` vs `Always`,
//! deduplication, device/cap/old-protocol classification, missing metadata,
//! `fdinfo` page-race recovery, and concurrent flock/directory churn.

use super::*;
use crate::admission::{
    CAPTURE_FILE_KIND, CLASS_FILE_KIND, QueueRank, ResourceKind, UNIT_FILE_KIND, mutex_path,
    numbered_path, queue_dir, take_files,
};
use crate::flock::{DeviceId, LockMode, LockSource, parse_lock_lines};
use crate::lock_reporting::STATUS_PENDING_NOTICE;
use psiv_testkit::scratch_dir;
use std::fs::{self, File, OpenOptions};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, symlink};
use std::sync::atomic::AtomicUsize;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Instant;

const TEST_TIMEOUT: Duration = Duration::from_secs(5);
const FOREIGN: DeviceId = DeviceId::new(0xfe, 0xfe);
const UNSEEN_PID: u32 = 4_194_000;

#[derive(Default)]
struct Gate {
    open: Mutex<bool>,
    condvar: Condvar,
}

impl Gate {
    fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    fn open(&self) {
        let mut guard = self.open.lock().unwrap();
        *guard = true;
        self.condvar.notify_all();
    }

    fn is_open(&self) -> bool {
        *self.open.lock().unwrap()
    }

    fn wait(&self, timeout: Duration) -> bool {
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
    entered: Arc<Gate>,
    release: Arc<Gate>,
    written: Arc<Mutex<Vec<u8>>>,
}

impl Write for BlockingSink {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.entered.open();
        let _ = self.release.wait(TEST_TIMEOUT);
        self.written.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct ChurnWorkers {
    stop: Arc<AtomicBool>,
    handles: Vec<JoinHandle<()>>,
}

impl Drop for ChurnWorkers {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        for handle in self.handles.drain(..) {
            let _ = handle.join();
        }
    }
}

fn held_lock(
    pid: Option<u32>,
    device: DeviceId,
    inode: u64,
    mode: LockMode,
    source: LockSource,
) -> HeldLock {
    HeldLock {
        pid,
        lock_pid: pid,
        device,
        inode,
        mode,
        source,
    }
}

fn real_dev_ino(path: &Path) -> (DeviceId, u64) {
    let meta = fs::metadata(path).unwrap();
    (DeviceId::from_raw_dev(meta.dev()), meta.ino())
}

fn escape_mountinfo_bytes(path: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(path.len());
    for &b in path {
        match b {
            b' ' | b'\t' | b'\n' | b'\\' => out.extend_from_slice(format!("\\{b:03o}").as_bytes()),
            other => out.push(other),
        }
    }
    out
}

fn mountinfo_line(id: u32, dev: DeviceId, mountpoint: &Path) -> Vec<u8> {
    let mut line = format!("{id} 1 {}:{} / ", dev.major, dev.minor).into_bytes();
    line.extend_from_slice(&escape_mountinfo_bytes(mountpoint.as_os_str().as_bytes()));
    line.extend_from_slice(b" rw - btrfs pool rw");
    line
}

fn write_mountinfo(path: &Path, entries: &[(u32, DeviceId, &Path)]) {
    let mut raw = Vec::new();
    for &(id, dev, point) in entries {
        raw.extend_from_slice(&mountinfo_line(id, dev, point));
        raw.push(b'\n');
    }
    fs::write(path, raw).unwrap();
}

fn lock_line(serial: usize, write: bool, pid: Option<u32>, device: DeviceId, inode: u64) -> String {
    let mode = if write { "WRITE" } else { "READ" };
    let pid_text = pid.map_or_else(|| "-1".to_owned(), |p| p.to_string());
    format!(
        "{serial}: FLOCK  ADVISORY  {mode} {pid_text} {}:{inode} 0 EOF",
        device.to_hex_string()
    )
}

struct SyntheticProc {
    root: PathBuf,
    self_pid: u32,
}

impl SyntheticProc {
    fn new(base: &Path, self_pid: u32, mount_dir: &Path, mount_dev: DeviceId) -> Self {
        let root = base.join("proc");
        fs::create_dir_all(root.join("self")).unwrap();
        fs::create_dir_all(root.join(self_pid.to_string()).join("fd")).unwrap();
        fs::create_dir_all(root.join(self_pid.to_string()).join("fdinfo")).unwrap();

        let mut auxv = Vec::new();
        for (k, v) in [(17usize, 100usize), (0usize, 0usize)] {
            auxv.extend_from_slice(&k.to_ne_bytes());
            auxv.extend_from_slice(&v.to_ne_bytes());
        }
        fs::write(root.join("self").join("auxv"), auxv).unwrap();
        fs::write(root.join("uptime"), "1000.00 0.00\n").unwrap();
        fs::write(root.join("locks"), "").unwrap();
        write_mountinfo(
            &root.join("self").join("mountinfo"),
            &[(30, mount_dev, mount_dir)],
        );
        Self { root, self_pid }
    }

    fn env(&self) -> ProcEnv {
        ProcEnv::synthetic(&self.root, self.self_pid)
    }

    fn ensure_pid_dirs(&self, pid: u32) -> PathBuf {
        let dir = self.root.join(pid.to_string());
        fs::create_dir_all(dir.join("fd")).unwrap();
        fs::create_dir_all(dir.join("fdinfo")).unwrap();
        dir
    }

    fn add_fdinfo(
        &self,
        pid: u32,
        fd: u32,
        target: &Path,
        (device, inode): (DeviceId, u64),
        write: bool,
        lock_pid: Option<u32>,
    ) {
        let dir = self.ensure_pid_dirs(pid);
        let fd_link = dir.join("fd").join(fd.to_string());
        if fd_link.symlink_metadata().is_ok() {
            fs::remove_file(&fd_link).unwrap();
        }
        symlink(target, &fd_link).unwrap();
        let line = lock_line(1, write, lock_pid, device, inode);
        fs::write(
            dir.join("fdinfo").join(fd.to_string()),
            format!("pos:\t0\nflags:\t0100002\nlock:\t{line}\n"),
        )
        .unwrap();
    }

    fn set_stat(&self, pid: u32, comm: &str, ppid: u32, start_ticks: u64) {
        let dir = self.ensure_pid_dirs(pid);
        let mut stat = format!("{pid} ({comm}) S {ppid}");
        for _ in 0..17 {
            stat.push_str(" 0");
        }
        stat.push_str(&format!(" {start_ticks} 0\n"));
        fs::write(dir.join("stat"), stat).unwrap();
    }

    fn set_cmdline(&self, pid: u32, raw: &[u8]) {
        let dir = self.ensure_pid_dirs(pid);
        fs::write(dir.join("cmdline"), raw).unwrap();
    }

    fn write_proc_locks(&self, lines: &[String]) {
        let mut text = String::new();
        for line in lines {
            text.push_str(line);
            text.push('\n');
        }
        fs::write(self.root.join("locks"), text).unwrap();
    }

    fn write_mountinfo(&self, entries: &[(u32, DeviceId, &Path)]) {
        write_mountinfo(&self.root.join("self").join("mountinfo"), entries);
    }
}

fn synthetic_pid_base() -> u32 {
    if std::process::id() < 2_000_000 {
        3_000_000
    } else {
        500_000
    }
}

#[test]
fn status_timeout_emits_pending_without_partial_census_and_stops_before_queue() {
    assert_eq!(DEFAULT_STATUS_TIMEOUT, Duration::from_secs(1));
    assert_eq!(DEFAULT_WRITE_TIMEOUT, Duration::from_secs(1));

    let tmp = scratch_dir("status-timeout");
    let base = fs::canonicalize(tmp.path()).unwrap();
    let lock = base.join("continuation-heavy.lock");
    File::create(&lock).unwrap();
    let (dev, _) = real_dev_ino(&lock);
    let proc = SyntheticProc::new(&base, synthetic_pid_base(), &base, dev);

    // 1. Cooperative `stopped` after sampling skips holders, cmdlines, and queue creation.
    let stopped = AtomicBool::new(false);
    let mut direct_out = Vec::new();
    let direct_req = StatusRequest {
        env: proc.env(),
        path: lock.clone(),
        cap: 3,
        budget: Some(16),
    };
    describe_with(&mut direct_out, &direct_req, &stopped, |_, _, _| {
        stopped.store(true, Ordering::Release);
        Ok(Sample {
            owners: vec![LockOwner::new(200, "exclusive")],
            units: 1,
        })
    })
    .unwrap();
    assert!(
        !queue_dir(&lock).exists() && !mutex_path(&lock).exists(),
        "stopped status must not open or create queue files"
    );

    // 2. Blocked discovery times out promptly with ONLY STATUS_PENDING_NOTICE (no partial output).
    let entered = Gate::new();
    let release = Gate::new();
    let scan_done = Gate::new();
    let entered_w = Arc::clone(&entered);
    let release_w = Arc::clone(&release);
    let scan_done_w = Arc::clone(&scan_done);

    let capture = CaptureSink::default();
    let writer = BoundedWriter::new(capture.clone());
    let began = Instant::now();
    let outcome = print_with(
        StatusRequest {
            env: proc.env(),
            path: lock.clone(),
            cap: 3,
            budget: Some(16),
        },
        &writer,
        Duration::from_millis(25),
        TEST_TIMEOUT,
        move |_, _, policy| {
            assert_eq!(policy, ProcLocksRead::Always);
            entered_w.open();
            let _ = release_w.wait(TEST_TIMEOUT);
            scan_done_w.open();
            Ok(Sample {
                owners: vec![LockOwner::new(200, "exclusive")],
                units: 7,
            })
        },
    )
    .unwrap();
    assert_eq!(outcome, BoundedOutputStatus::Pending);
    assert!(began.elapsed() < Duration::from_secs(1));
    assert!(entered.wait(TEST_TIMEOUT));
    assert!(
        !release.is_open(),
        "status must return before scan finishes"
    );
    assert_eq!(capture.text(), format!("{STATUS_PENDING_NOTICE}\n"));
    release.open();
    assert!(scan_done.wait(TEST_TIMEOUT));
    assert!(writer.close_and_wait(TEST_TIMEOUT));
    assert!(
        !queue_dir(&lock).exists(),
        "timed-out worker must stop before creating queue dir"
    );

    // 3. Producer error discards buffered header and propagates without partial output.
    let err_capture = CaptureSink::default();
    let err_writer = BoundedWriter::new(err_capture.clone());
    let err = print_with(
        StatusRequest {
            env: proc.env(),
            path: lock.clone(),
            cap: 3,
            budget: None,
        },
        &err_writer,
        TEST_TIMEOUT,
        TEST_TIMEOUT,
        |_, _, _| {
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "scan failed",
            ))
        },
    )
    .expect_err("sampling error must propagate");
    assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
    assert!(
        err_capture.text().is_empty(),
        "failed status must not publish partial output: {:?}",
        err_capture.text()
    );
    assert!(err_writer.close_and_wait(TEST_TIMEOUT));

    // 4. Blocking on `<lock>.mutex` AFTER holders were written still emits ONLY pending notice.
    let queue = Queue::open(&lock).unwrap();
    let queue_guard = queue.lock().unwrap();
    let mutex_capture = CaptureSink::default();
    let mutex_writer = BoundedWriter::new(mutex_capture.clone());
    let mutex_began = Instant::now();
    let mutex_outcome = print_with(
        StatusRequest {
            env: proc.env(),
            path: lock.clone(),
            cap: 3,
            budget: Some(16),
        },
        &mutex_writer,
        Duration::from_millis(25),
        TEST_TIMEOUT,
        |_, _, _| {
            Ok(Sample {
                owners: vec![LockOwner::new(200, "build")],
                units: 7,
            })
        },
    )
    .unwrap();
    assert_eq!(mutex_outcome, BoundedOutputStatus::Pending);
    assert!(mutex_began.elapsed() < Duration::from_secs(1));
    assert_eq!(
        mutex_capture.text(),
        format!("{STATUS_PENDING_NOTICE}\n"),
        "partial header/holders must never be published when queue snapshot blocks"
    );
    drop(queue_guard);
    assert!(mutex_writer.close_and_wait(TEST_TIMEOUT));

    // 5. Blocked output sink returns OutputBlocked promptly without hanging.
    let sink_entered = Gate::new();
    let sink_release = Gate::new();
    let sink_written = Arc::new(Mutex::new(Vec::new()));
    let blocked_writer = BoundedWriter::new(BlockingSink {
        entered: Arc::clone(&sink_entered),
        release: Arc::clone(&sink_release),
        written: Arc::clone(&sink_written),
    });
    let sink_began = Instant::now();
    let sink_outcome = print_with(
        StatusRequest {
            env: proc.env(),
            path: lock,
            cap: 3,
            budget: None,
        },
        &blocked_writer,
        TEST_TIMEOUT,
        Duration::from_millis(25),
        |_, _, _| Ok(Sample::default()),
    )
    .unwrap();
    assert_eq!(sink_outcome, BoundedOutputStatus::OutputBlocked);
    assert!(sink_began.elapsed() < Duration::from_secs(1));
    assert!(sink_entered.wait(TEST_TIMEOUT));
    sink_release.open();
    assert!(blocked_writer.close_and_wait(TEST_TIMEOUT));
}

#[test]
fn holders_uses_when_unseen_while_status_always_reads_proc_locks() {
    let tmp = scratch_dir("status-when-unseen");
    let base = fs::canonicalize(tmp.path()).unwrap();
    let lock = base.join("continuation-heavy.lock");
    File::create(&lock).unwrap();
    let (dev, lock_ino) = real_dev_ino(&lock);

    let self_pid = synthetic_pid_base();
    let visible_pid = self_pid + 1;
    let proc = SyntheticProc::new(&base, self_pid, &base, dev);
    proc.add_fdinfo(self_pid, 3, &lock, (dev, lock_ino), false, Some(self_pid));
    proc.set_cmdline(self_pid, b"self-waiter\0");
    proc.add_fdinfo(
        visible_pid,
        4,
        &lock,
        (dev, lock_ino),
        true,
        Some(visible_pid),
    );
    proc.set_stat(visible_pid, "worker", 1, 90_000);
    proc.set_cmdline(visible_pid, b"cargo\0test\0");
    proc.write_proc_locks(&[lock_line(1, true, Some(UNSEEN_PID), dev, lock_ino)]);

    // 1. `holders_in` uses WhenUnseen: sees visible_pid, excludes self_pid, skips /proc/locks.
    let observed = holders_in(&proc.env(), &lock).unwrap();
    assert_eq!(
        observed,
        vec![HolderObservation::new(
            visible_pid,
            "exclusive",
            Some(Duration::from_secs(100)),
            "cargo test"
        )]
    );
    // Proves /proc/locks was not even opened when another holder is visible via fdinfo.
    let unreadable_locks_env = proc.env().with_proc_locks(&base);
    assert_eq!(holders_in(&unreadable_locks_env, &lock).unwrap(), observed);

    // 2. Negative control: `status` reads /proc/locks Always and includes self, visible, and unseen.
    let capture = CaptureSink::default();
    let writer = BoundedWriter::new(capture.clone());
    let outcome = print_with(
        StatusRequest {
            env: proc.env(),
            path: lock.clone(),
            cap: 3,
            budget: None,
        },
        &writer,
        TEST_TIMEOUT,
        TEST_TIMEOUT,
        sample,
    )
    .unwrap();
    assert_eq!(outcome, BoundedOutputStatus::Complete);
    assert!(writer.close_and_wait(TEST_TIMEOUT));
    let text = capture.text();
    assert!(
        text.contains(&format!("  {self_pid} shared: self-waiter\n")),
        "status must include self holder: {text}"
    );
    assert!(
        text.contains(&format!("  {visible_pid} exclusive: cargo test\n")),
        "status must include fdinfo holder: {text}"
    );
    assert!(
        text.contains(&format!("  {UNSEEN_PID} exclusive: ?\n")),
        "status must always read /proc/locks: {text}"
    );

    let err_capture = CaptureSink::default();
    let err_writer = BoundedWriter::new(err_capture);
    assert!(
        print_with(
            StatusRequest {
                env: unreadable_locks_env,
                path: lock.clone(),
                cap: 3,
                budget: None,
            },
            &err_writer,
            TEST_TIMEOUT,
            TEST_TIMEOUT,
            sample,
        )
        .is_err(),
        "status with unreadable /proc/locks must fail under Always"
    );
    assert!(err_writer.close_and_wait(TEST_TIMEOUT));

    // 3. When fdinfo sees only self_pid (no OTHER holder), WhenUnseen falls back to /proc/locks.
    fs::remove_dir_all(proc.root.join(visible_pid.to_string())).unwrap();
    let fallback = holders_in(&proc.env(), &lock).unwrap();
    assert_eq!(
        fallback,
        vec![HolderObservation::new(UNSEEN_PID, "exclusive", None, "?")]
    );
}

mod reservations;

#[test]
fn gate_refusal_filters_sibling_and_foreign_locks_even_on_proc_fallback() {
    let tmp = scratch_dir("gate-refusal-ids");
    let base = fs::canonicalize(tmp.path()).unwrap();
    let lock = base.join(".lock");
    let sibling = base.join(".lock.other");
    File::create(&lock).unwrap();
    File::create(&sibling).unwrap();
    let (dev, ino) = real_dev_ino(&lock);
    let (_, other) = real_dev_ino(&sibling);
    assert_ne!(dev, FOREIGN);
    let pid = synthetic_pid_base();
    let proc = SyntheticProc::new(&base, pid, &base, dev);
    proc.write_proc_locks(&[
        lock_line(1, true, Some(pid + 1), dev, other),
        lock_line(2, true, Some(pid + 2), FOREIGN, ino),
        lock_line(3, true, Some(pid + 3), dev, ino),
    ]);
    proc.add_fdinfo(pid + 4, 4, &sibling, (dev, other), true, Some(pid + 4));
    proc.add_fdinfo(pid + 5, 5, &lock, (FOREIGN, ino), true, Some(pid + 5));
    assert_eq!(gate_pids(&proc.env(), &lock).unwrap(), [pid + 3]);
    // Once the real holder is visible through fdinfo we must succeed even
    // when the global /proc/locks file cannot be read.
    proc.add_fdinfo(pid + 6, 6, &lock, (dev, ino), true, Some(pid + 6));
    let unreadable = proc.env().with_proc_locks(&base);
    assert_eq!(gate_pids(&unreadable, &lock).unwrap(), [pid + 6]);
}
