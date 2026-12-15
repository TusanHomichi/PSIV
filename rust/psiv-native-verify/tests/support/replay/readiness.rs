//! Readiness and early-exit diagnostics for replay subprocesses.

use std::fs;
use std::io::Write;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::process::Child;
use std::time::{Duration, Instant};

pub(crate) fn signal_ready_fifo(path: &Path, payload: &str) {
    let mut file = fs::OpenOptions::new()
        .write(true)
        .open(path)
        .unwrap_or_else(|err| panic!("open ready fifo {}: {err}", path.display()));
    file.write_all(payload.as_bytes())
        .unwrap_or_else(|err| panic!("write ready fifo {}: {err}", path.display()));
}

/// Pre-opened `O_RDWR | O_NONBLOCK` named pipe for event-based readiness
/// signaling between test harnesses and child processes without polling loops.
pub(crate) struct ReadyFifo {
    path: PathBuf,
    fd: OwnedFd,
}

impl ReadyFifo {
    pub fn create(path: PathBuf) -> Self {
        use rustix::fs::{CWD, Mode, OFlags, mkfifoat, open};
        mkfifoat(CWD, &path, Mode::RUSR | Mode::WUSR)
            .unwrap_or_else(|err| panic!("mkfifoat {}: {err}", path.display()));
        let fd = open(
            &path,
            OFlags::RDWR | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .unwrap_or_else(|err| panic!("open ready fifo {}: {err}", path.display()));
        Self { path, fd }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn write_line(&self, line: &str) {
        use rustix::io::{Errno, write};
        let payload = format!("{line}\n");
        let bytes = payload.as_bytes();
        let mut written = 0;
        while written < bytes.len() {
            match write(&self.fd, &bytes[written..]) {
                Ok(n) => written += n,
                Err(err) if err == Errno::INTR => continue,
                Err(err) => panic!("write ready fifo {}: {err}", self.path.display()),
            }
        }
    }

    pub fn wait_line_until_wake(
        &self,
        wake_fd: BorrowedFd<'_>,
        timeout: Duration,
    ) -> Result<String, String> {
        use rustix::event::{PollFd, PollFlags, Timespec, poll};
        use rustix::io::{Errno, read};

        let deadline = Instant::now() + timeout;
        let mut buf = Vec::new();
        let mut chunk = [0u8; 256];
        loop {
            if let Some(pos) = buf.iter().position(|&b| b == b'\n') {
                return Ok(String::from_utf8_lossy(&buf[..pos]).trim().to_owned());
            }
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return Err(format!(
                    "timed out after {timeout:?} waiting for {}",
                    self.path.display()
                ));
            };
            let wait = Timespec::try_from(remaining)
                .map_err(|err| format!("invalid poll timeout: {err}"))?;
            let mut fds = [
                PollFd::from_borrowed_fd(self.fd.as_fd(), PollFlags::IN),
                PollFd::from_borrowed_fd(wake_fd, PollFlags::empty()),
            ];
            match poll(&mut fds, Some(&wait)) {
                Err(err) if err == Errno::INTR => continue,
                Err(err) => {
                    return Err(format!(
                        "poll failed waiting for {}: {err}",
                        self.path.display()
                    ));
                }
                Ok(0) => continue,
                Ok(_) => {}
            }
            if fds[0].revents().contains(PollFlags::IN) {
                loop {
                    match read(&self.fd, &mut chunk[..]) {
                        Ok(0) => break,
                        Ok(n) => {
                            buf.extend_from_slice(&chunk[..n]);
                            if buf.contains(&b'\n') {
                                break;
                            }
                        }
                        Err(err)
                            if err == Errno::INTR
                                || err == Errno::AGAIN
                                || err == Errno::WOULDBLOCK =>
                        {
                            break;
                        }
                        Err(err) => {
                            return Err(format!("read failed on {}: {err}", self.path.display()));
                        }
                    }
                }
                if let Some(pos) = buf.iter().position(|&b| b == b'\n') {
                    return Ok(String::from_utf8_lossy(&buf[..pos]).trim().to_owned());
                }
            }
            if !fds[1].revents().is_empty() {
                return Err(format!(
                    "stopped waiting for {} before readiness arrived",
                    self.path.display()
                ));
            }
        }
    }

    pub fn wait_line_or_child_exit(
        &self,
        child: &mut Child,
        timeout: Duration,
    ) -> Result<String, String> {
        // Poll for a hangup without consuming the child's diagnostics. Reading
        // either stream to EOF here could block on a grandchild holding it open.
        let stderr = child.stderr.as_ref().expect("piped stderr for readiness");
        self.wait_line_until_wake(stderr.as_fd(), timeout)
            .map_err(|why| format!("{why} (child status {:?})", child.try_wait()))
    }
}

fn wait_exited_briefly(child: &mut Child, limit: Duration) -> Option<std::process::ExitStatus> {
    let deadline = Instant::now() + limit;
    loop {
        if let Ok(Some(status)) = child.try_wait() {
            return Some(status);
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

pub(crate) fn wait_for_file_ready(path: &Path, limit: Duration) -> bool {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    use rustix::fs::inotify::{self, CreateFlags, WatchFlags};
    use rustix::io::{Errno, read};

    if path.is_file() {
        return true;
    }
    let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) else {
        return false;
    };
    let inotify_fd = inotify::init(CreateFlags::NONBLOCK | CreateFlags::CLOEXEC)
        .expect("inotify_init1 for file readiness");
    inotify::add_watch(
        &inotify_fd,
        parent,
        WatchFlags::CREATE | WatchFlags::MOVED_TO,
    )
    .unwrap_or_else(|err| panic!("inotify_add_watch {}: {err}", parent.display()));
    if path.is_file() {
        return true;
    }

    let deadline = Instant::now() + limit;
    let mut buf = [0u8; 4096];
    loop {
        if path.is_file() {
            return true;
        }
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return path.is_file();
        };
        let Ok(wait) = Timespec::try_from(remaining) else {
            return path.is_file();
        };
        let mut fds = [PollFd::from_borrowed_fd(inotify_fd.as_fd(), PollFlags::IN)];
        match poll(&mut fds, Some(&wait)) {
            Err(err) if err == Errno::INTR => continue,
            Err(err) => panic!("poll inotify {}: {err}", path.display()),
            Ok(0) => continue,
            Ok(_) => loop {
                match read(&inotify_fd, &mut buf[..]) {
                    Ok(0) => break,
                    Ok(_) => continue,
                    Err(err)
                        if err == Errno::INTR
                            || err == Errno::AGAIN
                            || err == Errno::WOULDBLOCK =>
                    {
                        break;
                    }
                    Err(err) => panic!("read inotify {}: {err}", path.display()),
                }
            },
        }
    }
}

fn dir_has_regular_file(dir: &Path) -> bool {
    fs::read_dir(dir).is_ok_and(|entries| {
        entries
            .filter_map(Result::ok)
            .any(|entry| entry.path().is_file())
    })
}

pub(crate) fn wait_for_wait_file(
    command: &str,
    child: &mut Child,
    waits_dir: &Path,
    timeout: Duration,
) {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    use rustix::fs::inotify::{self, CreateFlags, WatchFlags};
    use rustix::io::{Errno, read};

    let inotify_fd = inotify::init(CreateFlags::NONBLOCK | CreateFlags::CLOEXEC)
        .expect("inotify_init1 for waits dir");
    inotify::add_watch(
        &inotify_fd,
        waits_dir,
        WatchFlags::CREATE | WatchFlags::MOVED_TO,
    )
    .unwrap_or_else(|err| panic!("inotify_add_watch {}: {err}", waits_dir.display()));

    let deadline = Instant::now() + timeout;
    let mut buf = [0u8; 4096];
    loop {
        if dir_has_regular_file(waits_dir) {
            return;
        }
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            panic!(
                "timed out after {timeout:?} waiting for PROJ_WAIT_DIR file in {}",
                waits_dir.display()
            );
        };
        let wait = Timespec::try_from(remaining).expect("valid poll timeout");
        let mut fds = Vec::with_capacity(2);
        fds.push(PollFd::from_borrowed_fd(inotify_fd.as_fd(), PollFlags::IN));
        if let Some(stderr) = child.stderr.as_ref() {
            fds.push(PollFd::from_borrowed_fd(stderr.as_fd(), PollFlags::empty()));
        }
        match poll(&mut fds, Some(&wait)) {
            Err(err) if err == Errno::INTR => continue,
            Err(err) => panic!("poll waiting {command} process: {err}"),
            Ok(0) => continue,
            Ok(_) => {}
        }
        let inotify_ready = fds[0].revents().contains(PollFlags::IN);
        let child_hup = fds
            .get(1)
            .is_some_and(|fd| fd.revents().intersects(PollFlags::HUP | PollFlags::ERR));
        drop(fds);

        if inotify_ready {
            loop {
                match read(&inotify_fd, &mut buf[..]) {
                    Ok(0) => break,
                    Ok(_) => continue,
                    Err(err)
                        if err == Errno::INTR
                            || err == Errno::AGAIN
                            || err == Errno::WOULDBLOCK =>
                    {
                        break;
                    }
                    Err(err) => panic!("read inotify {}: {err}", waits_dir.display()),
                }
            }
            if dir_has_regular_file(waits_dir) {
                return;
            }
        }
        if child_hup {
            let status = wait_exited_briefly(child, Duration::from_secs(1));
            let mut stdout = String::new();
            let mut stderr = String::new();
            if let Some(mut out) = child.stdout.take() {
                let _ = std::io::Read::read_to_string(&mut out, &mut stdout);
            }
            if let Some(mut err) = child.stderr.take() {
                let _ = std::io::Read::read_to_string(&mut err, &mut stderr);
            }
            panic!(
                "waiting {command} process exited early ({status:?}) before creating wait file in {}\nstdout:\n{stdout}\nstderr:\n{stderr}",
                waits_dir.display()
            );
        }
    }
}
