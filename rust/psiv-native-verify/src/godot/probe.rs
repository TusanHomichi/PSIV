//! Executable checks and bounded-timeout `godot --version` process probing.

use std::error::Error;
use std::fmt;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use super::VERSION_TIMEOUT_SECS;
use crate::certification::orchestrate::stopped_signal;
#[cfg(all(unix, not(target_os = "linux")))]
use crate::certification::portable::stop_events;
#[cfg(target_os = "linux")]
use psiv_gate::supervise::stop_events;

/// Captured exit code and text output from a `godot --version` probe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionProbeOutput {
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

/// Failure launching or completing a `godot --version` probe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VersionProbeError {
    Spawn(String),
    Timeout(Duration),
}

impl fmt::Display for VersionProbeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Spawn(message) => formatter.write_str(message),
            Self::Timeout(duration) => {
                if duration.subsec_nanos() == 0 {
                    write!(formatter, "timed out after {}s", duration.as_secs())
                } else {
                    write!(formatter, "timed out after {:.3}s", duration.as_secs_f64())
                }
            }
        }
    }
}

impl Error for VersionProbeError {}

/// Check the calling user's execute access, including directory permissions.
#[must_use]
pub fn is_executable_file(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use rustix::fs::{Access, AtFlags, CWD, accessat};
        accessat(CWD, path, Access::EXEC_OK, AtFlags::empty()).is_ok()
    }
    #[cfg(not(unix))]
    {
        true
    }
}

#[cfg(unix)]
fn status_exit_code(status: &ExitStatus) -> Option<i32> {
    use std::os::unix::process::ExitStatusExt;
    status.code().or_else(|| status.signal().map(|sig| -sig))
}

#[cfg(not(unix))]
fn status_exit_code(status: &ExitStatus) -> Option<i32> {
    status.code()
}

const OUTPUT_LIMIT: usize = 1024 * 1024;
type Streams = (Vec<u8>, Vec<u8>);

fn probe_error(error: impl fmt::Display) -> VersionProbeError {
    VersionProbeError::Spawn(error.to_string())
}

fn remaining(deadline: Instant, timeout: Duration) -> Result<Duration, VersionProbeError> {
    if stopped_signal().is_some() {
        return Err(probe_error("version probe interrupted"));
    }
    deadline
        .checked_duration_since(Instant::now())
        .ok_or(VersionProbeError::Timeout(timeout))
}

// A wrapper can exit before a descendant closes its copy of either pipe.
// Drain both until EOF under the same deadline as the process, without
// leaving a blocked reader thread behind when an inherited pipe stays open.
#[cfg(unix)]
fn drain(
    child: &mut Child,
    deadline: Instant,
    timeout: Duration,
) -> Result<Streams, VersionProbeError> {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    use rustix::io::{Errno, read};
    use std::os::fd::AsFd;

    let stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().expect("piped stderr");
    let mut output = (Vec::new(), Vec::new());
    let mut open = vec![
        (stdout.as_fd(), &mut output.0),
        (stderr.as_fd(), &mut output.1),
    ];
    let mut buf = [0u8; 8192];
    while !open.is_empty() {
        let wait = Timespec::try_from(remaining(deadline, timeout)?).map_err(probe_error)?;
        let mut fds: Vec<_> = open
            .iter()
            .map(|(fd, _)| PollFd::from_borrowed_fd(*fd, PollFlags::IN))
            .collect();
        // Observe cancellation even when the editor or one of its
        // descendants holds both output pipes open without writing.
        if let Some(stop) = stop_events() {
            fds.push(PollFd::from_borrowed_fd(stop, PollFlags::IN));
        }
        match poll(&mut fds, Some(&wait)) {
            Err(Errno::INTR) => continue,
            Err(error) => return Err(probe_error(error)),
            Ok(_) => {}
        }
        if fds
            .get(open.len())
            .is_some_and(|stop| !stop.revents().is_empty())
        {
            return Err(probe_error("version probe interrupted"));
        }
        for (index, fd) in fds[..open.len()].iter().enumerate().rev() {
            if fd.revents().is_empty() {
                continue;
            }
            match read(open[index].0, &mut buf[..]) {
                Ok(0) => {
                    open.remove(index);
                }
                Ok(n) => {
                    let bytes = &mut open[index].1;
                    if bytes.len() + n > OUTPUT_LIMIT {
                        return Err(probe_error("excessive Godot --version output"));
                    }
                    bytes.extend_from_slice(&buf[..n]);
                }
                Err(Errno::INTR) => continue,
                Err(error) => return Err(probe_error(error)),
            }
        }
    }
    Ok(output)
}

