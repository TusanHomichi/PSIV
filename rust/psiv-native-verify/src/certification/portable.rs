//! Forward cancellation through an external gate on Unix systems without
//! Linux subreapers. A wakeup is either a child status or a recorded signal.
use std::io::{self, Read};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use rustix::process::Signal;
use signal_hook::consts::{SIGCHLD, SIGHUP, SIGINT, SIGTERM};
use signal_hook::{flag, low_level::pipe};

use super::orchestrate::ChildOutcome;
use crate::driver::{ProcessGroupGuard, stop_unreaped_group};

struct Signals {
    wake: UnixStream,
    // Unlike the child status pipe, this stays readable only on cancellation.
    stop: UnixStream,
    cancel: Arc<AtomicBool>,
    signal: Arc<AtomicUsize>,
}

static HANDLERS: OnceLock<io::Result<Signals>> = OnceLock::new();

pub(super) fn install() -> Result<Arc<AtomicBool>, String> {
    let signals = HANDLERS
        .get_or_init(|| {
            let (wake, send) = UnixStream::pair()?;
            let (stop, notify) = UnixStream::pair()?;
            let cancel = Arc::new(AtomicBool::new(false));
            let signal = Arc::new(AtomicUsize::new(0));
            for sig in [SIGTERM, SIGINT, SIGHUP] {
                flag::register_usize(sig, signal.clone(), sig as usize)?;
                flag::register(sig, cancel.clone())?;
                pipe::register(sig, notify.try_clone()?)?;
                pipe::register(sig, send.try_clone()?)?;
            }
            pipe::register(SIGCHLD, send)?;
            Ok(Signals {
                wake,
                stop,
                cancel,
                signal,
            })
        })
        .as_ref()
        .map_err(|e| format!("cannot install signal supervision: {e}"))?;
    Ok(signals.cancel.clone())
}

pub(crate) fn stop_events() -> Option<std::os::fd::BorrowedFd<'static>> {
    use std::os::fd::AsFd;
    Some(HANDLERS.get()?.as_ref().ok()?.stop.as_fd())
}

pub(super) fn stopped_signal() -> Option<u8> {
    let signals = HANDLERS.get()?.as_ref().ok()?;
    let signal = signals.signal.load(Ordering::Acquire);
    (signal != 0).then_some(signal as u8)
}

pub(crate) fn installed() -> bool {
    matches!(HANDLERS.get(), Some(Ok(_)))
}

pub(super) fn run(
    cmd: &mut Command,
    grace: Duration,
    after_spawn: impl FnOnce(),
) -> io::Result<ChildOutcome> {
    let Some(Ok(signals)) = HANDLERS.get() else {
        // Library calls inherit the caller's signal disposition.
        let mut child = super::display::spawn_retrying_etxtbsy(cmd)?;
        after_spawn();
        return Ok(ChildOutcome::Exited(child.wait()?));
    };
    supervise(cmd, signals, grace, None, after_spawn)
}

/// Read both query pipes in the same wait as cancellation. Never leave a
/// blocking reader behind when a helper or descendant keeps a pipe open.
pub(crate) fn query(cmd: &mut Command) -> io::Result<std::process::Output> {
    use std::process::Stdio;

    let Some(Ok(signals)) = HANDLERS.get() else {
        return Err(io::Error::other("missing preflight signal handlers"));
    };
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut streams = [Vec::new(), Vec::new()];
    match supervise(
        cmd,
        signals,
        Duration::from_secs(1),
        Some(&mut streams),
        || {},
    )? {
        ChildOutcome::Exited(status) => {
            let [stdout, stderr] = streams;
            Ok(std::process::Output {
                status,
                stdout,
                stderr,
            })
        }
        ChildOutcome::Stopped(_) => Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "query interrupted",
        )),
    }
}

