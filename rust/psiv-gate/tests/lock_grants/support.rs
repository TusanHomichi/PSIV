//! Bounded `SOCK_SEQPACKET` grant helpers, procfs-backed state assertions,
//! linked-worktree fixture, and self-spawned subprocess helpers for
//! `lock_grants` integration tests.

use crate::harness::{
    CommandOutput, EXIT_HELD_BY_PARENT, GATE_BIN, HEAVY_LOCK_ENV, HELD_CLASS_ENV, HELD_ENV,
    HELD_SLOTS_ENV, LockFixture, ManagedChild, TIMEOUT, clean_command, wait_until,
};
use crate::helper::{
    HELPER_ARG_ENV, HELPER_EXTRA_ENV, HELPER_MODE_ENV, HELPER_PATH_ENV, READY_LINE,
    self_helper_command,
};
use crate::probes::{is_flock_held, kernel_waiter_pids, live_queue_entries_for_pid};
use nix::errno::Errno;
use nix::fcntl::{FcntlArg, FdFlag, fcntl};
use nix::sys::signal::{Signal, kill};
use nix::sys::socket::{
    AddressFamily, MsgFlags, SockFlag, SockType, UnixAddr, sendmsg, socketpair,
};
use nix::unistd::Pid;
use psiv_gate::flock::{self, LockMode, parse_lock_lines};
use psiv_gate::handoff::{GrantReceiver, ReceivedGrant};
use psiv_gate::procfs::{PROC_ROOT, read_stat};
use psiv_testkit::{TempDir, scratch_dir};
use std::env;
use std::fs::{self, OpenOptions};
use std::io::{self, ErrorKind, IoSlice, Read, Write};
use std::os::fd::{AsRawFd, OwnedFd, RawFd};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

pub use crate::probes::assert_released;

const GRANT_HELPER_MODE_ENV: &str = "PSIV_GRANT_TEST_HELPER";
const GRANT_HELPER_LOCK_ENV: &str = "PSIV_GRANT_TEST_LOCK";
const GRANT_HELPER_FLOCK_ENV: &str = "PSIV_GRANT_TEST_FLOCK";
const GRANT_HELPER_SOCK_FD_ENV: &str = "PSIV_GRANT_TEST_SOCK_FD";
const GRANT_HELPER_ARGS_ENV: &str = "PSIV_GRANT_TEST_ARGS";
const ARG_SEP_STR: &str = "\x1f";
const ARG_SEP_CHAR: char = '\x1f';
const WAITER_PID_PREFIX: &str = "WAITER_PID=";

/// Serializes every `fork`/`exec` in this test binary across the brief window
/// where a child handoff socket (or inherited lock fd) has `FD_CLOEXEC`
/// cleared, so parallel test threads never leak one test's socket into another
/// test's child process.
static SPAWN_LOCK: Mutex<()> = Mutex::new(());

fn seqpacket_pair() -> (OwnedFd, OwnedFd) {
    socketpair(
        AddressFamily::Unix,
        SockType::SeqPacket,
        None,
        SockFlag::SOCK_CLOEXEC,
    )
    .expect("create AF_UNIX SOCK_SEQPACKET pair")
}

fn stream_pair() -> (OwnedFd, OwnedFd) {
    socketpair(
        AddressFamily::Unix,
        SockType::Stream,
        None,
        SockFlag::SOCK_CLOEXEC,
    )
    .expect("create AF_UNIX SOCK_STREAM pair")
}

/// Spawn any [`ManagedChild`] under [`SPAWN_LOCK`] so it never inherits
/// another test thread's temporarily-inheritable handoff descriptor.
fn spawn_managed(cmd: Command) -> ManagedChild {
    let _guard = SPAWN_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    ManagedChild::spawn(cmd)
}

fn run_output_locked(cmd: Command, timeout: Duration) -> CommandOutput {
    let mut child = spawn_managed(cmd);
    child.release_stdin();
    child.wait_with_output(timeout)
}

/// A holder must be a sibling of the waiting client. Holding its grant
/// in this process would deliberately exercise the raw-parent refusal.
pub fn independent_holder(
    fx: &LockFixture,
    class: &str,
    extra_env: &[(&str, &str)],
) -> ManagedChild {
    let cmd = fx.run_helper_cmd(class, &[], extra_env, "hold_until_stdin");
    let mut child = spawn_managed(cmd);
    child.read_stdout_until(TIMEOUT, |line| line.trim() == READY_LINE);
    child
}

