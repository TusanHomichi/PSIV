//! Live cross-process Rust tests for `psiv_gate::handoff`.
//!
//! Runs completely standalone without Python, Nix, or repository locks by
//! self-spawning this test binary as the lock-acquiring child process.
#![cfg(target_os = "linux")]
#![forbid(unsafe_code)]

use nix::fcntl::{FcntlArg, FdFlag, fcntl};
use nix::sys::socket::{AddressFamily, SockFlag, SockType, socketpair};
use psiv_gate::handoff::{Grant, MAX_FDS_PER_BATCH, recv_grant, send_grant};
use psiv_testkit::scratch_dir;
use std::env;
use std::fs::{self, File};
use std::os::fd::{AsRawFd, OwnedFd, RawFd};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
#[path = "support/lock_probe.rs"]
mod lock_probe;
use lock_probe::{assert_closed, without_fork};
use std::fs::TryLockError;

const CHILD_MODE_ENV: &str = "PSIV_HANDOFF_TEST_CHILD";
const CHILD_FD_ENV: &str = "PSIV_HANDOFF_TEST_FD";
const CHILD_DIR_ENV: &str = "PSIV_HANDOFF_TEST_DIR";
const CHILD_COUNT_ENV: &str = "PSIV_HANDOFF_TEST_COUNT";

fn seqpacket_pair() -> (OwnedFd, OwnedFd) {
    socketpair(
        AddressFamily::Unix,
        SockType::SeqPacket,
        None,
        SockFlag::SOCK_CLOEXEC,
    )
    .unwrap()
}