fn supervise(
    cmd: &mut Command,
    signals: &Signals,
    grace: Duration,
    streams: Option<&mut [Vec<u8>; 2]>,
    after_spawn: impl FnOnce(),
) -> io::Result<ChildOutcome> {
    use rustix::event::{PollFd, PollFlags, poll};
    use rustix::io::{Errno, read};
    use std::os::fd::AsFd;

    if let Some(sig) = stopped_signal() {
        return Ok(ChildOutcome::Stopped(sig));
    }
    let mut group = ProcessGroupGuard::new(
        super::display::spawn_retrying_etxtbsy(cmd.process_group(0))?,
        grace,
    );
    after_spawn();
    let mut pipes = Vec::new();
    let (stdout, stderr);
    if let Some([out, err]) = streams {
        stdout = group.child_mut().stdout.take().expect("query stdout");
        stderr = group.child_mut().stderr.take().expect("query stderr");
        pipes.push((stdout.as_fd(), out));
        pipes.push((stderr.as_fd(), err));
    }
    let mut buf = [0; 8192];
    loop {
        if let Some(sig) = stopped_signal() {
            let signal = Signal::from_named_raw(i32::from(sig)).expect("registered stop signal");
            stop_unreaped_group(group.child_mut(), signal, grace)?;
            group.disarm();
            return Ok(ChildOutcome::Stopped(sig));
        }
        // Keep the leader unreaped while a descendant might hold a pipe,
        // so the process-group ID is still ours on a later cancellation.
        if pipes.is_empty()
            && let Some(status) = group.child_mut().try_wait()?
        {
            group.disarm();
            return Ok(ChildOutcome::Exited(status));
        }
        let mut fds = vec![PollFd::new(&signals.wake, PollFlags::IN)];
        fds.extend(
            pipes
                .iter()
                .map(|(fd, _)| PollFd::from_borrowed_fd(*fd, PollFlags::IN)),
        );
        match poll(&mut fds, None) {
            Err(Errno::INTR) => continue,
            Err(error) => return Err(error.into()),
            Ok(_) => {}
        }
        if !fds[0].revents().is_empty() {
            match (&signals.wake).read(&mut buf[..128]) {
                Ok(0) => return Err(io::Error::other("signal wakeup pipe closed")),
                Ok(_) => {}
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        }
        for (i, fd) in fds[1..].iter().enumerate().rev() {
            if fd.revents().is_empty() {
                continue;
            }
            match read(pipes[i].0, &mut buf[..]) {
                Ok(0) => {
                    pipes.remove(i);
                }
                Ok(n) => pipes[i].1.extend_from_slice(&buf[..n]),
                Err(Errno::INTR) => continue,
                Err(e) => return Err(e.into()),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustix::process::{Pid, kill_process};
    use std::fs;

    const MARKER: &str = "PSIV_TEST_PORTABLE_GATE";
    const LAUNCHER: &str = "PSIV_TEST_PORTABLE_LAUNCHER";

    fn helper(role: &str) -> Command {
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args([
            "--exact",
            "certification::portable::tests::portable_stop_reaches_the_gate_and_its_worker",
        ])
        .env(MARKER, role);
        cmd
    }

    fn gate_or_worker(role: &str) {
        // Both processes install their wakeup before the worker requests a
        // stop. A signal received just before read stays queued on the socket.
        let (mut wake, send) = UnixStream::pair().unwrap();
        wake.set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        pipe::register(SIGTERM, send).unwrap();
        let worker = if role == "gate" {
            Some(helper("worker").spawn().unwrap())
        } else {
            let launcher = std::env::var(LAUNCHER).unwrap().parse().unwrap();
            kill_process(Pid::from_raw(launcher).unwrap(), Signal::TERM).unwrap();
            None
        };
        if wake.read_exact(&mut [0]).is_err() {
            fs::write("published", "stale").unwrap();
            panic!("{role} did not receive cancellation");
        }
        fs::write(role, "stopped").unwrap();
        if let Some(mut worker) = worker {
            assert!(worker.wait().unwrap().success());
        }
    }

    #[test]
    fn portable_preflight_forwards_stops_during_a_blocked_query() {
        const QUERY: &str = "PSIV_TEST_PORTABLE_QUERY";
        if std::env::var_os(QUERY).is_some() {
            install().unwrap();
            let mut query = helper("worker");
            query
                .env(LAUNCHER, std::process::id().to_string())
                .env_remove(QUERY);
            let result = crate::preflight_output(&mut query);
            assert!(
                result.is_err(),
                "preflight incorrectly finished: {result:?}"
            );
            assert_eq!(stopped_signal(), Some(15));
            let fd = stop_events().expect("installed stop descriptor");
            let mut events = [rustix::event::PollFd::from_borrowed_fd(
                fd,
                rustix::event::PollFlags::IN,
            )];
            assert_eq!(
                rustix::event::poll(&mut events, Some(&rustix::event::Timespec::default()))
                    .unwrap(),
                1
            );
            return;
        }
        let root = psiv_testkit::scratch_dir("portable-preflight");
        let output = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "certification::portable::tests::portable_preflight_forwards_stops_during_a_blocked_query"])
            .env(QUERY, "1")
            .current_dir(root.path())
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert!(root.path().join("worker").is_file(), "{output:?}");
        assert!(!root.path().join("published").exists());
    }

    #[test]
    fn portable_stop_reaches_the_gate_and_its_worker() {
        match std::env::var(MARKER).as_deref() {
            Ok(role @ ("gate" | "worker")) => return gate_or_worker(role),
            Ok("launcher") => {
                let cancel = install().unwrap();
                let mut started = false;
                let ok = run(
                    Command::new("/bin/sh").args(["-c", "exit 0"]),
                    Duration::from_secs(1),
                    || started = true,
                )
                .unwrap();
                assert!(started);
                assert!(matches!(ok, ChildOutcome::Exited(status) if status.success()));
                let mut gate = helper("gate");
                gate.env(LAUNCHER, std::process::id().to_string());
                let outcome = run(&mut gate, Duration::from_secs(1), || {}).unwrap();
                assert!(matches!(outcome, ChildOutcome::Stopped(15)));
                assert!(cancel.load(Ordering::Acquire));
                return;
            }
            _ => {}
        }
        // Run the signal handler on a fresh process, isolated from this runner.
        let root = psiv_testkit::scratch_dir("portable-gate-stop");
        let output = helper("launcher")
            .current_dir(root.path())
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert!(root.path().join("gate").is_file(), "{output:?}");
        assert!(root.path().join("worker").is_file(), "{output:?}");
        assert!(!root.path().join("published").exists());
    }
}