/// Spawn an independent raw `flock(2)` holder under [`SPAWN_LOCK`].
pub fn spawn_raw_holder(path: &Path, exclusive: bool, content: Option<&str>) -> ManagedChild {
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
    let mut child = spawn_managed(cmd);
    child.read_stdout_until(TIMEOUT, |line| line.trim() == READY_LINE);
    child
}

fn spawn_with_inheritable_fd(cmd: Command, child_fd: &OwnedFd) -> ManagedChild {
    let _guard = SPAWN_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let raw = child_fd.as_raw_fd();
    fcntl(raw, FcntlArg::F_SETFD(FdFlag::empty())).expect("clear FD_CLOEXEC on handoff socket");
    let child = ManagedChild::spawn(cmd);
    let _ = fcntl(raw, FcntlArg::F_SETFD(FdFlag::FD_CLOEXEC));
    child
}

fn self_grant_helper_command() -> Command {
    let exe = env::current_exe().expect("current test executable");
    let mut cmd = clean_command(exe);
    cmd.args(["--exact", "grant_helper_process", "--nocapture"]);
    cmd
}

enum GrantPeer {
    Receiver(GrantReceiver),
    // These clients exercise the sender's protocol refusals. They can check
    // for a clean EOF, but must never receive a grant on an arbitrary socket.
    Refusal(OwnedFd),
}

impl GrantPeer {
    fn receive(self) -> io::Result<ReceivedGrant> {
        match self {
            Self::Receiver(socket) => socket.receive(),
            Self::Refusal(socket) => {
                std::fs::File::from(socket).read_exact(&mut [0u8; 1])?;
                Err(io::Error::new(
                    ErrorKind::InvalidData,
                    "expected EOF on rejected client",
                ))
            }
        }
    }
}

/// A spawned `psiv-gate lock {acquire,gate-lock}` process paired with the
/// parent side of its `AF_UNIX` `SOCK_SEQPACKET` handoff socket.
///
/// Dropping kills and reaps the child via [`ManagedChild::drop`].
pub struct GrantChild {
    child: ManagedChild,
    parent_sock: Option<GrantPeer>,
}

/// Keep the grant sender's PID assigned while observing its kernel wait
/// queue. In a PID namespace /proc/locks omits both the lock and all its
/// waiters once the original acquirer is reaped. The grant is transferred
/// over the real socket and the receiver owns the descriptors as usual.
pub struct BlockingGate {
    sender: GrantChild,
    held: ReceivedGrant,
}

impl BlockingGate {
    pub fn acquire(cmd: Command) -> Self {
        let mut sender = GrantChild::spawn(cmd);
        let held = sender
            .recv_grant_bounded(TIMEOUT)
            .expect("receive gate grant");
        assert_eq!(held.grant.lock_class, "gate");
        assert_eq!(held.grant.count, 1);
        Self { sender, held }
    }

    pub fn release(mut self) {
        let out = self.sender.wait_with_output(TIMEOUT);
        assert!(out.status.success(), "gate sender failed: {out:?}");
        self.held.fds.close_all();
    }
}

impl GrantChild {
    /// Append a connected `SOCK_SEQPACKET` fd to `cmd` and spawn it.
    pub fn spawn(mut cmd: Command) -> Self {
        let (parent_sock, child_sock) = GrantReceiver::pair().unwrap();
        cmd.arg(child_sock.as_raw_fd().to_string());
        let child = spawn_with_inheritable_fd(cmd, &child_sock);
        drop(child_sock);
        Self {
            child,
            parent_sock: Some(GrantPeer::Receiver(parent_sock)),
        }
    }

    /// Spawn with the client end of the `SOCK_SEQPACKET` pair closed before `exec`.
    pub fn spawn_with_closed_peer(mut cmd: Command) -> Self {
        let (parent_sock, child_sock) = seqpacket_pair();
        drop(parent_sock);
        cmd.arg(child_sock.as_raw_fd().to_string());
        let child = spawn_with_inheritable_fd(cmd, &child_sock);
        drop(child_sock);
        Self {
            child,
            parent_sock: None,
        }
    }

