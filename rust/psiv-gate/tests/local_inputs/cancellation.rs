//! Black-box Linux cancellation tests for `psiv-gate local-inputs link` (PSIV #887).
//!
//! Exercises `SIGTERM` and `SIGINT` delivery while:
//! 1. waiting on the shared cache entry lock (`build/inputs/.<label>.lock`),
//! 2. blocked in heavy-build lock reservation (`continuation-heavy.lock` + `PROJ_WAIT_DIR`), and
//! 3. running the pack builder, including a detached `setsid` grandchild that resists `SIGTERM`.
//!
//! Uses only throwaway synthetic scratch repositories and fake builders; never touches
//! real ROMs, `runtime-pack/`, `reference/`, or native game inputs.

use std::env;
use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use nix::errno::Errno;
use nix::sys::signal::{Signal, kill};
use nix::unistd::{Pid, setsid};
use psiv_gate::admission::{HEAVY_LOCK_NAME, queue_dir};
use psiv_gate::local_inputs::{ENTRIES, EXIT_OK, ROM_NAME};
use psiv_gate::lock_reporting::RUNNER_WAIT_ENV;
use psiv_gate::procfs::{PROC_ROOT, read_stat};

use super::support::{
    EXE, ScratchRepo, TIMEOUT, assert_unlocked, collect_paths, dir_names, path_with_bin,
    scrub_lock_env,
};

const HELPER_TEST_NAME: &str = "cancellation::cancellation_helper";
const HELPER_ROLE_ENV: &str = "PSIV_CANCEL_HELPER";
const WAIT_CANCEL_BOUND: Duration = Duration::from_secs(5);
const BUILDER_CANCEL_BOUND: Duration = Duration::from_secs(15);
const POLL_STEP: Duration = Duration::from_millis(15);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LockState {
    Absent,
    Free,
    HeldShared,
    HeldExclusive,
}

fn probe_lock_state(path: &Path) -> LockState {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return LockState::Absent,
        Err(err) => panic!("open {} for flock probe: {err}", path.display()),
    };
    match file.try_lock() {
        Ok(()) => {
            file.unlock().expect("release advisory probe");
            LockState::Free
        }
        Err(TryLockError::WouldBlock) => match file.try_lock_shared() {
            Ok(()) => {
                file.unlock().expect("release advisory probe");
                LockState::HeldShared
            }
            Err(TryLockError::WouldBlock) => LockState::HeldExclusive,
            Err(TryLockError::Error(err)) => {
                panic!("try_lock_shared {}: {err}", path.display())
            }
        },
        Err(TryLockError::Error(err)) => panic!("try_lock {}: {err}", path.display()),
    }
}

fn is_flock_held(path: &Path) -> bool {
    matches!(
        probe_lock_state(path),
        LockState::HeldShared | LockState::HeldExclusive
    )
}

fn held_numbered_files(lock: &Path, kind: &str) -> Vec<String> {
    let (Some(parent), Some(base)) = (lock.parent(), lock.file_name().and_then(OsStr::to_str))
    else {
        return Vec::new();
    };
    let prefix = format!("{base}.{kind}");
    let Ok(entries) = fs::read_dir(parent) else {
        return Vec::new();
    };
    let mut held = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        if let Some(text) = name.to_str()
            && let Some(suffix) = text.strip_prefix(&prefix)
            && !suffix.is_empty()
            && suffix.bytes().all(|b| b.is_ascii_digit())
            && is_flock_held(&entry.path())
        {
            held.push(text.to_owned());
        }
    }
    held.sort();
    held
}

fn live_queue_entries_for_pid(lock: &Path, pid: u32, class: &str) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(queue_dir(lock)) else {
        return Vec::new();
    };
    let pid_text = pid.to_string();
    let mut found = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(text) = name.to_str() else {
            continue;
        };
        let parts: Vec<&str> = text.splitn(4, '-').collect();
        if parts.len() == 4
            && parts[2] == pid_text
            && parts[3] == class
            && is_flock_held(&entry.path())
        {
            found.push(entry.path());
        }
    }
    found.sort();
    found
}

fn list_dir(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
    paths.sort();
    paths
}

