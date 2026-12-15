//! Multi-worker execution, comparison, and CLI orchestration for the opt-in
//! headless Bevy capture backend (`#885`, `#887`).
//!
//! Reuses the shared oracle preparation, launch-group work-stealing pool,
//! PNG comparison + oracle pin checks, `psiv-gate` admission and signal
//! supervision, `PR_SET_PDEATHSIG` exec trampoline, and atomic `certify.json`
//! receipt publication without touching Godot or Xvfb.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use crate::run_root::sha256_file;
use crate::tape::evidence::pack_fingerprint;

use super::CertificationPlan;
use super::admission::require_executable_path;
use super::bevy::{
    BEVY_LIVE_PLANES_PATH, BevyAdapterReceipt, BevyGroupLaunchOutput, BevyGroupProvenance,
    BevyLaunchRequest, BevyPairCapture, BevyReceiptProvenance, CaptureBackendKind, ReceiptClaim,
    capture_bevy_launch_group_with_supervision, receipt_directory, resolve_bevy_host,
    resolve_runtime_pack, validate_launch,
};
use super::cli::OracleOption;
use super::execute::{
    ExecutionOutcome, PreparedPair, oracle_regenerator_for_backend, prepare_plan_execution,
    run_group_pool,
};
use super::orchestrate::{
    CertifyFinishContext, LockedCaptureContext, ReceiptTarget, emit_line, finish_certify_run,
    interrupted_outcome, make_oracle_regenerator, reap_descendants, refuse, stopped_signal,
    validate_common_backends,
};
use super::runner::{
    CancelFlags, CompareBackend, ExecutionError, LaunchTimeout, OracleBackend,
    compare_capture_cancellable, round_tenths,
};
use super::schedule::LaunchGroup;
use super::types::Recipe;
use super::verify::{BevyCapturedPair, BevyPairCaptureReport, PairVerdict, evaluate_bevy_pair};

/// Result of running a batch of Bevy [`LaunchGroup`]s across worker threads.
#[derive(Debug, Clone, PartialEq)]
pub struct BevyCaptureRunResult {
    pub captures: BTreeMap<String, BevyPairCapture>,
    pub group_provenance: BTreeMap<String, BevyGroupProvenance>,
    pub workers: usize,
    pub capture_s: f64,
    pub interrupted: Option<String>,
}

/// Typed configuration for executing a [`CertificationPlan`] against a prebuilt
/// headless Bevy capture host.
#[derive(Debug, Clone)]
pub struct BevyExecutionConfig {
    pub repo_root: PathBuf,
    pub receipt_dir: PathBuf,
    pub bevy_host: PathBuf,
    pub runtime_pack: PathBuf,
    pub workers: usize,
    pub oracle: OracleBackend,
    pub compare: CompareBackend,
    pub launch_timeout: LaunchTimeout,
    pub inherited_env: BTreeMap<String, String>,
    pub pdeathsig_trampoline: Option<PathBuf>,
    pub cancel: Option<Arc<AtomicBool>>,
}

impl BevyExecutionConfig {
    #[must_use]
    pub fn new(
        repo_root: impl Into<PathBuf>,
        receipt_dir: impl Into<PathBuf>,
        bevy_host: impl Into<PathBuf>,
        runtime_pack: impl Into<PathBuf>,
        workers: usize,
    ) -> Self {
        Self {
            repo_root: repo_root.into(),
            receipt_dir: receipt_dir.into(),
            bevy_host: bevy_host.into(),
            runtime_pack: runtime_pack.into(),
            workers,
            oracle: OracleBackend::VerifyOnly,
            compare: CompareBackend::InProcess,
            launch_timeout: LaunchTimeout::ScaledInProcess,
            inherited_env: BTreeMap::new(),
            pdeathsig_trampoline: None,
            cancel: None,
        }
    }

    #[must_use]
    pub fn with_oracle(mut self, oracle: OracleBackend) -> Self {
        self.oracle = oracle;
        self
    }

    #[must_use]
    pub fn with_compare(mut self, compare: CompareBackend) -> Self {
        self.compare = compare;
        self
    }

