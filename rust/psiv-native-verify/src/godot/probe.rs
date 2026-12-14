//! Executable checks and bounded-timeout `godot --version` process probing.

use std::error::Error;
use std::fmt;
use std::fs;
use std::io::Read;
use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use super::VERSION_TIMEOUT_SECS;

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

/// True when `path` resolves to an existing regular file with executable mode
/// bits (on Unix) or an existing regular file (on non-Unix).
#[must_use]
pub fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        (meta.permissions().mode() & 0o111) != 0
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

fn read_pipe<R: Read>(mut pipe: Option<R>) -> Vec<u8> {
    let mut buf = Vec::new();
    if let Some(ref mut reader) = pipe {
        let _ = reader.read_to_end(&mut buf);
    }
    buf
}

/// Run `<path> --version` with the standard [`VERSION_TIMEOUT_SECS`] bound.
pub fn probe_version(path: &Path) -> Result<VersionProbeOutput, VersionProbeError> {
    probe_version_with_timeout(path, Duration::from_secs(VERSION_TIMEOUT_SECS))
}

/// Run `<path> --version`, draining stdout and stderr concurrently and killing
/// the child if it exceeds `timeout`.
pub fn probe_version_with_timeout(
    path: &Path,
    timeout: Duration,
) -> Result<VersionProbeOutput, VersionProbeError> {
    let deadline = Instant::now() + timeout;
    // A concurrent `fork()` in another thread can briefly hold a freshly
    // written script's writable fd open until `O_CLOEXEC` closes it (`ETXTBSY`).
    let busy_deadline = deadline.min(Instant::now() + Duration::from_millis(200));
    let mut child = loop {
        match Command::new(path)
            .arg("--version")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
        {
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

    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let out_thread = std::thread::spawn(move || read_pipe(stdout_pipe));
    let err_thread = std::thread::spawn(move || read_pipe(stderr_pipe));

    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                let now = Instant::now();
                if now >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = out_thread.join();
                    let _ = err_thread.join();
                    return Err(VersionProbeError::Timeout(timeout));
                }
                let remaining = deadline.saturating_duration_since(now);
                std::thread::sleep(remaining.min(Duration::from_millis(10)));
            }
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = out_thread.join();
                let _ = err_thread.join();
                return Err(VersionProbeError::Spawn(error.to_string()));
            }
        }
    };

    let stdout_bytes = out_thread.join().unwrap_or_default();
    let stderr_bytes = err_thread.join().unwrap_or_default();
    Ok(VersionProbeOutput {
        exit_code: status_exit_code(&status),
        stdout: String::from_utf8_lossy(&stdout_bytes).into_owned(),
        stderr: String::from_utf8_lossy(&stderr_bytes).into_owned(),
    })
}