    /// Spawn with unexpected payload bytes already queued on the client socket.
    pub fn spawn_with_prefilled_peer(mut cmd: Command, payload: &[u8]) -> Self {
        let (parent_sock, child_sock) = seqpacket_pair();
        sendmsg::<UnixAddr>(
            parent_sock.as_raw_fd(),
            &[IoSlice::new(payload)],
            &[],
            MsgFlags::MSG_NOSIGNAL,
            None,
        )
        .expect("send prefilled payload");
        cmd.arg(child_sock.as_raw_fd().to_string());
        let child = spawn_with_inheritable_fd(cmd, &child_sock);
        drop(child_sock);
        Self {
            child,
            parent_sock: Some(GrantPeer::Refusal(parent_sock)),
        }
    }

    /// Spawn with a connected `SOCK_STREAM` (non-`SOCK_SEQPACKET`) socket fd.
    pub fn spawn_with_stream_socket(mut cmd: Command) -> Self {
        let (parent_sock, child_sock) = stream_pair();
        cmd.arg(child_sock.as_raw_fd().to_string());
        let child = spawn_with_inheritable_fd(cmd, &child_sock);
        drop(child_sock);
        Self {
            child,
            parent_sock: Some(GrantPeer::Refusal(parent_sock)),
        }
    }

    /// Spawn a helper that holds an unmarked raw `flock(2)` on `hold_path`
    /// (inherited across `exec`) and replaces itself with `psiv-gate lock <args> <fd>`.
    pub fn spawn_under_raw_self_held(
        heavy_lock: &Path,
        hold_path: &Path,
        raw_exclusive: bool,
        lock_args: &[&str],
        extra_env: &[(&str, &str)],
    ) -> Self {
        let (parent_sock, child_sock) = GrantReceiver::pair().unwrap();
        let mut cmd = self_grant_helper_command();
        cmd.env(GRANT_HELPER_MODE_ENV, "raw_self_held_acquire")
            .env(GRANT_HELPER_LOCK_ENV, hold_path)
            .env(
                GRANT_HELPER_FLOCK_ENV,
                if raw_exclusive { "exclusive" } else { "shared" },
            )
            .env(GRANT_HELPER_SOCK_FD_ENV, child_sock.as_raw_fd().to_string())
            .env(GRANT_HELPER_ARGS_ENV, lock_args.join(ARG_SEP_STR))
            .env(HEAVY_LOCK_ENV, heavy_lock);
        for &(key, val) in extra_env {
            cmd.env(key, val);
        }
        let child = spawn_with_inheritable_fd(cmd, &child_sock);
        drop(child_sock);
        Self {
            child,
            parent_sock: Some(GrantPeer::Receiver(parent_sock)),
        }
    }

    pub fn pid(&self) -> u32 {
        self.child.pid()
    }

    pub fn is_alive(&mut self) -> bool {
        self.child.is_alive()
    }

    pub fn read_stdout_until<F>(&mut self, timeout: Duration, pred: F) -> String
    where
        F: FnMut(&str) -> bool,
    {
        self.child.read_stdout_until(timeout, pred)
    }

    pub fn read_stderr_line(&mut self, timeout: Duration) -> String {
        self.child.read_stderr_line(timeout)
    }

    pub fn read_stderr_until<F>(&mut self, timeout: Duration, pred: F) -> String
    where
        F: FnMut(&str) -> bool,
    {
        self.child.read_stderr_until(timeout, pred)
    }

    pub fn send_signal(&self, signal: Signal) {
        self.child.send_signal(signal);
    }

    /// Close the client's end of the handoff socket while leaving the child running.
    pub fn close_client_socket(&mut self) {
        drop(self.parent_sock.take());
    }

    pub fn wait_with_output(&mut self, timeout: Duration) -> CommandOutput {
        self.child.release_stdin();
        self.child.wait_with_output(timeout)
    }

    fn recv_grant_bounded(&mut self, timeout: Duration) -> io::Result<ReceivedGrant> {
        let sock = self
            .parent_sock
            .take()
            .expect("parent handoff socket already consumed or closed");
        let (tx, rx) = mpsc::channel();
        let handle = thread::spawn(move || {
            let result = sock.receive();
            let _ = tx.send(result);
        });
        match rx.recv_timeout(timeout) {
            Ok(result) => {
                let _ = handle.join();
                result
            }
            Err(err) => {
                let status = self.child.kill_and_wait(Duration::from_secs(5));
                let _ = handle.join();
                panic!(
                    "recv_grant timed out after {timeout:?} ({err:?}) for child pid {}; killed status={status:?}",
                    self.child.pid()
                );
            }
        }
    }

