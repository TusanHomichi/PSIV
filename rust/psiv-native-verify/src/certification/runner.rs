//! Oracle regeneration, PNG comparison, and process wait helpers for
//! certified Bevy presentation runs.

use std::error::Error;
use std::fmt;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use psiv_oracle::host_binary::HostInvocation;

use super::display::{
    CANCEL_TERMINATE_GRACE, spawn_retrying_etxtbsy, status_exit_code, terminate_and_wait,
};
use super::schedule::compare_args;
use super::types::{Recipe, Region};
use super::verify::{parse_rmse, verify_oracle_snapshot};

/// Exit code matching GNU `timeout(1)` when a launch exceeds its budget.
pub const TIMEOUT_EXIT_CODE: i32 = 124;

const WAIT_POLL_STEP: Duration = Duration::from_millis(10);
const TIMEOUT_KILL_GRACE: Duration = Duration::from_secs(5);
const VERDICT_COMMAND_TIMEOUT: Duration = Duration::from_secs(30);

/// Cooperative cancellation view combining an optional external signal flag
/// with an optional worker-pool fail-fast stop flag.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct CancelFlags<'a> {
    external: Option<&'a AtomicBool>,
    pool: Option<&'a AtomicBool>,
}

impl<'a> CancelFlags<'a> {
    pub(super) const fn single(flag: Option<&'a AtomicBool>) -> Self {
        Self {
            external: flag,
            pool: None,
        }
    }

    pub(crate) const fn with_pool(external: Option<&'a AtomicBool>, pool: &'a AtomicBool) -> Self {
        Self {
            external,
            pool: Some(pool),
        }
    }

    fn is_none(&self) -> bool {
        self.external.is_none() && self.pool.is_none()
    }

    pub(crate) fn is_cancelled(&self) -> bool {
        self.external
            .is_some_and(|flag| flag.load(Ordering::Acquire))
            || self.pool.is_some_and(|flag| flag.load(Ordering::Acquire))
    }
}

/// Typed failure surfaced by the certification execution layer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExecutionError {
    /// Invalid configuration, selection, worker count, or environment input.
    Validation(String),
    /// Oracle frame preparation or regeneration failure.
    Oracle(String),
    /// Per-group launch setup or subprocess spawn failure.
    Launch { group: String, message: String },
    /// Comparison backend execution failure.
    Compare(String),
    /// Filesystem I/O failure on receipt or workspace artifacts.
    Io {
        path: Option<PathBuf>,
        message: String,
    },
    /// Cooperative external cancellation (e.g. `SIGINT`/`SIGTERM`/`SIGHUP`).
    Interrupted(String),
}

impl fmt::Display for ExecutionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Validation(message)
            | Self::Oracle(message)
            | Self::Compare(message)
            | Self::Interrupted(message) => formatter.write_str(message),
            Self::Launch { group, message } => write!(formatter, "launch {group}: {message}"),
            Self::Io {
                path: Some(path),
                message,
            } => write!(formatter, "{}: {message}", path.display()),
            Self::Io {
                path: None,
                message,
            } => formatter.write_str(message),
        }
    }
}

impl Error for ExecutionError {}

impl From<ExecutionError> for String {
    fn from(error: ExecutionError) -> Self {
        error.to_string()
    }
}

/// How launch timeouts are enforced for each capture group.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LaunchTimeout {
    /// Enforce `Duration::from_secs(group.timeout_s())` directly in Rust.
    #[default]
    Scaled,
    /// Enforce `Duration::from_secs(group.timeout_s())` directly in Rust.
    ScaledInProcess,
    /// Enforce a fixed wall-clock [`Duration`] directly in Rust (`SIGTERM`,
    /// bounded grace, then `SIGKILL`, reporting [`TIMEOUT_EXIT_CODE`]).
    Fixed(Duration),
}

/// How missing oracle frames with recipes are regenerated.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum OracleBackend {
    /// Never regenerate; only verify existing on-disk frames against their pins.
    #[default]
    VerifyOnly,
    /// Spawn the given oracle host executable with [`Recipe::regenerate_args`]
    /// in `repo_root`, capturing stdout and stderr to `<pair>-oracle.log`.
    HostCommand {
        binary: PathBuf,
        timeout: Option<Duration>,
    },
}

/// How a captured PNG is compared against its verified oracle frame.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum CompareBackend {
    /// Run [`psiv_compare::compare`] directly in-process (same engine and output
    /// format as `presentation-rmse`, without subprocess overhead).
    #[default]
    InProcess,
    /// Spawn an external `presentation-rmse` executable with [`compare_args`].
    Command(PathBuf),
}

