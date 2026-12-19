//! Production CLI orchestration for `psiv-native-verify ending <staff|credits>` (`#887`).
//!
//! Coordinates preflight validation, optional default `psiv-bevy-capture` build
//! under `psiv-gate lock run --class extension`, outer heavy-lock admission
//! through `psiv-gate lock run --class capture --slots 1`, supervised
//! cancellation, and atomic receipt publication.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::certification::admission::{
    AdmissionOutcome, GateAdmission, HEAVY_LOCK_HELD_ENV, ORACLE_HOST_ENV, ReceiptDirectory,
    WorkerReceipt, require_executable_path, resolve_explicit_oracle_host, resolve_gate_admission,
    resolve_repo_root, run_admitted_bevy_bin_build, run_admitted_capture_handoff,
};
use crate::certification::bevy::{self, BEVY_CAPTURE_BINARY};
use crate::certification::cli::OracleOption;
use crate::certification::orchestrate::{
    HandoffMode, capture_environment, format_stop_signal, install_supervision, reap_descendants,
    signal_exit_code, stopped_signal,
};
use crate::certification::provenance::collect_git_provenance;
use crate::certification::runner::CompareBackend;
use crate::driver::validate_receipt_dir_available;

use super::EndingScene;
use super::bevy::BevyHost;
use super::cli::{ENDING_USAGE, EndingAction, EndingArgs, parse_ending_args};
use super::runner::{EndingError, EndingRunConfig, default_receipt_dir, run_ending_scene};

const EXIT_OK: u8 = 0;
const EXIT_FAIL: u8 = 1;
const EXIT_REFUSED: u8 = 2;
const EXIT_INTERRUPTED: u8 = 130;

fn refuse(scene: EndingScene, message: &str) -> u8 {
    let mut err = crate::output::stderr();
    let _ = writeln!(err, "ending {}: refused, {message}", scene.as_str());
    let _ = err.flush();
    stopped_signal().map_or(EXIT_REFUSED, signal_exit_code)
}

struct ResolvedBackends {
    compare: CompareBackend,
    oracle_host: Option<PathBuf>,
}

fn validate_optional_backends(
    args: &EndingArgs,
    env: &BTreeMap<String, String>,
) -> Result<ResolvedBackends, String> {
    let compare = match &args.compare_bin {
        Some(path) => CompareBackend::Command(require_executable_path(path, "--compare-bin")?),
        None => CompareBackend::InProcess,
    };
    let oracle_option = match &args.oracle_host {
        Some(path) => OracleOption::HostCommand(path.clone()),
        None => OracleOption::Auto,
    };
    let oracle_host = resolve_explicit_oracle_host(&oracle_option, env)?;
    Ok(ResolvedBackends {
        compare,
        oracle_host,
    })
}

