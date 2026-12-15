//! Multi-worker certification execution, oracle preparation, and verdict
//! assembly over a [`super::CertificationPlan`].
//!
//! Coordinates sequential oracle frame checks/regeneration, caller-thread
//! display acquisition, longest-first multi-worker launch scheduling with
//! exclusive `(display, project)` ownership per worker, fail-fast cancellation
//! with partial-capture preservation, physical output hashing, comparison, and
//! per-launch exit-leak scanning. CLI parsing, heavy-lock admission, receipt
//! writing, and build orchestration remain in the caller.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use crate::godot::GodotExecutable;
use crate::run_root::RunRoot;

use super::CertificationPlan;
use super::display::{
    CANCEL_TERMINATE_GRACE, DisplayLease, DisplayMode, DisplayProvider, ModeDisplayProvider,
    acquire_displays_with, release_leases,
};
use super::flags::CertifyFlags;
use super::runner::{
    CancelFlags, CaptureComparison, CompareBackend, ExecutionError, ExitLeakBackend,
    GroupLaunchOutput, LaunchRequest, LaunchTimeout, OracleBackend, PairCapture,
    capture_launch_group_with_cancel, compare_capture_cancellable,
    regenerate_oracle_with_command_cancellable, round_tenths, scan_exit_leaks_cancellable,
};
use super::schedule::{CaptureTask, LaunchGroup, group_tasks, resolve_held_workers};
use super::types::{Pair, Recipe};
use super::verify::{
    CapturedPair, PairCaptureReport, PairVerdict, evaluate_pair, resolve_oracle_frame,
};

/// Result of running a batch of [`LaunchGroup`]s across worker threads.
#[derive(Debug, Clone, PartialEq)]
pub struct CaptureRunResult {
    /// Finished captures keyed by pair name (includes completed captures even
    /// when a later launch failed or cancellation stopped queued launches).
    pub captures: BTreeMap<String, PairCapture>,
    /// Effective worker count actually started (`<= groups.len()`).
    pub workers: usize,
    /// Wall-clock duration of the capture phase, rounded to 0.1 s.
    pub capture_s: f64,
    /// First worker failure or external interruption message, if any.
    pub interrupted: Option<String>,
}

/// Prepared oracle-frame state for one [`Pair`] in table order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedPair<'a> {
    pub pair: &'a Pair<'a>,
    pub oracle_path: Option<PathBuf>,
    pub oracle_error: Option<String>,
}

/// Typed configuration for executing a [`CertificationPlan`] with
/// [`execute_plan`] or [`execute_plan_with_oracle`].
#[derive(Debug, Clone)]
pub struct ExecutionConfig {
    /// Repository root used to resolve relative oracle frame paths and run the
    /// oracle host binary.
    pub repo_root: PathBuf,
    /// Directory receiving per-launch schedules, fresh save dirs, logs, and shots.
    pub receipt_dir: PathBuf,
    /// Admitted worker count (already checked against heavy-lock Godot slots).
    pub workers: usize,
    /// Xvfb or caller-configured X11 displays.
    pub display: DisplayMode,
    /// Oracle regeneration backend for missing recipe-backed frames.
    pub oracle: OracleBackend,
    /// PNG comparison backend (`InProcess` `psiv_compare` by default).
    pub compare: CompareBackend,
    /// Exit-leak scanner backend (`InProcess` `psiv_exit_leaks` by default).
    pub exit_leaks: ExitLeakBackend,
    /// Launch timeout enforcement policy (`Scaled` by default).
    pub launch_timeout: LaunchTimeout,
    /// Caller environment snapshot neutralized by [`super::build_launch_env`].
    pub inherited_env: BTreeMap<String, String>,
    /// Optional external cancellation flag (for example a SIGINT/SIGTERM hook).
    pub cancel: Option<Arc<AtomicBool>>,
}