/// Regenerate a missing oracle frame via an external oracle host executable.
pub fn regenerate_oracle_with_command(
    host_binary: &Path,
    repo_root: &Path,
    timeout: Option<Duration>,
    recipe: &Recipe<'_>,
    frame_path: &Path,
    log_path: &Path,
) -> Result<i32, String> {
    regenerate_oracle_with_command_cancellable(
        host_binary,
        repo_root,
        timeout,
        recipe,
        frame_path,
        log_path,
        None,
    )
}

/// Execute a verified [`HostInvocation`] in `repo_root`, writing combined
/// stdout and stderr to `log_path` and terminating the child subtree promptly
/// if `timeout` expires or `cancel` trips.
pub fn run_host_invocation_cancellable(
    invocation: &HostInvocation,
    repo_root: &Path,
    timeout: Option<Duration>,
    log_path: &Path,
    cancel: Option<&AtomicBool>,
) -> Result<i32, String> {
    if cancel.is_some_and(|flag| flag.load(Ordering::Acquire)) {
        return Err("interrupted during oracle regeneration".to_owned());
    }
    if let Some(log_parent) = log_path.parent()
        && !log_parent.as_os_str().is_empty()
    {
        fs::create_dir_all(log_parent)
            .map_err(|error| format!("cannot create {}: {error}", log_parent.display()))?;
    }
    let log_stdout = File::create(log_path)
        .map_err(|error| format!("cannot create {}: {error}", log_path.display()))?;
    let log_stderr = log_stdout
        .try_clone()
        .map_err(|error| format!("cannot duplicate {}: {error}", log_path.display()))?;

    let mut cmd = invocation.to_command();
    cmd.current_dir(repo_root)
        .stdin(Stdio::null())
        .stdout(Stdio::from(log_stdout))
        .stderr(Stdio::from(log_stderr));

    let mut child = spawn_retrying_etxtbsy(&mut cmd).map_err(|error| {
        format!(
            "cannot start oracle host {}: {error}",
            invocation.program().display()
        )
    })?;
    match wait_cancellable(&mut child, timeout, cancel)
        .map_err(|error| format!("failed waiting for oracle host: {error}"))?
    {
        WaitOutcome::Exited(code) => Ok(code),
        WaitOutcome::TimedOut => Ok(TIMEOUT_EXIT_CODE),
        WaitOutcome::Interrupted => Err("interrupted during oracle regeneration".to_owned()),
    }
}

/// Regenerate a missing oracle frame via an external oracle host executable,
/// terminating the child subtree promptly if `cancel` trips.
pub fn regenerate_oracle_with_command_cancellable(
    host_binary: &Path,
    repo_root: &Path,
    timeout: Option<Duration>,
    recipe: &Recipe<'_>,
    frame_path: &Path,
    log_path: &Path,
    cancel: Option<&AtomicBool>,
) -> Result<i32, String> {
    if cancel.is_some_and(|flag| flag.load(Ordering::Acquire)) {
        return Err("interrupted during oracle regeneration".to_owned());
    }
    let out_dir = frame_path.parent().ok_or_else(|| {
        format!(
            "oracle frame {} has no parent directory",
            frame_path.display()
        )
    })?;
    fs::create_dir_all(out_dir)
        .map_err(|error| format!("cannot create {}: {error}", out_dir.display()))?;
    if let Some(log_parent) = log_path.parent()
        && !log_parent.as_os_str().is_empty()
    {
        fs::create_dir_all(log_parent)
            .map_err(|error| format!("cannot create {}: {error}", log_parent.display()))?;
    }
    let args = recipe.regenerate_args(out_dir)?;
    let log_stdout = File::create(log_path)
        .map_err(|error| format!("cannot create {}: {error}", log_path.display()))?;
    let log_stderr = log_stdout
        .try_clone()
        .map_err(|error| format!("cannot duplicate {}: {error}", log_path.display()))?;

    let mut cmd = Command::new(host_binary);
    cmd.args(&args)
        .current_dir(repo_root)
        .stdin(Stdio::null())
        .stdout(Stdio::from(log_stdout))
        .stderr(Stdio::from(log_stderr));

    let mut child = spawn_retrying_etxtbsy(&mut cmd).map_err(|error| {
        format!(
            "cannot start oracle host {}: {error}",
            host_binary.display()
        )
    })?;
    match wait_cancellable(&mut child, timeout, cancel)
        .map_err(|error| format!("failed waiting for oracle host: {error}"))?
    {
        WaitOutcome::Exited(code) => Ok(code),
        WaitOutcome::TimedOut => Ok(TIMEOUT_EXIT_CODE),
        WaitOutcome::Interrupted => Err("interrupted during oracle regeneration".to_owned()),
    }
}

