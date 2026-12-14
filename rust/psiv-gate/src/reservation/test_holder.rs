//! A real child process holds the gate or heavy reservation until stdin closes.
use std::fs::{File, TryLockError};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

const REAL_HOLDER_ENV: &str = "PSIV_WAIT_REAL_HOLDER_LOCK";
const REAL_HOLDER_READY: &str = "WAIT_HOLDER_READY";
const REAL_HOLDER_TEST_PATH: &str = "reservation::test_holder::held_until_stdin_closes";

#[path = "../../tests/support/lock_probe.rs"]
mod lock_probe;
use lock_probe::without_fork;
pub(crate) use lock_probe::{assert_closed, probe_exclusive};

#[test]
#[should_panic(expected = "gate kept a descriptor open")]
fn a_retained_copy_is_a_leak_even_if_the_flock_was_released() {
    let dir = psiv_testkit::scratch_dir("gate-leaked-descriptor");
    let file = File::create(dir.path().join("lock")).unwrap();
    file.try_lock().unwrap();
    let alias = file.try_clone().unwrap();
    file.unlock().unwrap();
    drop(file);
    let probe = File::open(dir.path().join("lock")).unwrap();
    assert_closed(&probe);
    drop(alias);
}

pub(crate) struct RealHolderChild {
    child: Child,
    exited: bool,
}

impl RealHolderChild {
    pub(crate) fn spawn(lock: &Path) -> Self {
        let exe = std::env::current_exe().expect("current test executable");
        let mut child = without_fork(|| {
            let _guard = crate::TEST_FORK_BARRIER.write().unwrap();
            Command::new(exe)
                .args(["--exact", REAL_HOLDER_TEST_PATH, "--nocapture"])
                .env(REAL_HOLDER_ENV, lock)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
        })
        .expect("spawn real lock holder");
        let stdout = child.stdout.take().expect("piped holder stdout");
        let (ready_tx, ready_rx) = mpsc::channel();
        thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut line = String::new();
            let mut notified = false;
            loop {
                line.clear();
                match reader.read_line(&mut line) {
                    Ok(0) | Err(_) => {
                        if !notified {
                            let _ = ready_tx.send(false);
                        }
                        break;
                    }
                    Ok(_) => {
                        if !notified && line.trim() == REAL_HOLDER_READY {
                            notified = true;
                            let _ = ready_tx.send(true);
                        }
                    }
                }
            }
        });
        let guard = Self {
            child,
            exited: false,
        };
        let ready = ready_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("timed out waiting for real holder readiness");
        assert!(ready, "real holder exited before signaling readiness");
        guard
    }

    pub(super) fn pid(&self) -> u32 {
        self.child.id()
    }

    pub(crate) fn release_ok(&mut self, timeout: Duration) {
        drop(self.child.stdin.take());
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(status) = self.child.try_wait().expect("poll real holder") {
                self.exited = true;
                assert!(status.success(), "real holder exited with {status:?}");
                return;
            }
            assert!(
                Instant::now() < deadline,
                "real holder pid {} did not exit within {timeout:?}",
                self.child.id()
            );
            thread::sleep(Duration::from_millis(5));
        }
    }
}

impl Drop for RealHolderChild {
    fn drop(&mut self) {
        drop(self.child.stdin.take());
        if !self.exited {
            let _ = self.child.kill();
            let _ = self.child.wait();
            self.exited = true;
        }
    }
}

#[test]
fn held_until_stdin_closes() {
    if let Some(lock) = std::env::var_os(REAL_HOLDER_ENV) {
        let file = File::options()
            .write(true)
            .create(true)
            .truncate(false)
            .open(lock)
            .unwrap();
        file.try_lock().expect("uncontested fixture lock");
        println!("{REAL_HOLDER_READY}");
        io::stdout().flush().unwrap();
        io::stdin().read_to_end(&mut Vec::new()).unwrap();
        return;
    }
    let dir = psiv_testkit::scratch_dir("lock-holder");
    let path = dir.path().join("test.lock");
    let mut child = RealHolderChild::spawn(&path);
    let probe = File::open(&path).unwrap();
    assert!(matches!(probe.try_lock(), Err(TryLockError::WouldBlock)));
    child.release_ok(Duration::from_secs(5));
    assert_closed(&probe);
}
