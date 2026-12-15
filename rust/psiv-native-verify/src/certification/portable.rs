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
    cancel: Arc<AtomicBool>,
    signal: Arc<AtomicUsize>,
}

static HANDLERS: OnceLock<io::Result<Signals>> = OnceLock::new();

pub(super) fn install() -> Result<Arc<AtomicBool>, String> {
    let signals = HANDLERS
        .get_or_init(|| {
            let (wake, send) = UnixStream::pair()?;
            let cancel = Arc::new(AtomicBool::new(false));
            let signal = Arc::new(AtomicUsize::new(0));
            for sig in [SIGTERM, SIGINT, SIGHUP] {
                flag::register_usize(sig, signal.clone(), sig as usize)?;
                flag::register(sig, cancel.clone())?;
                pipe::register(sig, send.try_clone()?)?;
            }
            pipe::register(SIGCHLD, send)?;
            Ok(Signals {
                wake,
                cancel,
                signal,
            })
        })
        .as_ref()
        .map_err(|e| format!("cannot install signal supervision: {e}"))?;
    Ok(signals.cancel.clone())
}

pub(super) fn stopped_signal() -> Option<u8> {
    let signals = HANDLERS.get()?.as_ref().ok()?;
    let signal = signals.signal.load(Ordering::Acquire);
    (signal != 0).then_some(signal as u8)
}

pub(super) fn run(cmd: &mut Command, grace: Duration) -> io::Result<ChildOutcome> {
    let Some(Ok(signals)) = HANDLERS.get() else {
        // Library calls inherit the caller's signal disposition.
        return Ok(ChildOutcome::Exited(cmd.spawn()?.wait()?));
    };
    let mut group = ProcessGroupGuard::new(cmd.process_group(0).spawn()?, grace);
    loop {
        if let Some(sig) = stopped_signal() {
            let signal = Signal::from_named_raw(i32::from(sig)).expect("registered stop signal");
            stop_unreaped_group(group.child_mut(), signal, grace)?;
            group.disarm();
            return Ok(ChildOutcome::Stopped(sig));
        }
        if let Some(status) = group.child_mut().try_wait()? {
            group.disarm();
            return Ok(ChildOutcome::Exited(status));
        }
        match (&signals.wake).read(&mut [0; 128]) {
            Ok(0) => return Err(io::Error::other("signal wakeup pipe closed")),
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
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
    fn portable_stop_reaches_the_gate_and_its_worker() {
        match std::env::var(MARKER).as_deref() {
            Ok(role @ ("gate" | "worker")) => return gate_or_worker(role),
            Ok("launcher") => {
                let cancel = install().unwrap();
                let ok = run(
                    Command::new("/bin/sh").args(["-c", "exit 0"]),
                    Duration::from_secs(1),
                )
                .unwrap();
                assert!(matches!(ok, ChildOutcome::Exited(status) if status.success()));
                let mut gate = helper("gate");
                gate.env(LAUNCHER, std::process::id().to_string());
                let outcome = run(&mut gate, Duration::from_secs(1)).unwrap();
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
