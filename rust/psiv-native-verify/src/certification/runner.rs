//! Single-launch Godot execution, oracle regeneration, PNG comparison, and
//! exit-leak scanning for certified presentation runs.
//!
//! Reuses the verified [`crate::godot::godot_command_for`] command builder,
//! [`crate::run_root::RunRoot`] project isolation, [`psiv_compare::compare`],
//! and [`psiv_exit_leaks::logged_exit_leaks`] without duplicating any rule or
//! spawning a shell.

use std::collections::BTreeMap;
use std::error::Error;
use std::fmt;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use psiv_oracle::host_binary::HostInvocation;

use crate::godot::{GodotCommandOptions, GodotError, GodotExecutable, godot_command_for};
use crate::run_root::{RUN_ROOT_PACK, RunRoot};

use super::display::{
    CANCEL_TERMINATE_GRACE, spawn_retrying_etxtbsy, status_exit_code, terminate_and_wait,
};
use super::flags::CertifyFlags;
use super::schedule::{LaunchGroup, build_launch_env, compare_args};
use super::types::{Recipe, Region};
use super::verify::{parse_rmse, verify_oracle_snapshot};

/// Exit code matching GNU `timeout(1)` when a launch exceeds its budget.
pub const TIMEOUT_EXIT_CODE: i32 = 124;

const WAIT_POLL_STEP: Duration = Duration::from_millis(10);
const TIMEOUT_KILL_GRACE: Duration = Duration::from_secs(5);
const SCALED_BACKSTOP_GRACE: Duration = Duration::from_secs(15);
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
    /// Godot executable or run-root command construction failure.
    Godot(GodotError),
    /// Xvfb or display allocation/readiness failure.
    Display {
        message: String,
        log: Option<PathBuf>,
    },
    /// Oracle frame preparation or regeneration failure.
    Oracle(String),
    /// Per-group launch setup or subprocess spawn failure.
    Launch { group: String, message: String },
    /// Comparison backend execution failure.
    Compare(String),
    /// Exit-leak scanner execution or log read failure.
    ExitLeak(String),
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
            | Self::ExitLeak(message)
            | Self::Interrupted(message) => formatter.write_str(message),
            Self::Godot(error) => write!(formatter, "{error}"),
            Self::Display { message, .. } => formatter.write_str(message),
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

impl From<GodotError> for ExecutionError {
    fn from(error: GodotError) -> Self {
        Self::Godot(error)
    }
}

impl From<ExecutionError> for String {
    fn from(error: ExecutionError) -> Self {
        error.to_string()
    }
}

/// How launch timeouts are enforced for each Godot capture group.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LaunchTimeout {
    /// Prepend `["timeout", "<N>s"]` via
    /// [`LaunchGroup::godot_command_options`] (`capture_timeout_s(last_tick)`)
    /// with a Rust-side backstop grace window.
    #[default]
    Scaled,
    /// Enforce `Duration::from_secs(group.timeout_s())` directly in Rust
    /// without invoking the external `timeout` binary.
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

/// How Godot's exit logs are checked for leak reports (`#123`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ExitLeakBackend {
    /// Run [`psiv_exit_leaks::logged_exit_leaks`] directly in-process.
    #[default]
    InProcess,
    /// Spawn an external `psiv-exit-leaks` executable over `[run_log, godot_log]`.
    Command(PathBuf),
}

/// Observed output for one pair captured inside a [`LaunchGroup`].
#[derive(Debug, Clone, PartialEq)]
pub struct PairCapture {
    pub shot: PathBuf,
    pub godot_exit: i32,
    pub timed_out: bool,
    pub seconds: f64,
    pub group: String,
    pub run_log: PathBuf,
    pub godot_log: PathBuf,
}

/// Observed output of one completed Godot launch group.
#[derive(Debug, Clone, PartialEq)]
pub struct GroupLaunchOutput {
    pub group: String,
    pub shots: BTreeMap<String, PathBuf>,
    pub godot_exit: i32,
    pub timed_out: bool,
    pub seconds: f64,
    pub run_log: PathBuf,
    pub godot_log: PathBuf,
}