/// Result of measuring the captured bytes named by the receipt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureComparison {
    pub capture_sha256: String,
    pub rmse: Option<String>,
    pub report: String,
}

/// Read, pin and compare one image pair. Preparation can precede a launch by
/// minutes, so the oracle pin must be checked on the actual comparison input.
pub fn compare_capture(
    backend: &CompareBackend,
    shot: &Path,
    oracle_frame: &Path,
    oracle_sha256: &str,
    region: Option<Region>,
) -> Result<CaptureComparison, ExecutionError> {
    compare_capture_cancellable(backend, shot, oracle_frame, oracle_sha256, region, None)
}

/// Read, pin, and compare one image pair while honoring cooperative
/// cancellation and a bounded timeout for external [`CompareBackend::Command`]
/// invocations.
pub(crate) fn compare_capture_cancellable(
    backend: &CompareBackend,
    shot: &Path,
    oracle_frame: &Path,
    oracle_sha256: &str,
    region: Option<Region>,
    cancel: Option<&AtomicBool>,
) -> Result<CaptureComparison, ExecutionError> {
    check_evidence(cancel, "comparison", |scan| {
        compare_snapshots(
            backend,
            shot,
            oracle_frame,
            oracle_sha256,
            region,
            cancel,
            scan,
        )
    })
}

