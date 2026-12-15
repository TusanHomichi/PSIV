//! Process-group lifetime, Linux parent-death handling and mapping observation
//! for one native replay.

use std::collections::BTreeMap;
use std::fs::File;
use std::io;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant, SystemTime};

#[cfg(target_os = "linux")]
use crate::certification::PDEATHSIG_SUBCOMMAND;
use crate::certification::display::{spawn_retrying_etxtbsy, status_exit_code};
use crate::certification::orchestrate::reap_descendants;
use crate::certification::runner::TIMEOUT_EXIT_CODE;
use crate::godot::GodotCommand;

use super::evidence::{MappedExtension, format_utc_iso};
use super::runner::{TapeError, TapeRunConfig, interrupted_exit_code, interruption_reason};

const POLL_STEP: Duration = Duration::from_millis(20);

/// Stop only this invocation's process group (including `xvfb-run` and Godot
/// children), keeping the leader unreaped until after `SIGKILL` so its PGID
/// cannot be reused while an uncooperative child remains alive.
///
/// Mirrors `tools/verify_native_tape.py::terminate_process_group`.
pub fn terminate_process_group(child: &mut Child, grace: Duration) -> io::Result<ExitStatus> {
    if let Some(status) = child.try_wait()? {
        return Ok(status);
    }
    #[cfg(target_os = "linux")]
    {
        use rustix::process::{Pid, Signal, kill_process_group};
        let pgid = Pid::from_child(child);
        let _ = kill_process_group(pgid, Signal::TERM);
        // Keep the group leader unreaped until after SIGKILL, so its PGID
        // cannot be reused while an uncooperative child remains in the group.
        std::thread::sleep(grace);
        let _ = kill_process_group(pgid, Signal::KILL);
        child.wait()
    }
    #[cfg(not(target_os = "linux"))]
    {
        crate::certification::display::terminate_and_wait(child, grace)
    }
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

pub(crate) fn build_supervised_command(
    godot_cmd: &GodotCommand,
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
                    .arg(godot_cmd.program())
                    .args(godot_cmd.args());
                wrapped
            } else {
                godot_cmd.to_std_command()
            }
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = pdeathsig_self_exe;
            godot_cmd.to_std_command()
        }
    };
    cmd.current_dir(cwd)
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

pub(super) struct SupervisedReplay {
    pub(super) exit_code: i32,
    pub(super) elapsed_s: f64,
    pub(super) started_at_utc: String,
    pub(super) ended_at_utc: String,
    pub(super) mapped: Option<MappedExtension>,
    pub(super) interrupted: Option<String>,
}

pub(super) fn run_godot_supervised<F>(
    godot_cmd: &GodotCommand,
    config: &TapeRunConfig,
    env: &BTreeMap<String, String>,
    run_log: &Path,
    timeout: Duration,
    canonical_library: &Path,
    probe_mapped: &mut F,
) -> Result<SupervisedReplay, TapeError>
where
    F: FnMut(u32, &Path) -> Option<MappedExtension>,
{
    if let Some(reason) = interruption_reason(config.cancel.as_deref()) {
        let now_utc = format_utc_iso(SystemTime::now());
        reap_descendants();
        return Ok(SupervisedReplay {
            exit_code: interrupted_exit_code(),
            elapsed_s: 0.0,
            started_at_utc: now_utc.clone(),
            ended_at_utc: now_utc,
            mapped: None,
            interrupted: Some(reason),
        });
    }

    let run_stdout = File::create_new(run_log).map_err(|error| {
        TapeError::Runtime(format!("cannot create {}: {error}", run_log.display()))
    })?;
    let run_stderr = run_stdout.try_clone().map_err(|error| {
        TapeError::Runtime(format!("cannot duplicate {}: {error}", run_log.display()))
    })?;

    let mut cmd = build_supervised_command(
        godot_cmd,
        config.pdeathsig_self_exe.as_deref(),
        &config.repo_root,
        env,
        run_stdout,
        run_stderr,
    );
    let started = Instant::now();
    let started_at_utc = format_utc_iso(SystemTime::now());
    let child = spawn_retrying_etxtbsy(&mut cmd).map_err(|error| {
        TapeError::Runtime(format!(
            "cannot start {}: {error}",
            Path::new(godot_cmd.program()).display()
        ))
    })?;
    let mut guard = ProcessGroupGuard::new(child, config.cancel_grace);
    let mut mapped: Option<MappedExtension> = None;
    let mut interrupted: Option<String> = None;

    let exit_code = loop {
        if let Some(reason) = interruption_reason(config.cancel.as_deref()) {
            if mapped.is_none() {
                mapped = probe_mapped(guard.child_id(), canonical_library);
            }
            let status = terminate_process_group(guard.child_mut(), config.cancel_grace).ok();
            guard.disarm();
            interrupted = Some(reason);
            break status
                .as_ref()
                .map_or_else(interrupted_exit_code, status_exit_code);
        }

        match guard.child_mut().try_wait() {
            Ok(Some(status)) => {
                guard.disarm();
                break status_exit_code(&status);
            }
            Ok(None) => {}
            Err(error) => {
                let _ = terminate_process_group(guard.child_mut(), config.cancel_grace);
                guard.disarm();
                reap_descendants();
                return Err(TapeError::Runtime(format!(
                    "failed polling replay process: {error}"
                )));
            }
        }

        if mapped.is_none() {
            mapped = probe_mapped(guard.child_id(), canonical_library);
        }

        let remaining = timeout.saturating_sub(started.elapsed());
        if remaining.is_zero() {
            let _ = terminate_process_group(guard.child_mut(), config.timeout_grace);
            guard.disarm();
            break TIMEOUT_EXIT_CODE;
        }
        std::thread::sleep(remaining.min(POLL_STEP));
    };

    // Reap any detached `setsid` descendants adopted by our Linux subreaper
    // before collecting post-run evidence, releasing the run root, or exiting.
    reap_descendants();

    let elapsed_s = started.elapsed().as_secs_f64();
    let ended_at_utc = format_utc_iso(SystemTime::now());
    Ok(SupervisedReplay {
        exit_code,
        elapsed_s,
        started_at_utc,
        ended_at_utc,
        mapped,
        interrupted,
    })
}