    /// Receive a complete validated grant within `timeout`, wait for exit 0,
    /// and return `(ReceivedGrant, CommandOutput)`.
    pub fn recv_grant_ok(mut self, timeout: Duration) -> (ReceivedGrant, CommandOutput) {
        let deadline = Instant::now() + timeout;
        let received = self.recv_grant_bounded(timeout);
        let remaining = deadline
            .saturating_duration_since(Instant::now())
            .max(Duration::from_secs(2));
        let out = self.wait_with_output(remaining);
        let received = received.unwrap_or_else(|err| {
            panic!(
                "expected grant from pid {}, got recv_grant error {err}; status={:?} stdout={:?} stderr={:?}",
                self.child.pid(),
                out.status,
                out.stdout,
                out.stderr
            )
        });
        assert_eq!(
            out.status.code(),
            Some(0),
            "grant helper pid {} exited {:?}: stdout={:?} stderr={:?}",
            self.child.pid(),
            out.status,
            out.stdout,
            out.stderr
        );
        (received, out)
    }

    /// Assert that the child exits with code `2` without sending a grant.
    pub fn expect_refusal(mut self, timeout: Duration) -> CommandOutput {
        let deadline = Instant::now() + timeout;
        let received = self.recv_grant_bounded(timeout);
        let remaining = deadline
            .saturating_duration_since(Instant::now())
            .max(Duration::from_secs(2));
        let out = self.wait_with_output(remaining);
        match received {
            Ok(unexpected) => {
                let grant = unexpected.grant.clone();
                unexpected.fds.close_all();
                panic!(
                    "expected refusal (exit {EXIT_HELD_BY_PARENT} and EOF), but pid {} sent grant {grant:?}; status={:?} stdout={:?} stderr={:?}",
                    self.child.pid(),
                    out.status,
                    out.stdout,
                    out.stderr
                );
            }
            Err(err) => assert_eq!(
                err.kind(),
                ErrorKind::UnexpectedEof,
                "expected clean EOF before grant on refusal from pid {}, got {err}; status={:?} stderr={:?}",
                self.child.pid(),
                out.status,
                out.stderr
            ),
        }
        assert_eq!(
            out.status.code(),
            Some(EXIT_HELD_BY_PARENT),
            "expected exit {EXIT_HELD_BY_PARENT} from pid {}, got {:?}: stdout={:?} stderr={:?}",
            self.child.pid(),
            out.status,
            out.stdout,
            out.stderr
        );
        out
    }

    /// Assert that the child closes the socket without sending a grant and exits.
    pub fn expect_eof_and_exit(mut self, timeout: Duration) -> CommandOutput {
        let deadline = Instant::now() + timeout;
        let received = self.recv_grant_bounded(timeout);
        let remaining = deadline
            .saturating_duration_since(Instant::now())
            .max(Duration::from_secs(2));
        let out = self.wait_with_output(remaining);
        match received {
            Ok(unexpected) => {
                let grant = unexpected.grant.clone();
                unexpected.fds.close_all();
                panic!(
                    "expected EOF without grant from pid {}, got grant {grant:?}; status={:?} stderr={:?}",
                    self.child.pid(),
                    out.status,
                    out.stderr
                );
            }
            Err(err) => assert_eq!(
                err.kind(),
                ErrorKind::UnexpectedEof,
                "expected clean EOF from cancelled pid {}, got {err}; status={:?} stderr={:?}",
                self.child.pid(),
                out.status,
                out.stderr
            ),
        }
        out
    }
}

pub fn gate_lock_cmd(path: &Path, wait: bool, extra_env: &[(&str, &str)]) -> Command {
    let mut cmd = clean_command(GATE_BIN);
    cmd.args(["lock", "gate-lock", "--lock-file"]).arg(path);
    if wait {
        cmd.arg("--wait");
    }
    for &(key, val) in extra_env {
        cmd.env(key, val);
    }
    cmd
}

pub fn acquire_cmd(
    fx: &LockFixture,
    class: &str,
    extra_flags: &[&str],
    extra_env: &[(&str, &str)],
) -> Command {
    let mut cmd = fx.lock_cmd(&["acquire", "--class", class], extra_env);
    cmd.args(extra_flags);
    cmd
}

