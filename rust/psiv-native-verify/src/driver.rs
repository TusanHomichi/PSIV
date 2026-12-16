//! Process-group lifetime, Linux parent-death handling and execution of
//! native verification drivers. The replay adapter can sample a live process
//! without maintaining another cancellation and timeout loop.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime};

#[cfg(target_os = "linux")]
use crate::certification::PDEATHSIG_SUBCOMMAND;
use crate::certification::display::{spawn_retrying_etxtbsy, status_exit_code};
use crate::certification::orchestrate::{format_stop_signal, reap_descendants, stopped_signal};
use crate::certification::runner::TIMEOUT_EXIT_CODE;
use crate::godot::GodotCommand;

const POLL_STEP: Duration = Duration::from_millis(20);

/// Stop only this invocation's process group (including `xvfb-run` and Godot
/// children), keeping the leader unreaped until after `SIGKILL` so its PGID
/// cannot be reused while an uncooperative child remains alive.
///
/// Include the entire launched group during cancellation and timeout cleanup.
pub fn terminate_process_group(child: &mut Child, grace: Duration) -> io::Result<ExitStatus> {
    if let Some(status) = child.try_wait()? {
        return Ok(status);
    }
    #[cfg(unix)]
    {
        stop_unreaped_group(child, rustix::process::Signal::TERM, grace)
    }
    #[cfg(not(unix))]
    {
        crate::certification::display::terminate_and_wait(child, grace)
    }
}

#[cfg(unix)]
pub(crate) fn stop_unreaped_group(
    child: &mut Child,
    signal: rustix::process::Signal,
    grace: Duration,
) -> io::Result<ExitStatus> {
    use rustix::process::{Pid, Signal, kill_process_group};
    let pgid = Pid::from_child(child);
    let _ = kill_process_group(pgid, signal);
    // Keep the group leader unreaped until after SIGKILL, so its PGID
    // cannot be reused while an uncooperative child remains in the group.
    std::thread::sleep(grace);
    let _ = kill_process_group(pgid, Signal::KILL);
    child.wait()
}

pub(crate) struct ProcessGroupGuard {
    child: Option<Child>,
    grace: Duration,
}

impl ProcessGroupGuard {
    pub(crate) fn new(child: Child, grace: Duration) -> Self {
        Self {
            child: Some(child),
            grace,
        }
    }

    pub(crate) fn child_mut(&mut self) -> &mut Child {
        self.child.as_mut().expect("guarded child active")
    }

    pub(crate) fn child_id(&self) -> u32 {
        self.child.as_ref().expect("guarded child active").id()
    }

    pub(crate) fn disarm(&mut self) {
        self.child = None;
    }
}

impl Drop for ProcessGroupGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = terminate_process_group(&mut child, self.grace);
        }
    }
}

fn build_supervised_command(
    (program, args): (&OsStr, &[OsString]),
    pdeathsig_self_exe: Option<&Path>,
    cwd: &Path,
    env: &BTreeMap<String, String>,
    run_stdout: File,
    run_stderr: File,
) -> Command {
    let mut cmd = {
        #[cfg(target_os = "linux")]
        {
            if let Some(self_exe) = pdeathsig_self_exe {
                let mut wrapped = Command::new(self_exe);
                wrapped
                    .arg(PDEATHSIG_SUBCOMMAND)
                    .arg(std::process::id().to_string())
                    .arg("--")
                    .arg(program);
                wrapped
            } else {
                Command::new(program)
            }
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = pdeathsig_self_exe;
            Command::new(program)
        }
    };
    cmd.args(args)
        .current_dir(cwd)
        .env_clear()
        .envs(env)
        .stdin(Stdio::null())
        .stdout(Stdio::from(run_stdout))
        .stderr(Stdio::from(run_stderr));
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    cmd
}

pub(crate) fn interruption_reason(cancel: Option<&AtomicBool>) -> Option<String> {
    read_interruption(cancel, stopped_signal)
}

