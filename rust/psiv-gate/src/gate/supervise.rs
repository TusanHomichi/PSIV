//! The executor has a single spawning thread. Once the lane loop returns,
//! nothing can start another command. The subreaper owns even a setsid orphan.

use nix::errno::Errno;
use nix::fcntl::{FcntlArg, FdFlag, fcntl};
use nix::sys::signal::{SigSet, Signal, kill};
use nix::sys::wait::{WaitPidFlag, WaitStatus, waitpid};
use nix::unistd::Pid;
use psiv_gate::procfs::{PROC_ROOT, below};
use std::collections::HashSet;
use std::os::fd::RawFd;
use std::path::Path;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use std::{fs, io, process, thread};

static STOP: AtomicUsize = AtomicUsize::new(0);

pub(super) fn install() -> io::Result<()> {
    let mut stops = SigSet::empty();
    for signal in [Signal::SIGTERM, Signal::SIGINT, Signal::SIGHUP] {
        stops.add(signal);
        signal_hook::flag::register_usize(signal as i32, &STOP, signal as usize)?;
    }
    stops.thread_unblock()?;
    nix::sys::prctl::set_child_subreaper(true)?;
    Ok(())
}

pub(super) fn stopped() -> Option<u8> {
    // A later signal cannot change the exit status while descendants stop.
    static FIRST: OnceLock<u8> = OnceLock::new();
    let signal = STOP.load(Ordering::SeqCst);
    (signal != 0).then(|| *FIRST.get_or_init(|| signal as u8))
}

pub(super) fn check_stop() -> io::Result<()> {
    if stopped().is_some() {
        return Err(io::ErrorKind::Interrupted.into());
    }
    Ok(())
}

// The bootstrap's files survive exactly one exec. In particular a command
// must never be able to unlock the gate through a copy of our descriptor.
pub(super) fn protect(fd: RawFd) -> io::Result<()> {
    if fd < 3 {
        return Err(io::Error::other("expected an inherited descriptor"));
    }
    fcntl(fd, FcntlArg::F_SETFD(FdFlag::FD_CLOEXEC))?;
    Ok(())
}

pub(super) fn check_locks(locks: &[RawFd]) -> io::Result<()> {
    if locks.is_empty() || std::env::var_os("PSIV_HEAVY_LOCK_HELD").is_none() {
        return Err(io::Error::other("missing gate admission"));
    }
    for &fd in locks {
        protect(fd)?;
        let info = fs::read_to_string(format!("/proc/self/fdinfo/{fd}"))?;
        if !info.lines().any(|line| {
            line.starts_with("lock:")
                && line
                    .split_whitespace()
                    .skip(2)
                    .take(3)
                    .eq(["FLOCK", "ADVISORY", "WRITE"])
        }) {
            return Err(io::Error::other(
                "expected an exclusive lock from tools/gate.py",
            ));
        }
    }
    Ok(())
}

/// Reap until the kernel confirms ECHILD. A /proc walk can miss a child in
/// flight between parents, so an empty snapshot alone cannot release a lock.
pub(super) fn stop_descendants() {
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut warned = HashSet::new();
    loop {
        match waitpid(None, Some(WaitPidFlag::WNOHANG)) {
            Err(Errno::ECHILD) => return,
            Ok(WaitStatus::StillAlive) => (),
            _ => continue,
        }
        let kill_now = Instant::now() >= deadline;
        if let Ok(tree) = below(process::id(), Path::new(PROC_ROOT)) {
            for (pid, info) in tree {
                if info.state != "Z" && (kill_now || warned.insert(pid)) {
                    let signal = if kill_now {
                        Signal::SIGKILL
                    } else {
                        Signal::SIGTERM
                    };
                    let _ = kill(Pid::from_raw(pid as i32), signal);
                }
            }
        }
        thread::sleep(Duration::from_millis(50));
    }
}