    #[must_use]
    pub fn with_launch_timeout(mut self, launch_timeout: LaunchTimeout) -> Self {
        self.launch_timeout = launch_timeout;
        self
    }

    #[must_use]
    pub fn with_inherited_env(mut self, inherited_env: BTreeMap<String, String>) -> Self {
        self.inherited_env = inherited_env;
        self
    }

    /// Arm Bevy capture host launches with this binary's Linux
    /// `PR_SET_PDEATHSIG(SIGTERM)` exec trampoline (`__exec-pdeathsig`).
    /// When the process also installed gate supervision, it owns its child
    /// tree and drains it before the final evidence check.
    #[must_use]
    pub fn with_pdeathsig_trampoline(mut self, trampoline: impl Into<PathBuf>) -> Self {
        self.pdeathsig_trampoline = Some(trampoline.into());
        self
    }

    #[must_use]
    pub fn with_cancel(mut self, cancel: Arc<AtomicBool>) -> Self {
        self.cancel = Some(cancel);
        self
    }
}

/// Complete typed result of running a [`CertificationPlan`] on the Bevy backend.
#[derive(Debug, Clone, PartialEq)]
pub struct BevyExecutionOutcome {
    pub outcome: ExecutionOutcome,
    pub group_provenance: BTreeMap<String, BevyGroupProvenance>,
}

impl BevyExecutionOutcome {
    /// Common validated software-Vulkan adapter when every validated group
    /// reported the same adapter.
    #[must_use]
    pub fn shared_adapter(&self) -> Option<BevyAdapterReceipt> {
        common_adapter(&self.group_provenance).cloned()
    }
}

fn common_adapter(groups: &BTreeMap<String, BevyGroupProvenance>) -> Option<&BevyAdapterReceipt> {
    let mut adapters = groups.values().map(|group| &group.adapter);
    let first = adapters.next()?;
    adapters.all(|adapter| adapter == first).then_some(first)
}

/// Run Bevy `groups` across `workers` threads using the shared work-stealing
/// pool, fail-fast cancellation, and partial-capture preservation.
pub fn run_bevy_capture_groups_with<F>(
    groups: &[LaunchGroup],
    workers: usize,
    cancel: Option<&AtomicBool>,
    take: F,
) -> Result<BevyCaptureRunResult, ExecutionError>
where
    F: Fn(&LaunchGroup) -> Result<BevyGroupLaunchOutput, ExecutionError> + Sync,
{
    run_bevy_capture_groups_cancellable(groups, workers, cancel, |group, _pool_cancel| take(group))
}

