//! The outer gate lock is always exclusive. Only the heavy reservation
//! inside it joins the ranked queue and consumes the configured capacity.
use psiv_gate::handoff;
use psiv_gate::lock_reporting::{
    DEFAULT_REFRESH_INTERVAL, DEFAULT_STATUS_TIMEOUT, DEFAULT_WAIT_REPORT_INTERVAL,
    DEFAULT_WRITE_TIMEOUT, GATE_LOCK_RUNNER_LABEL, GateWaitReporter, NativeChannel, RunnerWait,
    Snapshot, gate_refusal_line,
};
use std::fs::{self, File, TryLockError};
use std::path::Path;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use super::status::{gate_pids, holders};
use super::wait::lock_exclusive;
use psiv_gate::flock::ProcEnv;

fn busy(path: &Path) -> String {
    let target = path.to_owned();
    busy_with(path, DEFAULT_STATUS_TIMEOUT, move || {
        gate_pids(&ProcEnv::live(), &target)
    })
}

fn busy_with(
    path: &Path,
    timeout: Duration,
    lookup: impl FnOnce() -> std::io::Result<Vec<u32>> + Send + 'static,
) -> String {
    // Refusal must not wait indefinitely for diagnostic procfs reads.
    let (publish, result) = mpsc::channel();
    let _ = thread::Builder::new().spawn(move || {
        if let Ok(pids) = lookup() {
            let _ = publish.send(pids);
        }
    });
    let pids = result.recv_timeout(timeout).unwrap_or_default();
    gate_refusal_line(path, &pids, "Resource temporarily unavailable")
}

fn wait_for_lock(path: &Path, file: File) -> Result<File, String> {
    let _waiting = RunnerWait::enter_from_env(GATE_LOCK_RUNNER_LABEL);
    let target = path.to_owned();
    let writer = NativeChannel::GateWaitStdout.bounded_writer();
    wait_with(
        path,
        file,
        lock_exclusive,
        DEFAULT_WAIT_REPORT_INTERVAL,
        move || {
            let target = target.clone();
            Snapshot::new(move || holders(&target), DEFAULT_REFRESH_INTERVAL)
        },
        |line| {
            let _ = writer.write_line_bounded(line, DEFAULT_WRITE_TIMEOUT);
        },
    )
}

/// Kernel acquisition and periodic diagnostics are independent. In particular,
/// even an indefinitely blocked diagnostic read must not delay a grant.
fn wait_with(
    path: &Path,
    file: File,
    lock: impl FnOnce(&File) -> std::io::Result<()> + Send + 'static,
    interval: Duration,
    scan: impl FnMut() -> Snapshot<Vec<psiv_gate::lock_reporting::HolderObservation>> + 'static,
    mut report: impl FnMut(&str),
) -> Result<File, String> {
    let mut reporter = GateWaitReporter::new(path.to_owned(), Instant::now(), interval, scan);
    let (publish, result) = mpsc::channel();
    thread::Builder::new()
        .spawn(move || {
            let grant = match lock(&file) {
                Ok(()) => Ok(file),
                Err(err) => {
                    // Finish the final close before publishing the error.
                    drop(file);
                    Err(err)
                }
            };
            let _ = publish.send(grant);
        })
        .map_err(|e| e.to_string())?;
    loop {
        if let Some(line) = reporter.poll(Instant::now()) {
            report(&line);
        }
        match result.recv_timeout(reporter.until_next_report(Instant::now())) {
            Ok(held) => return held.map_err(|e| format!("{}: {e}", path.display())),
            Err(RecvTimeoutError::Disconnected) => return Err("gate lock worker stopped".into()),
            Err(RecvTimeoutError::Timeout) => (),
        }
    }
}

