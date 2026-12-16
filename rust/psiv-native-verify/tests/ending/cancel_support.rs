//! Shared panic-safe cancellation cleanup and receipt assertions for Linux
//! ending verifier tests.

use std::fs;
use std::io::ErrorKind;
use std::os::fd::{AsFd, BorrowedFd};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use psiv_native_verify::ending::{EndingError, EndingOutcome};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::Errno;
use serde_json::{Value, json};

use crate::replay::process::{PidFilesCleanupGuard, read_pid_file};
use crate::replay::readiness::ReadyFifo;
use crate::signal_helpers::assert_dead_soon;
use crate::{sh_single_quote, write_executable};

pub(crate) const READY_WAIT: Duration = Duration::from_secs(10);
const RESULT_WAIT: Duration = Duration::from_secs(5);
const CLEANUP_WAIT: Duration = Duration::from_secs(2);

fn wait_for_wake(wake_rx: BorrowedFd<'_>, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return false;
        };
        let Ok(wait) = Timespec::try_from(remaining) else {
            return false;
        };
        let mut fds = [PollFd::from_borrowed_fd(wake_rx, PollFlags::empty())];
        match poll(&mut fds, Some(&wait)) {
            Err(Errno::INTR) => continue,
            Err(_) | Ok(0) => return false,
            Ok(_) => return !fds[0].revents().is_empty(),
        }
    }
}

pub(crate) struct BlockingHelper {
    pub bin: PathBuf,
    pub pid_file: PathBuf,
    pub ready_fifo: ReadyFifo,
    pub release_fifo: ReadyFifo,
}

pub(crate) fn setup_blocking_helper(dir: &Path, name: &str, after_release: &str) -> BlockingHelper {
    let ready_fifo = ReadyFifo::create(dir.join(format!("{name}-ready.fifo")));
    let release_fifo = ReadyFifo::create(dir.join(format!("{name}-release.fifo")));
    let pid_file = dir.join(format!("{name}.pid"));
    let pid_tmp = dir.join(format!("{name}.pid.tmp"));
    let bin = dir.join(format!("bin/{name}"));
    write_executable(
        &bin,
        &format!(
            "#!/bin/sh\n\
             set -eu\n\
             printf '%s\\n' \"$$\" > {pid_tmp}\n\
             mv {pid_tmp} {pid}\n\
             printf '%s\\n' \"$$\" > {ready}\n\
             IFS= read -r _ < {release} || true\n\
             {after_release}",
            pid_tmp = sh_single_quote(&pid_tmp.to_string_lossy()),
            pid = sh_single_quote(&pid_file.to_string_lossy()),
            ready = sh_single_quote(&ready_fifo.path().to_string_lossy()),
            release = sh_single_quote(&release_fifo.path().to_string_lossy()),
        ),
    );
    BlockingHelper {
        bin,
        pid_file,
        ready_fifo,
        release_fifo,
    }
}

pub(crate) struct CancelCleanupGuard {
    cancel: Arc<AtomicBool>,
    release_fifo: ReadyFifo,
    released: bool,
    pid_guard: Option<PidFilesCleanupGuard>,
    wake_rx: std::io::PipeReader,
    receive: mpsc::Receiver<Result<EndingOutcome, EndingError>>,
    worker: Option<thread::JoinHandle<()>>,
}

impl CancelCleanupGuard {
    pub(crate) fn spawn(
        cancel: Arc<AtomicBool>,
        release_fifo: ReadyFifo,
        pid_files: Vec<PathBuf>,
        run: impl FnOnce() -> Result<EndingOutcome, EndingError> + Send + 'static,
    ) -> Self {
        let (wake_rx, wake_tx) = std::io::pipe().expect("create worker wake pipe");
        let (send, receive) = mpsc::channel();
        let pid_guard = (!pid_files.is_empty()).then(|| PidFilesCleanupGuard::new(pid_files));
        let worker = thread::spawn(move || {
            let _wake = wake_tx;
            let _ = send.send(run());
        });
        Self {
            cancel,
            release_fifo,
            released: false,
            pid_guard,
            wake_rx,
            receive,
            worker: Some(worker),
        }
    }

    pub(crate) fn wait_ready_pid(
        &self,
        ready_fifo: &ReadyFifo,
        pid_file: &Path,
        label: &str,
    ) -> u32 {
        let pid: u32 = ready_fifo
            .wait_line_until_wake(self.wake_rx.as_fd(), READY_WAIT)
            .unwrap_or_else(|err| {
                let early = self.receive.try_recv().ok();
                panic!("{label} never signaled ready: {err} (worker={early:?})");
            })
            .parse()
            .unwrap_or_else(|err| panic!("parse {label} pid: {err}"));
        assert_eq!(read_pid_file(pid_file), pid);
        pid
    }

    pub(crate) fn release(&mut self) {
        if !self.released {
            self.release_fifo.write_line("go");
            self.released = true;
        }
    }

    pub(crate) fn cancel_and_expect_interrupted(&mut self, timeout_msg: &str) {
        self.cancel.store(true, Ordering::Release);
        let result = self.receive.recv_timeout(RESULT_WAIT).expect(timeout_msg);
        if let Some(worker) = self.worker.take() {
            worker.join().expect("join ending worker");
        }
        let error = result.expect_err("cancelled ending run unexpectedly succeeded");
        assert!(
            matches!(error, EndingError::Interrupted(_)),
            "expected EndingError::Interrupted, got {error:?}"
        );
    }

    pub(crate) fn assert_reaped(&mut self, pid: u32, label: &str) {
        assert_dead_soon(pid, label);
        if let Some(pid_guard) = &mut self.pid_guard {
            pid_guard.disarm();
        }
    }
}

impl Drop for CancelCleanupGuard {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
        drop(self.pid_guard.take());
        self.release();
        if let Some(worker) = self.worker.take()
            && wait_for_wake(self.wake_rx.as_fd(), CLEANUP_WAIT)
        {
            let _ = worker.join();
        }
    }
}

pub(crate) fn assert_no_passing_receipt(receipt_path: &Path) {
    match fs::read_to_string(receipt_path) {
        Ok(body) => {
            let receipt: Value = serde_json::from_str(&body).expect("parse published receipt");
            assert_ne!(
                receipt["pass"],
                json!(true),
                "cancelled run published a passing receipt: {receipt}"
            );
        }
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => panic!("cannot inspect {}: {error}", receipt_path.display()),
    }
}