fn check_evidence<T>(
    cancel: Option<&AtomicBool>,
    operation: &str,
    run: impl FnOnce(crate::scan::Scan<'_>) -> Result<T, ExecutionError>,
) -> Result<T, ExecutionError> {
    let scan = if cancel.is_some() {
        crate::scan::Scan::UntilStop(cancel)
    } else {
        crate::scan::Scan::Complete
    };
    let check = || {
        scan.check()
            .map_err(|_| ExecutionError::Interrupted(format!("interrupted during {operation}")))
    };
    check()?;
    let result = run(scan);
    check()?;
    result
}

fn compare_snapshots(
    backend: &CompareBackend,
    shot: &Path,
    oracle_frame: &Path,
    oracle_sha256: &str,
    region: Option<Region>,
    cancel: Option<&AtomicBool>,
    scan: crate::scan::Scan<'_>,
) -> Result<CaptureComparison, ExecutionError> {
    if let Some(crop) = region {
        crop.validate().map_err(ExecutionError::Validation)?;
    }
    let shot_bytes = scan
        .read_regular_input(shot)
        .map_err(|error| ExecutionError::Io {
            path: Some(shot.to_path_buf()),
            message: format!("cannot read capture PNG: {error}"),
        })?;
    let oracle_bytes = scan
        .read_regular_input(oracle_frame)
        .map_err(|error| ExecutionError::Oracle(format!("{}: {error}", oracle_frame.display())))?;
    verify_oracle_snapshot(scan, &oracle_bytes, oracle_sha256).map_err(ExecutionError::Oracle)?;
    let capture_sha256 = scan
        .sha256_bytes(&shot_bytes)
        .map_err(ExecutionError::Interrupted)?;
    let compare_region = region.map(|crop| psiv_compare::Region {
        x: crop.x as usize,
        y: crop.y as usize,
        width: crop.width as usize,
        height: crop.height as usize,
    });
    let reference = psiv_compare::compare(&shot_bytes, &oracle_bytes, compare_region);
    let (rmse, report) = match backend {
        CompareBackend::InProcess => match reference {
            Ok(result) => (Some(result.metric()), result.to_string()),
            Err(error) => (None, format!("presentation-rmse: error: {error}")),
        },
        CompareBackend::Command(binary) => {
            let args = compare_args(shot, oracle_frame, region).map_err(ExecutionError::Compare)?;
            let (stdout, stderr, code) = run_verdict_command(
                Command::new(binary).args(&args),
                "comparison",
                ExecutionError::Compare,
                cancel,
                VERDICT_COMMAND_TIMEOUT,
            )?;
            let combined = format!("{stdout}\n{stderr}").trim().to_owned();
            if code != 0 {
                (None, format!("presentation-rmse exited {code}: {combined}"))
            } else if !scan
                .read_regular_input(shot)
                .is_ok_and(|bytes| bytes == shot_bytes)
                || !scan
                    .read_regular_input(oracle_frame)
                    .is_ok_and(|bytes| bytes == oracle_bytes)
            {
                (None, "image changed during comparison".into())
            } else if let Some(metric) = parse_rmse(&stdout)
                && parse_rmse(&combined) == Some(metric)
            {
                match reference {
                    Ok(result) if result.metric() == metric => (Some(metric.to_owned()), combined),
                    Ok(result) => (
                        None,
                        format!(
                            "comparison disagrees with captured pixels: external {metric}, native {}",
                            result.metric()
                        ),
                    ),
                    Err(error) => (None, format!("presentation-rmse: error: {error}")),
                }
            } else {
                (
                    None,
                    format!("invalid presentation-rmse output: {combined}"),
                )
            }
        }
    };
    Ok(CaptureComparison {
        capture_sha256,
        rmse,
        report,
    })
}

pub(crate) enum WaitOutcome {
    Exited(i32),
    TimedOut,
    Interrupted,
}

pub(crate) fn wait_cancellable(
    child: &mut Child,
    timeout: Option<Duration>,
    cancel: Option<&AtomicBool>,
) -> std::io::Result<WaitOutcome> {
    wait_cancellable_flags(child, timeout, CancelFlags::single(cancel), || true)
}

pub(crate) fn wait_cancellable_flags(
    child: &mut Child,
    timeout: Option<Duration>,
    cancel: CancelFlags<'_>,
    output_ready: impl Fn() -> bool,
) -> std::io::Result<WaitOutcome> {
    if timeout.is_none() && cancel.is_none() {
        let status = child.wait()?;
        return Ok(WaitOutcome::Exited(status_exit_code(&status)));
    }
    let deadline = timeout.map(|limit| Instant::now() + limit);
    loop {
        if let Some(status) = child.try_wait()?
            && output_ready()
        {
            return Ok(WaitOutcome::Exited(status_exit_code(&status)));
        }
        if cancel.is_cancelled() {
            let _ = terminate_and_wait(child, CANCEL_TERMINATE_GRACE)?;
            return Ok(WaitOutcome::Interrupted);
        }
        let step = match deadline {
            Some(limit) => {
                let now = Instant::now();
                if now >= limit {
                    let _ = terminate_and_wait(child, TIMEOUT_KILL_GRACE)?;
                    return Ok(WaitOutcome::TimedOut);
                }
                limit.saturating_duration_since(now).min(WAIT_POLL_STEP)
            }
            None => WAIT_POLL_STEP,
        };
        std::thread::sleep(step);
    }
}

fn read_pipe(mut pipe: impl Read) -> std::io::Result<String> {
    let mut buf = Vec::new();
    pipe.read_to_end(&mut buf)?;
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

fn run_verdict_command(
    cmd: &mut Command,
    phase: &str,
    failure: fn(String) -> ExecutionError,
    cancel: Option<&AtomicBool>,
    timeout: Duration,
) -> Result<(String, String, i32), ExecutionError> {
    let interrupted = || ExecutionError::Interrupted(format!("interrupted during {phase}"));
    let cancel = CancelFlags::single(cancel);
    if cancel.is_cancelled() {
        return Err(interrupted());
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = spawn_retrying_etxtbsy(cmd).map_err(|error| {
        failure(format!(
            "cannot start {}: {error}",
            Path::new(cmd.get_program()).display()
        ))
    })?;
    let stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().expect("piped stderr");
    let out = std::thread::spawn(move || read_pipe(stdout));
    let err = std::thread::spawn(move || read_pipe(stderr));
    let result = wait_cancellable_flags(&mut child, Some(timeout), cancel, || {
        out.is_finished() && err.is_finished()
    });
    let code = match result {
        Ok(WaitOutcome::Interrupted) => return Err(interrupted()),
        Ok(WaitOutcome::TimedOut) => {
            return Err(failure(format!(
                "{phase} timed out (exit {TIMEOUT_EXIT_CODE})"
            )));
        }
        Ok(WaitOutcome::Exited(code)) => code,
        Err(error) => {
            let _ = terminate_and_wait(&mut child, CANCEL_TERMINATE_GRACE);
            return Err(failure(format!("{phase} failed: {error}")));
        }
    };
    if cancel.is_cancelled() {
        return Err(interrupted());
    }
    let collect = |handle: std::thread::JoinHandle<std::io::Result<String>>| {
        handle
            .join()
            .map_err(|_| failure(format!("{phase} output reader panicked")))?
            .map_err(|error| failure(format!("cannot read {phase} output: {error}")))
    };
    Ok((collect(out)?, collect(err)?, code))
}

pub(crate) fn round_tenths(elapsed: Duration) -> f64 {
    (elapsed.as_secs_f64() * 10.0).round() / 10.0
}

#[cfg(all(test, unix))]
mod tests;