impl ExecutionConfig {
    /// Construct a default configuration using Xvfb from `flags`, in-process
    /// comparison and exit-leak checks, scaled timeouts and an empty environment.
    /// The caller supplies one validated snapshot with [`Self::with_inherited_env`].
    #[must_use]
    pub fn new(
        repo_root: impl Into<PathBuf>,
        receipt_dir: impl Into<PathBuf>,
        workers: usize,
        flags: &CertifyFlags,
    ) -> Self {
        Self {
            repo_root: repo_root.into(),
            receipt_dir: receipt_dir.into(),
            workers,
            display: DisplayMode::xvfb(flags),
            oracle: OracleBackend::VerifyOnly,
            compare: CompareBackend::InProcess,
            exit_leaks: ExitLeakBackend::InProcess,
            launch_timeout: LaunchTimeout::Scaled,
            inherited_env: BTreeMap::new(),
            cancel: None,
        }
    }

    /// Override the display mode (Xvfb config or configured displays).
    #[must_use]
    pub fn with_display(mut self, display: DisplayMode) -> Self {
        self.display = display;
        self
    }

    /// Override the oracle regeneration backend.
    #[must_use]
    pub fn with_oracle(mut self, oracle: OracleBackend) -> Self {
        self.oracle = oracle;
        self
    }

    /// Override the PNG comparison backend.
    #[must_use]
    pub fn with_compare(mut self, compare: CompareBackend) -> Self {
        self.compare = compare;
        self
    }

    /// Override the exit-leak scanning backend.
    #[must_use]
    pub fn with_exit_leaks(mut self, exit_leaks: ExitLeakBackend) -> Self {
        self.exit_leaks = exit_leaks;
        self
    }

    /// Override the per-launch timeout policy.
    #[must_use]
    pub fn with_launch_timeout(mut self, launch_timeout: LaunchTimeout) -> Self {
        self.launch_timeout = launch_timeout;
        self
    }

    /// Supply the capture environment after resolving OS-native executable paths.
    #[must_use]
    pub fn with_inherited_env(mut self, inherited_env: BTreeMap<String, String>) -> Self {
        self.inherited_env = inherited_env;
        self
    }

    /// Attach a cooperative cancellation flag for preparation, captures, and evaluation.
    #[must_use]
    pub fn with_cancel(mut self, cancel: Arc<AtomicBool>) -> Self {
        self.cancel = Some(cancel);
        self
    }
}

/// Complete typed result of running a [`CertificationPlan`], ready for the
/// parent CLI to serialize into `certify.json` and decide the exit code.
#[derive(Debug, Clone, PartialEq)]
pub struct ExecutionOutcome {
    /// Final per-pair verdicts in plan table order.
    pub verdicts: Vec<PairVerdict>,
    /// Launch count in the input [`CertificationPlan`].
    pub planned_launches: usize,
    /// Launch count actually scheduled after oracle preparation.
    pub executed_launches: usize,
    /// Effective capture worker count started.
    pub workers: usize,
    /// Oracle preparation duration rounded to 0.1 s.
    pub oracle_s: f64,
    /// Capture phase duration rounded to 0.1 s.
    pub capture_s: f64,
    /// Number of scheduled pairs whose capture launch finished.
    pub completed_captures: usize,
    /// Number of pairs with valid oracle frames queued for capture.
    pub scheduled_captures: usize,
    /// Interruption or launch transport error, if execution stopped early.
    pub interrupted: Option<String>,
}

impl ExecutionOutcome {
    /// Count of pairs whose verdict passed at exact `0.000000` RMSE with no errors.
    #[must_use]
    pub fn passed_count(&self) -> usize {
        self.verdicts.iter().filter(|verdict| verdict.pass).count()
    }

    /// True only when execution was not interrupted and every selected pair passed.
    #[must_use]
    pub fn all_passed(&self) -> bool {
        self.interrupted.is_none()
            && !self.verdicts.is_empty()
            && self.passed_count() == self.verdicts.len()
    }
}

