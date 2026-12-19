//! Production CLI orchestration for `psiv-native-verify certify` (`#887`).
//!
//! Coordinates preflight validation, outer heavy-lock admission through
//! `psiv-gate lock`, Bevy capture host resolution/build verification, lazy
//! oracle host regeneration, execution over [`execute_bevy_plan`], and atomic
//! `certify.json` receipt publication.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, SystemTime};

use psiv_oracle::host_binary::HostBinary;

use super::CertificationPlan;
use super::admission::{
    AdmissionOutcome, HEAVY_LOCK_CLASS_ENV, HEAVY_LOCK_HELD_ENV, HEAVY_LOCK_SLOTS_ENV,
    ORACLE_HOST_ENV, ReceiptDirectory, WorkerReceipt, build_certify_frame_dump,
    ensure_oracle_host_lazy, is_heavy_lock_already_held, query_capture_slots,
    require_executable_path, resolve_explicit_oracle_host, resolve_gate_admission,
    resolve_repo_root, run_admitted_bevy_bin_build, run_admitted_capture_handoff,
};
use super::bevy::{
    BEVY_CAPTURE_BINARY, BEVY_HOST_ENV, CaptureBackendKind, resolve_or_plan_bevy_host,
    resolve_runtime_pack,
};
use super::bevy_execute::run_locked_bevy_capture;
use super::cli::{
    CERTIFY_USAGE, CertifyAction, CertifyArgs, OracleOption, ProgressMode, parse_certify_args,
};
#[cfg(target_os = "linux")]
use super::display::CANCEL_TERMINATE_GRACE;
use super::execute::ExecutionOutcome;
use super::plan::{PAIRS, list_line, select_pairs};
use super::provenance::{GitProvenance, collect_git_provenance, receipt_dir};
use super::runner::{
    CompareBackend, regenerate_oracle_with_command_cancellable, run_host_invocation_cancellable,
};
use super::schedule::resolve_held_workers;
use super::types::Recipe;

mod finish;
pub(super) use finish::{
    CertifyFinishContext, ReceiptTarget, finish_certify_run, interrupted_outcome,
};

const EXIT_OK: u8 = 0;
const EXIT_FAIL: u8 = 1;
const EXIT_REFUSED: u8 = 2;
// Exceed `psiv-gate lock run`'s forward + reap grace (5s + 2s) so the inner
// lock holder finishes escalating and reaping before dropping its lock.
const OUTER_FORWARD_GRACE: Duration = Duration::from_secs(8);

pub(crate) fn signal_exit_code(signal: u8) -> u8 {
    128u8.saturating_add(signal)
}

pub(crate) fn install_supervision() -> Result<Option<Arc<AtomicBool>>, String> {
    #[cfg(target_os = "linux")]
    {
        psiv_gate::supervise::install()
            .map_err(|error| format!("cannot install signal supervision: {error}"))?;
        Ok(psiv_gate::supervise::cancel_flag())
    }
    #[cfg(all(unix, not(target_os = "linux")))]
    {
        super::portable::install().map(Some)
    }
    #[cfg(not(unix))]
    {
        Ok(None)
    }
}

pub(crate) fn stopped_signal() -> Option<u8> {
    #[cfg(target_os = "linux")]
    {
        psiv_gate::supervise::stopped().ok().flatten()
    }
    #[cfg(all(unix, not(target_os = "linux")))]
    {
        super::portable::stopped_signal()
    }
    #[cfg(not(unix))]
    {
        None
    }
}

pub(crate) fn format_stop_signal(signal: u8) -> String {
    #[cfg(target_os = "linux")]
    {
        psiv_gate::supervise::format_stop_reason(signal)
    }
    #[cfg(not(target_os = "linux"))]
    {
        format!("interrupted by signal {signal}")
    }
}

pub(crate) fn reap_descendants() {
    #[cfg(target_os = "linux")]
    {
        if psiv_gate::supervise::is_installed() {
            psiv_gate::supervise::stop_descendants_within(CANCEL_TERMINATE_GRACE);
        }
    }
}

pub(crate) enum ChildOutcome {
    Exited(ExitStatus),
    Stopped(u8),
}

pub(super) fn run_supervised_child(
    cmd: &mut Command,
    label: &Path,
) -> Result<ChildOutcome, String> {
    supervise_launch(cmd, label, OUTER_FORWARD_GRACE, || {})
}

