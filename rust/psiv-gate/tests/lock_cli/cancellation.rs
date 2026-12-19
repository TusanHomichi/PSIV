//! Cancellation and lock ownership across queueing, graceful child cleanup
//! and forced cleanup of a detached session leader.

use crate::harness::{LockFixture, ManagedChild, RUNNER_WAIT_ENV, TIMEOUT, wait_until};
use crate::helper::{
    HELPER_ARG_ENV, HELPER_EXTRA_ENV, HELPER_MODE_ENV, HELPER_PATH_ENV, self_helper_argv,
    self_helper_command,
};
use crate::probes::{
    LockState, assert_released, is_flock_held, live_queue_entries_for_pid, probe_lock_state,
};
use nix::errno::Errno;
use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;
use std::env;
use std::fs;
use std::io::{self, Read, Write};
use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::{SocketAddr, UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{self, Stdio};
use std::sync::{Arc, atomic::AtomicBool};
use std::time::{Duration, Instant};

fn read_pid(root: &Path, name: &str) -> i32 {
    wait_until(TIMEOUT, name, || {
        fs::read_to_string(root.join(name))
            .ok()?
            .trim()
            .parse::<i32>()
            .ok()
            .filter(|&pid| pid > 0)
    })
}

fn mark_ready(root: &Path, name: &str) {
    let temp = root.join(format!("{name}.tmp"));
    fs::write(&temp, process::id().to_string()).unwrap();
    fs::rename(temp, root.join(name)).unwrap();
}

fn assert_dead(pid: i32, label: &str) {
    assert_eq!(
        kill(Pid::from_raw(pid), None),
        Err(Errno::ESRCH),
        "{label} pid {pid} outlived psiv-gate lock run"
    );
}

// Each helper connects to a socket held by the test. A failed assertion
// drops the listener and releases even a signal-resistant orphan.
fn address() -> SocketAddr {
    SocketAddr::from_abstract_name(env::var(HELPER_EXTRA_ENV).unwrap().as_bytes()).unwrap()
}

fn wait_for_teardown() {
    let mut socket = UnixStream::connect_addr(&address()).unwrap();
    socket.set_read_timeout(Some(TIMEOUT)).unwrap();
    let _ = socket.read(&mut [0]);
}

fn resist_stop_signals() {
    for signal in [Signal::SIGTERM, Signal::SIGINT, Signal::SIGHUP] {
        signal_hook::flag::register(signal as i32, Arc::new(AtomicBool::new(false))).unwrap();
    }
}

pub(super) fn helper(mode: &str) {
    let root = PathBuf::from(env::var_os(HELPER_PATH_ENV).unwrap());
    let signal: i32 = env::var(HELPER_ARG_ENV).unwrap().parse().unwrap();
    let stubborn = signal < 0;
    let spawn = |name| {
        let mut cmd = self_helper_command();
        cmd.env(HELPER_MODE_ENV, name)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap()
    };
    if mode == "stop_detach" {
        // Exit before the stop. The new session leader must be adopted by
        // the lock process even though it left the original process group.
        drop(spawn("stop_orphan"));
        process::exit(0);
    }
    if stubborn {
        resist_stop_signals();
    }
    if mode != "stop_child" {
        if mode == "stop_orphan" {
            nix::unistd::setsid().unwrap();
        }
        let mut socket = UnixStream::connect_addr(&address()).unwrap();
        socket.set_read_timeout(Some(TIMEOUT)).unwrap();
        mark_ready(&root, mode);
        let _ = socket.read(&mut [0]);
        return;
    }
    let (mut reader, writer) = UnixStream::pair().unwrap();
    reader.set_read_timeout(Some(TIMEOUT)).unwrap();
    signal_hook::low_level::pipe::register(signal.abs(), writer).unwrap();
    let _grandchild = spawn("stop_grandchild");
    assert!(spawn("stop_detach").wait().unwrap().success());
    mark_ready(&root, mode);
    reader.read_exact(&mut [0]).expect("the expected signal");
    println!("flushing");
    io::stdout().flush().unwrap();
    if stubborn {
        wait_for_teardown();
        return;
    }
    // Acknowledge only after the parent has verified the lock is held.
    io::stdin().read_to_end(&mut Vec::new()).unwrap();
    fs::write(root.join("cleaned"), signal.to_string()).unwrap();
    process::exit(0);
}

fn start_tree(fx: &LockFixture, signal: i32) -> (ManagedChild, UnixListener, [i32; 3]) {
    let address = fx
        .root()
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let listener =
        UnixListener::bind_addr(&SocketAddr::from_abstract_name(address.as_bytes()).unwrap())
            .unwrap();
    let class = if signal < 0 { "build" } else { "capture" };
    let mut cmd = fx.lock_cmd(&["run", "--class", class, "--"], &[]);
    cmd.args(self_helper_argv())
        .env(HELPER_MODE_ENV, "stop_child")
        .env(HELPER_PATH_ENV, fx.root())
        .env(HELPER_ARG_ENV, signal.to_string())
        .env(HELPER_EXTRA_ENV, address);
    let child = ManagedChild::spawn(cmd);
    let pids =
        ["stop_child", "stop_grandchild", "stop_orphan"].map(|name| read_pid(fx.root(), name));
    (child, listener, pids)
}

#[test]
fn lock_run_forwards_the_stop_and_holds_the_lock_through_receipt_flush_and_reaping() {
    for signal in [Signal::SIGTERM, Signal::SIGINT, Signal::SIGHUP] {
        let fx = LockFixture::new("lock-run-forward");
        let (mut child, _guard, [direct, grandchild, orphan]) = start_tree(&fx, signal as i32);
        assert_eq!(probe_lock_state(fx.lock()), LockState::HeldShared);
        child.send_signal(signal);
        child.read_stdout_until(TIMEOUT, |line| line.trim() == "flushing");
        assert!(is_flock_held(fx.lock()));
        assert!(!fx.root().join("cleaned").exists());
        child.release_stdin();
        let out = child.wait_with_output(TIMEOUT);
        assert_eq!(
            out.status.code(),
            Some(128 + signal as i32),
            "{signal}: {}",
            out.stderr
        );
        assert_eq!(
            fs::read_to_string(fx.root().join("cleaned")).unwrap(),
            (signal as i32).to_string()
        );
        assert_dead(direct, "child");
        assert_dead(grandchild, "background descendant");
        assert_dead(orphan, "detached setsid orphan");
        assert_released(fx.lock());
    }
}

#[test]
fn lock_run_escalates_stubborn_child_and_detached_orphan_preserving_first_signal_and_lock() {
    let fx = LockFixture::new("lock-run-stubborn");
    let (mut child, _guard, [direct, grandchild, orphan]) =
        start_tree(&fx, -(Signal::SIGTERM as i32));
    let began = Instant::now();
    child.send_signal(Signal::SIGTERM);
    child.read_stdout_until(TIMEOUT, |line| line.trim() == "flushing");
    for signal in [Signal::SIGINT, Signal::SIGHUP] {
        assert!(is_flock_held(fx.lock()));
        child.send_signal(signal);
    }
    wait_until(TIMEOUT, "direct child reaped", || {
        (kill(Pid::from_raw(direct), None) == Err(Errno::ESRCH)).then_some(())
    });
    assert!(
        kill(Pid::from_raw(orphan), None).is_ok(),
        "detached child still in grace"
    );
    assert!(
        is_flock_held(fx.lock()),
        "lock released while reaping the orphan"
    );
    let out = child.wait_with_output(TIMEOUT);
    assert_eq!(out.status.code(), Some(143), "stderr={:?}", out.stderr);
    assert!(began.elapsed() >= Duration::from_secs(4), "grace skipped");
    assert_dead(direct, "stubborn child");
    assert_dead(grandchild, "stubborn grandchild");
    assert_dead(orphan, "stubborn detached setsid orphan");
    assert_released(fx.lock());
}

#[test]
fn lock_run_signals_mid_wait_leave_queue_clean_wait_dir_and_preserve_exit_code() {
    for (signal, label, expected_code) in [
        (Signal::SIGINT, "sigint", 130),
        (Signal::SIGTERM, "sigterm", 143),
        (Signal::SIGHUP, "sighup", 129),
    ] {
        let fx = LockFixture::new(&format!("lock-run-wait-{label}"));
        let waits = fx.root().join("waits");
        fs::create_dir_all(&waits).expect("create waits dir");
        let waits_str = waits.to_string_lossy().into_owned();

        let log = fx.root().join("unstarted.log");
        fs::write(&log, b"previous log").unwrap();
        let mut holder = fx.spawn_holder("exclusive", &[], &[]);
        let (mut waiter, _) = fx.spawn_waiter(
            "cancelled-waiter",
            "capture",
            &["--slots", "1", "--log", log.to_str().unwrap()],
            &[(RUNNER_WAIT_ENV, waits_str.as_str())],
        );
        let waiter_pid = waiter.pid();

        wait_until(TIMEOUT, "PROJ_WAIT_DIR wait file", || {
            let entries: Vec<_> = fs::read_dir(&waits)
                .ok()?
                .filter_map(Result::ok)
                .map(|e| e.path())
                .filter(|p| p.is_file())
                .collect();
            (!entries.is_empty()).then_some(entries)
        });

        waiter.send_signal(signal);
        let out = waiter.wait_with_output(TIMEOUT);
        assert_eq!(
            out.status.code(),
            Some(expected_code),
            "signal={label}: stderr={:?}",
            out.stderr
        );
        assert!(live_queue_entries_for_pid(fx.lock(), waiter_pid).is_empty());
        let remaining_waits: Vec<_> = fs::read_dir(&waits)
            .expect("read waits")
            .filter_map(Result::ok)
            .filter(|e| e.path().is_file())
            .collect();
        assert!(
            remaining_waits.is_empty(),
            "cancelled waiter ({label}) must remove PROJ_WAIT_DIR entry: {remaining_waits:?}"
        );
        assert!(fx.granted().is_empty());
        assert_eq!(fs::read(&log).unwrap(), b"previous log");

        holder.release_ok(TIMEOUT);
        assert_released(fx.lock());
    }
}