pub(super) fn acquire(path: &Path, wait: bool, socket: i32) -> Result<(), String> {
    let absolute = std::path::absolute(path).map_err(|e| e.to_string())?;
    let dir = absolute.parent().ok_or("missing gate lock directory")?;
    fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let file = File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&absolute)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let path = absolute.canonicalize().map_err(|e| e.to_string())?;
    let file = match file.try_lock() {
        Ok(()) => file,
        Err(TryLockError::WouldBlock) if !wait => return Err(busy(&path)),
        Err(TryLockError::WouldBlock) => wait_for_lock(&path, file)?,
        Err(TryLockError::Error(e)) => return Err(format!("{}: {e}", path.display())),
    };
    let grant = handoff::Grant {
        path,
        lock_class: "gate".into(),
        slots: 0,
        nested: false,
        count: 1,
    };
    handoff::send_grant(socket, &grant, vec![file]).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use psiv_testkit::scratch_dir;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[test]
    fn gate_grant_and_periodic_notices_do_not_wait_for_discovery() {
        let dir = scratch_dir("gate-pending");
        let path = dir.path().join("gate.lock");
        let holding = File::create(&path).unwrap();
        holding.lock().unwrap();
        let other = File::open(&path).unwrap();
        let queued = File::open(&path).unwrap();
        let (lines, messages) = mpsc::channel();
        let (grant, granted) = mpsc::channel();
        let (begin, scanning) = mpsc::channel();
        let (resume, blocked) = mpsc::channel();
        let pending = Arc::new(AtomicBool::new(true));
        let waiting = Arc::clone(&pending);
        let deadline = Duration::from_secs(5);
        let worker = thread::spawn(move || {
            let mut receiver = Some(blocked);
            let result = wait_with(
                &path,
                queued,
                lock_exclusive,
                Duration::from_millis(15),
                move || {
                    let blocked =
                        std::sync::Mutex::new(receiver.take().expect("only one observer"));
                    let waiting = Arc::clone(&waiting);
                    let begin = begin.clone();
                    Snapshot::new_infallible(
                        move || {
                            begin.send(()).unwrap();
                            let _ = blocked.lock().unwrap().recv_timeout(deadline * 2);
                            waiting.store(false, Ordering::SeqCst);
                            Vec::new()
                        },
                        Duration::from_secs(60),
                    )
                },
                |line| lines.send(line.to_owned()).unwrap(),
            );
            grant.send(result).unwrap();
        });

        let first = messages.recv_timeout(deadline).unwrap();
        assert!(first.starts_with("gate: waiting for "), "{first}");
        scanning.recv_timeout(deadline).unwrap();
        for _ in 0..2 {
            let line = messages.recv_timeout(deadline).unwrap();
            assert!(
                line.starts_with("still waiting for ")
                    && line.ends_with("holder diagnostics pending"),
                "{line}"
            );
        }
        assert!(matches!(granted.try_recv(), Err(mpsc::TryRecvError::Empty)));
        drop(holding);
        let winner = granted.recv_timeout(deadline).unwrap().unwrap();
        assert!(pending.load(Ordering::SeqCst));
        assert!(matches!(other.try_lock(), Err(TryLockError::WouldBlock)));
        drop(winner);
        crate::lock_cli::test_holder::assert_closed(&other);
        resume.send(()).unwrap();
        worker.join().unwrap();
    }
    #[test]
    fn failed_gate_flock_closes_its_file_and_never_admits() {
        let dir = scratch_dir("gate-enolck");
        let path = dir.path().join(".lock");
        let file = File::create(&path).unwrap();
        let other = File::open(&path).unwrap();
        let mut lines = Vec::new();
        let err = wait_with(
            &path,
            file,
            |file| {
                // A failed worker cannot keep even an already acquired lock.
                file.try_lock().unwrap();
                Err(std::io::Error::from_raw_os_error(
                    nix::errno::Errno::ENOLCK as i32,
                ))
            },
            Duration::from_secs(300),
            || panic!("a short wait must not trigger holder discovery"),
            |line| lines.push(line.to_owned()),
        )
        .unwrap_err();
        assert_eq!(lines.len(), 1);
        assert!(lines[0].starts_with("gate: waiting for "));
        assert!(err.contains(path.to_str().unwrap()));
        assert!(err.contains(
            &std::io::Error::from_raw_os_error(nix::errno::Errno::ENOLCK as i32).to_string()
        ));
        crate::lock_cli::test_holder::assert_closed(&other);
    }

    #[test]
    fn periodic_gate_notices_name_a_completed_holder() {
        use crate::lock_cli::test_holder::RealHolderChild;
        use psiv_gate::lock_reporting::{DEFAULT_COMMAND_CHARS, format_cmdline};
        let dir = scratch_dir("gate-visible");
        let path = dir.path().join("gate.lock");
        let mut holding = RealHolderChild::spawn(&path);
        let pid = holding.pid();
        let raw = fs::read(format!("/proc/{pid}/cmdline")).unwrap();
        let command = format_cmdline(Some(&raw), DEFAULT_COMMAND_CHARS);
        assert_ne!(command, "?");
        let other = File::open(&path).unwrap();
        let queued = File::open(&path).unwrap();
        let (lines, messages) = mpsc::channel();
        let worker = thread::spawn(move || {
            let target = path.clone();
            wait_with(
                &path,
                queued,
                lock_exclusive,
                Duration::from_millis(40),
                move || {
                    let target = target.clone();
                    Snapshot::new(move || holders(&target), DEFAULT_REFRESH_INTERVAL)
                },
                |line| lines.send(line.to_owned()).unwrap(),
            )
        });
        let until = Instant::now() + Duration::from_secs(10);
        let next = || {
            messages
                .recv_timeout(until.saturating_duration_since(Instant::now()))
                .unwrap()
        };
        assert!(next().starts_with("gate: waiting for "));
        let mut complete = 0;
        while complete < 2 {
            let line = next();
            assert!(line.starts_with("still waiting for "), "{line}");
            assert!(line.contains(" after "), "{line}");
            if line.ends_with("holder diagnostics pending") {
                continue;
            }
            assert!(
                line.contains(&format!("held by pid {pid} (exclusive, up ")),
                "{line}"
            );
            assert!(!line.contains("up ?"), "{line}");
            assert!(line.ends_with(&format!("): {command}")), "{line}");
            assert!(matches!(other.try_lock(), Err(TryLockError::WouldBlock)));
            complete += 1;
        }
        holding.release_ok(Duration::from_secs(5));
        let winner = worker.join().unwrap().unwrap();
        assert!(matches!(other.try_lock(), Err(TryLockError::WouldBlock)));
        drop(winner);
        crate::lock_cli::test_holder::assert_closed(&other);
    }

    #[test]
    fn a_longer_period_suppresses_gate_scans_across_a_contested_wait() {
        let dir = scratch_dir("gate-long-period");
        let path = dir.path().join("gate.lock");
        let holder = File::create(&path).unwrap();
        holder.lock().unwrap();
        let queued = File::open(&path).unwrap();
        let (started, waiting) = mpsc::channel();
        let (lines, messages) = mpsc::channel();
        let worker = thread::spawn(move || {
            wait_with(
                &path,
                queued,
                move |file| {
                    assert!(matches!(file.try_lock(), Err(TryLockError::WouldBlock)));
                    started.send(()).unwrap();
                    lock_exclusive(file)
                },
                Duration::from_secs(60),
                || panic!("a shorter wait must not start discovery"),
                |line| lines.send(line.to_owned()).unwrap(),
            )
        });
        let limit = Duration::from_secs(5);
        waiting.recv_timeout(limit).unwrap();
        assert!(
            messages
                .recv_timeout(limit)
                .unwrap()
                .starts_with("gate: waiting for ")
        );
        assert_eq!(
            messages.recv_timeout(Duration::from_millis(160)),
            Err(RecvTimeoutError::Timeout)
        );
        drop(holder);
        let winner = worker.join().unwrap().unwrap();
        assert_eq!(messages.try_recv(), Err(mpsc::TryRecvError::Disconnected));
        let other = File::open(dir.path().join("gate.lock")).unwrap();
        assert!(matches!(other.try_lock(), Err(TryLockError::WouldBlock)));
        drop(winner);
        crate::lock_cli::test_holder::assert_closed(&other);
    }

    #[test]
    fn refused_gate_returns_while_holder_lookup_is_still_blocked() {
        let (resume, blocked) = mpsc::channel();
        let (send, receive) = mpsc::channel();
        let (scanning, started) = mpsc::channel();
        let worker = thread::spawn(move || {
            let message = busy_with(
                Path::new("held.lock"),
                Duration::from_millis(50),
                move || {
                    scanning.send(()).unwrap();
                    blocked.recv().unwrap();
                    Ok(vec![445])
                },
            );
            send.send(message).unwrap();
        });
        let limit = Duration::from_secs(5);
        started.recv_timeout(limit).unwrap();
        let message = receive.recv_timeout(limit).unwrap();
        assert!(message.contains("pid unknown"), "{message}");
        assert!(message.contains("held.lock"), "{message}");
        resume.send(()).unwrap();
        worker.join().unwrap();
    }
}
