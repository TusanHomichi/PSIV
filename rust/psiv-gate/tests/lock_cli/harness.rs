//! Shared constants, bounded process management, and workspace fixtures for
//! `lock_cli` integration tests.

use crate::helper::{
    HELPER_ARG_ENV, HELPER_EXTRA_ENV, HELPER_MODE_ENV, HELPER_PATH_ENV, READY_LINE,
    self_helper_argv, self_helper_command,
};
use crate::probes::{queue_dir, wait_for_queued};
use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;
use psiv_testkit::{TempDir, scratch_dir};
use std::ffi::OsStr;
use std::fs;
use std::io::{self, BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

pub const GATE_BIN: &str = env!("CARGO_BIN_EXE_psiv-gate");
pub const TIMEOUT: Duration = Duration::from_secs(30);
pub const EXIT_HELD_BY_PARENT: i32 = 2;

pub const HEAVY_LOCK_ENV: &str = "PSIV_HEAVY_LOCK";
pub const HELD_ENV: &str = "PSIV_HEAVY_LOCK_HELD";
pub const HELD_CLASS_ENV: &str = "PSIV_HEAVY_LOCK_CLASS";
pub const HELD_SLOTS_ENV: &str = "PSIV_HEAVY_LOCK_SLOTS";
pub const PRIORITY_ENV: &str = "PSIV_LOCK_PRIORITY";
pub const CAPTURE_SLOTS_ENV: &str = "PSIV_CAPTURE_SLOTS";
pub const UNITS_ENV: &str = "PSIV_LOCK_UNITS";
pub const RUNNER_WAIT_ENV: &str = "PROJ_WAIT_DIR";

pub const LOCK_CLASSES: [&str; 6] = [
    "exclusive",
    "capture",
    "build",
    "extension",
    "python",
    "pack",
];
pub const SHARED_CLASSES: [&str; 5] = ["build", "extension", "capture", "python", "pack"];

pub const BUILD_UNITS: usize = 7;
pub const EXTENSION_UNITS: usize = 12;
pub const CAPTURE_UNITS: usize = 1;
pub const PYTHON_UNITS: usize = 3;
pub const PACK_UNITS: usize = 1;
pub const HOST_BUDGET: &str = "16";

const LOCK_ENV_KEYS: [&str; 8] = [
    HEAVY_LOCK_ENV,
    HELD_ENV,
    HELD_CLASS_ENV,
    HELD_SLOTS_ENV,
    PRIORITY_ENV,
    CAPTURE_SLOTS_ENV,
    UNITS_ENV,
    RUNNER_WAIT_ENV,
];

#[derive(Debug)]
pub struct CommandOutput {
    pub status: ExitStatus,
    pub stdout: String,
    pub stderr: String,
}

/// Build a `Command` stripped of all lock-related environment variables so
/// tests remain hermetic when executed inside a gate or heavy-lock wrapper.
pub fn clean_command(program: impl AsRef<OsStr>) -> Command {
    let mut cmd = Command::new(program);
    for key in LOCK_ENV_KEYS {
        cmd.env_remove(key);
    }
    cmd
}

/// Non-blocking line reader backed by a dedicated reader thread so pipe waits
/// honor exact timeouts without polling sleeps.
pub struct LineReader {
    rx: mpsc::Receiver<Option<String>>,
    eof: bool,
    captured: String,
}

impl LineReader {
    fn spawn<R: Read + Send + 'static>(pipe: R) -> Self {
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let mut reader = BufReader::new(pipe);
            loop {
                let mut line = String::new();
                match reader.read_line(&mut line) {
                    Ok(0) | Err(_) => {
                        let _ = tx.send(None);
                        break;
                    }
                    Ok(_) => {
                        if tx.send(Some(line)).is_err() {
                            break;
                        }
                    }
                }
            }
        });
        Self {
            rx,
            eof: false,
            captured: String::new(),
        }
    }

    pub fn read_line(&mut self, timeout: Duration) -> Result<String, String> {
        if self.eof {
            return Err(format!(
                "EOF before next line; captured={:?}",
                self.captured
            ));
        }
        match self.rx.recv_timeout(timeout) {
            Ok(Some(line)) => {
                self.captured.push_str(&line);
                Ok(line)
            }
            Ok(None) | Err(RecvTimeoutError::Disconnected) => {
                self.eof = true;
                Err(format!(
                    "EOF before next line; captured={:?}",
                    self.captured
                ))
            }
            Err(RecvTimeoutError::Timeout) => Err(format!(
                "timed out after {timeout:?}; captured={:?}",
                self.captured
            )),
        }
    }

    pub fn read_until_line<F>(&mut self, timeout: Duration, mut pred: F) -> Result<String, String>
    where
        F: FnMut(&str) -> bool,
    {
        let deadline = Instant::now() + timeout;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(format!(
                    "matching line did not arrive within {timeout:?}; captured={:?}",
                    self.captured
                ));
            }
            let line = self.read_line(remaining)?;
            if pred(&line) {
                return Ok(line);
            }
        }
    }

    pub fn drain(&mut self, timeout: Duration) -> Result<String, String> {
        let deadline = Instant::now() + timeout;
        while !self.eof {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(format!(
                    "pipe did not reach EOF within {timeout:?}; captured={:?}",
                    self.captured
                ));
            }
            match self.rx.recv_timeout(remaining) {
                Ok(Some(line)) => self.captured.push_str(&line),
                Ok(None) | Err(RecvTimeoutError::Disconnected) => self.eof = true,
                Err(RecvTimeoutError::Timeout) => {
                    return Err(format!(
                        "pipe did not reach EOF within {timeout:?}; captured={:?}",
                        self.captured
                    ));
                }
            }
        }
        Ok(self.captured.clone())
    }

    pub fn captured(&self) -> &str {
        &self.captured
    }
}

