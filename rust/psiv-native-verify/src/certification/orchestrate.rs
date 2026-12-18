//! Production CLI orchestration for `psiv-native-verify certify` (`#887`).
//!
//! Coordinates preflight validation, outer heavy-lock admission through
//! `psiv-gate lock`, optional debug extension/tool builds, run-root isolation,
//! `PR_SET_PDEATHSIG`-armed Xvfb display acquisition, lazy oracle host
//! regeneration, execution over [`super::execute_plan_with_oracle`], and atomic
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

use crate::godot::{GodotEnv, VERSION_FILE, resolve};
use crate::run_root::{BuildProfile, RunRoot, RunRootOptions, create_run_root};

use super::CertificationPlan;
use super::admission::{
    AdmissionOutcome, EXTENSION_BUILD_PACKAGES, HEAVY_LOCK_CLASS_ENV, HEAVY_LOCK_HELD_ENV,
    HEAVY_LOCK_SLOTS_ENV, ORACLE_HOST_ENV, ReceiptDirectory, WorkerReceipt,
    build_certify_frame_dump, build_xvfb_config_with_trampoline, ensure_oracle_host_lazy,
    is_heavy_lock_already_held, query_godot_slots, require_executable_path,
    resolve_explicit_oracle_host, resolve_gate_admission, resolve_repo_root, resolve_tool,
    run_admitted_bevy_capture_build, run_admitted_extension_build, run_admitted_godot_handoff,
    verifier_path,
};
use super::bevy::{
    BEVY_CAPTURE_BINARY, BEVY_HOST_ENV, CaptureBackendKind, default_bevy_host_path,
    has_explicit_bevy_host, resolve_bevy_host, resolve_bevy_target_dir, resolve_runtime_pack,
};
use super::bevy_execute::run_locked_bevy_capture;
use super::cli::{
    CERTIFY_USAGE, CertifyAction, CertifyArgs, OracleOption, ProgressMode, parse_certify_args,
};
#[cfg(target_os = "linux")]
use super::display::CANCEL_TERMINATE_GRACE;
use super::display::DisplayMode;
use super::execute::{ExecutionConfig, ExecutionOutcome, execute_plan_with_oracle};
use super::plan::{PAIRS, list_line, select_pairs};
use super::provenance::{GitProvenance, collect_git_provenance, display_path, receipt_dir};
use super::runner::{
    CompareBackend, ExitLeakBackend, LaunchTimeout, regenerate_oracle_with_command_cancellable,
    run_host_invocation_cancellable,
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

pub(crate) struct RunRootGuard<'a> {
    run_root: Option<&'a RunRoot>,
}

impl<'a> RunRootGuard<'a> {
    pub(crate) fn new(run_root: &'a RunRoot) -> Self {
        Self {
            run_root: Some(run_root),
        }
    }

    pub(crate) fn release_now(mut self) -> Result<(), String> {
        if let Some(run_root) = self.run_root.take() {
            run_root.release().map_err(String::from)?;
        }
        Ok(())
    }
}

impl Drop for RunRootGuard<'_> {
    fn drop(&mut self) {
        if let Some(run_root) = self.run_root.take() {
            let _ = run_root.release();
        }
    }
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

struct ResolvedBackends {
    compare: CompareBackend,
    exit_leaks: ExitLeakBackend,
    oracle_host: Option<PathBuf>,
    xvfb_bin: Option<PathBuf>,
}