/// Report startup only once the process exists. The caller retains cleanup
/// ownership until the supervised child and its descendants have exited.
pub(crate) fn supervise_launch(
    cmd: &mut Command,
    label: &Path,
    grace: Duration,
    after_spawn: impl FnOnce(),
) -> Result<ChildOutcome, String> {
    if let Some(sig) = stopped_signal() {
        return Ok(ChildOutcome::Stopped(sig));
    }
    #[cfg(all(unix, not(target_os = "linux")))]
    {
        super::portable::run(cmd, grace, after_spawn)
            .map_err(|error| format!("cannot start or supervise {}: {error}", label.display()))
    }
    #[cfg(any(not(unix), target_os = "linux"))]
    let mut child = {
        let child = super::display::spawn_retrying_etxtbsy(cmd)
            .map_err(|error| format!("cannot start {}: {error}", label.display()))?;
        after_spawn();
        child
    };
    #[cfg(target_os = "linux")]
    {
        let exit = psiv_gate::supervise::wait_supervised_child(&mut child, grace);
        if exit.is_err() {
            let _ = psiv_gate::supervise::terminate_child_tree(&mut child, grace);
        }
        reap_descendants();
        let exit = exit.map_err(|error| format!("cannot wait for {}: {error}", label.display()))?;
        if let Some(sig) = exit.stop_signal.or_else(stopped_signal) {
            return Ok(ChildOutcome::Stopped(sig));
        }
        Ok(ChildOutcome::Exited(exit.status))
    }
    #[cfg(not(unix))]
    {
        let _ = grace;
        let status = child
            .wait()
            .map_err(|error| format!("cannot wait for {}: {error}", label.display()))?;
        Ok(ChildOutcome::Exited(status))
    }
}

/// The CLI owns signal handling. Library callers can retain their handlers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HandoffMode {
    /// Install process-wide signal handling and descendant cleanup.
    Cli,
    /// Use the caller’s existing supervision.
    Spawn,
}

pub(crate) fn exit_status_u8(status: std::process::ExitStatus) -> u8 {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        status
            .code()
            .or_else(|| status.signal().map(|sig| 128 + sig))
            .unwrap_or(1) as u8
    }
    #[cfg(not(unix))]
    {
        status.code().unwrap_or(1) as u8
    }
}

pub(super) fn emit_line(mode: ProgressMode, verbose_only: bool, line: &str) {
    let show = match mode {
        ProgressMode::Quiet => false,
        ProgressMode::Plain => !verbose_only,
        ProgressMode::Verbose => true,
    };
    if show {
        let mut out = crate::output::stdout();
        let _ = writeln!(out, "{line}");
        let _ = out.flush();
    }
}

pub(super) fn refuse(message: &str) -> u8 {
    let mut err = crate::output::stderr();
    let _ = writeln!(err, "certify: refused, {message}");
    let _ = err.flush();
    EXIT_REFUSED
}

fn run_list(only: &[String]) -> u8 {
    let selected = if only.is_empty() {
        PAIRS.to_vec()
    } else {
        let refs: Vec<&str> = only.iter().map(String::as_str).collect();
        match select_pairs(PAIRS, &refs) {
            Ok(pairs) => pairs,
            Err(error) => return refuse(&error),
        }
    };
    let mut out = crate::output::stdout();
    for pair in &selected {
        match list_line(pair) {
            Ok(line) => {
                if let Err(error) = writeln!(out, "{line}") {
                    let _ = writeln!(crate::output::stderr(), "certify: write error: {error}");
                    return EXIT_FAIL;
                }
            }
            Err(error) => return refuse(&error),
        }
    }
    let _ = out.flush();
    EXIT_OK
}

pub(super) fn validate_common_backends(
    args: &CertifyArgs,
    env: &BTreeMap<String, String>,
) -> Result<(CompareBackend, Option<PathBuf>), String> {
    let compare = match &args.compare_bin {
        Some(path) => CompareBackend::Command(require_executable_path(path, "--compare-bin")?),
        None => CompareBackend::InProcess,
    };
    let oracle_host = resolve_explicit_oracle_host(&args.oracle, env)?;
    Ok((compare, oracle_host))
}

fn absolutize_opt(path: Option<&Path>) -> Result<Option<PathBuf>, String> {
    match path {
        Some(p) => std::path::absolute(p)
            .map(Some)
            .map_err(|error| format!("cannot absolutize {}: {error}", p.display())),
        None => Ok(None),
    }
}