fn run_outer(args: &EndingArgs, handoff: HandoffMode) -> u8 {
    let scene = args.scene;
    if handoff == HandoffMode::Cli
        && let Err(error) = install_supervision()
    {
        return refuse(scene, &error);
    }
    if let Some(sig) = stopped_signal() {
        return signal_exit_code(sig);
    }
    let mut args = match args.absolutize() {
        Ok(args) => args,
        Err(error) => return refuse(scene, &error),
    };
    let root = match resolve_repo_root(args.root.as_deref()) {
        Ok(root) => root,
        Err(error) => return refuse(scene, &error),
    };
    let env = match capture_environment() {
        Ok(env) => env,
        Err(error) => return refuse(scene, &error),
    };

    if let Err(error) = args.validate_options() {
        return refuse(scene, &error);
    }
    if let Some(receipt_dir) = args.receipt_dir.as_deref()
        && let Err(error) = validate_receipt_dir_available(receipt_dir)
    {
        return refuse(scene, &error);
    }
    let pack = match bevy::resolve_runtime_pack(&root) {
        Ok(pack) => pack,
        Err(error) => return refuse(scene, &error),
    };
    if let Some(dir) = &args.receipt_dir
        && let Err(error) = bevy::check_destination(dir, &pack)
    {
        return refuse(scene, &error.to_string());
    }
    let (host_program, bevy_build) = match bevy::resolve_or_plan_bevy_host(
        &root,
        args.bevy_host.as_deref(),
        &env,
        BEVY_CAPTURE_BINARY,
        args.no_build,
    ) {
        Ok(value) => value,
        Err(error) => return refuse(scene, &error),
    };
    if let Err(error) = validate_optional_backends(&args, &env) {
        return refuse(scene, &error);
    }

    let gate = match resolve_gate_admission(args.gate_bin.as_deref(), &env) {
        Ok(gate) => gate,
        Err(error) => return refuse(scene, &error),
    };

    if let GateAdmission::External(path) = &gate {
        args.gate_bin = Some(path.clone());
    }
    if let Some(build) = &bevy_build {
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
            AdmissionOutcome::Refused(error) => return refuse(scene, &error),
        }
        if let Err(error) = require_executable_path(&build.host_path, "built Bevy capture host") {
            return refuse(scene, &error);
        }
    }

    let self_exe = match std::env::current_exe() {
        Ok(path) => path,
        Err(error) => {
            return refuse(
                scene,
                &format!("cannot resolve current executable: {error}"),
            );
        }
    };
    if let Some(sig) = stopped_signal() {
        return signal_exit_code(sig);
    }
    args.bevy_host = Some(host_program);
    let destination = match ReceiptDirectory::try_select(&mut args.receipt_dir, || {
        let path = default_receipt_dir(&root, scene, SystemTime::now());
        bevy::default_destination(&root, &pack, &path)
    }) {
        Ok(destination) => destination,
        Err(error) => return refuse(scene, &error),
    };
    let receipt_path = destination.file("receipt.json");
    let worker_receipt = WorkerReceipt::new(receipt_path, |report| report["pass"] == true);
    let inner_args = args.to_internal_args(&root);
    let mut extra_env = Vec::new();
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
        &self_exe,
        1,
        &inner_args,
        &root,
        &extra_env,
        worker_receipt,
    ) {
        AdmissionOutcome::Exit(code) => code,
        AdmissionOutcome::Refused(error) => refuse(scene, &error),
    }
}