fn run_bevy_capture_groups_cancellable<F>(
    groups: &[LaunchGroup],
    workers: usize,
    cancel: Option<&AtomicBool>,
    take: F,
) -> Result<BevyCaptureRunResult, ExecutionError>
where
    F: Fn(&LaunchGroup, CancelFlags<'_>) -> Result<BevyGroupLaunchOutput, ExecutionError> + Sync,
{
    if groups.is_empty() {
        return Ok(BevyCaptureRunResult {
            captures: BTreeMap::new(),
            group_provenance: BTreeMap::new(),
            workers: 0,
            capture_s: 0.0,
            interrupted: None,
        });
    }
    if workers == 0 {
        return Err(ExecutionError::Validation(
            "planned workers must be at least 1 when launches exist".to_owned(),
        ));
    }
    if cancel.is_some_and(|flag| flag.load(Ordering::Acquire)) {
        return Ok(BevyCaptureRunResult {
            captures: BTreeMap::new(),
            group_provenance: BTreeMap::new(),
            workers: 0,
            capture_s: 0.0,
            interrupted: Some("cancelled before capture started".to_owned()),
        });
    }

    let effective_workers = workers.min(groups.len());
    let started = Instant::now();
    let captures = Mutex::new(BTreeMap::<String, BevyPairCapture>::new());
    let group_provenance = Mutex::new(BTreeMap::<String, BevyGroupProvenance>::new());
    let slots = vec![(); effective_workers];

    let interrupted = run_group_pool(
        groups,
        &slots,
        cancel,
        |group, (), pool_cancel| take(group, pool_cancel),
        |output| {
            if let (Some(adapter), Some(readbacks), Some(evidence_sha256)) =
                (output.adapter, output.readbacks, output.evidence_sha256)
            {
                let mut prov = group_provenance
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                prov.insert(
                    output.group.clone(),
                    BevyGroupProvenance {
                        adapter,
                        readbacks,
                        receipt: output.host_receipt.clone(),
                        evidence_sha256,
                    },
                );
            }
            let mut guard = captures
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.extend(output.captures);
        },
    );

    let mut captures = captures
        .into_inner()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let group_provenance = group_provenance
        .into_inner()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if !group_provenance.is_empty() && common_adapter(&group_provenance).is_none() {
        for capture in captures.values_mut() {
            capture
                .host_error
                .get_or_insert_with(|| "Bevy adapter changed between capture groups".into());
        }
    }
    Ok(BevyCaptureRunResult {
        captures,
        group_provenance,
        workers: effective_workers,
        capture_s: round_tenths(started.elapsed()),
        interrupted,
    })
}

fn format_bevy_compare_report(compare: &CompareBackend, report: String) -> String {
    if matches!(compare, CompareBackend::InProcess)
        && let Some(rest) = report.strip_prefix("godot=")
    {
        return format!("bevy={rest}");
    }
    report
}

/// Compare validated Bevy captures against pinned oracle frames over each pair's
/// exact certified region and assemble [`PairVerdict`]s in table order.
///
/// Pair-level capture I/O or comparison errors are recorded on that pair's
/// verdict so remaining pairs and `certify.json` are never discarded.
pub fn evaluate_bevy_prepared_pairs(
    prepared: &[PreparedPair<'_>],
    captures: &BTreeMap<String, BevyPairCapture>,
    compare: &CompareBackend,
) -> Result<Vec<PairVerdict>, ExecutionError> {
    let (verdicts, _) =
        evaluate_bevy_prepared_pairs_cancellable(prepared, captures, compare, None, false)?;
    Ok(verdicts)
}

fn evaluate_bevy_prepared_pairs_cancellable(
    prepared: &[PreparedPair<'_>],
    captures: &BTreeMap<String, BevyPairCapture>,
    compare: &CompareBackend,
    cancel: Option<&AtomicBool>,
    already_interrupted: bool,
) -> Result<(Vec<PairVerdict>, Option<String>), ExecutionError> {
    let mut verdicts = Vec::with_capacity(prepared.len());
    let mut eval_interrupted: Option<String> = None;

    for entry in prepared {
        let report = if let Some(oracle_error) = &entry.oracle_error {
            BevyPairCaptureReport {
                oracle_error: Some(oracle_error.clone()),
                captured: None,
            }
        } else if let Some(captured) = captures.get(entry.pair.name) {
            let failed_capture = |reason: String| BevyPairCaptureReport {
                oracle_error: None,
                captured: Some(BevyCapturedPair {
                    host_exit: captured.host_exit,
                    seconds: captured.seconds,
                    capture_group: captured.group.clone(),
                    capture_sha256: None,
                    rgb_sha256: None,
                    rmse: None,
                    compare: None,
                    host_error: Some(reason),
                }),
            };
            let cancel_now = eval_interrupted.is_some()
                || (cancel.is_some_and(|flag| flag.load(Ordering::Acquire))
                    && (!already_interrupted || matches!(compare, CompareBackend::Command(_))));
            if cancel_now {
                let reason = eval_interrupted
                    .get_or_insert_with(|| "interrupted during comparison".to_owned())
                    .clone();
                failed_capture(reason)
            } else if let Some(host_error) = &captured.host_error {
                failed_capture(host_error.clone())
            } else if let Err(error) = crate::run_root::require_regular_non_symlink_file(
                &captured.shot,
                "capture shot artifact",
            ) {
                failed_capture(error)
            } else {
                let oracle_path = entry.oracle_path.as_deref().ok_or_else(|| {
                    ExecutionError::Oracle(format!(
                        "missing verified oracle path for pair {}",
                        entry.pair.name
                    ))
                })?;
                let eval_cancel =
                    if already_interrupted && matches!(compare, CompareBackend::InProcess) {
                        None
                    } else {
                        cancel
                    };
                match compare_capture_cancellable(
                    compare,
                    &captured.shot,
                    oracle_path,
                    entry.pair.oracle_sha256,
                    entry.pair.region(),
                    eval_cancel,
                ) {
                    Err(ExecutionError::Oracle(error)) => BevyPairCaptureReport {
                        oracle_error: Some(error),
                        captured: None,
                    },
                    Err(ExecutionError::Interrupted(reason)) => {
                        let recorded = eval_interrupted.get_or_insert(reason).clone();
                        failed_capture(recorded)
                    }
                    Err(error @ ExecutionError::Validation(_)) => return Err(error),
                    Err(error) => failed_capture(error.to_string()),
                    Ok(result) => {
                        let unchanged = captured
                            .shot_file_sha256
                            .as_deref()
                            .is_some_and(|pinned| pinned == result.capture_sha256);
                        if !unchanged {
                            failed_capture(
                                "capture shot changed between Bevy receipt validation and comparison"
                                    .to_owned(),
                            )
                        } else {
                            BevyPairCaptureReport {
                                oracle_error: None,
                                captured: Some(BevyCapturedPair {
                                    host_exit: captured.host_exit,
                                    seconds: captured.seconds,
                                    capture_group: captured.group.clone(),
                                    capture_sha256: Some(result.capture_sha256),
                                    rgb_sha256: captured.rgb_sha256.clone(),
                                    rmse: result.rmse,
                                    compare: Some(format_bevy_compare_report(
                                        compare,
                                        result.report,
                                    )),
                                    host_error: None,
                                }),
                            }
                        }
                    }
                }
            }
        } else {
            BevyPairCaptureReport {
                oracle_error: None,
                captured: None,
            }
        };

        let verdict =
            evaluate_bevy_pair(entry.pair, &report).map_err(ExecutionError::Validation)?;
        verdicts.push(verdict);
    }

    Ok((verdicts, eval_interrupted))
}

/// Execute a validated [`CertificationPlan`] end to end on the Bevy backend.
pub fn execute_bevy_plan(
    plan: &CertificationPlan<'_>,
    config: &BevyExecutionConfig,
) -> Result<BevyExecutionOutcome, ExecutionError> {
    let regenerate = oracle_regenerator_for_backend(
        config.repo_root.clone(),
        config.oracle.clone(),
        config.cancel.clone(),
    );
    execute_bevy_plan_with_oracle(plan, config, regenerate)
}

/// Execute a validated [`CertificationPlan`] on the Bevy backend using a
/// caller-supplied oracle regeneration hook.
pub fn execute_bevy_plan_with_oracle<F>(
    plan: &CertificationPlan<'_>,
    config: &BevyExecutionConfig,
    regenerate: F,
) -> Result<BevyExecutionOutcome, ExecutionError>
where
    F: FnMut(&Recipe<'_>, &Path, &Path) -> Result<i32, String>,
{
    let planned_launches = plan.groups.len();
    if planned_launches > 0 && config.workers == 0 {
        return Err(ExecutionError::Validation(
            "planned workers must be at least 1 when launches exist".to_owned(),
        ));
    }
    if let Some(trampoline) = &config.pdeathsig_trampoline {
        require_executable_path(trampoline, "pdeathsig trampoline")
            .map_err(ExecutionError::Validation)?;
    }

    let prep = prepare_plan_execution(
        &plan.pairs,
        &config.repo_root,
        &config.receipt_dir,
        config.cancel.as_deref(),
        regenerate,
    )?;

    let capture_run = if prep.oracle_interrupted {
        BevyCaptureRunResult {
            captures: BTreeMap::new(),
            group_provenance: BTreeMap::new(),
            workers: 0,
            capture_s: 0.0,
            interrupted: Some("interrupted during oracle preparation".to_owned()),
        }
    } else {
        run_bevy_capture_groups_cancellable(
            &prep.active_groups,
            config.workers,
            config.cancel.as_deref(),
            |group, pool_cancel| {
                capture_bevy_launch_group_with_supervision(
                    &BevyLaunchRequest {
                        group,
                        bevy_host: &config.bevy_host,
                        runtime_pack: &config.runtime_pack,
                        receipt: &config.receipt_dir,
                        inherited_env: &config.inherited_env,
                        timeout: config.launch_timeout,
                    },
                    config.pdeathsig_trampoline.as_deref(),
                    pool_cancel,
                )
            },
        )?
    };

    let completed_captures = capture_run.captures.len();
    let (mut verdicts, eval_interrupted) = evaluate_bevy_prepared_pairs_cancellable(
        &prep.prepared,
        &capture_run.captures,
        &config.compare,
        config.cancel.as_deref(),
        capture_run.interrupted.is_some(),
    )?;

    // A descendant can run cleanup handlers when terminated. Their writes
    // must precede the last look at each file, even on a successful launch.
    if config.pdeathsig_trampoline.is_some() {
        reap_descendants();
    }

    // A later worker or an external comparison can touch another group's
    // artifacts. Keep earlier failures intact and recheck all passing groups.
    for group in &prep.active_groups {
        let Some(proof) = capture_run.group_provenance.get(&group.name) else {
            continue;
        };
        let dir = proof
            .receipt
            .parent()
            .ok_or_else(|| ExecutionError::Validation("missing receipt directory".into()))?;
        let verified = validate_launch(dir, &proof.receipt, group).and_then(|report| {
            if proof.evidence_sha256 == report.evidence_sha256 {
                Ok(())
            } else {
                Err("Bevy capture evidence changed after validation".to_owned())
            }
        });
        if let Err(error) = verified {
            for verdict in &mut verdicts {
                if verdict.pass && group.items.iter().any(|item| item.pair == verdict.pair) {
                    verdict.pass = false;
                    verdict.error = Some(error.clone());
                }
            }
        }
    }

    Ok(BevyExecutionOutcome {
        outcome: ExecutionOutcome {
            verdicts,
            planned_launches,
            executed_launches: prep.executed_launches,
            workers: capture_run.workers,
            oracle_s: prep.oracle_s,
            capture_s: capture_run.capture_s,
            completed_captures,
            scheduled_captures: prep.scheduled_captures,
            interrupted: capture_run.interrupted.or(eval_interrupted),
        },
        group_provenance: capture_run.group_provenance,
    })
}

/// Locked CLI capture entry point for `psiv-native-verify certify --backend bevy`
/// invoked inside `psiv-gate lock run --class godot --slots <jobs>`.
pub(crate) fn run_locked_bevy_capture(ctx: LockedCaptureContext<'_>) -> u8 {
    let LockedCaptureContext {
        args,
        plan,
        root,
        env,
        cancel,
        lock_class,
        lock_path,
        holding_phrase,
        jobs,
        provenance,
        receipt_target,
    } = ctx;

    let bevy_host = match resolve_bevy_host(args.bevy_host.as_deref(), env) {
        Ok(path) => path,
        Err(error) => return refuse(&error),
    };
    let host_sha256 = match sha256_file(&bevy_host) {
        Ok(digest) => digest,
        Err(error) => return refuse(&error.to_string()),
    };
    let runtime_pack = match resolve_runtime_pack(root) {
        Ok(pack) => pack,
        Err(error) => return refuse(&error),
    };
    let pack = match pack_fingerprint(&runtime_pack) {
        Ok(identity) => identity,
        Err(error) => return refuse(&error.to_string()),
    };
    let (compare, explicit_oracle_host) = match validate_common_backends(args, env) {
        Ok(backends) => backends,
        Err(error) => return refuse(&error),
    };
    let self_exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(error) => return refuse(&format!("cannot resolve current executable: {error}")),
    };

    let receipt = match receipt_directory(&receipt_target, &runtime_pack) {
        Ok(dir) => dir,
        Err(error) => return refuse(&error.to_string()),
    };

    let claim = match ReceiptClaim::acquire(&receipt) {
        Ok(claim) => claim,
        Err(error) => return refuse(&error),
    };

    let launches = plan.groups.len();
    emit_line(
        args.progress,
        false,
        &format!(
            "certify: {} pairs in {launches} launch(es) on {jobs} worker(s), backend bevy ({}), {holding_phrase} {lock_class} {lock_path}",
            plan.pairs.len(),
            bevy_host.display(),
        ),
    );

    if let Some(sig) = stopped_signal() {
        reap_descendants();
        let outcome = interrupted_outcome(plan, launches, sig);
        let bevy_provenance = BevyReceiptProvenance {
            host: bevy_host,
            host_sha256,
            pack_manifest_sha256: pack.manifest_sha256,
            runtime_pack,
            path: BEVY_LIVE_PLANES_PATH.to_owned(),
            adapter: None,
            groups: BTreeMap::new(),
        };
        return finish_certify_run(
            CertifyFinishContext {
                progress: args.progress,
                root,
                receipt: ReceiptTarget::Bevy(&claim),
                plan,
                jobs,
                provenance,
                backend: CaptureBackendKind::Bevy,
                run_root: None,
                bevy: Some(bevy_provenance),
                stop_sig: Some(sig),
            },
            &outcome,
        );
    }

    let mut exec_config = BevyExecutionConfig::new(root, &receipt, &bevy_host, &runtime_pack, jobs)
        .with_compare(compare)
        .with_launch_timeout(LaunchTimeout::ScaledInProcess)
        .with_inherited_env(env.clone())
        .with_pdeathsig_trampoline(&self_exe);
    if let Some(flag) = &cancel {
        exec_config = exec_config.with_cancel(Arc::clone(flag));
    }

    let mut regenerate = make_oracle_regenerator(
        root,
        env,
        matches!(args.oracle, OracleOption::VerifyOnly),
        explicit_oracle_host,
        args.oracle_timeout,
        cancel.clone(),
    );

    let exec_result = execute_bevy_plan_with_oracle(plan, &exec_config, &mut regenerate)
        .inspect_err(|_| reap_descendants());

    let stop_sig = stopped_signal();
    let (mut outcome, adapter, groups) = match exec_result {
        Ok(bevy_outcome) => {
            let adapter = bevy_outcome.shared_adapter();
            (bevy_outcome.outcome, adapter, bevy_outcome.group_provenance)
        }
        Err(error) => {
            if let Some(sig) = stop_sig {
                (
                    interrupted_outcome(plan, launches, sig),
                    None,
                    BTreeMap::new(),
                )
            } else {
                return refuse(&error.to_string());
            }
        }
    };

    if stop_sig.is_none() && outcome.interrupted.is_none() {
        let stable = sha256_file(&bevy_host).is_ok_and(|after| after == host_sha256)
            && pack_fingerprint(&runtime_pack).is_ok_and(|after| after == pack);
        if !stable {
            for verdict in &mut outcome.verdicts {
                if verdict.pass {
                    verdict.pass = false;
                    verdict.error =
                        Some("Bevy executable or runtime pack changed during capture".into());
                }
            }
        }
    }

    let bevy_provenance = BevyReceiptProvenance {
        pack_manifest_sha256: pack.manifest_sha256,
        host: bevy_host,
        host_sha256,
        runtime_pack,
        path: BEVY_LIVE_PLANES_PATH.to_owned(),
        adapter,
        groups,
    };

    finish_certify_run(
        CertifyFinishContext {
            progress: args.progress,
            root,
            receipt: ReceiptTarget::Bevy(&claim),
            plan,
            jobs,
            provenance,
            backend: CaptureBackendKind::Bevy,
            run_root: None,
            bevy: Some(bevy_provenance),
            stop_sig,
        },
        &outcome,
    )
}