fn locked_wait_files(waits: &Path) -> Vec<PathBuf> {
    list_dir(waits)
        .into_iter()
        .filter(|path| is_flock_held(path))
        .collect()
}

fn atomic_write(path: &Path, text: &str) {
    let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
    fs::write(&tmp, text).expect("write temp marker");
    fs::rename(&tmp, path).expect("publish marker");
}

fn read_published_pid(path: &Path) -> Option<u32> {
    let text = fs::read_to_string(path).ok()?;
    let trimmed = text.strip_suffix('\n')?;
    if trimmed.is_empty() || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    trimmed.parse::<u32>().ok().filter(|&pid| pid > 0)
}

fn process_has_open_inode(pid: u32, target: &Path) -> bool {
    let Ok(target_meta) = fs::metadata(target) else {
        return false;
    };
    let target_id = (target_meta.dev(), target_meta.ino());
    let Ok(entries) = fs::read_dir(format!("/proc/{pid}/fd")) else {
        return false;
    };
    entries.flatten().any(|entry| {
        fs::metadata(entry.path()).is_ok_and(|meta| (meta.dev(), meta.ino()) == target_id)
    })
}

fn session_id(pid: u32) -> Option<u32> {
    let bytes = fs::read(format!("/proc/{pid}/stat")).ok()?;
    let close = bytes.iter().rposition(|&b| b == b')')?;
    let tail = std::str::from_utf8(&bytes[close + 1..]).ok()?;
    // Fields after `)`: 0=state, 1=ppid, 2=pgrp, 3=session.
    tail.split_ascii_whitespace().nth(3)?.parse::<u32>().ok()
}

fn sig_caught_mask(pid: u32) -> Option<u64> {
    let text = fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    let hex = text
        .lines()
        .find_map(|line| line.strip_prefix("SigCgt:"))?
        .trim();
    u64::from_str_radix(hex, 16).ok()
}

fn write_fake_cargo_wrapper(bin: &Path) {
    fs::create_dir_all(bin).expect("create fake bin dir");
    let cargo = bin.join("cargo");
    let script = format!(
        r#"#!/bin/sh
set -eu
out=""
for arg in "$@"; do
    out="$arg"
done
export PSIV_CANCEL_BUILDER_OUT="$out"
export {HELPER_ROLE_ENV}=builder
exec "${{PSIV_CANCEL_TEST_EXE:?}}" --exact "{HELPER_TEST_NAME}" --nocapture
"#
    );
    fs::write(&cargo, script).expect("write fake cargo wrapper");
    fs::set_permissions(&cargo, fs::Permissions::from_mode(0o755))
        .expect("chmod fake cargo wrapper");
}

struct ChildGuard {
    child: Option<Child>,
    pid: u32,
    stdout_path: Option<PathBuf>,
    stderr_path: Option<PathBuf>,
}

impl ChildGuard {
    fn new(child: Child) -> Self {
        let pid = child.id();
        Self {
            child: Some(child),
            pid,
            stdout_path: None,
            stderr_path: None,
        }
    }

    fn with_logs(child: Child, stdout_path: PathBuf, stderr_path: PathBuf) -> Self {
        let pid = child.id();
        Self {
            child: Some(child),
            pid,
            stdout_path: Some(stdout_path),
            stderr_path: Some(stderr_path),
        }
    }

    fn pid(&self) -> u32 {
        self.pid
    }

    fn send_signal(&self, signal: Signal) {
        kill(Pid::from_raw(self.pid as i32), signal)
            .unwrap_or_else(|err| panic!("failed to send {signal:?} to pid {}: {err}", self.pid));
    }

    fn try_wait(&mut self) -> Option<ExitStatus> {
        let child = self.child.as_mut()?;
        let status = child.try_wait().expect("try_wait child");
        if status.is_some() {
            self.child = None;
        }
        status
    }

    fn logs(&self) -> String {
        let stdout = self
            .stdout_path
            .as_deref()
            .and_then(|p| fs::read_to_string(p).ok())
            .unwrap_or_default();
        let stderr = self
            .stderr_path
            .as_deref()
            .and_then(|p| fs::read_to_string(p).ok())
            .unwrap_or_default();
        format!("stdout={stdout:?} stderr={stderr:?}")
    }