/// Run `groups` across `workers` threads in exact slice order (longest-first),
/// giving each worker exclusive ownership of one [`DisplayLease`] and one
/// project directory for its entire life.
///
/// Setup and validation errors (fewer projects than workers, zero workers with
/// non-empty groups, or display startup failures) return `Err`. Mid-run launch
/// failures or external `cancel` stop queued groups. This callback API lets
/// in-flight callbacks finish. [`execute_plan`] also stops running Godot
/// subprocesses. Both preserve finished captures in
/// [`CaptureRunResult::captures`], drop all display leases cleanly, and report
/// the reason in [`CaptureRunResult::interrupted`].
pub fn run_capture_groups_with<D, F>(
    groups: &[LaunchGroup],
    workers: usize,
    projects: &[PathBuf],
    receipt: &Path,
    display_provider: &mut D,
    cancel: Option<&AtomicBool>,
    take: F,
) -> Result<CaptureRunResult, ExecutionError>
where
    D: DisplayProvider + ?Sized,
    F: Fn(&LaunchGroup, &DisplayLease, &Path) -> Result<GroupLaunchOutput, ExecutionError> + Sync,
{
    run_capture_groups_cancellable(
        groups,
        workers,
        projects,
        receipt,
        display_provider,
        cancel,
        |group, lease, project, _pool_cancel| take(group, lease, project),
    )
}

fn run_capture_groups_cancellable<D, F>(
    groups: &[LaunchGroup],
    workers: usize,
    projects: &[PathBuf],
    receipt: &Path,
    display_provider: &mut D,
    cancel: Option<&AtomicBool>,
    take: F,
) -> Result<CaptureRunResult, ExecutionError>
where
    D: DisplayProvider + ?Sized,
    F: Fn(
            &LaunchGroup,
            &DisplayLease,
            &Path,
            CancelFlags<'_>,
        ) -> Result<GroupLaunchOutput, ExecutionError>
        + Sync,
{
    if groups.is_empty() {
        return Ok(CaptureRunResult {
            captures: BTreeMap::new(),
            workers: 0,
            capture_s: 0.0,
            interrupted: None,
        });
    }

    let effective_workers = resolve_held_workers(workers, groups.len(), workers, projects.len())
        .map_err(ExecutionError::Validation)?;

    if cancel.is_some_and(|flag| flag.load(Ordering::Acquire)) {
        return Ok(CaptureRunResult {
            captures: BTreeMap::new(),
            workers: 0,
            capture_s: 0.0,
            interrupted: Some("cancelled before capture started".to_owned()),
        });
    }

    let started = Instant::now();
    let mut leases = match acquire_displays_with(display_provider, effective_workers, receipt) {
        Ok(leases) => leases,
        Err(ExecutionError::Interrupted(reason)) => {
            return Ok(CaptureRunResult {
                captures: BTreeMap::new(),
                workers: 0,
                capture_s: round_tenths(started.elapsed()),
                interrupted: Some(reason),
            });
        }
        Err(error) => return Err(error),
    };

    if cancel.is_some_and(|flag| flag.load(Ordering::Acquire)) {
        for lease in &mut leases {
            lease.cap_terminate_timeout(CANCEL_TERMINATE_GRACE);
        }
        release_leases(leases);
        return Ok(CaptureRunResult {
            captures: BTreeMap::new(),
            workers: effective_workers,
            capture_s: round_tenths(started.elapsed()),
            interrupted: Some("cancelled before capture started".to_owned()),
        });
    }

    let captures = Mutex::new(BTreeMap::<String, PairCapture>::new());
    let worker_contexts: Vec<(&DisplayLease, &PathBuf)> = leases
        .iter()
        .zip(projects.iter().take(effective_workers))
        .collect();
    let interrupted = run_group_pool(
        groups,
        &worker_contexts,
        cancel,
        |group, &(lease, project), pool_cancel| take(group, lease, project, pool_cancel),
        |output| {
            let mut guard = captures
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.extend(output.into_pair_captures());
        },
    );

    if interrupted.is_some() {
        for lease in &mut leases {
            lease.cap_terminate_timeout(CANCEL_TERMINATE_GRACE);
        }
    }

    release_leases(leases);

    let captures = captures
        .into_inner()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    Ok(CaptureRunResult {
        captures,
        workers: effective_workers,
        capture_s: round_tenths(started.elapsed()),
        interrupted,
    })
}