impl GroupLaunchOutput {
    /// Fan out this launch's shared exit code, timing, and logs across its pairs.
    #[must_use]
    pub fn into_pair_captures(self) -> BTreeMap<String, PairCapture> {
        let Self {
            group,
            shots,
            godot_exit,
            timed_out,
            seconds,
            run_log,
            godot_log,
        } = self;
        shots
            .into_iter()
            .map(|(pair, shot)| {
                (
                    pair,
                    PairCapture {
                        shot,
                        godot_exit,
                        timed_out,
                        seconds,
                        group: group.clone(),
                        run_log: run_log.clone(),
                        godot_log: godot_log.clone(),
                    },
                )
            })
            .collect()
    }
}

/// Borrowed inputs required to execute one isolated [`LaunchGroup`].
pub struct LaunchRequest<'a> {
    pub group: &'a LaunchGroup,
    pub run_root: &'a RunRoot,
    pub godot: &'a GodotExecutable,
    pub flags: &'a CertifyFlags,
    pub receipt: &'a Path,
    pub display: &'a str,
    pub project: &'a Path,
    pub inherited_env: &'a BTreeMap<String, String>,
    pub timeout: LaunchTimeout,
}

/// Execute one [`LaunchGroup`] in an isolated run-root project with a fresh
/// empty save directory, written schedule JSON, neutralized environment, and
/// bounded timeout.
pub fn capture_launch_group(
    request: &LaunchRequest<'_>,
) -> Result<GroupLaunchOutput, ExecutionError> {
    capture_launch_group_cancellable(request, None)
}

/// Execute one [`LaunchGroup`] while cooperatively polling `cancel`; if
/// `cancel` trips mid-launch, terminates the Godot process subtree and returns
/// [`ExecutionError::Interrupted`].
pub fn capture_launch_group_cancellable(
    request: &LaunchRequest<'_>,
    cancel: Option<&AtomicBool>,
) -> Result<GroupLaunchOutput, ExecutionError> {
    capture_launch_group_with_cancel(request, CancelFlags::single(cancel))
}