pub fn acquire_immediate(
    fx: &LockFixture,
    class: &str,
    extra_flags: &[&str],
    extra_env: &[(&str, &str)],
) -> (ReceivedGrant, CommandOutput) {
    GrantChild::spawn(acquire_cmd(fx, class, extra_flags, extra_env)).recv_grant_ok(TIMEOUT)
}

pub fn assert_cloexec(fd: RawFd) {
    let flags = fcntl(fd, FcntlArg::F_GETFD).expect("F_GETFD on received descriptor");
    assert!(
        FdFlag::from_bits_truncate(flags).contains(FdFlag::FD_CLOEXEC),
        "expected FD_CLOEXEC on received descriptor {fd}"
    );
}

/// Inspect `/proc/self/fdinfo/<fd>` using `psiv_gate::flock::parse_lock_lines`
/// to confirm the exact advisory `flock(2)` mode held by a received descriptor.
pub fn fd_flock_mode(fd: RawFd) -> Option<LockMode> {
    let bytes = fs::read(format!("/proc/self/fdinfo/{fd}")).ok()?;
    parse_lock_lines(&bytes, b"lock:", None)
        .into_iter()
        .next()
        .map(|record| record.mode)
}

pub fn list_files(dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = fs::read_dir(dir)
        .expect("read wait dir")
        .map(|entry| entry.expect("dir entry").path())
        .collect();
    files.sort();
    files
}

pub fn wait_for_locked_wait_files(dir: &Path, expected_count: usize) -> Vec<PathBuf> {
    wait_until(
        TIMEOUT,
        &format!("{expected_count} locked wait file(s) in {}", dir.display()),
        || {
            let files = list_files(dir);
            if files.len() == expected_count
                && files.iter().all(|path| {
                    is_flock_held(path)
                        && fs::read_to_string(path).is_ok_and(|body| body.ends_with('\n'))
                })
            {
                Some(files)
            } else {
                None
            }
        },
    )
}

/// Wait deterministically until `pid` holds an advisory `flock(2)` of `mode` on
/// `lock` according to `psiv_gate::flock::held_by_pid`.
pub fn wait_until_pid_holds_lock(lock: &Path, pid: u32, mode: LockMode, timeout: Duration) {
    wait_until(
        timeout,
        &format!("pid {pid} to hold {mode:?} flock on {}", lock.display()),
        || {
            flock::held_by_pid(pid, lock)
                .ok()
                .filter(|records| records.iter().any(|record| record.mode == mode))
                .map(|_| ())
        },
    );
}

/// Wait deterministically until `pid` holds no advisory `flock(2)` on `lock`
/// according to `psiv_gate::flock::held_by_pid`.
pub fn wait_until_pid_releases_lock(lock: &Path, pid: u32, timeout: Duration) {
    wait_until(
        timeout,
        &format!("pid {pid} to release flock on {}", lock.display()),
        || {
            flock::held_by_pid(pid, lock)
                .ok()
                .filter(Vec::is_empty)
                .map(|_| ())
        },
    );
}

/// Spawn a middle client process that creates a `SOCK_SEQPACKET` pair, spawns
/// `psiv-gate lock <lock_args> <fd>`, prints `WAITER_PID=<pid>`, and stays
/// alive until killed (for verifying `PR_SET_PDEATHSIG`).
pub fn spawn_pdeathsig_client_proxy(
    lock_args: &[&str],
    extra_env: &[(&str, &str)],
) -> (ManagedChild, u32) {
    let mut cmd = self_grant_helper_command();
    cmd.env(GRANT_HELPER_MODE_ENV, "pdeathsig_client_proxy")
        .env(GRANT_HELPER_ARGS_ENV, lock_args.join(ARG_SEP_STR));
    for &(key, val) in extra_env {
        cmd.env(key, val);
    }
    let mut proxy = spawn_managed(cmd);
    let line = proxy.read_stdout_until(TIMEOUT, |line| line.starts_with(WAITER_PID_PREFIX));
    let waiter_pid: u32 = line
        .trim()
        .strip_prefix(WAITER_PID_PREFIX)
        .expect("waiter pid prefix")
        .parse()
        .expect("parse waiter pid");
    (proxy, waiter_pid)
}

/// Hold a second open file description for the wait file. A missing
/// pathname does not prove that the original file's flock was released.
pub struct RunnerWaitProbe(fs::File);