#[cfg(not(unix))]
fn drain(
    child: &mut Child,
    deadline: Instant,
    timeout: Duration,
) -> Result<Streams, VersionProbeError> {
    use std::io::Read;
    use std::sync::mpsc::{self, RecvTimeoutError};

    fn reader(pipe: impl Read + Send + 'static) -> mpsc::Receiver<std::io::Result<Vec<u8>>> {
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let result = pipe.take(OUTPUT_LIMIT as u64 + 1).read_to_end(&mut bytes);
            let _ = sender.send(result.map(|_| bytes));
        });
        receiver
    }
    let out = reader(child.stdout.take().expect("piped stdout"));
    let err = reader(child.stderr.take().expect("piped stderr"));
    let collect = |rx: mpsc::Receiver<std::io::Result<Vec<u8>>>| {
        let bytes = rx
            .recv_timeout(remaining(deadline, timeout)?)
            .map_err(|error| match error {
                RecvTimeoutError::Timeout => VersionProbeError::Timeout(timeout),
                RecvTimeoutError::Disconnected => probe_error(error),
            })?
            .map_err(probe_error)?;
        if bytes.len() > OUTPUT_LIMIT {
            return Err(probe_error("excessive Godot --version output"));
        }
        Ok(bytes)
    };
    Ok((collect(out)?, collect(err)?))
}

fn collect(
    child: &mut Child,
    deadline: Instant,
    timeout: Duration,
) -> Result<VersionProbeOutput, VersionProbeError> {
    let (stdout, stderr) = drain(child, deadline, timeout)?;
    let status = loop {
        if let Some(status) = child.try_wait().map_err(probe_error)? {
            break status;
        }
        // A child may close both streams before exiting.
        std::thread::sleep(remaining(deadline, timeout)?.min(Duration::from_millis(10)));
    };
    Ok(VersionProbeOutput {
        exit_code: status_exit_code(&status),
        stdout: String::from_utf8_lossy(&stdout).into_owned(),
        stderr: String::from_utf8_lossy(&stderr).into_owned(),
    })
}

/// Run `<path> --version` with the standard [`VERSION_TIMEOUT_SECS`] bound.
pub fn probe_version(path: &Path) -> Result<VersionProbeOutput, VersionProbeError> {
    probe_version_with_timeout(path, Duration::from_secs(VERSION_TIMEOUT_SECS))
}

/// Run `<path> --version`, resolving even a bare filename relative to the
/// current directory. Drain both streams and kill the child on timeout.
pub fn probe_version_with_timeout(
    path: &Path,
    timeout: Duration,
) -> Result<VersionProbeOutput, VersionProbeError> {
    let deadline = Instant::now()
        .checked_add(timeout)
        .ok_or_else(|| probe_error("version probe deadline out of range"))?;
    let mut command = Command::new(std::path::absolute(path).map_err(probe_error)?);
    command
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    // A concurrent `fork()` in another thread can briefly hold a freshly
    // written script's writable fd open until `O_CLOEXEC` closes it (`ETXTBSY`).
    let busy_deadline = deadline.min(Instant::now() + Duration::from_millis(200));
    let mut child = loop {
        if stopped_signal().is_some() {
            return Err(probe_error("version probe interrupted"));
        }
        match command.spawn() {
            Ok(child) => break child,
            Err(error)
                if error.kind() == std::io::ErrorKind::ExecutableFileBusy
                    && Instant::now() < busy_deadline =>
            {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(error) => return Err(VersionProbeError::Spawn(error.to_string())),
        }
    };

    let result = collect(&mut child, deadline, timeout);
    if result.is_err() {
        // The group leader has not been reaped yet, so its id is still ours.
        #[cfg(unix)]
        {
            use rustix::process::{Pid, Signal, kill_process_group};
            let _ = kill_process_group(Pid::from_child(&child), Signal::KILL);
        }
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}