pub(crate) fn capture_launch_group_with_cancel(
    request: &LaunchRequest<'_>,
    cancel: CancelFlags<'_>,
) -> Result<GroupLaunchOutput, ExecutionError> {
    let group = request.group;
    if group.items.is_empty() {
        return Err(ExecutionError::Validation(format!(
            "launch group {:?} has no scheduled items",
            group.name
        )));
    }
    if cancel.is_cancelled() {
        return Err(ExecutionError::Interrupted("interrupted".to_owned()));
    }

    let abs_receipt = absolutize_path(request.receipt)?;
    fs::create_dir_all(&abs_receipt).map_err(|error| ExecutionError::Io {
        path: Some(abs_receipt.clone()),
        message: format!("cannot create receipt directory: {error}"),
    })?;

    let paths = group.paths(&abs_receipt);
    // Godot writes the scheduled files itself. A successful launch with
    // missing output must never inherit pixels or state from a previous run.
    let entries = group.schedule_entries(&abs_receipt);
    for path in entries
        .iter()
        .flat_map(|entry| [&entry.shot, &entry.state])
        .chain([&paths.godot_log, &paths.run_log, &paths.schedule])
    {
        match fs::symlink_metadata(path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(ExecutionError::Io {
                    path: Some(path.clone()),
                    message: format!("cannot inspect launch output: {error}"),
                });
            }
            Ok(_) => {
                return Err(ExecutionError::Launch {
                    group: group.name.clone(),
                    message: format!("refusing to reuse launch output {}", path.display()),
                });
            }
        }
    }
    let schedule = group
        .schedule_bytes(&abs_receipt)
        .map_err(ExecutionError::Validation)?;
    File::create_new(&paths.schedule)
        .and_then(|mut file| file.write_all(&schedule))
        .map_err(|error| ExecutionError::Io {
            path: Some(paths.schedule.clone()),
            message: format!("cannot write capture schedule: {error}"),
        })?;

    prepare_fresh_saves_dir(&paths.saves, &group.name)?;

    let runtime_pack = request
        .project
        .parent()
        .unwrap_or(&request.run_root.root)
        .join(RUN_ROOT_PACK);
    let full_env = build_launch_env(
        request.inherited_env,
        &group.env,
        request.display,
        &paths.saves,
        &paths.schedule,
        &runtime_pack,
    )
    .map_err(ExecutionError::Validation)?;

    let (options, rust_deadline) = match request.timeout {
        LaunchTimeout::Scaled => (
            group
                .godot_command_options(&abs_receipt, request.flags, Some(request.project))
                .map_err(ExecutionError::Validation)?,
            Duration::from_secs(group.timeout_s()).saturating_add(SCALED_BACKSTOP_GRACE),
        ),
        LaunchTimeout::ScaledInProcess => (
            GodotCommandOptions::new()
                .with_args(
                    group
                        .godot_args(&abs_receipt, request.flags)
                        .map_err(ExecutionError::Validation)?,
                )
                .with_project(request.project),
            Duration::from_secs(group.timeout_s()),
        ),
        LaunchTimeout::Fixed(duration) => (
            GodotCommandOptions::new()
                .with_args(
                    group
                        .godot_args(&abs_receipt, request.flags)
                        .map_err(ExecutionError::Validation)?,
                )
                .with_project(request.project),
            duration,
        ),
    };

    let godot_cmd = godot_command_for(request.run_root, request.godot.clone(), &options)?;
    let run_stdout = File::create_new(&paths.run_log).map_err(|error| ExecutionError::Io {
        path: Some(paths.run_log.clone()),
        message: format!("cannot create launch run log: {error}"),
    })?;
    let run_stderr = run_stdout.try_clone().map_err(|error| ExecutionError::Io {
        path: Some(paths.run_log.clone()),
        message: format!("cannot duplicate launch run log handle: {error}"),
    })?;

    let mut cmd = godot_cmd.to_std_command();
    cmd.env_clear()
        .envs(&full_env)
        .stdin(Stdio::null())
        .stdout(Stdio::from(run_stdout))
        .stderr(Stdio::from(run_stderr));
    if request.godot.path().is_absolute() && request.project.is_dir() {
        cmd.current_dir(request.project);
    }

    if cancel.is_cancelled() {
        return Err(ExecutionError::Interrupted("interrupted".to_owned()));
    }
    let started = Instant::now();
    let mut child = spawn_retrying_etxtbsy(&mut cmd).map_err(|error| ExecutionError::Launch {
        group: group.name.clone(),
        message: format!(
            "cannot start {}: {error}",
            Path::new(godot_cmd.program()).display()
        ),
    })?;
    let (godot_exit, mut timed_out) =
        match wait_cancellable_flags(&mut child, Some(rust_deadline), cancel, || true).map_err(
            |error| ExecutionError::Launch {
                group: group.name.clone(),
                message: format!("failed waiting for capture process: {error}"),
            },
        )? {
            WaitOutcome::Exited(code) => (code, false),
            WaitOutcome::TimedOut => (TIMEOUT_EXIT_CODE, true),
            WaitOutcome::Interrupted => {
                return Err(ExecutionError::Interrupted("interrupted".to_owned()));
            }
        };
    if !timed_out
        && matches!(request.timeout, LaunchTimeout::Scaled)
        && godot_exit == TIMEOUT_EXIT_CODE
    {
        timed_out = true;
    }

    let shots = group
        .items
        .iter()
        .zip(entries)
        .map(|(item, entry)| (item.pair.clone(), entry.shot))
        .collect();

    Ok(GroupLaunchOutput {
        group: group.name.clone(),
        shots,
        godot_exit,
        timed_out,
        seconds: round_tenths(started.elapsed()),
        run_log: paths.run_log,
        godot_log: paths.godot_log,
    })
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