fn absolutize_args(args: &CertifyArgs) -> Result<CertifyArgs, String> {
    let mut out = args.clone();
    out.receipt_dir = absolutize_opt(args.receipt_dir.as_deref())?;
    out.bevy_host = absolutize_opt(args.bevy_host.as_deref())?;
    out.gate_bin = absolutize_opt(args.gate_bin.as_deref())?;
    out.compare_bin = absolutize_opt(args.compare_bin.as_deref())?;
    if let OracleOption::HostCommand(path) = &args.oracle {
        let abs = std::path::absolute(path)
            .map_err(|error| format!("cannot absolutize {}: {error}", path.display()))?;
        out.oracle = OracleOption::HostCommand(abs);
    }
    Ok(out)
}

// Keep OS-native executable discovery separate from the string launch
// manifest. An unrelated non-UTF-8 environment entry must not panic the CLI.
// Refuse unrepresentable overrides instead of silently bypassing their policy.
pub(crate) fn capture_environment() -> Result<BTreeMap<String, String>, String> {
    let mut env = BTreeMap::new();
    for (name, value) in std::env::vars_os() {
        let Ok(name) = name.into_string() else {
            continue;
        };
        if name == super::admission::WORKER_REQUEST {
            continue;
        }
        match value.into_string() {
            Ok(value) => {
                env.insert(name, value);
            }
            Err(_) if name.starts_with("PSIV_") => {
                return Err(format!("{name} contains a non-UTF-8 value"));
            }
            Err(_) => {}
        }
    }
    Ok(env)
}

fn run_outer(args: &CertifyArgs, handoff: HandoffMode) -> u8 {
    if handoff == HandoffMode::Cli
        && let Err(error) = install_supervision()
    {
        return refuse(&error);
    }
    if let Some(sig) = stopped_signal() {
        return signal_exit_code(sig);
    }
    let args = match absolutize_args(args) {
        Ok(args) => args,
        Err(error) => return refuse(&error),
    };
    let args = &args;
    let only_refs: Vec<&str> = args.only.iter().map(String::as_str).collect();
    let plan = match CertificationPlan::for_selection(&only_refs) {
        Ok(plan) => plan,
        Err(error) => return refuse(&error),
    };
    let root = match resolve_repo_root(args.root.as_deref()) {
        Ok(root) => root,
        Err(error) => return refuse(&error),
    };
    let env = match capture_environment() {
        Ok(env) => env,
        Err(error) => return refuse(&error),
    };

    let (host, bevy_build) = match resolve_or_plan_bevy_host(
        &root,
        args.bevy_host.as_deref(),
        &env,
        BEVY_CAPTURE_BINARY,
        args.no_build,
    ) {
        Ok(value) => value,
        Err(error) => return refuse(&error),
    };
    if let Err(error) = resolve_runtime_pack(&root) {
        return refuse(&error);
    }
    if let Err(error) = validate_common_backends(args, &env) {
        return refuse(&error);
    }
    let resolved_bevy_host = host.clone();
    let pinned_host = (BEVY_HOST_ENV.to_owned(), host.into_os_string());

    let gate = match resolve_gate_admission(args.gate_bin.as_deref(), &env) {
        Ok(gate) => gate,
        Err(error) => return refuse(&error),
    };
    let slot_cap = match query_capture_slots(&gate, &root) {
        Ok(slots) => slots,
        Err(error) => return refuse(&error),
    };
    let mut jobs = match plan.worker_count(args.jobs, slot_cap) {
        Ok(jobs) => jobs,
        Err(error) => return refuse(&error),
    };

    let already_held = match is_heavy_lock_already_held(&gate, &root, &env) {
        Ok(held) => held,
        Err(error) => {
            if let Some(sig) = stopped_signal() {
                return signal_exit_code(sig);
            }
            return refuse(&error);
        }
    };

    if already_held
        && args.jobs.is_none()
        && env.get(HEAVY_LOCK_CLASS_ENV).map(String::as_str) == Some("capture")
        && let Some(held_slots) = env
            .get(HEAVY_LOCK_SLOTS_ENV)
            .and_then(|raw| raw.parse::<usize>().ok())
            .filter(|&n| n > 0)
    {
        jobs = jobs.min(held_slots);
    }

    if let Some(build) = &bevy_build {
        emit_line(
            args.progress,
            true,
            &format!(
                "certify: [build] cargo build --locked --manifest-path {} --bin {} --target-dir {}",
                build.manifest.display(),
                build.bin_name,
                build.target_dir.display()
            ),
        );
        match run_admitted_bevy_bin_build(
            &gate,
            &build.cargo_bin,
            &root,
            &build.target_dir,
            build.bin_name,
            &build.host_path,
        ) {
            AdmissionOutcome::Exit(0) => {}
            AdmissionOutcome::Exit(code) => return code,
            AdmissionOutcome::Refused(error) => return refuse(&error),
        }
        emit_line(args.progress, true, "certify: [build] finished");
        if let Err(error) = require_executable_path(&build.host_path, "built Bevy capture host") {
            return refuse(&error);
        }
    }

    let worker = match std::env::current_exe() {
        Ok(path) => path,
        Err(error) => return refuse(&format!("cannot resolve current executable: {error}")),
    };

    if let Some(sig) = stopped_signal() {
        return signal_exit_code(sig);
    }

    let mut args = (*args).clone();
    args.bevy_host = Some(resolved_bevy_host);
    if let super::admission::GateAdmission::External(path) = &gate {
        args.gate_bin = Some(path.clone());
    }
    let destination = match ReceiptDirectory::try_select(&mut args.receipt_dir, || {
        let path = receipt_dir(&root, &collect_git_provenance(&root), SystemTime::now());
        let pack = resolve_runtime_pack(&root)?;
        super::bevy::default_destination(&root, &pack, &path)
    }) {
        Ok(destination) => destination,
        Err(error) => return refuse(&error),
    };
    let receipt_path = destination.file("certify.json");
    let worker_receipt = WorkerReceipt::new(receipt_path, |report| {
        report["backend"] == args.backend.as_str()
            && report["interrupted"].is_null()
            && report["pairs"].as_array().is_some_and(|pairs| {
                pairs.len() == plan.pairs.len() && pairs.iter().all(|pair| pair["pass"] == true)
            })
    });
    let inner_args = args.to_internal_capture_args(&root, jobs, already_held);
    let mut extra_env = vec![pinned_host];
    if let Some(raw_host) = env.get(ORACLE_HOST_ENV).filter(|v| !v.trim().is_empty()) {
        let host_path = Path::new(raw_host.trim());
        if !host_path.is_absolute()
            && let Ok(abs_host) = std::path::absolute(host_path)
        {
            extra_env.push((ORACLE_HOST_ENV.to_owned(), abs_host.into_os_string()));
        }
    }

    match run_admitted_capture_handoff(
        &gate,
        &worker,
        jobs,
        &inner_args,
        &root,
        &extra_env,
        worker_receipt,
    ) {
        AdmissionOutcome::Exit(code) => code,
        AdmissionOutcome::Refused(error) => refuse(&error),
    }
}

