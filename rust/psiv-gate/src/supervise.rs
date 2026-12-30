//! Shared Linux subreaper and ordered stop-signal supervision.
//!
//! The gate, input builder and supervised lock commands preserve the first stop signal
//! (`SIGTERM`/`SIGINT`/`SIGHUP`), expose a cooperative cancellation flag,
//! forward signals to a direct child with bounded grace, and reap every
//! descendant (including `setsid` orphans) before releasing heavy locks or
//! publishing receipts.
//!
//! Only the process entrypoint installs the subreaper and signal handlers.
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
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use std::{fs, io, process, thread};

/// Default grace period given to descendants after `SIGTERM` before `SIGKILL`.
pub const DEFAULT_STOP_GRACE: Duration = Duration::from_secs(5);

const CHILD_WAIT_POLL_STEP: Duration = Duration::from_millis(10);
const REAP_POLL_STEP: Duration = Duration::from_millis(50);

struct Stops {
    ready: Epoll,
    first: Mutex<Option<u8>>,
    probe_events: Epoll,
    child_exits: UnixStream,
    cancel: Arc<AtomicBool>,
    // Keep each readiness source alive for the lifetime of its signal hook.
    _readers: Vec<UnixStream>,
}

static STOPS: OnceLock<Stops> = OnceLock::new();

/// Outcome of waiting on a direct child under [`wait_supervised_child`].
#[derive(Debug)]
pub struct SupervisedExit {
    /// Final exit status of the waited child.
    pub status: process::ExitStatus,
    /// First stop signal received by this supervisor before the child exited, if any.
    pub stop_signal: Option<u8>,
}

/// Become a Linux child subreaper and register ordered signal handlers for
/// `SIGTERM`, `SIGINT`, `SIGHUP`, and `SIGCHLD`.
pub fn install() -> io::Result<()> {
    nix::sys::prctl::set_child_subreaper(true)?;
    let mut signals = SigSet::empty();
    let ready = Epoll::new(EpollCreateFlags::EPOLL_CLOEXEC)?;
    let cancel = Arc::new(AtomicBool::new(false));
    let mut readers = Vec::new();
    // Readiness goes into the kernel's ready list in delivery order.
    // Register the pipe before the atomic flag so any observer that sees
    // `cancel == true` is guaranteed to observe the recorded signal in `stopped()`.
    for signal in [Signal::SIGTERM, Signal::SIGINT, Signal::SIGHUP] {
        signals.add(signal);
        let (reader, writer) = UnixStream::pair()?;
        ready.add(&reader, EpollEvent::new(EpollFlags::EPOLLIN, signal as u64))?;
        signal_hook::low_level::pipe::register(signal as i32, writer)?;
        signal_hook::flag::register(signal as i32, Arc::clone(&cancel))?;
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
            first: Mutex::new(None),
            probe_events,
            child_exits,
            cancel,
            _readers: readers,
        })
        .map_err(|_| io::Error::other("signal hooks already installed"))?;
    signals.thread_unblock()?;
    Ok(())
}

/// Whether [`install`] has armed subreaper supervision in this process.
#[must_use]
pub fn is_installed() -> bool {
    STOPS.get().is_some()
}

/// A level-triggered readiness descriptor for callers that need to wait
/// on I/O and a stop signal together. Read the actual signal with `stopped()`.
#[must_use]
pub fn stop_events() -> Option<std::os::fd::BorrowedFd<'static>> {
    use std::os::fd::AsFd;
    STOPS.get().map(|stops| stops.ready.0.as_fd())
}

/// Return the shared cooperative cancellation flag armed by [`install`].
#[must_use]
pub fn cancel_flag() -> Option<Arc<AtomicBool>> {
    STOPS.get().map(|stops| Arc::clone(&stops.cancel))
}

/// Return the first stop signal (`SIGTERM`, `SIGINT`, or `SIGHUP`) delivered to
/// this process since [`install`], latching it so subsequent signals cannot
/// overwrite the original stop cause.
pub fn stopped() -> io::Result<Option<u8>> {
    let Some(stops) = STOPS.get() else {
        return Ok(None);
    };
    // A one-event epoll wait moves its ready descriptor to the end of the
    // queue. Serialize the read and latch so another thread can't win with
    // the second signal. Signal handlers only touch the pipes and atomics.
    let mut first = stops
        .first
        .lock()
        .map_err(|_| io::Error::other("poisoned stop latch"))?;
    if first.is_some() {
        return Ok(*first);
    }
    let mut event = [EpollEvent::empty()];
    loop {
        match stops.ready.wait(&mut event, 0u8) {
            Ok(0) => return Ok(None),
            Ok(_) => {
                stops.cancel.store(true, Ordering::Release);
                *first = Some(event[0].data() as u8);
                return Ok(*first);
            }
            Err(Errno::EINTR) => continue,
            Err(error) => return Err(error.into()),
        }
    }
}

/// Return `Err(ErrorKind::Interrupted)` once any stop signal has arrived.
pub fn check_stop() -> io::Result<()> {
    if stopped()?.is_some() {
        return Err(io::ErrorKind::Interrupted.into());
    }
    Ok(())
}