// A cancelled certification group evaluates already captured results with
// no cancel flag. Preserve those completed rows. For an active command a
// stop during a read takes precedence over any partial result or I/O error.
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
    // The pinned bytes are the authority even when checking another
    // comparison executable. An external zero cannot establish parity.
    let reference = psiv_compare::compare(&shot_bytes, &oracle_bytes, compare_region);
    let (rmse, report) = match backend {
        CompareBackend::InProcess => match reference {
            Ok(result) => (Some(result.metric()), result.to_string()),
            Err(error) => (None, format!("presentation-rmse: error: {error}")),
        },
        CompareBackend::Command(binary) => {
            // The external protocol takes paths. Check the snapshots again
            // before accepting its output so a replacement fails this pair.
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

/// Check Godot's launch logs for exit-leak reports (`#123`) using `backend`.
///
/// Missing log files are skipped, while unreadable logs or failing external
/// scanner invocations fail closed with [`ExecutionError::ExitLeak`].
pub fn scan_exit_leaks(
    backend: &ExitLeakBackend,
    run_log: &Path,
    godot_log: &Path,
) -> Result<Vec<String>, ExecutionError> {
    scan_exit_leaks_cancellable(backend, run_log, godot_log, None)
}

pub(crate) fn scan_exit_leaks_cancellable(
    backend: &ExitLeakBackend,
    run_log: &Path,
    godot_log: &Path,
    cancel: Option<&AtomicBool>,
) -> Result<Vec<String>, ExecutionError> {
    let observed = check_evidence(cancel, "exit-leak scan", |scan| {
        psiv_exit_leaks::logged_exit_leaks_with(&[run_log, godot_log], |path| {
            scan.read_regular_input(path)
        })
        .map_err(|error| ExecutionError::ExitLeak(format!("psiv-exit-leaks: {error}")))
    })?;
    match backend {
        ExitLeakBackend::InProcess => Ok(observed),
        ExitLeakBackend::Command(binary) => {
            let (stdout, stderr, code) = run_verdict_command(
                Command::new(binary).arg(run_log).arg(godot_log),
                "exit-leak scan",
                ExecutionError::ExitLeak,
                cancel,
                VERDICT_COMMAND_TIMEOUT,
            )?;
            match code {
                0 if stdout.trim().is_empty() => Ok(observed),
                0 | 1 if !stdout.trim().is_empty() => {
                    Ok(stdout.lines().map(str::to_owned).collect())
                }
                _ => Err(ExecutionError::ExitLeak(format!(
                    "psiv-exit-leaks exit {code}: {}",
                    stderr.trim()
                ))),
            }
        }
    }
}

fn prepare_fresh_saves_dir(saves: &Path, group: &str) -> Result<(), ExecutionError> {
    match fs::symlink_metadata(saves) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => fs::create_dir_all(saves)
            .map_err(|create_err| ExecutionError::Io {
                path: Some(saves.to_path_buf()),
                message: format!("cannot create save directory: {create_err}"),
            }),
        Err(error) => Err(ExecutionError::Io {
            path: Some(saves.to_path_buf()),
            message: format!("cannot inspect save directory: {error}"),
        }),
        Ok(meta) if meta.is_dir() => {
            let mut entries = fs::read_dir(saves).map_err(|error| ExecutionError::Io {
                path: Some(saves.to_path_buf()),
                message: format!("cannot inspect save directory: {error}"),
            })?;
            if entries.next().is_some() {
                return Err(ExecutionError::Launch {
                    group: group.to_owned(),
                    message: format!(
                        "save directory {} is not empty; certification launches require fresh saves",
                        saves.display()
                    ),
                });
            }
            Ok(())
        }
        Ok(_) => Err(ExecutionError::Launch {
            group: group.to_owned(),
            message: format!(
                "save path {} exists and is not a directory",
                saves.display()
            ),
        }),
    }
}

fn absolutize_path(path: &Path) -> Result<PathBuf, ExecutionError> {
    if path.is_absolute() {
        return Ok(path.to_path_buf());
    }
    std::env::current_dir()
        .map(|cwd| cwd.join(path))
        .map_err(|error| ExecutionError::Io {
            path: Some(path.to_path_buf()),
            message: format!("cannot resolve working directory: {error}"),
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

/// Apply the same deadline to both helpers, including the wait for EOF. A
/// grandchild can inherit the pipes and keep them open after the helper exits.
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
