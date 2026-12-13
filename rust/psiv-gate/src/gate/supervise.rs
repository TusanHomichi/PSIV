//! The executor has a single spawning thread. Once the lane loop returns,
//! nothing can start another command. The subreaper owns even a setsid orphan.

use nix::errno::Errno;
use nix::fcntl::{FcntlArg, FdFlag, fcntl};
use nix::sys::epoll::{Epoll, EpollCreateFlags, EpollEvent, EpollFlags};
use nix::sys::signal::{SigSet, Signal, kill};
use nix::sys::wait::{WaitPidFlag, WaitStatus, waitpid};
use nix::unistd::Pid;
use psiv_gate::procfs::{PROC_ROOT, below};
use std::collections::HashSet;
use std::os::fd::RawFd;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use std::{fs, io, process, thread};

struct Stops {
    ready: Epoll,
    // Keep each readiness source alive for the lifetime of its signal hook.
    _readers: Vec<UnixStream>,
}

static STOPS: OnceLock<Stops> = OnceLock::new();

pub(super) fn install() -> io::Result<()> {
    nix::sys::prctl::set_child_subreaper(true)?;
    let mut signals = SigSet::empty();
    let ready = Epoll::new(EpollCreateFlags::EPOLL_CLOEXEC)?;
    let mut readers = Vec::new();
    // Readiness goes into the kernel's ready list in delivery order.
    // A single atomic storing the latest signal loses TERM if another
    // handler runs before the lane loop checks it.
    for signal in [Signal::SIGTERM, Signal::SIGINT, Signal::SIGHUP] {
        signals.add(signal);
        let (reader, writer) = UnixStream::pair()?;
        ready.add(&reader, EpollEvent::new(EpollFlags::EPOLLIN, signal as u64))?;
        signal_hook::low_level::pipe::register(signal as i32, writer)?;
        readers.push(reader);
    }
    STOPS
        .set(Stops {
            ready,
            _readers: readers,
        })
        .map_err(|_| io::Error::other("gate signal hooks already installed"))?;
    signals.thread_unblock()?;
    Ok(())
}

pub(super) fn stopped() -> io::Result<Option<u8>> {
    static FIRST: OnceLock<u8> = OnceLock::new();
    if let Some(first) = FIRST.get() {
        return Ok(Some(*first));
    }
    let Some(stops) = STOPS.get() else {
        return Ok(None);
    };
    let mut event = [EpollEvent::empty()];
    loop {
        match stops.ready.wait(&mut event, 0u8) {
            Ok(0) => return Ok(None),
            Ok(_) => return Ok(Some(*FIRST.get_or_init(|| event[0].data() as u8))),
            Err(Errno::EINTR) => continue,
            Err(error) => return Err(error.into()),
        }
    }
}

pub(super) fn check_stop() -> io::Result<()> {
    if stopped()?.is_some() {
        return Err(io::ErrorKind::Interrupted.into());
    }
    Ok(())
}

// The bootstrap files and any descriptors inherited from its own caller
// survive only the first exec. Run before launching even a Git subprocess.
pub(super) fn protect_descriptors() -> io::Result<()> {
    for entry in fs::read_dir("/proc/self/fd")? {
        let fd: RawFd = entry?
            .file_name()
            .to_string_lossy()
            .parse()
            .map_err(io::Error::other)?;
        if fd >= 3 {
            fcntl(fd, FcntlArg::F_SETFD(FdFlag::FD_CLOEXEC))?;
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
