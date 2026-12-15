//! Keep a paused output reader from trapping the process after a stop signal.

use std::io::{self, Write};

/// Write progress without holding the standard stream lock while subprocesses run.
pub fn stdout() -> impl Write {
    writer(io::stdout())
}

/// Keep the error channel available for admission diagnostics on other threads.
pub fn stderr() -> impl Write {
    writer(io::stderr())
}

#[cfg(not(target_os = "linux"))]
fn writer(out: impl Write) -> impl Write {
    out
}

#[cfg(target_os = "linux")]
fn writer<W: Write + std::os::fd::AsFd>(out: W) -> ReportWriter<W> {
    use rustix::fs::{FileType, Mode, OFlags, fstat, open};
    use std::os::fd::AsRawFd;

    // A dup shares O_NONBLOCK with the caller. Reopen only a pipe and keep
    // its original writer alive while waiting for either space or a signal.
    let pipe = fstat(&out)
        .ok()
        .filter(|s| FileType::from_raw_mode(s.st_mode) == FileType::Fifo)
        .and_then(|_| {
            open(
                format!("/proc/self/fd/{}", out.as_fd().as_raw_fd()),
                OFlags::WRONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .ok()
        });
    ReportWriter { out, pipe }
}

#[cfg(target_os = "linux")]
struct ReportWriter<W> {
    out: W,
    pipe: Option<std::os::fd::OwnedFd>,
}

#[cfg(target_os = "linux")]
impl<W: Write + std::os::fd::AsFd> Write for ReportWriter<W> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        use rustix::event::{PollFd, PollFlags, poll};
        use rustix::io::{Errno, write};
        use std::os::fd::AsFd;

        if data.is_empty() {
            return Ok(0);
        }
        let Some(stop) = crate::supervise::stop_events() else {
            return self.out.write(data);
        };
        let fd = self
            .pipe
            .as_ref()
            .map_or_else(|| self.out.as_fd(), AsFd::as_fd);
        loop {
            let mut events = [
                PollFd::from_borrowed_fd(fd, PollFlags::OUT),
                PollFd::from_borrowed_fd(stop, PollFlags::IN),
            ];
            match poll(&mut events, None) {
                Err(Errno::INTR) => continue,
                Err(error) => return Err(error.into()),
                Ok(_) => {}
            }
            if !events[0].revents().contains(PollFlags::OUT) {
                // Write::write_all retries Interrupted forever. End this write
                // and let the caller revise its receipt from the latched stop.
                return Err(io::ErrorKind::BrokenPipe.into());
            }
            // Linux guarantees atomic writes up to PIPE_BUF. Bound the
            // request even if procfs did not permit a private writer.
            match write(fd, &data[..data.len().min(4096)]) {
                Err(Errno::INTR | Errno::AGAIN) => continue,
                result => return result.map_err(Into::into),
            }
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        self.out.flush()
    }
}