impl RunnerWaitProbe {
    pub fn locked(path: &Path) -> Self {
        let probe = Self(fs::File::open(path).expect("open active wait file"));
        assert!(!probe.released(), "runner wait file must start locked");
        probe
    }

    pub fn released(&self) -> bool {
        match self.0.try_lock() {
            Ok(()) => {
                self.0.unlock().expect("release runner wait probe");
                true
            }
            Err(fs::TryLockError::WouldBlock) => false,
            Err(fs::TryLockError::Error(err)) => panic!("probe runner wait file: {err}"),
        }
    }
}

/// A multithreaded process can have a zombie leader before the last
/// worker drops its shared file table. Check every resource within the
/// original cancellation deadline.
pub fn wait_until_pid_dead_and_unblocked(
    lock: &Path,
    pid: u32,
    runner: &RunnerWaitProbe,
    timeout: Duration,
) {
    let proc_root = Path::new(PROC_ROOT);
    wait_until(
        timeout,
        &format!(
            "pid {pid} to die and release its runner file and lock {}",
            lock.display()
        ),
        || {
            let dead = match read_stat(pid, proc_root) {
                Ok(stat) => stat.state == "Z",
                Err(_) => matches!(kill(Pid::from_raw(pid as i32), None), Err(Errno::ESRCH)),
            };
            let cleared = live_queue_entries_for_pid(lock, pid).is_empty()
                && !kernel_waiter_pids(lock).contains(&pid);
            (dead && cleared && runner.released()).then_some(())
        },
    );
}

/// Linked git worktree fixture (`main` + `lanes/lane-a` + `lanes/lane-a/tools`).
pub struct WorktreeFixture {
    _dir: TempDir,
    pub main: PathBuf,
    pub worktree: PathBuf,
    pub nested: PathBuf,
}

impl WorktreeFixture {
    pub fn new(label: &str) -> Self {
        let dir = scratch_dir(label);
        let base = fs::canonicalize(dir.path()).expect("canonicalize scratch dir");
        let main = base.join("main");
        let worktree = base.join("lanes").join("lane-a");
        let home = base.join("home");
        fs::create_dir_all(&main).expect("create main");
        fs::create_dir_all(&home).expect("create home");

        Self::git(&home, &main, &["init", "-q", "-b", "main"]);
        Self::git(&home, &main, &["config", "maintenance.auto", "false"]);
        Self::git(
            &home,
            &main,
            &["config", "user.email", "lock@example.invalid"],
        );
        Self::git(&home, &main, &["config", "user.name", "lock test"]);
        Self::git(&home, &main, &["config", "commit.gpgsign", "false"]);
        fs::write(main.join(".gitignore"), "build/\n").expect("write .gitignore");
        Self::git(&home, &main, &["add", "-A"]);
        Self::git(&home, &main, &["commit", "-q", "-m", "init"]);
        Self::git(
            &home,
            &main,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "lane-a",
                worktree.to_str().expect("utf-8 worktree path"),
            ],
        );
        let nested = worktree.join("tools");
        fs::create_dir_all(&nested).expect("create nested subdir");
        Self {
            _dir: dir,
            main,
            worktree,
            nested,
        }
    }

    fn git(home: &Path, cwd: &Path, args: &[&str]) {
        let mut cmd = Command::new("git");
        cmd.current_dir(cwd)
            .args(args)
            .env("HOME", home)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("GIT_COMMON_DIR");
        let out = run_output_locked(cmd, TIMEOUT);
        assert_eq!(
            out.status.code(),
            Some(0),
            "git {args:?} failed: stdout={:?} stderr={:?}",
            out.stdout,
            out.stderr
        );
    }

    pub fn query_lock_path(&self, cwd: &Path, args: &[&str]) -> PathBuf {
        let mut cmd = clean_command(GATE_BIN);
        cmd.current_dir(cwd).arg("lock").args(args);
        let out = run_output_locked(cmd, TIMEOUT);
        assert_eq!(
            out.status.code(),
            Some(0),
            "psiv-gate lock {args:?} failed: stderr={:?}",
            out.stderr
        );
        assert!(out.stderr.is_empty(), "unexpected stderr: {:?}", out.stderr);
        PathBuf::from(out.stdout.trim_end_matches('\n'))
    }
}