    fn wait_bounded(&mut self, bound: Duration, label: &str) -> ExitStatus {
        let deadline = Instant::now() + bound;
        loop {
            if let Some(status) = self.try_wait() {
                return status;
            }
            if Instant::now() >= deadline {
                if let Some(mut child) = self.child.take() {
                    let _ = child.kill();
                    let _ = child.wait();
                }
                panic!(
                    "timed out after {bound:?} waiting for {label} (pid {}): {}",
                    self.pid,
                    self.logs()
                );
            }
            thread::sleep(POLL_STEP);
        }
    }

    fn read_ready_line(&mut self, expected: &str, label: &str) {
        let stdout = self
            .child
            .as_mut()
            .and_then(|child| child.stdout.take())
            .expect("holder stdout pipe");
        let mut reader = BufReader::new(stdout);
        let mut line = String::new();
        let read = reader.read_line(&mut line).expect("read holder ready line");
        assert!(
            read > 0 && line.trim() == expected,
            "{label} failed before emitting {expected:?} (line={line:?})"
        );
    }

    fn release_stdin_and_wait(&mut self, bound: Duration, label: &str) -> ExitStatus {
        if let Some(child) = self.child.as_mut() {
            drop(child.stdin.take());
        }
        self.wait_bounded(bound, label)
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take()
            && child.try_wait().ok().flatten().is_none()
        {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// Kills any tracked descendant PIDs on drop (verified by `/proc/<pid>/stat`
/// `start_ticks` to avoid PID reuse) so assertion failures or timeouts never
/// leave orphan test helpers running.
#[derive(Default)]
struct PidCleanupGuard {
    tracked: Vec<(u32, Option<u64>)>,
}

impl PidCleanupGuard {
    fn track(&mut self, pid: u32) {
        let start_ticks = read_stat(pid, Path::new(PROC_ROOT))
            .ok()
            .and_then(|stat| stat.start_ticks);
        self.tracked.push((pid, start_ticks));
    }
}

impl Drop for PidCleanupGuard {
    fn drop(&mut self) {
        for &(pid, expected_start) in &self.tracked {
            let same_process = match expected_start {
                Some(expected) => read_stat(pid, Path::new(PROC_ROOT))
                    .ok()
                    .and_then(|stat| stat.start_ticks)
                    .is_some_and(|actual| actual == expected),
                None => kill(Pid::from_raw(pid as i32), None).is_ok(),
            };
            if same_process {
                let _ = kill(Pid::from_raw(pid as i32), Signal::SIGKILL);
            }
        }
    }
}

struct CancelFixture {
    repo: ScratchRepo,
    wt: PathBuf,
    waits: PathBuf,
    bin: PathBuf,
    label: String,
    cache_lock: PathBuf,
    heavy_lock: PathBuf,
}

impl CancelFixture {
    fn new(name: &str) -> Self {
        let repo = ScratchRepo::new(name);
        let wt = repo.worktree("wt");
        let waits = repo.root.join("waits");
        fs::create_dir(&waits).expect("create waits dir");
        let bin = repo.root.join("bin");
        write_fake_cargo_wrapper(&bin);

        let entry = &ENTRIES[0];
        let trees = entry.trees_at(&wt).expect("entry trees");
        let key = entry
            .key(trees, &repo.main.join(ROM_NAME))
            .expect("entry key");
        let label = format!("{}-{}", entry.name, key.digest());
        let cache_lock = repo.cache().join(format!(".{label}.lock"));
        let heavy_lock = fs::canonicalize(&repo.main)
            .expect("canonical main")
            .join("build")
            .join(HEAVY_LOCK_NAME);

        Self {
            repo,
            wt,
            waits,
            bin,
            label,
            cache_lock,
            heavy_lock,
        }
    }

    fn spawn_link(&self, tag: &str, extra_env: &[(&str, &OsStr)]) -> ChildGuard {
        let stdout_path = self.repo.root.join(format!("{tag}.stdout"));
        let stderr_path = self.repo.root.join(format!("{tag}.stderr"));
        let stdout_file = File::create(&stdout_path).expect("create stdout log");
        let stderr_file = File::create(&stderr_path).expect("create stderr log");
        let exe = env::current_exe().expect("current test exe");
        let mut cmd = Command::new(EXE);
        scrub_lock_env(&mut cmd);
        cmd.args(["local-inputs", "link"])
            .current_dir(&self.wt)
            .env("PATH", path_with_bin(&self.bin))
            .env(RUNNER_WAIT_ENV, &self.waits)
            .env("PSIV_CANCEL_TEST_EXE", exe)
            .stdin(Stdio::null())
            .stdout(Stdio::from(stdout_file))
            .stderr(Stdio::from(stderr_file));
        for &(key, val) in extra_env {
            cmd.env(key, val);
        }
        let child = cmd.spawn().expect("spawn psiv-gate local-inputs link");
        ChildGuard::with_logs(child, stdout_path, stderr_path)
    }

    fn assert_clean_cache(&self) {
        let cache = self.repo.cache();
        if !cache.exists() {
            return;
        }
        assert!(
            dir_names(&cache).is_empty(),
            "expected no staging or cached directories in {}, found {:?}",
            cache.display(),
            dir_names(&cache)
        );
        for entry in collect_paths(&cache) {
            assert_ne!(
                entry.file_name().and_then(OsStr::to_str),
                Some(ROM_NAME),
                "copied ROM leaked in cache after cancellation: {}",
                entry.display()
            );
            assert!(
                !entry.to_string_lossy().ends_with(".index"),
                "temporary git index leaked in cache after cancellation: {}",
                entry.display()
            );
            assert_eq!(
                entry,
                self.cache_lock,
                "unexpected leftover cache entry after cancellation: {}",
                entry.display()
            );
        }
    }

    fn assert_heavy_lock_clean(&self) {
        if self.heavy_lock.exists() {
            assert_unlocked(&self.heavy_lock);
        }
        for kind in ["class", "unit", "godot"] {
            assert!(
                held_numbered_files(&self.heavy_lock, kind).is_empty(),
                "leaked heavy-lock {kind} file(s) on {}: {:?}",
                self.heavy_lock.display(),
                held_numbered_files(&self.heavy_lock, kind)
            );
        }
        let qdir = queue_dir(&self.heavy_lock);
        assert!(
            list_dir(&qdir).is_empty(),
            "leaked heavy-lock queue entry(s) in {}: {:?}",
            qdir.display(),
            list_dir(&qdir)
        );
    }

    fn assert_no_wait_files(&self, context: &str) {
        assert!(
            list_dir(&self.waits).is_empty(),
            "leaked wait files in PROJ_WAIT_DIR ({context}): {:?}",
            list_dir(&self.waits)
        );
    }

    fn assert_uncancelled_followup_succeeds(&self, marker: &Path) {
        let _ = fs::remove_file(marker);
        let mut followup = self.spawn_link(
            "followup",
            &[
                ("PSIV_CANCEL_MODE", OsStr::new("fast_succeed")),
                ("PSIV_CANCEL_CARGO_MARKER", marker.as_os_str()),
            ],
        );
        let status = followup.wait_bounded(TIMEOUT, "follow-up uncancelled local-inputs link");
        assert_eq!(
            status.code(),
            Some(i32::from(EXIT_OK)),
            "follow-up uncancelled link failed ({status:?}): {}",
            followup.logs()
        );
        assert!(
            marker.is_file(),
            "follow-up link did not invoke fake cargo builder"
        );
        assert!(
            self.wt.join("runtime-pack/marker").is_file(),
            "follow-up link did not publish and link runtime-pack"
        );
        assert_unlocked(&self.cache_lock);
        self.assert_heavy_lock_clean();
        self.assert_no_wait_files("follow-up");
    }
}

fn assert_pid_alive(pid: u32, label: &str) {
    assert!(
        kill(Pid::from_raw(pid as i32), None).is_ok(),
        "{label} pid {pid} must be alive"
    );
}

fn assert_pid_gone(pid: u32, label: &str) {
    assert_eq!(
        kill(Pid::from_raw(pid as i32), None),
        Err(Errno::ESRCH),
        "{label} pid {pid} survived cancellation"
    );
}

fn spawn_holder(mut cmd: Command, lock_path: &Path, label: &str) -> ChildGuard {
    if let Some(parent) = lock_path.parent() {
        fs::create_dir_all(parent).expect("create lock parent");
    }
    let child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap_or_else(|err| panic!("spawn {label}: {err}"));
    let mut guard = ChildGuard::new(child);
    guard.read_ready_line("held", label);
    assert_eq!(
        probe_lock_state(lock_path),
        LockState::HeldExclusive,
        "{label} did not acquire exclusive flock on {}",
        lock_path.display()
    );
    guard
}

fn spawn_cache_lock_holder(lock_path: &Path) -> ChildGuard {
    let mut cmd = Command::new(env::current_exe().expect("current test exe"));
    cmd.args(["--exact", HELPER_TEST_NAME, "--nocapture"])
        .env(HELPER_ROLE_ENV, "hold_exclusive")
        .env("PSIV_CANCEL_LOCK_PATH", lock_path);
    spawn_holder(cmd, lock_path, "cache lock holder")
}

fn spawn_heavy_lock_holder(heavy_lock: &Path) -> ChildGuard {
    let mut cmd = Command::new(EXE);
    scrub_lock_env(&mut cmd);
    cmd.args([
        "lock",
        "run",
        "--class",
        "exclusive",
        "--",
        "sh",
        "-c",
        "printf 'held\\n'; read line || true",
    ])
    .env("PSIV_HEAVY_LOCK", heavy_lock);
    spawn_holder(cmd, heavy_lock, "heavy lock holder")
}

fn wait_while_alive<T>(
    gate: &mut ChildGuard,
    timeout: Duration,
    what: &str,
    mut check: impl FnMut() -> Option<T>,
) -> T {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(value) = check() {
            return value;
        }
        if let Some(status) = gate.try_wait() {
            panic!(
                "psiv-gate exited prematurely ({status:?}) before {what}: {}",
                gate.logs()
            );
        }
        assert!(
            Instant::now() < deadline,
            "timed out after {timeout:?} waiting for {what}: {}",
            gate.logs()
        );
        thread::sleep(POLL_STEP);
    }
}

fn assert_signal_exit(status: ExitStatus, signal: Signal, gate: &ChildGuard) {
    let expected = 128 + signal as i32;
    assert_eq!(
        status.code(),
        Some(expected),
        "expected clean cancellation exit code {expected} for {signal:?}, got code={:?} signal={:?} ({})",
        status.code(),
        status.signal(),
        gate.logs()
    );
    assert_pid_gone(gate.pid(), "psiv-gate");
}

#[test]
fn cancellation_helper() {
    let Ok(role) = env::var(HELPER_ROLE_ENV) else {
        return;
    };
    match role.as_str() {
        "hold_exclusive" => {
            let lock_path = PathBuf::from(env::var("PSIV_CANCEL_LOCK_PATH").expect("lock path"));
            let file = OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(&lock_path)
                .expect("open cache lock file");
            file.lock().expect("acquire exclusive cache lock");
            let mut stdout = io::stdout().lock();
            writeln!(stdout, "held").expect("write held notice");
            stdout.flush().expect("flush held notice");
            let mut line = String::new();
            let _ = io::stdin().read_line(&mut line);
        }
        "builder" => {
            let mode = env::var("PSIV_CANCEL_MODE").expect("PSIV_CANCEL_MODE");
            let out_dir = PathBuf::from(
                env::var("PSIV_CANCEL_BUILDER_OUT").expect("PSIV_CANCEL_BUILDER_OUT"),
            );
            if let Ok(marker) = env::var("PSIV_CANCEL_CARGO_MARKER") {
                atomic_write(Path::new(&marker), "ran\n");
            }
            if mode == "fast_succeed" {
                fs::create_dir_all(&out_dir).expect("create fast_succeed output dir");
                fs::write(out_dir.join("marker"), "built\n").expect("write output marker");
                return;
            }
            assert_eq!(mode, "hold_with_setsid_grandchild");

            let cwd = env::current_dir().expect("builder cwd");
            assert!(
                cwd.join(ROM_NAME).is_file(),
                "expected copied ROM in snapshot source at {}",
                cwd.join(ROM_NAME).display()
            );

            // Stage partial pack output and cargo target artifacts so the test
            // confirms cancellation removes every staging source/pack/ROM file.
            fs::create_dir_all(out_dir.join("partial")).expect("create partial output dir");
            fs::write(out_dir.join("partial/pack.bin"), b"partial-pack")
                .expect("write partial pack");
            let cargo_target =
                PathBuf::from(env::var("CARGO_TARGET_DIR").expect("CARGO_TARGET_DIR"));
            fs::create_dir_all(&cargo_target).expect("create staging cargo target");
            fs::write(cargo_target.join("target.tmp"), b"partial-target")
                .expect("write staging target artifact");

            let exe = env::current_exe().expect("current test exe");
            let mut grandchild = Command::new(exe)
                .args(["--exact", HELPER_TEST_NAME, "--nocapture"])
                .env(HELPER_ROLE_ENV, "setsid_stubborn_grandchild")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .expect("spawn setsid stubborn grandchild");

            let builder_pid = PathBuf::from(
                env::var("PSIV_CANCEL_BUILDER_PID").expect("PSIV_CANCEL_BUILDER_PID"),
            );
            atomic_write(&builder_pid, &format!("{}\n", std::process::id()));

            let deadline = Instant::now() + Duration::from_secs(60);
            while Instant::now() < deadline {
                thread::sleep(Duration::from_millis(50));
            }
            if let Ok(woke) = env::var("PSIV_CANCEL_BUILDER_WOKE") {
                let _ = fs::write(woke, "builder-woke\n");
            }
            let _ = grandchild.kill();
            let _ = grandchild.wait();
        }
        "setsid_stubborn_grandchild" => {
            setsid().expect("setsid in grandchild");
            let term_seen = Arc::new(AtomicBool::new(false));
            signal_hook::flag::register(Signal::SIGTERM as i32, Arc::clone(&term_seen))
                .expect("register SIGTERM handler in grandchild");
            let pid_file = PathBuf::from(
                env::var("PSIV_CANCEL_GRANDCHILD_PID").expect("PSIV_CANCEL_GRANDCHILD_PID"),
            );
            atomic_write(&pid_file, &format!("{}\n", std::process::id()));
            let deadline = Instant::now() + Duration::from_secs(60);
            while Instant::now() < deadline {
                thread::sleep(Duration::from_millis(50));
            }
            if let Ok(woke) = env::var("PSIV_CANCEL_GRANDCHILD_WOKE") {
                let _ = fs::write(
                    woke,
                    format!(
                        "grandchild-woke term_seen={}\n",
                        term_seen.load(Ordering::Relaxed)
                    ),
                );
            }
        }
        other => panic!("unknown cancellation helper role {other:?}"),
    }
}

#[test]
fn signal_cancels_cache_file_lock_wait_cleanly() {
    for signal in [Signal::SIGTERM, Signal::SIGINT] {
        let fx = CancelFixture::new("li-cancel-cache-lock");
        let cargo_ran = fx.repo.root.join("cargo.ran");

        let mut holder = spawn_cache_lock_holder(&fx.cache_lock);
        let mut gate = fx.spawn_link(
            "gate",
            &[
                ("PSIV_CANCEL_MODE", OsStr::new("fast_succeed")),
                ("PSIV_CANCEL_CARGO_MARKER", cargo_ran.as_os_str()),
            ],
        );
        let gate_pid = gate.pid();

        // Wait deterministically until `psiv-gate` has opened the contended cache lock file.
        wait_while_alive(&mut gate, TIMEOUT, "cache lock open", || {
            process_has_open_inode(gate_pid, &fx.cache_lock).then_some(())
        });
        assert_eq!(
            probe_lock_state(&fx.cache_lock),
            LockState::HeldExclusive,
            "cache lock must remain exclusively held by sibling holder"
        );
        assert!(
            dir_names(&fx.repo.cache()).is_empty(),
            "cache lock contention must prevent staging before lock acquisition"
        );
        assert!(
            !cargo_ran.exists(),
            "cache lock contention must block builder execution"
        );

        gate.send_signal(signal);
        let status = gate.wait_bounded(WAIT_CANCEL_BOUND, "cache-lock wait cancellation");
        assert_signal_exit(status, signal, &gate);
        assert!(
            !cargo_ran.exists(),
            "cancelled cache-lock waiter must not invoke builder"
        );
        fx.assert_clean_cache();
        assert!(
            fs::symlink_metadata(fx.wt.join("runtime-pack")).is_err(),
            "cancelled link must not symlink runtime-pack"
        );
        fx.assert_no_wait_files("cache-lock cancel");
        fx.assert_heavy_lock_clean();

        let holder_status = holder.release_stdin_and_wait(TIMEOUT, "cache lock holder");
        assert!(
            holder_status.success(),
            "cache lock holder exited with {holder_status:?}"
        );
        assert_unlocked(&fx.cache_lock);

        fx.assert_uncancelled_followup_succeeds(&cargo_ran);
    }
}

#[test]
fn signal_cancels_heavy_build_reservation_wait_cleanly() {
    for signal in [Signal::SIGTERM, Signal::SIGINT] {
        let fx = CancelFixture::new("li-cancel-heavy-wait");
        let cargo_ran = fx.repo.root.join("cargo.ran");

        let mut holder = spawn_heavy_lock_holder(&fx.heavy_lock);
        let mut gate = fx.spawn_link(
            "gate",
            &[
                ("PSIV_CANCEL_MODE", OsStr::new("fast_succeed")),
                ("PSIV_CANCEL_CARGO_MARKER", cargo_ran.as_os_str()),
            ],
        );
        let gate_pid = gate.pid();

        // Wait deterministically until `psiv-gate` is queued in heavy-build reservation
        // with a live flocked queue entry and `PROJ_WAIT_DIR` wait file.
        let (queue_entries, wait_files) =
            wait_while_alive(&mut gate, TIMEOUT, "heavy-build reservation wait", || {
                let queued = live_queue_entries_for_pid(&fx.heavy_lock, gate_pid, "build");
                let locked_waits = locked_wait_files(&fx.waits);
                (!queued.is_empty() && !locked_waits.is_empty()).then_some((queued, locked_waits))
            });
        assert_eq!(queue_entries.len(), 1, "queue entries: {queue_entries:?}");
        assert_eq!(wait_files.len(), 1, "wait files: {wait_files:?}");
        assert_eq!(
            probe_lock_state(&fx.cache_lock),
            LockState::HeldExclusive,
            "cache lock must be held while blocked in heavy-build reservation"
        );
        assert_eq!(
            probe_lock_state(&fx.heavy_lock),
            LockState::HeldExclusive,
            "heavy lock must remain exclusively held by external holder"
        );
        assert!(
            !cargo_ran.exists(),
            "heavy-lock contention must block builder execution"
        );

        gate.send_signal(signal);
        let status = gate.wait_bounded(WAIT_CANCEL_BOUND, "heavy-reservation cancellation");
        assert_signal_exit(status, signal, &gate);
        assert!(
            !cargo_ran.exists(),
            "cancelled heavy-reservation waiter must not invoke builder"
        );
        fx.assert_clean_cache();
        assert_unlocked(&fx.cache_lock);
        assert!(
            fs::symlink_metadata(fx.wt.join("runtime-pack")).is_err(),
            "cancelled link must not symlink runtime-pack"
        );
        fx.assert_no_wait_files("reservation cancel");
        assert!(
            list_dir(&queue_dir(&fx.heavy_lock)).is_empty(),
            "heavy-lock queue entry leaked after reservation cancel: {:?}",
            list_dir(&queue_dir(&fx.heavy_lock))
        );

        let holder_status = holder.release_stdin_and_wait(TIMEOUT, "heavy lock holder");
        assert!(
            holder_status.success(),
            "heavy lock holder exited with {holder_status:?}"
        );
        fx.assert_heavy_lock_clean();

        fx.assert_uncancelled_followup_succeeds(&cargo_ran);
    }
}

#[test]
fn signal_cancels_running_builder_and_reaps_setsid_sigterm_resistant_grandchild() {
    for signal in [Signal::SIGTERM, Signal::SIGINT] {
        let fx = CancelFixture::new("li-cancel-builder");
        let mut tracked_pids = PidCleanupGuard::default();

        let cargo_ran = fx.repo.root.join("cargo.ran");
        let builder_pid_file = fx.repo.root.join("builder.pid");
        let grandchild_pid_file = fx.repo.root.join("grandchild.pid");
        let builder_woke = fx.repo.root.join("builder.woke");
        let grandchild_woke = fx.repo.root.join("grandchild.woke");

        let mut gate = fx.spawn_link(
            "gate",
            &[
                (
                    "PSIV_CANCEL_MODE",
                    OsStr::new("hold_with_setsid_grandchild"),
                ),
                ("PSIV_CANCEL_CARGO_MARKER", cargo_ran.as_os_str()),
                ("PSIV_CANCEL_BUILDER_PID", builder_pid_file.as_os_str()),
                (
                    "PSIV_CANCEL_GRANDCHILD_PID",
                    grandchild_pid_file.as_os_str(),
                ),
                ("PSIV_CANCEL_BUILDER_WOKE", builder_woke.as_os_str()),
                ("PSIV_CANCEL_GRANDCHILD_WOKE", grandchild_woke.as_os_str()),
            ],
        );
        let gate_pid = gate.pid();

        let (builder_pid, grandchild_pid) =
            wait_while_alive(&mut gate, TIMEOUT, "builder and setsid grandchild", || {
                Some((
                    read_published_pid(&builder_pid_file)?,
                    read_published_pid(&grandchild_pid_file)?,
                ))
            });
        tracked_pids.track(builder_pid);
        tracked_pids.track(grandchild_pid);

        // Verify fixture invariants before sending the cancellation signal so
        // every post-cancellation cleanup check is non-vacuous and specific.
        assert_ne!(builder_pid, gate_pid);
        assert_ne!(grandchild_pid, builder_pid);
        assert_ne!(grandchild_pid, gate_pid);
        assert_pid_alive(builder_pid, "builder");
        assert_pid_alive(grandchild_pid, "grandchild");
        assert_eq!(session_id(grandchild_pid), Some(grandchild_pid));
        assert_ne!(session_id(grandchild_pid), session_id(builder_pid));
        assert_ne!(session_id(grandchild_pid), session_id(gate_pid));
        let sigterm_bit = 1u64 << (Signal::SIGTERM as i32 - 1);
        let caught = sig_caught_mask(grandchild_pid).expect("read grandchild SigCgt");
        assert_ne!(
            caught & sigterm_bit,
            0,
            "grandchild pid {grandchild_pid} must catch SIGTERM (SigCgt={caught:#x})"
        );

        let staging = fx
            .repo
            .cache()
            .join(format!(".{}.build-{gate_pid}", fx.label));
        assert!(staging.join("source").join(ROM_NAME).is_file());
        assert!(staging.join("source/cargo-target/target.tmp").is_file());
        assert!(staging.join("runtime-pack/partial/pack.bin").is_file());
        assert_eq!(probe_lock_state(&fx.cache_lock), LockState::HeldExclusive);
        assert_eq!(probe_lock_state(&fx.heavy_lock), LockState::HeldShared);
        assert!(!held_numbered_files(&fx.heavy_lock, "class").is_empty());

        gate.send_signal(signal);
        let status = gate.wait_bounded(BUILDER_CANCEL_BOUND, "builder cancellation");
        assert_signal_exit(status, signal, &gate);

        assert_pid_gone(builder_pid, "builder");
        assert_pid_gone(grandchild_pid, "setsid SIGTERM-resistant grandchild");
        assert!(!builder_woke.exists(), "builder slept to completion");
        assert!(!grandchild_woke.exists(), "grandchild slept to completion");
        assert!(
            !staging.exists(),
            "staging left behind: {}",
            staging.display()
        );
        fx.assert_clean_cache();
        assert!(
            fs::symlink_metadata(fx.wt.join("runtime-pack")).is_err(),
            "cancelled builder must not symlink runtime-pack"
        );
        assert_unlocked(&fx.cache_lock);
        fx.assert_heavy_lock_clean();
        fx.assert_no_wait_files("builder cancel");

        let recovery_marker = fx.repo.root.join("recovery.ran");
        fx.assert_uncancelled_followup_succeeds(&recovery_marker);
    }
}