/// Child process guard with piped stdio and guaranteed `SIGKILL` + reap on drop.
pub struct ManagedChild {
    child: Child,
    pid: u32,
    stdin: Option<ChildStdin>,
    stdout: LineReader,
    stderr: LineReader,
    exited: Option<ExitStatus>,
}

impl ManagedChild {
    pub fn spawn(mut cmd: Command) -> Self {
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd.spawn().expect("spawn test child");
        let pid = child.id();
        let stdin = child.stdin.take();
        let stdout = LineReader::spawn(child.stdout.take().expect("piped stdout"));
        let stderr = LineReader::spawn(child.stderr.take().expect("piped stderr"));
        Self {
            child,
            pid,
            stdin,
            stdout,
            stderr,
            exited: None,
        }
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }

    pub fn is_alive(&mut self) -> bool {
        if self.exited.is_some() {
            return false;
        }
        match self.child.try_wait().expect("poll child status") {
            Some(status) => {
                self.exited = Some(status);
                false
            }
            None => true,
        }
    }

    pub fn read_stdout_until<F>(&mut self, timeout: Duration, pred: F) -> String
    where
        F: FnMut(&str) -> bool,
    {
        self.stdout
            .read_until_line(timeout, pred)
            .unwrap_or_else(|err| {
                panic!(
                    "child pid {} stdout wait failed: {err}\nstderr: {:?}",
                    self.pid,
                    self.stderr.captured()
                )
            })
    }

    pub fn read_stderr_line(&mut self, timeout: Duration) -> String {
        self.stderr.read_line(timeout).unwrap_or_else(|err| {
            panic!(
                "child pid {} stderr line failed: {err}\nstdout: {:?}",
                self.pid,
                self.stdout.captured()
            )
        })
    }

    pub fn read_stderr_until<F>(&mut self, timeout: Duration, pred: F) -> String
    where
        F: FnMut(&str) -> bool,
    {
        self.stderr
            .read_until_line(timeout, pred)
            .unwrap_or_else(|err| {
                panic!(
                    "child pid {} stderr wait failed: {err}\nstdout: {:?}",
                    self.pid,
                    self.stdout.captured()
                )
            })
    }

    pub fn release_stdin(&mut self) {
        drop(self.stdin.take());
    }

    pub fn send_signal(&self, signal: Signal) {
        kill(Pid::from_raw(self.pid as i32), signal).expect("send signal to child");
    }

    pub fn kill_and_wait(&mut self, timeout: Duration) -> ExitStatus {
        self.release_stdin();
        if self.exited.is_none() {
            let _ = self.child.kill();
        }
        self.wait_status(timeout)
    }