fn spawn_child(mode: &str, dir: &Path, count: usize, child_sock: &OwnedFd) -> std::process::Child {
    // Serialize the brief window where `child_sock` is inheritable so parallel
    // test threads never leak one test's socket descriptor into another child.
    without_fork(|| {
        let fd = child_sock.as_raw_fd();
        fcntl(fd, FcntlArg::F_SETFD(FdFlag::empty())).unwrap();
        let child = Command::new(env::current_exe().unwrap())
            .args(["--exact", "handoff_child_entry", "--nocapture"])
            .env(CHILD_MODE_ENV, mode)
            .env(CHILD_FD_ENV, fd.to_string())
            .env(CHILD_DIR_ENV, dir)
            .env(CHILD_COUNT_ENV, count.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .spawn();
        let _ = fcntl(fd, FcntlArg::F_SETFD(FdFlag::FD_CLOEXEC));
        child.unwrap()
    })
}

fn lock_file_path(dir: &Path, idx: usize) -> PathBuf {
    dir.join(format!("slot-{idx:04}.lock"))
}

fn fd_has_flock(fd: RawFd, mode: &str) -> bool {
    let info = format!("/proc/self/fdinfo/{fd}");
    fs::read_to_string(info).is_ok_and(|text| {
        text.lines().any(|line| {
            let mut fields = line.split_whitespace();
            fields.next() == Some("lock:") && fields.skip(1).take(3).eq(["FLOCK", "ADVISORY", mode])
        })
    })
}

fn assert_cloexec(fd: RawFd) {
    let flags = fcntl(fd, FcntlArg::F_GETFD).unwrap();
    assert!(
        FdFlag::from_bits_truncate(flags).contains(FdFlag::FD_CLOEXEC),
        "expected FD_CLOEXEC on fd {fd}"
    );
}

#[test]
fn handoff_child_entry() {
    let Ok(mode) = env::var(CHILD_MODE_ENV) else {
        return;
    };
    let sock_fd: RawFd = env::var(CHILD_FD_ENV).unwrap().parse().unwrap();
    let dir = PathBuf::from(env::var_os(CHILD_DIR_ENV).unwrap());
    let count: usize = env::var(CHILD_COUNT_ENV).unwrap().parse().unwrap();

    match mode.as_str() {
        "zero" => {
            let grant = Grant {
                path: dir.join("nested.lock"),
                lock_class: "exclusive".into(),
                slots: 3,
                nested: true,
                count: 0,
            };
            send_grant(sock_fd, &grant, Vec::new()).unwrap();
        }
        "exclusive_and_shared" => {
            let main_path = lock_file_path(&dir, 0);
            let main_file = File::create(&main_path).unwrap();
            main_file.try_lock_shared().unwrap();

            let unit_path = lock_file_path(&dir, 1);
            let unit_file = File::create(&unit_path).unwrap();
            unit_file.try_lock().unwrap();

            let grant = Grant {
                path: main_path,
                lock_class: "build".into(),
                slots: 0,
                nested: false,
                count: 2,
            };
            send_grant(sock_fd, &grant, vec![main_file, unit_file]).unwrap();
        }
        "many" => {
            let mut files = Vec::with_capacity(count);
            for idx in 0..count {
                let path = lock_file_path(&dir, idx);
                let file = File::create(&path).unwrap();
                file.try_lock().unwrap();
                files.push(file);
            }
            let grant = Grant {
                path: lock_file_path(&dir, 0),
                lock_class: "godot".into(),
                slots: 4,
                nested: false,
                count,
            };
            send_grant(sock_fd, &grant, files).unwrap();
        }
        "expect_epipe" => {
            let mut files = Vec::with_capacity(count);
            for idx in 0..count {
                let path = lock_file_path(&dir, idx);
                let file = File::create(&path).unwrap();
                file.try_lock().unwrap();
                files.push(file);
            }
            let grant = Grant {
                path: lock_file_path(&dir, 0),
                lock_class: "exclusive".into(),
                slots: 1,
                nested: false,
                count,
            };
            let err = send_grant(sock_fd, &grant, files).unwrap_err();
            assert_eq!(err.kind(), std::io::ErrorKind::BrokenPipe);
        }
        "exit_without_sending" => {
            let path = lock_file_path(&dir, 0);
            let file = File::create(&path).unwrap();
            file.try_lock().unwrap();
            // Drop without sending; exit non-zero.
            drop(file);
            std::process::exit(2);
        }
        other => panic!("unknown test child mode: {other}"),
    }
    std::process::exit(0);
}

#[test]
fn live_child_to_parent_zero_descriptors_nested_grant() {
    let dir = scratch_dir("handoff-child-zero");
    let (parent_sock, child_sock) = seqpacket_pair();
    let mut child = spawn_child("zero", dir.path(), 0, &child_sock);
    drop(child_sock);

    let received = recv_grant(parent_sock.as_raw_fd()).unwrap();
    let status = child.wait().unwrap();
    assert!(status.success(), "child failed: {status}");
    assert_eq!(received.grant.path, dir.path().join("nested.lock"));
    assert_eq!(received.grant.lock_class, "exclusive");
    assert_eq!(received.grant.slots, 3);
    assert!(received.grant.nested);
    assert_eq!(received.grant.count, 0);
    assert!(received.fds.is_empty());
}

#[test]
fn live_child_to_parent_flock_survives_child_exit_and_releases_on_close() {
    let dir = scratch_dir("handoff-child-survival");
    let (parent_sock, child_sock) = seqpacket_pair();
    let mut child = spawn_child("exclusive_and_shared", dir.path(), 2, &child_sock);
    drop(child_sock);

    let received = recv_grant(parent_sock.as_raw_fd()).unwrap();
    let status = child.wait().unwrap();
    assert!(status.success(), "child failed: {status}");
    assert_eq!(received.grant.count, 2);
    assert_eq!(received.fds.len(), 2);

    let shared_fd = received.fds.as_slice()[0];
    let excl_fd = received.fds.as_slice()[1];
    assert_cloexec(shared_fd);
    assert_cloexec(excl_fd);

    // Child has completely exited; locks must still be held by parent.
    assert!(fd_has_flock(shared_fd, "READ"));
    assert!(fd_has_flock(excl_fd, "WRITE"));

    let shared_probe = File::open(lock_file_path(dir.path(), 0)).unwrap();
    let excl_probe = File::open(lock_file_path(dir.path(), 1)).unwrap();
    assert!(
        matches!(shared_probe.try_lock(), Err(TryLockError::WouldBlock)),
        "exclusive probe must fail while shared lock survives child exit"
    );
    assert!(
        matches!(excl_probe.try_lock_shared(), Err(TryLockError::WouldBlock)),
        "shared probe must fail while exclusive lock survives child exit"
    );

    // Check that close_all removes both descriptors from this process.
    received.fds.close_all();
    assert_closed(&shared_probe);
    assert_closed(&excl_probe);
}

#[test]
fn live_child_to_parent_more_than_253_descriptors_across_batches() {
    let count = MAX_FDS_PER_BATCH + 7; // 260 descriptors -> 2 batches (253 + 7)
    let dir = scratch_dir("handoff-child-260");
    let (parent_sock, child_sock) = seqpacket_pair();
    let mut child = spawn_child("many", dir.path(), count, &child_sock);
    drop(child_sock);

    let received = recv_grant(parent_sock.as_raw_fd()).unwrap();
    let status = child.wait().unwrap();
    assert!(status.success(), "child failed: {status}");
    assert_eq!(received.grant.count, count);
    assert_eq!(received.fds.len(), count);
    assert_eq!(received.grant.lock_class, "godot");
    assert_eq!(received.grant.slots, 4);
    assert!(!received.grant.nested);

    for &fd in received.fds.as_slice() {
        assert_cloexec(fd);
    }

    // Verify every single lock survived child exit across both batches.
    for idx in 0..count {
        let probe = File::open(lock_file_path(dir.path(), idx)).unwrap();
        assert!(
            matches!(probe.try_lock(), Err(TryLockError::WouldBlock)),
            "lock {idx} did not survive child exit"
        );
    }

    // Release all descriptors and verify every lock is free.
    received.fds.close_all();
    for idx in 0..count {
        let probe = File::open(lock_file_path(dir.path(), idx)).unwrap();
        assert_closed(&probe);
    }
}

#[test]
fn child_handles_broken_pipe_without_sigpipe_and_releases_locks() {
    let dir = scratch_dir("handoff-child-epipe");
    let (parent_sock, child_sock) = seqpacket_pair();
    // Close parent end before spawning so child sendmsg sees EPIPE.
    drop(parent_sock);
    let mut child = spawn_child("expect_epipe", dir.path(), 2, &child_sock);
    drop(child_sock);

    let status = child.wait().unwrap();
    assert!(
        status.success(),
        "child should observe EPIPE cleanly (MSG_NOSIGNAL), got {status}"
    );
    for idx in 0..2 {
        let probe = File::open(lock_file_path(dir.path(), idx)).unwrap();
        assert_closed(&probe);
    }
}

#[test]
fn parent_detects_child_exit_without_grant() {
    let dir = scratch_dir("handoff-child-empty");
    let (parent_sock, child_sock) = seqpacket_pair();
    let mut child = spawn_child("exit_without_sending", dir.path(), 1, &child_sock);
    drop(child_sock);

    let err = recv_grant(parent_sock.as_raw_fd()).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::UnexpectedEof);
    let status = child.wait().unwrap();
    assert_eq!(status.code(), Some(2));
    let probe = File::open(lock_file_path(dir.path(), 0)).unwrap();
    assert_closed(&probe);
}