fn read_interruption(
    cancel: Option<&AtomicBool>,
    mut signal: impl FnMut() -> Option<u8>,
) -> Option<String> {
    if let Some(sig) = signal() {
        return Some(format_stop_signal(sig));
    }
    if cancel.is_some_and(|flag| flag.load(Ordering::Acquire)) {
        // A stop can arrive between the first probe and this load. Signal
        // handlers record the signal before publishing the flag. Recheck
        // after observing it so only a caller-only stop is anonymous.
        return Some(signal().map_or_else(|| "interrupted".to_owned(), format_stop_signal));
    }
    None
}

fn interrupted_exit_code() -> i32 {
    stopped_signal().map_or(-1, |sig| -i32::from(sig))
}

/// Default grace period after `SIGTERM` before `SIGKILL` on replay timeout.
pub const DEFAULT_TIMEOUT_GRACE: Duration = Duration::from_secs(2);

/// Default grace period after `SIGTERM` before `SIGKILL` on cancellation/interrupt.
pub const DEFAULT_CANCEL_GRACE: Duration = Duration::from_millis(500);

pub(crate) struct DriverRun<'a> {
    pub(crate) root: &'a Path,
    pub(crate) pdeathsig_self_exe: Option<&'a Path>,
    pub(crate) cancel: Option<&'a AtomicBool>,
    pub(crate) timeout: Duration,
    pub(crate) timeout_grace: Duration,
    pub(crate) cancel_grace: Duration,
}

pub(crate) struct DriverResult {
    /// None means the deadline elapsed. The program itself may also exit 124.
    pub(crate) status: Option<i32>,
    pub(crate) elapsed: Duration,
    pub(crate) started_at: SystemTime,
    pub(crate) ended_at: SystemTime,
    pub(crate) interrupted: Option<String>,
}

impl DriverResult {
    pub(crate) fn exit_code(&self) -> i32 {
        self.status.unwrap_or(TIMEOUT_EXIT_CODE)
    }
}

impl DriverRun<'_> {
    pub(crate) fn run(
        self,
        godot_cmd: &GodotCommand,
        env: &BTreeMap<String, String>,
        run_log: &Path,
        inspect: impl FnMut(u32),
    ) -> Result<DriverResult, String> {
        self.run_program(godot_cmd.program(), godot_cmd.args(), env, run_log, inspect)
    }

    pub(crate) fn run_program(
        self,
        program: &OsStr,
        args: &[OsString],
        env: &BTreeMap<String, String>,
        run_log: &Path,
        mut inspect: impl FnMut(u32),
    ) -> Result<DriverResult, String> {
        if let Some(reason) = interruption_reason(self.cancel) {
            let now = SystemTime::now();
            reap_descendants();
            return Ok(DriverResult {
                status: Some(interrupted_exit_code()),
                elapsed: Duration::ZERO,
                started_at: now,
                ended_at: now,
                interrupted: Some(reason),
            });
        }
        let run_stdout = File::create_new(run_log)
            .map_err(|error| format!("cannot create {}: {error}", run_log.display()))?;
        let run_stderr = run_stdout
            .try_clone()
            .map_err(|error| format!("cannot duplicate {}: {error}", run_log.display()))?;

        let mut cmd = build_supervised_command(
            (program, args),
            self.pdeathsig_self_exe,
            self.root,
            env,
            run_stdout,
            run_stderr,
        );
        let started = Instant::now();
        let started_at = SystemTime::now();
        let child = spawn_retrying_etxtbsy(&mut cmd)
            .map_err(|error| format!("cannot start {}: {error}", Path::new(program).display()))?;
        let mut guard = ProcessGroupGuard::new(child, self.cancel_grace);
        let mut interrupted: Option<String> = None;

        let status = loop {
            if let Some(reason) = interruption_reason(self.cancel) {
                inspect(guard.child_id());
                let status = terminate_process_group(guard.child_mut(), self.cancel_grace).ok();
                guard.disarm();
                interrupted = Some(reason);
                break Some(
                    status
                        .as_ref()
                        .map_or_else(interrupted_exit_code, status_exit_code),
                );
            }

            match guard.child_mut().try_wait() {
                Ok(Some(status)) => {
                    guard.disarm();
                    break Some(status_exit_code(&status));
                }
                Ok(None) => {}
                Err(error) => {
                    let _ = terminate_process_group(guard.child_mut(), self.cancel_grace);
                    guard.disarm();
                    reap_descendants();
                    return Err(format!("failed polling driver process: {error}"));
                }
            }

            inspect(guard.child_id());

            let remaining = self.timeout.saturating_sub(started.elapsed());
            if remaining.is_zero() {
                let _ = terminate_process_group(guard.child_mut(), self.timeout_grace);
                guard.disarm();
                break None;
            }
            std::thread::sleep(remaining.min(POLL_STEP));
        };

        // Reap any detached `setsid` descendants adopted by our Linux subreaper
        // before collecting post-run evidence, releasing the run root, or exiting.
        reap_descendants();

        Ok(DriverResult {
            status,
            elapsed: started.elapsed(),
            started_at,
            ended_at: SystemTime::now(),
            interrupted,
        })
    }
}

