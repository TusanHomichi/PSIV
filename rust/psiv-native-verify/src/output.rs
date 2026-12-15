//! Keep a paused output reader from trapping the process after a stop signal.

use std::io::{self, Write};

#[cfg(not(target_os = "linux"))]
pub(crate) fn stdout() -> impl Write {
    io::stdout().lock()
}

#[cfg(target_os = "linux")]
pub(crate) fn stdout() -> impl Write {
    use rustix::fs::{FileType, Mode, OFlags, fstat, open};
    let out = io::stdout().lock();
    // A dup shares O_NONBLOCK with the caller. Reopen only a pipe and keep
    // its original writer alive while waiting for either space or a signal.
    let pipe = fstat(&out)
        .ok()
        .filter(|s| FileType::from_raw_mode(s.st_mode) == FileType::Fifo)
        .and_then(|_| {
            open(
                "/proc/self/fd/1",
                OFlags::WRONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .ok()
        });
    ReportWriter { out, pipe }
}

#[cfg(target_os = "linux")]
struct ReportWriter {
    out: io::StdoutLock<'static>,
    pipe: Option<std::os::fd::OwnedFd>,
}

#[cfg(target_os = "linux")]
impl Write for ReportWriter {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        use rustix::event::{PollFd, PollFlags, poll};
        use rustix::io::{Errno, write};
        use std::os::fd::AsFd;

        if data.is_empty() {
            return Ok(0);
        }
        let Some(stop) = psiv_gate::supervise::stop_events() else {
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
