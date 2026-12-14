//! Linux command supervision for the gate and the local input builder.
//!
//! Only the process entrypoint installs the subreaper and signal handlers.
//! The caller owns all the children and serializes spawning with cleanup.
//! A library caller without an installed supervisor waits only for its child.

use crate::procfs::{PROC_ROOT, below};
use nix::errno::Errno;
use nix::fcntl::{FcntlArg, FdFlag, fcntl};
use nix::sys::epoll::{Epoll, EpollCreateFlags, EpollEvent, EpollFlags, EpollTimeout};
use nix::sys::signal::{SigSet, Signal, kill};
use nix::sys::wait::{WaitPidFlag, WaitStatus, waitpid};
use nix::unistd::Pid;
use std::collections::HashSet;
use std::io::Read;
use std::os::fd::RawFd;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use std::{fs, io, process, thread};

struct Stops {
    ready: Epoll,
    probe_events: Epoll,
    child_exits: UnixStream,
    // Keep each readiness source alive for the lifetime of its signal hook.
    _readers: Vec<UnixStream>,
}

static STOPS: OnceLock<Stops> = OnceLock::new();

pub fn install() -> io::Result<()> {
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
    // Keep child exits out of the ordered stop queue. A probe waits on
    // both queues, while the lane executor sees only the stop signals.
    signals.add(Signal::SIGCHLD);
    let probe_events = Epoll::new(EpollCreateFlags::EPOLL_CLOEXEC)?;
    let (child_exits, writer) = UnixStream::pair()?;
    child_exits.set_nonblocking(true)?;
    probe_events.add(&ready.0, EpollEvent::new(EpollFlags::EPOLLIN, 0))?;
    probe_events.add(&child_exits, EpollEvent::new(EpollFlags::EPOLLIN, 1))?;
    signal_hook::low_level::pipe::register(Signal::SIGCHLD as i32, writer)?;
    STOPS
        .set(Stops {
            ready,
            probe_events,
            child_exits,
            _readers: readers,
        })
        .map_err(|_| io::Error::other("signal hooks already installed"))?;
    signals.thread_unblock()?;
    Ok(())
}

pub fn stopped() -> io::Result<Option<u8>> {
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

pub fn check_stop() -> io::Result<()> {
    if stopped()?.is_some() {
        return Err(io::ErrorKind::Interrupted.into());
    }
    Ok(())
}

/// Preflight and Git run serially, before lane commands exist. Reap any
/// adopted processes when the command ends, before waiting for pipe EOF.
/// A detached helper can otherwise strand both readers and the gate.
fn finish_probe(child: &mut process::Child) -> io::Result<process::ExitStatus> {
    let Some(stops) = STOPS.get() else {
        // Unit tests can invoke a probe in a shared process without a subreaper.
        return child.wait();
    };
    let status = wait_probe(child, stops);
    if status.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    stop_descendants();
    status
}

fn wait_probe(child: &mut process::Child, stops: &Stops) -> io::Result<process::ExitStatus> {
    let mut event = [EpollEvent::empty()];
    loop {
        check_stop()?;
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        match stops.probe_events.wait(&mut event, EpollTimeout::NONE) {
            Ok(0) | Err(Errno::EINTR) => continue,
            Err(error) => return Err(error.into()),
            Ok(_) if event[0].data() == 0 => continue,
            Ok(_) => {}
        }
        // SIGCHLD can describe an adopted descendant, or several exits
        // can coalesce. Only the child's wait status completes this probe.
        match (&stops.child_exits).read(&mut [0; 256]) {
            Ok(_) => (),
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                ) => {}
            Err(e) => return Err(e),
        }
    }
}

// Any descriptors inherited from the gate's caller must not leak into
// preflight probes, Git subprocesses, or lane commands.
pub fn protect_descriptors() -> io::Result<()> {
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
pub fn stop_descendants() {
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

/// Gate probes can treat a missing executable as an unavailable tool.
pub fn run_cancellable(cmd: &mut Command) -> io::Result<Option<Output>> {
    check_stop()?;
    match spawn_piped(cmd) {
        Ok(child) => collect(child).map(Some),
        Err(_) => Ok(None),
    }
}

/// A required command retains the original spawn error for diagnostics.
pub(crate) fn output(cmd: &mut Command) -> io::Result<Output> {
    check_stop()?;
    collect(spawn_piped(cmd)?)
}

/// A builder streams directly to the gate. Finish reaping before returning
/// control to the caller that holds the build reservation and staging lease.
pub(crate) fn status(cmd: &mut Command) -> io::Result<process::ExitStatus> {
    check_stop()?;
    let status = finish_probe(&mut cmd.spawn()?)?;
    check_stop()?;
    Ok(status)
}

fn spawn_piped(cmd: &mut Command) -> io::Result<process::Child> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
}

fn collect(mut child: process::Child) -> io::Result<Output> {
    fn capture(mut pipe: impl Read) -> io::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        pipe.read_to_end(&mut bytes)?;
        Ok(bytes)
    }
    let stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().expect("piped stderr");
    let (status, stdout, stderr) = thread::scope(|scope| {
        let out = scope.spawn(|| capture(stdout));
        let err = scope.spawn(|| capture(stderr));
        let status = finish_probe(&mut child);
        (status, out.join(), err.join())
    });
    check_stop()?;
    Ok(Output {
        status: status?,
        stdout: stdout.map_err(|_| io::Error::other("probe stdout reader failed"))??,
        stderr: stderr.map_err(|_| io::Error::other("probe stderr reader failed"))??,
    })
}