/// Human-readable interruption message for a recorded Unix signal number.
#[must_use]
pub fn format_stop_reason(signal: u8) -> String {
    match i32::from(signal) {
        x if x == Signal::SIGTERM as i32 => "interrupted by SIGTERM".to_owned(),
        x if x == Signal::SIGINT as i32 => "interrupted by SIGINT".to_owned(),
        x if x == Signal::SIGHUP as i32 => "interrupted by SIGHUP".to_owned(),
        _ => format!("interrupted by signal {signal}"),
    }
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

/// Wait for a direct supervised child (such as a command under `psiv-gate lock run`).
///
/// If a stop signal arrives while the child is running, forwards that exact
/// signal to `child` and waits up to `forward_grace` for graceful shutdown
/// (such as flushing an interrupted receipt) before escalating to `SIGKILL`
/// on `child` and its subtree.
pub fn wait_supervised_child(
    child: &mut process::Child,
    forward_grace: Duration,
) -> io::Result<SupervisedExit> {
    let Some(stops) = STOPS.get() else {
        let status = child.wait()?;
        return Ok(SupervisedExit {
            status,
            stop_signal: None,
        });
    };
    match wait_probe(child, stops) {
        Ok(status) => Ok(SupervisedExit {
            status,
            stop_signal: None,
        }),
        Err(error) if error.kind() == io::ErrorKind::Interrupted => {
            let sig = stopped()?.ok_or(error)?;
            let signal = Signal::try_from(i32::from(sig))?;
            // Let the direct child wind down its workers and finish writing
            // any receipt before escalating. Only this process can reap it.
            if let Some(status) = child.try_wait()? {
                return Ok(SupervisedExit {
                    status,
                    stop_signal: Some(sig),
                });
            }
            let _ = kill(Pid::from_raw(child.id() as i32), signal);
            let status = wait_with_grace(child, forward_grace)?;
            Ok(SupervisedExit {
                status,
                stop_signal: Some(sig),
            })
        }
        Err(error) => Err(error),
    }
}

/// Wait for `child` to exit or return `Err(ErrorKind::Interrupted)` as soon as
/// any installed stop signal arrives, without killing `child` or reaping other
/// descendants. Callers that supervise an external scope (such as
/// `psiv-gate pr-gate`) use this to run their own scope teardown before
/// checking [`stopped`].
pub fn wait_child_interruptible(child: &mut process::Child) -> io::Result<process::ExitStatus> {
    let Some(stops) = STOPS.get() else {
        return child.wait();
    };
    wait_probe(child, stops)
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
            Ok(_) => drain_child_exits(&stops.child_exits)?,
        }
    }
}

fn drain_child_exits(mut child_exits: &UnixStream) -> io::Result<()> {
    // SIGCHLD can describe an adopted descendant, or several exits
    // can coalesce. Only the child's wait status completes this wait.
    match child_exits.read(&mut [0; 256]) {
        Ok(_) => Ok(()),
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
            ) =>
        {
            Ok(())
        }
        Err(e) => Err(e),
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

fn signal_tree(root_pid: u32, signal: Signal) {
    // Snapshot descendants before signalling `root_pid` so children of a shell
    // wrapper that exits on SIGTERM are still signalled before reparenting.
    let descendants = below(root_pid, Path::new(PROC_ROOT)).ok();
    let _ = kill(Pid::from_raw(root_pid as i32), signal);
    if let Some(tree) = descendants {
        for (pid, info) in tree {
            if info.state != "Z" {
                let _ = kill(Pid::from_raw(pid as i32), signal);
            }
        }
    }
}

/// Terminate `child` and every process currently descended from it: send
/// `SIGTERM`, wait up to `grace` for `child` to exit, escalate to `SIGKILL`
/// on `child` and its remaining subtree, and reap `child`.
pub fn terminate_child_tree(
    child: &mut process::Child,
    grace: Duration,
) -> io::Result<process::ExitStatus> {
    if let Some(status) = child.try_wait()? {
        return Ok(status);
    }
    signal_tree(child.id(), Signal::SIGTERM);
    wait_with_grace(child, grace)
}

// Several independent workers may be shutting down concurrently. SIGCHLD
// coalesces, so each worker waits only on its own child during bounded grace.
fn wait_with_grace(child: &mut process::Child, grace: Duration) -> io::Result<process::ExitStatus> {
    let deadline = Instant::now() + grace;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        let remaining = deadline.saturating_duration_since(now);
        thread::sleep(remaining.min(CHILD_WAIT_POLL_STEP));
    }
    signal_tree(child.id(), Signal::SIGKILL);
    let _ = child.kill();
    child.wait()
}

/// Reap every descendant using [`DEFAULT_STOP_GRACE`] before `SIGKILL`.
pub fn stop_descendants() {
    stop_descendants_within(DEFAULT_STOP_GRACE);
}

/// Reap until the kernel confirms `ECHILD`. A `/proc` walk can miss a child in
/// flight between parents, so an empty snapshot alone cannot release a lock.
pub fn stop_descendants_within(grace: Duration) {
    let deadline = Instant::now() + grace;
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
        thread::sleep(REAP_POLL_STEP);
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
    spawn_with_input(cmd, Stdio::null())
}

/// Feed a prepared request to a supervised RPC and reap every descendant
/// before joining the two output readers, just as for command probes.
pub(crate) fn exchange(cmd: &mut Command, input: Stdio) -> io::Result<Output> {
    check_stop()?;
    collect(spawn_with_input(cmd, input)?)
}

fn spawn_with_input(cmd: &mut Command, input: Stdio) -> io::Result<process::Child> {
    cmd.stdin(input)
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