pub(crate) fn run_group_pool<W, R, F, M>(
    groups: &[LaunchGroup],
    worker_contexts: &[W],
    cancel: Option<&AtomicBool>,
    take: F,
    merge: M,
) -> Option<String>
where
    W: Sync,
    F: Fn(&LaunchGroup, &W, CancelFlags<'_>) -> Result<R, ExecutionError> + Sync,
    M: Fn(R) + Sync,
{
    let next_group = AtomicUsize::new(0);
    let stop = AtomicBool::new(false);
    let first_interruption = Mutex::new(None::<String>);
    let pool_cancel = CancelFlags::with_pool(cancel, &stop);

    std::thread::scope(|scope| {
        for context in worker_contexts {
            let next_group = &next_group;
            let stop = &stop;
            let merge = &merge;
            let first_interruption = &first_interruption;
            let take = &take;
            scope.spawn(move || {
                while !pool_cancel.is_cancelled() {
                    let index = next_group.fetch_add(1, Ordering::AcqRel);
                    if index >= groups.len() || pool_cancel.is_cancelled() {
                        break;
                    }
                    match take(&groups[index], context, pool_cancel) {
                        Ok(output) => merge(output),
                        Err(error) => {
                            // Publish the cause before siblings can observe cancellation.
                            record_interruption(first_interruption, error.to_string());
                            stop.store(true, Ordering::Release);
                            break;
                        }
                    }
                }
            });
        }
    });

    if cancel.is_some_and(|flag| flag.load(Ordering::Acquire)) {
        record_interruption(&first_interruption, "interrupted".to_owned());
    }
    first_interruption
        .into_inner()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Prepare and SHA-256-verify oracle frames for `pairs` in table order.
///
/// Missing frames with recipes invoke `regenerate`; per-pair failures are
/// recorded on the corresponding [`PreparedPair`] and omitted from the returned
/// [`CaptureTask`] list so remaining valid pairs still run.
pub fn prepare_oracle_frames_with<'a, F>(
    pairs: &'a [Pair<'a>],
    repo_root: &Path,
    receipt: &Path,
    regenerate: F,
) -> Result<(Vec<PreparedPair<'a>>, Vec<CaptureTask>, f64), ExecutionError>
where
    F: FnMut(&Recipe<'_>, &Path, &Path) -> Result<i32, String>,
{
    let (prepared, tasks, oracle_s, _) =
        prepare_oracle_frames_cancellable(pairs, repo_root, receipt, None, regenerate)?;
    Ok((prepared, tasks, oracle_s))
}

fn prepare_oracle_frames_cancellable<'a, F>(
    pairs: &'a [Pair<'a>],
    repo_root: &Path,
    receipt: &Path,
    cancel: Option<&AtomicBool>,
    mut regenerate: F,
) -> Result<(Vec<PreparedPair<'a>>, Vec<CaptureTask>, f64, bool), ExecutionError>
where
    F: FnMut(&Recipe<'_>, &Path, &Path) -> Result<i32, String>,
{
    fs::create_dir_all(receipt).map_err(|error| ExecutionError::Io {
        path: Some(receipt.to_path_buf()),
        message: format!("cannot create receipt directory: {error}"),
    })?;

    let started = Instant::now();
    let mut prepared = Vec::with_capacity(pairs.len());
    let mut tasks = Vec::with_capacity(pairs.len());
    let mut interrupted = false;

    for (index, pair) in pairs.iter().enumerate() {
        if cancel.is_some_and(|flag| flag.load(Ordering::Acquire)) {
            interrupted = true;
            for remaining in &pairs[index..] {
                prepared.push(PreparedPair {
                    pair: remaining,
                    oracle_path: None,
                    oracle_error: None,
                });
            }
            break;
        }
        let frame_path = repo_root.join(pair.oracle_frame);
        let resolved = resolve_oracle_frame(
            pair.name,
            &frame_path,
            pair.oracle_sha256,
            pair.recipe,
            receipt,
            |recipe, target, log| regenerate(recipe, target, log),
        );
        if cancel.is_some_and(|flag| flag.load(Ordering::Acquire)) {
            interrupted = true;
            match resolved {
                Ok(verified_path) => {
                    let task = CaptureTask::from_pair(pair).map_err(ExecutionError::Validation)?;
                    tasks.push(task);
                    prepared.push(PreparedPair {
                        pair,
                        oracle_path: Some(verified_path),
                        oracle_error: None,
                    });
                }
                Err(_) => {
                    prepared.push(PreparedPair {
                        pair,
                        oracle_path: None,
                        oracle_error: None,
                    });
                }
            }
            for remaining in &pairs[index + 1..] {
                prepared.push(PreparedPair {
                    pair: remaining,
                    oracle_path: None,
                    oracle_error: None,
                });
            }
            break;
        }
        match resolved {
            Ok(verified_path) => {
                let task = CaptureTask::from_pair(pair).map_err(ExecutionError::Validation)?;
                tasks.push(task);
                prepared.push(PreparedPair {
                    pair,
                    oracle_path: Some(verified_path),
                    oracle_error: None,
                });
            }
            Err(error) => {
                prepared.push(PreparedPair {
                    pair,
                    oracle_path: None,
                    oracle_error: Some(error),
                });
            }
        }
    }

    Ok((
        prepared,
        tasks,
        round_tenths(started.elapsed()),
        interrupted,
    ))
}

/// Inspect physical captures, run PNG comparisons, scan exit leaks once per
/// launch group, and evaluate final [`PairVerdict`]s in table order.
pub fn evaluate_prepared_pairs(
    prepared: &[PreparedPair<'_>],
    captures: &BTreeMap<String, PairCapture>,
    compare: &CompareBackend,
    exit_leaks: &ExitLeakBackend,
) -> Result<Vec<PairVerdict>, ExecutionError> {
    evaluate_prepared_pairs_cancellable(prepared, captures, compare, exit_leaks, None)
        .map(|(verdicts, _)| verdicts)
}

fn evaluate_prepared_pairs_cancellable(
    prepared: &[PreparedPair<'_>],
    captures: &BTreeMap<String, PairCapture>,
    compare: &CompareBackend,
    exit_leaks: &ExitLeakBackend,
    cancel: Option<&AtomicBool>,
) -> Result<(Vec<PairVerdict>, Option<String>), ExecutionError> {
    let mut leak_cache = BTreeMap::new();
    let mut verdicts = Vec::with_capacity(prepared.len());
    let mut interrupted: Option<String> = None;

    for entry in prepared {
        let mut report = PairCaptureReport {
            oracle_error: entry.oracle_error.clone(),
            captured: None,
        };
        let mut failure = None;
        if report.oracle_error.is_none()
            && let Some(captured) = captures.get(entry.pair.name)
        {
            let mut observed = CapturedPair {
                godot_exit: captured.godot_exit,
                seconds: captured.seconds,
                capture_group: captured.group.clone(),
                capture_sha256: None,
                rmse: None,
                compare: None,
                exit_leaks: Vec::new(),
            };
            let result = if let Some(reason) = &interrupted {
                Err(ExecutionError::Interrupted(reason.clone()))
            } else {
                inspect_capture(
                    entry,
                    captured,
                    compare,
                    exit_leaks,
                    cancel,
                    &mut leak_cache,
                )
            };
            match result {
                Ok((comparison, leaks)) => {
                    observed.exit_leaks = leaks;
                    if let Some(result) = comparison {
                        observed.capture_sha256 = Some(result.capture_sha256);
                        observed.rmse = result.rmse;
                        observed.compare = Some(result.report);
                    }
                }
                Err(ExecutionError::Interrupted(reason)) => {
                    failure = Some(interrupted.get_or_insert(reason).clone());
                }
                Err(ExecutionError::Oracle(reason)) => report.oracle_error = Some(reason),
                Err(
                    error @ (ExecutionError::Io { .. }
                    | ExecutionError::Compare(_)
                    | ExecutionError::ExitLeak(_)),
                ) => {
                    failure = Some(error.to_string());
                }
                Err(error) => return Err(error),
            }
            report.captured = Some(observed);
        }

        let mut verdict = evaluate_pair(entry.pair, &report).map_err(ExecutionError::Validation)?;
        if let Some(reason) = failure {
            // With no verified digest evaluate_pair already failed closed.
            // Replace the generic missing-shot message with the actual cause.
            verdict.error = Some(reason);
            verdict.exit_leaks = None;
        } else if matches!(compare, CompareBackend::Command(_))
            && verdict.error.is_none()
            && verdict.rmse.is_none()
        {
            // Keep the diagnostic in the receipt and surface it in CLI output.
            verdict.error = verdict.compare.clone();
        }
        verdicts.push(verdict);
    }
    if cancel.is_some_and(|flag| flag.load(Ordering::Acquire)) {
        interrupted.get_or_insert_with(|| "interrupted during evaluation".to_owned());
    }
    Ok((verdicts, interrupted))
}

fn inspect_capture(
    entry: &PreparedPair<'_>,
    captured: &PairCapture,
    compare: &CompareBackend,
    exit_leaks: &ExitLeakBackend,
    cancel: Option<&AtomicBool>,
    leak_cache: &mut BTreeMap<String, Result<Vec<String>, ExecutionError>>,
) -> Result<(Option<CaptureComparison>, Vec<String>), ExecutionError> {
    if cancel.is_some_and(|flag| flag.load(Ordering::Acquire)) {
        return Err(ExecutionError::Interrupted(
            "interrupted during evaluation".to_owned(),
        ));
    }
    let comparison = match fs::symlink_metadata(&captured.shot) {
        Ok(meta) if !meta.is_file() => {
            return Err(ExecutionError::Io {
                path: Some(captured.shot.clone()),
                message: "capture PNG is not a regular file".to_owned(),
            });
        }
        Ok(_) => {
            let oracle_path = entry.oracle_path.as_deref().ok_or_else(|| {
                ExecutionError::Oracle(format!(
                    "missing verified oracle path for pair {}",
                    entry.pair.name
                ))
            })?;
            Some(compare_capture_cancellable(
                compare,
                &captured.shot,
                oracle_path,
                entry.pair.oracle_sha256,
                entry.pair.region(),
                cancel,
            )?)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => {
            return Err(ExecutionError::Io {
                path: Some(captured.shot.clone()),
                message: format!("cannot inspect capture PNG: {error}"),
            });
        }
    };
    // A broken scanner must fail the entire launch, once, without preventing
    // evaluation of unrelated launches.
    let leaks = leak_cache
        .entry(captured.group.clone())
        .or_insert_with(|| {
            scan_exit_leaks_cancellable(exit_leaks, &captured.run_log, &captured.godot_log, cancel)
        })
        .clone()?;
    Ok((comparison, leaks))
}

pub(crate) struct PreparedPlanExecution<'a> {
    pub(crate) prepared: Vec<PreparedPair<'a>>,
    pub(crate) active_groups: Vec<LaunchGroup>,
    pub(crate) scheduled_captures: usize,
    pub(crate) executed_launches: usize,
    pub(crate) oracle_s: f64,
    pub(crate) oracle_interrupted: bool,
}

pub(crate) fn prepare_plan_execution<'a, F>(
    pairs: &'a [Pair<'a>],
    repo_root: &Path,
    receipt_dir: &Path,
    cancel: Option<&AtomicBool>,
    regenerate: F,
) -> Result<PreparedPlanExecution<'a>, ExecutionError>
where
    F: FnMut(&Recipe<'_>, &Path, &Path) -> Result<i32, String>,
{
    let (prepared, tasks, oracle_s, oracle_interrupted) =
        prepare_oracle_frames_cancellable(pairs, repo_root, receipt_dir, cancel, regenerate)?;
    let scheduled_captures = tasks.len();
    let active_groups = group_tasks(&tasks).map_err(ExecutionError::Validation)?;
    let executed_launches = if oracle_interrupted {
        0
    } else {
        active_groups.len()
    };
    Ok(PreparedPlanExecution {
        prepared,
        active_groups,
        scheduled_captures,
        executed_launches,
        oracle_s,
        oracle_interrupted,
    })
}

pub(crate) fn oracle_regenerator_for_backend(
    repo_root: PathBuf,
    oracle_backend: OracleBackend,
    cancel: Option<Arc<AtomicBool>>,
) -> impl FnMut(&Recipe<'_>, &Path, &Path) -> Result<i32, String> {
    move |recipe, frame_path, log_path| match &oracle_backend {
        OracleBackend::VerifyOnly => Err(format!(
            "missing oracle frame {} (oracle regeneration disabled)",
            frame_path.display()
        )),
        OracleBackend::HostCommand { binary, timeout } => {
            regenerate_oracle_with_command_cancellable(
                binary,
                &repo_root,
                *timeout,
                recipe,
                frame_path,
                log_path,
                cancel.as_deref(),
            )
        }
    }
}

/// Execute a validated [`CertificationPlan`] end to end using `config.oracle`.
pub fn execute_plan(
    plan: &CertificationPlan<'_>,
    run_root: &RunRoot,
    godot: &GodotExecutable,
    config: &ExecutionConfig,
) -> Result<ExecutionOutcome, ExecutionError> {
    let regenerate = oracle_regenerator_for_backend(
        config.repo_root.clone(),
        config.oracle.clone(),
        config.cancel.clone(),
    );
    execute_plan_with_oracle(plan, run_root, godot, config, regenerate)
}

/// Execute a validated [`CertificationPlan`] end to end with a caller-supplied
/// oracle regeneration hook (for lazy host binary provisioning or test doubles).
pub fn execute_plan_with_oracle<F>(
    plan: &CertificationPlan<'_>,
    run_root: &RunRoot,
    godot: &GodotExecutable,
    config: &ExecutionConfig,
    regenerate: F,
) -> Result<ExecutionOutcome, ExecutionError>
where
    F: FnMut(&Recipe<'_>, &Path, &Path) -> Result<i32, String>,
{
    let planned_launches = plan.groups.len();
    let planned_workers = resolve_held_workers(
        config.workers,
        planned_launches,
        config.workers,
        run_root.projects.len(),
    )
    .map_err(ExecutionError::Validation)?;

    // Validate display configuration up front before touching oracle frames.
    let mut display_provider = ModeDisplayProvider::new(config.display.clone(), planned_workers)?;
    if let Some(cancel) = &config.cancel {
        display_provider = display_provider.with_cancel(Arc::clone(cancel));
    }

    let prep = prepare_plan_execution(
        &plan.pairs,
        &config.repo_root,
        &config.receipt_dir,
        config.cancel.as_deref(),
        regenerate,
    )?;

    let capture_run = if prep.oracle_interrupted {
        CaptureRunResult {
            captures: BTreeMap::new(),
            workers: 0,
            capture_s: 0.0,
            interrupted: Some("interrupted during oracle preparation".to_owned()),
        }
    } else {
        run_capture_groups_cancellable(
            &prep.active_groups,
            config.workers,
            &run_root.projects,
            &config.receipt_dir,
            &mut display_provider,
            config.cancel.as_deref(),
            |group, lease, project, pool_cancel| {
                capture_launch_group_with_cancel(
                    &LaunchRequest {
                        group,
                        run_root,
                        godot,
                        flags: &plan.flags,
                        receipt: &config.receipt_dir,
                        display: lease.display(),
                        project,
                        inherited_env: &config.inherited_env,
                        timeout: config.launch_timeout,
                    },
                    pool_cancel,
                )
            },
        )?
    };

    let completed_captures = capture_run.captures.len();
    // After an interrupted capture, finish local checks on shots already in
    // hand. Never start a new external helper once cancellation is requested.
    let finish_locally = capture_run.interrupted.is_some()
        && matches!(config.compare, CompareBackend::InProcess)
        && matches!(config.exit_leaks, ExitLeakBackend::InProcess);
    let (verdicts, eval_interrupted) = evaluate_prepared_pairs_cancellable(
        &prep.prepared,
        &capture_run.captures,
        &config.compare,
        &config.exit_leaks,
        if finish_locally {
            None
        } else {
            config.cancel.as_deref()
        },
    )?;

    Ok(ExecutionOutcome {
        verdicts,
        planned_launches,
        executed_launches: prep.executed_launches,
        workers: capture_run.workers,
        oracle_s: prep.oracle_s,
        capture_s: capture_run.capture_s,
        completed_captures,
        scheduled_captures: prep.scheduled_captures,
        interrupted: capture_run.interrupted.or(eval_interrupted),
    })
}

fn record_interruption(slot: &Mutex<Option<String>>, message: String) {
    let mut guard = slot
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if guard.is_none() {
        *guard = Some(message);
    }
}