fn run_locked_ending(args: &EndingArgs) -> u8 {
    let scene = args.scene;
    let cancel = match install_supervision() {
        Ok(flag) => flag,
        Err(error) => return refuse(scene, &error),
    };
    if let Some(sig) = stopped_signal() {
        return signal_exit_code(sig);
    }
    let env = match capture_environment() {
        Ok(env) => env,
        Err(error) => return refuse(scene, &error),
    };
    if env
        .get(HEAVY_LOCK_HELD_ENV)
        .is_none_or(|value| value.is_empty())
    {
        return refuse(
            scene,
            &format!("--internal-held-ending requires {HEAVY_LOCK_HELD_ENV} from psiv-gate lock"),
        );
    }

    if let Err(error) = args.validate_options() {
        return refuse(scene, &error);
    }
    let root = match resolve_repo_root(args.root.as_deref()) {
        Ok(root) => root,
        Err(error) => return refuse(scene, &error),
    };
    if let Err(error) = crate::certification::admission::verify_capture_handoff(
        args.gate_bin.as_deref(),
        &root,
        &env,
    ) {
        return stopped_signal().map_or_else(|| refuse(scene, &error), signal_exit_code);
    }
    if let Some(receipt_dir) = args.receipt_dir.as_deref()
        && let Err(error) = validate_receipt_dir_available(receipt_dir)
    {
        return refuse(scene, &error);
    }
    let host = match BevyHost::resolve(&root, args.bevy_host.as_deref(), &env) {
        Ok(host) => host,
        Err(error) => return refuse(scene, &error),
    };
    if let Some(dir) = &args.receipt_dir
        && let Err(error) = bevy::check_destination(dir, &host.pack)
    {
        return refuse(scene, &error.to_string());
    }
    let backends = match validate_optional_backends(args, &env) {
        Ok(backends) => backends,
        Err(error) => return refuse(scene, &error),
    };
    let self_exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(error) => {
            return refuse(
                scene,
                &format!("cannot resolve current executable: {error}"),
            );
        }
    };
    if let Some(sig) = stopped_signal() {
        reap_descendants();
        return signal_exit_code(sig);
    }

    let provenance = collect_git_provenance(&root);
    let receipt_dir = args
        .receipt_dir
        .clone()
        .unwrap_or_else(|| default_receipt_dir(&root, scene, SystemTime::now()));

    let mut config = EndingRunConfig::with_host(&root, host)
        .with_native_timeout(Duration::from_secs(args.native_timeout_secs))
        .with_compare(backends.compare)
        .with_inherited_env(env)
        .with_pdeathsig_self_exe(&self_exe);
    if let Some(host) = backends.oracle_host {
        config = config.with_oracle_host(host);
    }
    if let Some(secs) = args.oracle_timeout_secs {
        config = config.with_oracle_timeout(Duration::from_secs(secs));
    }
    if let Some(flag) = cancel {
        config = config.with_cancel(flag);
    }

    let result = run_ending_scene(scene, &receipt_dir, provenance, &config);
    reap_descendants();

    let stop_sig = stopped_signal();
    match result {
        Ok(mut outcome) => {
            let publication = if stop_sig.is_none() {
                let mut out = crate::output::stdout();
                serde_json::to_string_pretty(&outcome.receipt)
                    .map_err(|error| error.to_string())
                    .and_then(|text| {
                        writeln!(out, "{text}")
                            .and_then(|()| out.flush())
                            .map_err(|error| error.to_string())
                    })
            } else {
                Ok(())
            };
            if let Some(sig) = stop_sig.or_else(stopped_signal) {
                let reason = format_stop_signal(sig);
                if let Err(error) = outcome.interrupt(reason.clone()) {
                    let _ = writeln!(
                        crate::output::stderr(),
                        "cannot record ending interruption: {error}"
                    );
                }
                let _ = writeln!(
                    crate::output::stderr(),
                    "ending {}: {reason}",
                    scene.as_str()
                );
                return signal_exit_code(sig);
            }
            if let Err(error) = publication {
                let _ = writeln!(
                    crate::output::stderr(),
                    "ending {}: {error}",
                    scene.as_str()
                );
                return EXIT_FAIL;
            }
            EXIT_OK
        }
        Err(EndingError::Validation(message)) => {
            if let Some(sig) = stop_sig {
                return signal_exit_code(sig);
            }
            refuse(scene, &message)
        }
        Err(EndingError::Runtime(message)) => {
            if let Some(sig) = stop_sig {
                let mut err = crate::output::stderr();
                let _ = writeln!(
                    err,
                    "ending {}: {} ({message})",
                    scene.as_str(),
                    format_stop_signal(sig)
                );
                let _ = err.flush();
                return signal_exit_code(sig);
            }
            let mut err = crate::output::stderr();
            let _ = writeln!(err, "ending {}: {message}", scene.as_str());
            let _ = err.flush();
            EXIT_FAIL
        }
        Err(EndingError::Interrupted(message)) => {
            let mut err = crate::output::stderr();
            let _ = writeln!(err, "ending {}: {message}", scene.as_str());
            let _ = err.flush();
            stop_sig.map_or(EXIT_INTERRUPTED, signal_exit_code)
        }
    }
}

/// Entry point for `psiv-native-verify ending <staff|credits> [ARGS...]`.
pub fn run_ending(args: &[String], handoff: HandoffMode) -> u8 {
    let action = match parse_ending_args(args) {
        Ok(action) => action,
        Err(error) => {
            let mut err = crate::output::stderr();
            let _ = writeln!(err, "psiv-native-verify ending: {error}");
            let _ = writeln!(err, "{ENDING_USAGE}");
            let _ = err.flush();
            return EXIT_REFUSED;
        }
    };
    match action {
        EndingAction::Help => {
            let mut out = crate::output::stdout();
            let _ = writeln!(out, "{ENDING_USAGE}");
            let _ = out.flush();
            EXIT_OK
        }
        EndingAction::Run(parsed) => {
            if parsed.internal_held_ending {
                match parsed.absolutize() {
                    Ok(args) => crate::certification::admission::worker_exit(
                        run_locked_ending(&args),
                        || {
                            args.receipt_dir
                                .as_ref()
                                .map(|dir| dir.join("receipt.json"))
                        },
                    ),
                    Err(error) => refuse(parsed.scene, &error),
                }
            } else {
                run_outer(&parsed, handoff)
            }
        }
    }
}