pub(crate) struct LockedCaptureContext<'a> {
    pub args: &'a CertifyArgs,
    pub plan: &'a CertificationPlan<'a>,
    pub root: &'a Path,
    pub env: &'a BTreeMap<String, String>,
    pub cancel: Option<Arc<AtomicBool>>,
    pub lock_class: &'a str,
    pub lock_path: &'a str,
    pub holding_phrase: &'a str,
    pub jobs: usize,
    pub provenance: GitProvenance,
    pub receipt_target: PathBuf,
}

fn run_locked_capture(args: &CertifyArgs) -> u8 {
    let cancel = match install_supervision() {
        Ok(flag) => flag,
        Err(error) => return refuse(&error),
    };
    if let Some(sig) = stopped_signal() {
        return signal_exit_code(sig);
    }
    let args = match absolutize_args(args) {
        Ok(args) => args,
        Err(error) => return refuse(&error),
    };
    let args = &args;
    let env = match capture_environment() {
        Ok(env) => env,
        Err(error) => return refuse(&error),
    };
    let Some(lock_path) = env
        .get(HEAVY_LOCK_HELD_ENV)
        .filter(|value| !value.is_empty())
        .cloned()
    else {
        return refuse(&format!(
            "--internal-held-capture requires {HEAVY_LOCK_HELD_ENV} from psiv-gate lock"
        ));
    };
    let lock_class = env
        .get(HEAVY_LOCK_CLASS_ENV)
        .filter(|value| !value.is_empty())
        .cloned()
        .unwrap_or_else(|| "capture".to_owned());
    let held_slots = env
        .get(HEAVY_LOCK_SLOTS_ENV)
        .and_then(|value| value.parse::<usize>().ok())
        .filter(|&n| n > 0);

    let only_refs: Vec<&str> = args.only.iter().map(String::as_str).collect();
    let plan = match CertificationPlan::for_selection(&only_refs) {
        Ok(plan) => plan,
        Err(error) => return refuse(&error),
    };
    let root = match resolve_repo_root(args.root.as_deref()) {
        Ok(root) => root,
        Err(error) => return refuse(&error),
    };
    let launches = plan.groups.len();
    let requested_jobs = args.jobs.unwrap_or(launches.max(1));
    let effective_held_slots = held_slots.unwrap_or(requested_jobs);
    let jobs = match resolve_held_workers(
        requested_jobs,
        launches,
        effective_held_slots,
        requested_jobs,
    ) {
        Ok(jobs) => jobs,
        Err(error) => return refuse(&error),
    };

    let provenance = collect_git_provenance(&root);
    if let Some(sig) = stopped_signal() {
        return signal_exit_code(sig);
    }
    let receipt_target = args
        .receipt_dir
        .clone()
        .unwrap_or_else(|| receipt_dir(&root, &provenance, SystemTime::now()));
    let holding_phrase = if args.internal_lock_nested {
        "under the holder of"
    } else {
        "holding"
    };

    if let Err(error) =
        super::admission::verify_capture_handoff(args.gate_bin.as_deref(), &root, &env)
    {
        return refuse(&error);
    }
    run_locked_bevy_capture(LockedCaptureContext {
        args,
        plan: &plan,
        root: &root,
        env: &env,
        cancel,
        lock_class: &lock_class,
        lock_path: &lock_path,
        holding_phrase,
        jobs,
        provenance,
        receipt_target,
    })
}