/// While a different test is between fork and exec it legitimately owns
/// every open grant in this process, even with CLOEXEC. Keep the exact-PID
/// assertion in a client whose only child is the command under test.
pub fn check_transferred_holder() {
    let mut cmd = self_grant_helper_command();
    cmd.env(GRANT_HELPER_MODE_ENV, "transferred_gate_holder");
    let out = run_output_locked(cmd, TIMEOUT);
    assert!(out.status.success(), "{}", out.stderr);
    assert!(
        out.stdout.contains("checked transferred holder"),
        "{}",
        out.stdout
    );
}

pub fn run_grant_helper_if_requested() {
    let Some(mode) = env::var_os(GRANT_HELPER_MODE_ENV) else {
        return;
    };
    match mode.to_string_lossy().as_ref() {
        "transferred_gate_holder" => {
            crate::gate_lock::refuse_transferred_gate();
            println!("checked transferred holder");
        }
        "raw_self_held_acquire" => {
            let hold_path = PathBuf::from(env::var_os(GRANT_HELPER_LOCK_ENV).expect("hold path"));
            let flock_mode = env::var(GRANT_HELPER_FLOCK_ENV).expect("flock mode");
            let sock_fd: RawFd = env::var(GRANT_HELPER_SOCK_FD_ENV)
                .expect("sock fd")
                .parse()
                .expect("parse sock fd");
            let raw_args = env::var(GRANT_HELPER_ARGS_ENV).expect("lock args");
            let args: Vec<&str> = raw_args
                .split(ARG_SEP_CHAR)
                .filter(|s| !s.is_empty())
                .collect();

            if let Some(parent) = hold_path.parent() {
                fs::create_dir_all(parent).expect("create hold parent dir");
            }
            let file = OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(&hold_path)
                .expect("open raw hold file");
            if flock_mode == "exclusive" {
                file.lock().expect("lock exclusive");
            } else {
                file.lock_shared().expect("lock shared");
            }
            fcntl(file.as_raw_fd(), FcntlArg::F_SETFD(FdFlag::empty()))
                .expect("clear FD_CLOEXEC on raw lock fd");
            fcntl(sock_fd, FcntlArg::F_SETFD(FdFlag::empty()))
                .expect("keep handoff socket inheritable");

            let mut cmd = Command::new(GATE_BIN);
            cmd.arg("lock")
                .args(&args)
                .arg(sock_fd.to_string())
                .env_remove(GRANT_HELPER_MODE_ENV)
                .env_remove(GRANT_HELPER_LOCK_ENV)
                .env_remove(GRANT_HELPER_FLOCK_ENV)
                .env_remove(GRANT_HELPER_SOCK_FD_ENV)
                .env_remove(GRANT_HELPER_ARGS_ENV)
                .env_remove(HELD_ENV)
                .env_remove(HELD_CLASS_ENV)
                .env_remove(HELD_SLOTS_ENV);
            // Delimit libtest's own stdout from the exec'd command.
            println!("starting lock CLI");
            io::stdout().flush().unwrap();
            let err = cmd.exec();
            drop(file);
            panic!("exec psiv-gate failed: {err}");
        }
        "pdeathsig_client_proxy" => {
            let raw_args = env::var(GRANT_HELPER_ARGS_ENV).expect("lock args");
            let args: Vec<&str> = raw_args
                .split(ARG_SEP_CHAR)
                .filter(|s| !s.is_empty())
                .collect();
            let (parent_sock, child_sock) = seqpacket_pair();
            let child_fd = child_sock.as_raw_fd();
            fcntl(child_fd, FcntlArg::F_SETFD(FdFlag::empty()))
                .expect("clear FD_CLOEXEC on child socket");
            let mut child = Command::new(GATE_BIN)
                .arg("lock")
                .args(&args)
                .arg(child_fd.to_string())
                .env_remove(GRANT_HELPER_MODE_ENV)
                .env_remove(GRANT_HELPER_ARGS_ENV)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .expect("spawn psiv-gate waiter");
            drop(child_sock);
            println!("{WAITER_PID_PREFIX}{}", child.id());
            let _ = io::stdout().flush();
            let mut buf = Vec::new();
            let _ = io::stdin().read_to_end(&mut buf);
            // If stdin closed gracefully instead of SIGKILL, reap the child cleanly.
            drop(parent_sock);
            let _ = child.kill();
            let _ = child.wait();
            std::process::exit(0);
        }
        other => panic!("unknown lock_grants helper mode: {other}"),
    }
}