pub(crate) fn read_regular_driver(path: &Path) -> Result<Vec<u8>, String> {
    crate::tape::evidence::read_input(path, "driver").map_err(|error| error.to_string())
}

/// Validate a caller-supplied receipt directory path without creating it:
/// must not exist as a symlink, non-directory, or non-empty directory.
pub(crate) fn validate_receipt_dir_available(receipt_dir: &Path) -> Result<(), String> {
    match fs::symlink_metadata(receipt_dir) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!(
            "cannot inspect receipt directory {}: {error}",
            receipt_dir.display()
        )),
        Ok(meta) if meta.file_type().is_symlink() => Err(format!(
            "refusing symbolic link receipt directory {}",
            receipt_dir.display()
        )),
        Ok(meta) if !meta.is_dir() => Err(format!(
            "receipt path {} exists and is not a directory",
            receipt_dir.display()
        )),
        Ok(_) => {
            let mut entries = fs::read_dir(receipt_dir).map_err(|error| {
                format!(
                    "cannot inspect receipt directory {}: {error}",
                    receipt_dir.display()
                )
            })?;
            if entries.next().is_some() {
                return Err(format!(
                    "receipt directory {} already exists and is not empty",
                    receipt_dir.display()
                ));
            }
            Ok(())
        }
    }
}

pub(crate) struct FrozenDriverGuard {
    dir: Option<PathBuf>,
    script: PathBuf,
}

impl FrozenDriverGuard {
    pub(crate) fn snapshot(
        receipt_dir: &Path,
        filename: &str,
        driver_bytes: &[u8],
    ) -> Result<Self, String> {
        let dir = receipt_dir.join(".driver");
        fs::create_dir(&dir)
            .map_err(|error| format!("cannot create {}: {error}", dir.display()))?;
        let script = dir.join(filename);
        if let Err(error) = fs::write(&script, driver_bytes) {
            let _ = fs::remove_dir_all(&dir);
            return Err(format!(
                "cannot snapshot driver {}: {error}",
                script.display()
            ));
        }
        Ok(Self {
            dir: Some(dir),
            script,
        })
    }

    pub(crate) fn script_path(&self) -> &Path {
        &self.script
    }

    pub(crate) fn remove_now(mut self) {
        if let Some(dir) = self.dir.take() {
            let _ = fs::remove_dir_all(&dir);
        }
    }
}

impl Drop for FrozenDriverGuard {
    fn drop(&mut self) {
        if let Some(dir) = self.dir.take() {
            let _ = fs::remove_dir_all(&dir);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signal_between_the_stop_probe_and_flag_read_keeps_its_name() {
        let cancel = AtomicBool::new(false);
        // Model delivery just after the first empty probe. The supervisor
        // records the signal before setting its cancellation flag.
        let mut recorded = None;
        let reason = read_interruption(Some(&cancel), || {
            let previous = recorded;
            recorded = Some(15);
            cancel.store(true, Ordering::Release);
            previous
        });
        assert_eq!(reason, Some(format_stop_signal(15)));
    }

    #[test]
    fn caller_cancellation_does_not_invent_a_signal() {
        let cancel = AtomicBool::new(false);
        assert_eq!(read_interruption(Some(&cancel), || None), None);
        cancel.store(true, Ordering::Release);
        assert_eq!(
            read_interruption(Some(&cancel), || None).as_deref(),
            Some("interrupted")
        );
        assert_eq!(
            read_interruption(None, || Some(2)),
            Some(format_stop_signal(2))
        );
    }
}