pub(super) fn make_oracle_regenerator<'a>(
    root: &'a Path,
    env: &'a BTreeMap<String, String>,
    verify_only: bool,
    explicit_oracle_host: Option<PathBuf>,
    oracle_timeout: Option<Duration>,
    oracle_cancel: Option<Arc<AtomicBool>>,
) -> impl FnMut(&Recipe<'_>, &Path, &Path) -> Result<i32, String> + 'a {
    let mut cached_verified_host: Option<HostBinary> = None;
    move |recipe, frame_path, log_path| {
        if verify_only {
            return Err(format!(
                "missing oracle frame {} (oracle regeneration disabled)",
                frame_path.display()
            ));
        }
        if let Some(host) = &explicit_oracle_host {
            return regenerate_oracle_with_command_cancellable(
                host,
                root,
                oracle_timeout,
                recipe,
                frame_path,
                log_path,
                oracle_cancel.as_deref(),
            );
        }
        let out_dir = frame_path.parent().ok_or_else(|| {
            format!(
                "oracle frame {} has no parent directory",
                frame_path.display()
            )
        })?;
        let request = build_certify_frame_dump(root, recipe, out_dir)?;
        let host = match &mut cached_verified_host {
            Some(host) => host,
            slot @ None => slot.insert(ensure_oracle_host_lazy(
                root,
                env,
                oracle_cancel.as_deref(),
            )?),
        };
        let invocation = host
            .prepare_frame_dump(&request.to_frame_dump_request())
            .map_err(|error| error.to_string())?;
        fs::create_dir_all(out_dir)
            .map_err(|error| format!("cannot create {}: {error}", out_dir.display()))?;
        run_host_invocation_cancellable(
            &invocation,
            root,
            oracle_timeout,
            log_path,
            oracle_cancel.as_deref(),
        )
    }
}

/// Entry point for `psiv-native-verify certify [ARGS...]`.
pub fn run_certify(args: &[String], handoff: HandoffMode) -> u8 {
    let action = match parse_certify_args(args) {
        Ok(action) => action,
        Err(error) => {
            let mut err = crate::output::stderr();
            let _ = writeln!(err, "psiv-native-verify certify: {error}");
            let _ = writeln!(err, "{CERTIFY_USAGE}");
            let _ = err.flush();
            return EXIT_REFUSED;
        }
    };
    match action {
        CertifyAction::Help => {
            let mut out = crate::output::stdout();
            let _ = writeln!(out, "{CERTIFY_USAGE}");
            let _ = out.flush();
            EXIT_OK
        }
        CertifyAction::List { only } => run_list(&only),
        CertifyAction::Run(parsed) => {
            let code = if parsed.internal_held_capture {
                super::admission::worker_exit(run_locked_capture(&parsed), || {
                    parsed
                        .receipt_dir
                        .as_ref()
                        .map(|dir| dir.join("certify.json"))
                })
            } else {
                run_outer(&parsed, handoff)
            };
            stopped_signal().map_or(code, signal_exit_code)
        }
    }
}