    pub fn wait_status(&mut self, timeout: Duration) -> ExitStatus {
        if let Some(status) = self.exited {
            return status;
        }
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(status) = self.child.try_wait().expect("poll child status") {
                self.exited = Some(status);
                return status;
            }
            assert!(
                Instant::now() < deadline,
                "child pid {} did not exit within {timeout:?}\nstdout: {:?}\nstderr: {:?}",
                self.pid,
                self.stdout.captured(),
                self.stderr.captured()
            );
            thread::sleep(Duration::from_millis(10));
        }
    }

    pub fn wait_with_output(&mut self, timeout: Duration) -> CommandOutput {
        let deadline = Instant::now() + timeout;
        let status = self.wait_status(timeout);
        let rem_out = deadline
            .saturating_duration_since(Instant::now())
            .max(Duration::from_secs(1));
        let stdout = self.stdout.drain(rem_out).expect("drain child stdout");
        let rem_err = deadline
            .saturating_duration_since(Instant::now())
            .max(Duration::from_secs(1));
        let stderr = self.stderr.drain(rem_err).expect("drain child stderr");
        CommandOutput {
            status,
            stdout,
            stderr,
        }
    }

    pub fn release_ok(&mut self, timeout: Duration) {
        self.release_stdin();
        let out = self.wait_with_output(timeout);
        assert_eq!(
            out.status.code(),
            Some(0),
            "released child pid {} exited {:?}: stdout={:?} stderr={:?}",
            self.pid,
            out.status.code(),
            out.stdout,
            out.stderr
        );
    }
}