struct BevyBuildPlan {
    cargo_bin: PathBuf,
    target_dir: PathBuf,
    manifest: PathBuf,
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

fn validate_optional_backends(
    args: &CertifyArgs,
    env: &BTreeMap<String, String>,
) -> Result<ResolvedBackends, String> {
    let (compare, oracle_host) = validate_common_backends(args, env)?;
    let exit_leaks = match &args.exit_leaks_bin {
        Some(path) => ExitLeakBackend::Command(require_executable_path(path, "--exit-leaks-bin")?),
        None => ExitLeakBackend::InProcess,
    };
    let xvfb_bin = if args.displays.is_empty() {
        Some(resolve_tool(
            args.xvfb_bin.as_deref(),
            "Xvfb",
            "Xvfb",
            env.get("PATH").map(String::as_str),
        )?)
    } else {
        None
    };
    Ok(ResolvedBackends {
        compare,
        exit_leaks,
        oracle_host,
        xvfb_bin,
    })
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
    out.cargo_bin = absolutize_opt(args.cargo_bin.as_deref())?;
    out.xvfb_bin = absolutize_opt(args.xvfb_bin.as_deref())?;
    out.compare_bin = absolutize_opt(args.compare_bin.as_deref())?;
    out.exit_leaks_bin = absolutize_opt(args.exit_leaks_bin.as_deref())?;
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
            Err(_) if name.starts_with("PSIV_") && name != crate::godot::ENV => {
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

    // Pin the executable in the caller's directory before the worker changes cwd.
    let mut bevy_build: Option<BevyBuildPlan> = None;
    let mut resolved_bevy_host: Option<PathBuf> = None;
    let pinned_host = match args.backend {
        CaptureBackendKind::Godot => {
            let godot_env = GodotEnv::from_process();
            let godot = match resolve(&godot_env, &root.join(VERSION_FILE)) {
                Ok(godot) => godot,
                Err(error) => return refuse(&error.to_string()),
            };
            if let Err(error) = validate_optional_backends(args, &env) {
                return refuse(&error);
            }
            (
                crate::godot::ENV.to_owned(),
                godot.path().as_os_str().to_os_string(),
            )
        }
        CaptureBackendKind::Bevy => {
            let resolve_host = || -> Result<(PathBuf, Option<BevyBuildPlan>), String> {
                if has_explicit_bevy_host(args.bevy_host.as_deref(), &env) {
                    return Ok((resolve_bevy_host(args.bevy_host.as_deref(), &env)?, None));
                }
                let default_host = default_bevy_host_path(&root, &env)?;
                if args.no_build {
                    return require_executable_path(&default_host, "--bevy-host")
                        .map(|host| (host, None))
                        .map_err(|_| format!("missing Bevy capture host {} (pass --bevy-host PATH or set {BEVY_HOST_ENV}, or omit --no-build to build it)", default_host.display()));
                }
                let manifest = root.join("bevy/Cargo.toml");
                if !manifest.is_file() {
                    return Err(format!(
                        "missing Cargo manifest {} (pass --bevy-host, --no-build, or --root)",
                        manifest.display()
                    ));
                }
                let cargo_bin =
                    resolve_tool(None, "cargo", "cargo", env.get("PATH").map(String::as_str))?;
                let target_dir = resolve_bevy_target_dir(&root, &env)?;
                Ok((
                    default_host,
                    Some(BevyBuildPlan {
                        cargo_bin,
                        target_dir,
                        manifest,
                    }),
                ))
            };
            let (host, plan_build) = match resolve_host() {
                Ok(value) => value,
                Err(error) => return refuse(&error),
            };
            bevy_build = plan_build;
            if let Err(error) = resolve_runtime_pack(&root) {
                return refuse(&error);
            }
            if let Err(error) = validate_common_backends(args, &env) {
                return refuse(&error);
            }
            resolved_bevy_host = Some(host.clone());
            (BEVY_HOST_ENV.to_owned(), host.into_os_string())
        }
    };

    let gate = match resolve_gate_admission(args.gate_bin.as_deref(), &env) {
        Ok(gate) => gate,
        Err(error) => return refuse(&error),
    };
    let slot_cap = match query_godot_slots(&gate, &root) {
        Ok(slots) => slots,
        Err(error) => return refuse(&error),
    };
    let mut jobs = match plan.worker_count(args.jobs, slot_cap) {
        Ok(jobs) => jobs,
        Err(error) => return refuse(&error),
    };

    // Determine whether an outer heavy lock is already held before acquiring admission.
    let already_held = match is_heavy_lock_already_held(&gate, &root, &env) {
        Ok(held) => held,
        Err(error) => {
            if let Some(sig) = stopped_signal() {
                return signal_exit_code(sig);
            }
            return refuse(&error);
        }
    };

    // If nested under a godot-class holder and `--jobs` was not explicitly requested,
    // cap default workers to the held slots so default runs succeed without refusal.
    if already_held
        && args.jobs.is_none()
        && env.get(HEAVY_LOCK_CLASS_ENV).map(String::as_str) == Some("godot")
        && let Some(held_slots) = env
            .get(HEAVY_LOCK_SLOTS_ENV)
            .and_then(|raw| raw.parse::<usize>().ok())
            .filter(|&n| n > 0)
    {
        jobs = jobs.min(held_slots);
    }

    if !args.displays.is_empty() && args.displays.len() < jobs {
        return refuse(&format!(
            "{jobs} workers need {jobs} distinct --display values, not {}",
            args.displays.len()
        ));
    }

    if let Some(build) = &bevy_build {
        let host_path = PathBuf::from(&pinned_host.1);
        emit_line(
            args.progress,
            true,
            &format!(
                "certify: [build] cargo build --locked --manifest-path {} --bin {BEVY_CAPTURE_BINARY} --target-dir {}",
                build.manifest.display(),
                build.target_dir.display()
            ),
        );
        match run_admitted_bevy_capture_build(
            &gate,
            &build.cargo_bin,
            &root,
            &build.target_dir,
            &host_path,
        ) {
            AdmissionOutcome::Exit(0) => {}
            AdmissionOutcome::Exit(code) => return code,
            AdmissionOutcome::Refused(error) => return refuse(&error),
        }
        emit_line(args.progress, true, "certify: [build] finished");
        if let Err(error) = require_executable_path(&host_path, "built Bevy capture host") {
            return refuse(&error);
        }
    }

    let cargo_bin = if args.backend == CaptureBackendKind::Godot && !args.no_build {
        let manifest = root.join("rust/Cargo.toml");
        if !manifest.is_file() {
            return refuse(&format!(
                "missing Cargo manifest {} (pass --no-build or --root)",
                manifest.display()
            ));
        }
        match resolve_tool(
            args.cargo_bin.as_deref(),
            "cargo",
            "cargo",
            env.get("PATH").map(String::as_str),
        ) {
            Ok(path) => Some(path),
            Err(error) => return refuse(&error),
        }
    } else {
        None
    };

    let worker = if let Some(cargo_bin) = cargo_bin {
        emit_line(
            args.progress,
            true,
            "certify: [build] cargo build -p psiv-godot -p psiv-compare -p psiv-native-verify",
        );
        match run_admitted_extension_build(&gate, &cargo_bin, &root, EXTENSION_BUILD_PACKAGES) {
            AdmissionOutcome::Exit(0) => {}
            AdmissionOutcome::Exit(code) => return code,
            AdmissionOutcome::Refused(error) => return refuse(&error),
        }
        emit_line(args.progress, true, "certify: [build] finished");
        // The launcher may come from a package or another target directory.
        // Re-exec the verifier just built beside the snapshotted extension.
        let built = verifier_path(&root);
        match require_executable_path(&built, "built verifier") {
            Ok(path) => path,
            Err(error) => return refuse(&error),
        }
    } else {
        match std::env::current_exe() {
            Ok(path) => path,
            Err(error) => return refuse(&format!("cannot resolve current executable: {error}")),
        }
    };

    if let Some(sig) = stopped_signal() {
        return signal_exit_code(sig);
    }

    let mut args = (*args).clone();
    if let Some(host) = resolved_bevy_host {
        args.bevy_host = Some(host);
    }
    if let super::admission::GateAdmission::External(path) = &gate {
        args.gate_bin = Some(path.clone());
    }
    let destination = match ReceiptDirectory::try_select(&mut args.receipt_dir, || {
        let path = receipt_dir(&root, &collect_git_provenance(&root), SystemTime::now());
        match args.backend {
            CaptureBackendKind::Godot => Ok(path),
            CaptureBackendKind::Bevy => {
                let pack = resolve_runtime_pack(&root)?;
                super::bevy::default_destination(&root, &pack, &path)
            }
        }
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

    match run_admitted_godot_handoff(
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
        .unwrap_or_else(|| "godot".to_owned());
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

    if args.backend == CaptureBackendKind::Bevy {
        if let Err(error) =
            super::admission::verify_godot_handoff(args.gate_bin.as_deref(), &root, &env)
        {
            return refuse(&error);
        }
        return run_locked_bevy_capture(LockedCaptureContext {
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
        });
    }

    let godot_env = GodotEnv::from_process();
    let godot = match resolve(&godot_env, &root.join(VERSION_FILE)) {
        Ok(godot) => godot,
        Err(error) => return refuse(&error.to_string()),
    };
    let backends = match validate_optional_backends(args, &env) {
        Ok(backends) => backends,
        Err(error) => return refuse(&error),
    };

    let receipt = receipt_target;
    if let Err(error) = fs::create_dir_all(&receipt) {
        return refuse(&format!("cannot create {}: {error}", receipt.display()));
    }

    emit_line(
        args.progress,
        false,
        &format!(
            "certify: {} pairs in {launches} launch(es) on {jobs} worker(s), {holding_phrase} {lock_class} {lock_path}",
            plan.pairs.len()
        ),
    );

    if let Some(sig) = stopped_signal() {
        reap_descendants();
        return signal_exit_code(sig);
    }

    let run_root = match create_run_root(
        &receipt.join("run-root"),
        &RunRootOptions::new(&root)
            .with_profile(BuildProfile::Debug)
            .with_projects(jobs),
    ) {
        Ok(run_root) => run_root,
        Err(error) => {
            reap_descendants();
            if let Some(sig) = stopped_signal() {
                return signal_exit_code(sig);
            }
            return refuse(&error.to_string());
        }
    };
    let guard = RunRootGuard::new(&run_root);

    emit_line(
        args.progress,
        false,
        &format!(
            "certify: run root {}, library sha256 {} ({} s)",
            display_path(&run_root.root, &root),
            run_root.library_sha256,
            run_root.record.created_s
        ),
    );

    let self_exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(error) => return refuse(&format!("cannot resolve current executable: {error}")),
    };
    let display_mode = if !args.displays.is_empty() {
        DisplayMode::configured_displays(args.displays.iter().cloned())
    } else {
        let Some(xvfb_path) = backends.xvfb_bin else {
            return refuse("missing Xvfb executable");
        };
        DisplayMode::xvfb_with(build_xvfb_config_with_trampoline(
            &plan.flags,
            &xvfb_path,
            &self_exe,
        ))
    };

    let mut exec_config = ExecutionConfig::new(&root, &receipt, jobs, &plan.flags)
        .with_display(display_mode)
        .with_compare(backends.compare)
        .with_exit_leaks(backends.exit_leaks)
        .with_launch_timeout(LaunchTimeout::Scaled)
        .with_inherited_env(env.clone());
    if let Some(flag) = &cancel {
        exec_config = exec_config.with_cancel(Arc::clone(flag));
    }

    let mut regenerate = make_oracle_regenerator(
        &root,
        &env,
        matches!(args.oracle, OracleOption::VerifyOnly),
        backends.oracle_host,
        args.oracle_timeout,
        cancel.clone(),
    );

    let exec_result =
        execute_plan_with_oracle(&plan, &run_root, &godot, &exec_config, &mut regenerate);

    // Ensure zero Godot, timeout, Xvfb, oracle host, or detached descendants
    // outlive this run before releasing the run root or writing certify.json.
    reap_descendants();

    let stop_sig = stopped_signal();
    let outcome = match exec_result {
        Ok(outcome) => outcome,
        Err(error) => {
            if let Some(sig) = stop_sig {
                interrupted_outcome(&plan, launches, sig)
            } else {
                let _ = guard.release_now();
                return refuse(&error.to_string());
            }
        }
    };

    if let Err(error) = guard.release_now() {
        if let Some(sig) = stop_sig {
            let _ = writeln!(
                crate::output::stderr(),
                "certify: cannot release run root: {error}"
            );
            return signal_exit_code(sig);
        }
        return refuse(&format!("cannot release run root: {error}"));
    }

    finish_certify_run(
        CertifyFinishContext {
            progress: args.progress,
            root: &root,
            receipt: ReceiptTarget::Godot(&receipt),
            plan: &plan,
            jobs,
            provenance,
            backend: CaptureBackendKind::Godot,
            run_root: Some(run_root.record.clone()),
            bevy: None,
            stop_sig,
        },
        &outcome,
    )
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
