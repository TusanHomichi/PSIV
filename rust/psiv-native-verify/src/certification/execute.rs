//! Shared oracle preparation, work-stealing launch pool, and execution
//! outcome types for certified Bevy presentation runs.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use super::runner::{
    CancelFlags, ExecutionError, OracleBackend, regenerate_oracle_with_command_cancellable,
    round_tenths,
};
use super::schedule::{CaptureTask, LaunchGroup, group_tasks};
use super::types::{Pair, Recipe};
use super::verify::{PairVerdict, resolve_oracle_frame};

/// Prepared oracle-frame state for one [`Pair`] in table order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedPair<'a> {
    pub pair: &'a Pair<'a>,
    pub oracle_path: Option<PathBuf>,
    pub oracle_error: Option<String>,
}

/// Aggregate result of executing a [`super::CertificationPlan`].
#[derive(Debug, Clone, PartialEq)]
pub struct ExecutionOutcome {
    pub verdicts: Vec<PairVerdict>,
    pub planned_launches: usize,
    pub executed_launches: usize,
    pub workers: usize,
    pub oracle_s: f64,
    pub capture_s: f64,
    pub completed_captures: usize,
    pub scheduled_captures: usize,
    pub interrupted: Option<String>,
}

impl ExecutionOutcome {
    #[must_use]
    pub fn passed_count(&self) -> usize {
        self.verdicts.iter().filter(|verdict| verdict.pass).count()
    }

    #[must_use]
    pub fn failed_count(&self) -> usize {
        self.verdicts.len().saturating_sub(self.passed_count())
    }

    #[must_use]
    pub fn all_passed(&self) -> bool {
        self.interrupted.is_none()
            && !self.verdicts.is_empty()
            && self.passed_count() == self.verdicts.len()
    }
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

fn record_interruption(slot: &Mutex<Option<String>>, message: String) {
    let mut guard = slot
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if guard.is_none() {
        *guard = Some(message);
    }
}