impl Drop for ManagedChild {
    fn drop(&mut self) {
        drop(self.stdin.take());
        if self.exited.is_none() {
            if let Ok(Some(status)) = self.child.try_wait() {
                self.exited = Some(status);
                return;
            }
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

/// Execute a command expected to finish synchronously, bounded by `timeout`.
pub fn run_output_timeout(cmd: Command, timeout: Duration) -> CommandOutput {
    let mut child = ManagedChild::spawn(cmd);
    child.release_stdin();
    child.wait_with_output(timeout)
}

/// Poll `predicate` until it returns `Some(value)` or `timeout` expires.
pub fn wait_until<T, F>(timeout: Duration, description: &str, mut predicate: F) -> T
where
    F: FnMut() -> Option<T>,
{
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(value) = predicate() {
            return value;
        }
        assert!(
            Instant::now() < deadline,
            "timed out after {timeout:?} waiting for: {description}"
        );
        thread::sleep(Duration::from_millis(10));
    }
}

/// Isolated lock workspace on a `psiv_testkit::scratch_dir` with canonical paths.
pub struct LockFixture {
    _dir: TempDir,
    root: PathBuf,
    lock: PathBuf,
    order: PathBuf,
}

impl LockFixture {
    pub fn new(label: &str) -> Self {
        let dir = scratch_dir(label);
        let root = fs::canonicalize(dir.path()).expect("canonicalize scratch dir");
        let build = root.join("build");
        fs::create_dir_all(&build).expect("create build dir");
        let lock = build.join("continuation-heavy.lock");
        let order = root.join("order.txt");
        Self {
            _dir: dir,
            root,
            lock,
            order,
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn lock(&self) -> &Path {
        &self.lock
    }

    pub fn lock_str(&self) -> String {
        self.lock.to_string_lossy().into_owned()
    }

    pub fn order(&self) -> &Path {
        &self.order
    }

    pub fn lock_cmd(&self, args: &[&str], extra_env: &[(&str, &str)]) -> Command {
        let mut cmd = clean_command(GATE_BIN);
        cmd.arg("lock").args(args).env(HEAVY_LOCK_ENV, &self.lock);
        for &(key, val) in extra_env {
            cmd.env(key, val);
        }
        cmd
    }

    pub fn run_status(&self, extra_env: &[(&str, &str)]) -> CommandOutput {
        run_output_timeout(self.lock_cmd(&["status"], extra_env), TIMEOUT)
    }

    /// Append `-- <helper>` configured to record `name` in `order.txt` if run.
    pub fn attach_append_order(&self, cmd: &mut Command, name: &str) {
        cmd.arg("--")
            .args(self_helper_argv())
            .env(HELPER_MODE_ENV, "append_order")
            .env(HELPER_PATH_ENV, &self.order)
            .env(HELPER_ARG_ENV, name);
    }

    /// Build a `psiv-gate lock run --class <class> <extra_flags> -- <helper>`.
    pub fn run_helper_cmd(
        &self,
        lock_class: &str,
        extra_flags: &[&str],
        extra_env: &[(&str, &str)],
        helper_mode: &str,
    ) -> Command {
        let mut cmd = self.lock_cmd(&["run", "--class", lock_class], extra_env);
        cmd.args(extra_flags)
            .arg("--")
            .args(self_helper_argv())
            .env(HELPER_MODE_ENV, helper_mode);
        cmd
    }

    /// Spawn a `psiv-gate lock run` holder and wait until its child confirms
    /// it holds the lock (`HELD_READY`).
    pub fn spawn_holder(
        &self,
        lock_class: &str,
        extra_flags: &[&str],
        extra_env: &[(&str, &str)],
    ) -> ManagedChild {
        let cmd = self.run_helper_cmd(lock_class, extra_flags, extra_env, "hold_until_stdin");
        let mut child = ManagedChild::spawn(cmd);
        child.read_stdout_until(TIMEOUT, |line| line.trim() == READY_LINE);
        child
    }

    /// Spawn a `psiv-gate lock run` waiter that appends `name` to `order.txt`
    /// once granted. Waits until the waiter emits its initial stderr line and
    /// holds a live entry in `<lock>.queue/`.
    pub fn spawn_waiter(
        &self,
        name: &str,
        lock_class: &str,
        extra_flags: &[&str],
        extra_env: &[(&str, &str)],
    ) -> (ManagedChild, String) {
        let mut cmd = self.run_helper_cmd(lock_class, extra_flags, extra_env, "append_order");
        cmd.env(HELPER_PATH_ENV, &self.order)
            .env(HELPER_ARG_ENV, name);
        let mut child = ManagedChild::spawn(cmd);
        let first_line = child.read_stderr_line(TIMEOUT);
        wait_for_queued(&self.lock, child.pid(), TIMEOUT);
        (child, first_line)
    }

    /// Run a `psiv-gate lock run` command that appends `name` to `order.txt`
    /// and is expected to complete within `TIMEOUT`.
    pub fn immediate(
        &self,
        name: &str,
        lock_class: &str,
        extra_flags: &[&str],
        extra_env: &[(&str, &str)],
    ) -> CommandOutput {
        let mut cmd = self.run_helper_cmd(lock_class, extra_flags, extra_env, "append_order");
        cmd.env(HELPER_PATH_ENV, &self.order)
            .env(HELPER_ARG_ENV, name);
        run_output_timeout(cmd, TIMEOUT)
    }

    /// Spawn an independent process holding a raw `flock(2)` on `path`.
    pub fn spawn_raw_holder(
        &self,
        path: &Path,
        exclusive: bool,
        content: Option<&str>,
    ) -> ManagedChild {
        let mut cmd = self_helper_command();
        cmd.env(HELPER_MODE_ENV, "raw_flock_hold")
            .env(HELPER_PATH_ENV, path)
            .env(
                HELPER_ARG_ENV,
                if exclusive { "exclusive" } else { "shared" },
            );
        if let Some(body) = content {
            cmd.env(HELPER_EXTRA_ENV, body);
        }
        let mut child = ManagedChild::spawn(cmd);
        child.read_stdout_until(TIMEOUT, |line| line.trim() == READY_LINE);
        child
    }

    /// Spawn an independent process holding a live flocked queue entry at
    /// `<lock>.queue/<rank>-<seq:012>-<pid>-<class>`.
    pub fn spawn_raw_queue_entry(&self, rank: u8, seq: u64, lock_class: &str) -> ManagedChild {
        let qdir = queue_dir(&self.lock);
        fs::create_dir_all(&qdir).expect("create queue dir");
        let mut cmd = self_helper_command();
        cmd.env(HELPER_MODE_ENV, "raw_queue_entry")
            .env(HELPER_PATH_ENV, &qdir)
            .env(HELPER_ARG_ENV, format!("{rank}-{seq:012}"))
            .env(HELPER_EXTRA_ENV, lock_class);
        let mut child = ManagedChild::spawn(cmd);
        child.read_stdout_until(TIMEOUT, |line| line.trim() == READY_LINE);
        child
    }

    pub fn granted(&self) -> Vec<String> {
        match fs::read_to_string(&self.order) {
            Ok(text) => text.split_whitespace().map(str::to_owned).collect(),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Vec::new(),
            Err(err) => panic!("read {}: {err}", self.order.display()),
        }
    }

    pub fn finish(&self, waiters: &mut [ManagedChild]) -> Vec<String> {
        for waiter in waiters {
            let out = waiter.wait_with_output(TIMEOUT);
            assert_eq!(
                out.status.code(),
                Some(0),
                "waiter pid {} failed: stdout={:?} stderr={:?}",
                waiter.pid(),
                out.stdout,
                out.stderr
            );
        }
        self.granted()
    }
}
