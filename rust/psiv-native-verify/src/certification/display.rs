//! Process spawning, termination, exit-code normalization, and Linux
//! `PR_SET_PDEATHSIG(SIGTERM)` exec trampoline helpers.

use std::io;
use std::process::{Child, Command, ExitStatus};
use std::time::{Duration, Instant};

#[cfg(target_os = "linux")]
use std::ffi::{OsStr, OsString};
#[cfg(target_os = "linux")]
use std::path::Path;

#[cfg(target_os = "linux")]
use super::runner::ExecutionError;

/// Bounded grace period used when tearing down descendants during signal cancellation.
pub(crate) const CANCEL_TERMINATE_GRACE: Duration = Duration::from_secs(1);

const ETXTBSY_RETRY_WINDOW: Duration = Duration::from_millis(200);
const ETXTBSY_RETRY_STEP: Duration = Duration::from_millis(5);

/// Safe Linux exec trampoline that arms `PR_SET_PDEATHSIG(SIGTERM)`, verifies
/// `getppid() == expected_ppid` (closing the fork/prctl race), and replaces the
/// current process with `program args...` via `CommandExt::exec`.
#[cfg(target_os = "linux")]
pub fn exec_with_parent_death_signal(
    expected_ppid: u32,
    program: &OsStr,
    args: &[OsString],
) -> Result<(), ExecutionError> {
    use std::os::unix::process::CommandExt;

    use rustix::process::{Signal, getppid, set_parent_process_death_signal};

    set_parent_process_death_signal(Some(Signal::TERM)).map_err(|errno| {
        ExecutionError::Launch {
            group: "pdeathsig".to_owned(),
            message: format!("cannot set PR_SET_PDEATHSIG: {errno}"),
        }
    })?;
    let current_ppid = getppid().map(|pid| pid.as_raw_nonzero().get() as u32);
    if current_ppid != Some(expected_ppid) {
        return Err(ExecutionError::Launch {
            group: "pdeathsig".to_owned(),
            message: format!(
                "parent process {expected_ppid} exited before exec (current ppid {current_ppid:?})"
            ),
        });
    }
    let error = Command::new(program).args(args).exec();
    Err(ExecutionError::Launch {
        group: "pdeathsig".to_owned(),
        message: format!("cannot exec {}: {error}", Path::new(program).display()),
    })
}

/// Spawn `cmd`, retrying briefly on `ExecutableFileBusy` (`ETXTBSY`) when
/// concurrent threads fork while freshly written test scripts are closing.
pub(crate) fn spawn_retrying_etxtbsy(cmd: &mut Command) -> io::Result<Child> {
    let deadline = Instant::now() + ETXTBSY_RETRY_WINDOW;
    loop {
        match cmd.spawn() {
            Ok(child) => return Ok(child),
            Err(error)
                if error.kind() == io::ErrorKind::ExecutableFileBusy
                    && Instant::now() < deadline =>
            {
                std::thread::sleep(ETXTBSY_RETRY_STEP);
            }
            Err(error) => return Err(error),
        }
    }
}

/// Send `SIGTERM` to `child` (and its subtree on Linux), wait up to `grace`
/// for exit, then escalate to `SIGKILL` and reap the child.
pub(crate) fn terminate_and_wait(child: &mut Child, grace: Duration) -> io::Result<ExitStatus> {
    #[cfg(target_os = "linux")]
    {
        psiv_gate::supervise::terminate_child_tree(child, grace)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = grace;
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        let _ = child.kill();
        child.wait()
    }
}

/// Normalize a process `ExitStatus` into Python `subprocess.returncode` semantics:
/// `>= 0` for normal exit, `-signal` when terminated by a Unix signal.
pub(crate) fn status_exit_code(status: &ExitStatus) -> i32 {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        status
            .code()
            .or_else(|| status.signal().map(|sig| -sig))
            .unwrap_or(-1)
    }
    #[cfg(not(unix))]
    {
        status.code().unwrap_or(-1)
    }
}
