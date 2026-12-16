//! Production CLI orchestration for `psiv-native-verify ending <staff|credits>` (`#887`).
//!
//! Coordinates preflight validation, optional debug extension/tool build under
//! `psiv-gate lock run --class extension`, outer heavy-lock admission through
//! `psiv-gate lock run --class godot --slots 1`, `PR_SET_PDEATHSIG`-armed Xvfb
//! display leasing (or configured `--display`), run-root isolation, supervised
//! cancellation, and atomic receipt publication.
//!
//! Python is never spawned: when neither `--oracle-host` nor `PSIV_ORACLE_HOST`
//! is supplied, [`super::runner::run_ending_with_plan`] resolves and verifies
//! the oracle host binary directly in-process via
//! `psiv_oracle::host_binary::prepare_ending_verify_frame_dump`.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::certification::admission::{
    AdmissionOutcome, EXTENSION_BUILD_PACKAGES, GateAdmission, HEAVY_LOCK_HELD_ENV,
    ORACLE_HOST_ENV, ReceiptDirectory, WorkerReceipt, build_xvfb_config_with_trampoline,
    require_executable_path, resolve_explicit_oracle_host, resolve_gate_admission,
    resolve_repo_root, resolve_tool, run_admitted_extension_build, run_admitted_godot_handoff,
    verifier_path,
};
use crate::certification::bevy::{self, CaptureBackendKind};
use crate::certification::cli::OracleOption;
use crate::certification::display::DisplayMode;
use crate::certification::orchestrate::{
    HandoffMode, capture_environment, format_stop_signal, install_supervision, reap_descendants,
    signal_exit_code, stopped_signal,
};
use crate::certification::provenance::collect_git_provenance;
use crate::certification::runner::{CompareBackend, ExitLeakBackend};
use crate::driver::{read_regular_driver, validate_receipt_dir_available};
use crate::godot::{GodotEnv, VERSION_FILE, resolve};

use super::EndingScene;
use super::bevy::BevyHost;
use super::cli::{ENDING_USAGE, EndingAction, EndingArgs, parse_ending_args};
use super::runner::EndingHost;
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
    exit_leaks: ExitLeakBackend,
    oracle_host: Option<PathBuf>,
    xvfb_bin: Option<PathBuf>,
}

fn validate_optional_backends(
    args: &EndingArgs,
    env: &BTreeMap<String, String>,
) -> Result<ResolvedBackends, String> {
    let compare = match &args.compare_bin {
        Some(path) => CompareBackend::Command(require_executable_path(path, "--compare-bin")?),
        None => CompareBackend::InProcess,
    };
    let exit_leaks = match &args.exit_leaks_bin {
        Some(path) => ExitLeakBackend::Command(require_executable_path(path, "--exit-leaks-bin")?),
        None => ExitLeakBackend::InProcess,
    };
    let oracle_option = match &args.oracle_host {
        Some(path) => OracleOption::HostCommand(path.clone()),
        None => OracleOption::Auto,
    };
    let oracle_host = resolve_explicit_oracle_host(&oracle_option, env)?;
    let xvfb_bin = if args.backend == CaptureBackendKind::Godot && args.display.is_none() {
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

fn resolve_host(
    args: &EndingArgs,
    root: &Path,
    env: &BTreeMap<String, String>,
) -> Result<EndingHost, String> {
    args.validate_options()?;
    if let Some(receipt_dir) = args.receipt_dir.as_deref() {
        validate_receipt_dir_available(receipt_dir)?;
    }
    match args.backend {
        CaptureBackendKind::Godot => {
            read_regular_driver(&root.join(args.scene.driver()))?;
            resolve(&GodotEnv::from_process(), &root.join(VERSION_FILE))
                .map(EndingHost::Godot)
                .map_err(|error| error.to_string())
        }
        CaptureBackendKind::Bevy => {
            let host = BevyHost::resolve(root, args.bevy_host.as_deref(), env)?;
            if let Some(dir) = &args.receipt_dir {
                bevy::check_destination(dir, &host.pack).map_err(|error| error.to_string())?;
            }
            Ok(EndingHost::Bevy(host))
        }
    }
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

    // Pin caller-relative paths before the worker changes directories.
    let mut extra_env = Vec::new();
    match resolve_host(&args, &root, &env) {
        Ok(EndingHost::Godot(godot)) => extra_env.push((
            crate::godot::ENV.to_owned(),
            godot.path().as_os_str().to_owned(),
        )),
        Ok(EndingHost::Bevy(host)) => args.bevy_host = Some(host.program),
        Err(error) => return refuse(scene, &error),
    }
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
    let cargo_bin: Option<PathBuf> = if args.backend == CaptureBackendKind::Godot && !args.no_build
    {
        let manifest = root.join("rust/Cargo.toml");
        if !manifest.is_file() {
            return refuse(
                scene,
                &format!(
                    "missing Cargo manifest {} (pass --no-build or --root)",
                    manifest.display()
                ),
            );
        }
        match resolve_tool(
            args.cargo_bin.as_deref(),
            "cargo",
            "cargo",
            env.get("PATH").map(String::as_str),
        ) {
            Ok(path) => Some(path),
            Err(error) => return refuse(scene, &error),
        }
    } else {
        None
    };

    let self_exe = if let Some(cargo_bin) = cargo_bin {
        match run_admitted_extension_build(&gate, &cargo_bin, &root, EXTENSION_BUILD_PACKAGES) {
            AdmissionOutcome::Exit(0) => {}
            AdmissionOutcome::Exit(code) => return code,
            AdmissionOutcome::Refused(error) => return refuse(scene, &error),
        }
        match require_executable_path(&verifier_path(&root), "built verifier") {
            Ok(path) => path,
            Err(error) => return refuse(scene, &error),
        }
    } else {
        match std::env::current_exe() {
            Ok(path) => path,
            Err(error) => {
                return refuse(
                    scene,
                    &format!("cannot resolve current executable: {error}"),
                );
            }
        }
    };
    if let Some(sig) = stopped_signal() {
        return signal_exit_code(sig);
    }
    let destination = match ReceiptDirectory::try_select(&mut args.receipt_dir, || {
        let path = default_receipt_dir(&root, scene, SystemTime::now());
        match args.backend {
            CaptureBackendKind::Godot => Ok(path),
            CaptureBackendKind::Bevy => {
                bevy::default_destination(&root, &bevy::resolve_runtime_pack(&root)?, &path)
            }
        }
    }) {
        Ok(destination) => destination,
        Err(error) => return refuse(scene, &error),
    };
    let receipt_path = destination.file("receipt.json");
    let worker_receipt = WorkerReceipt::new(receipt_path, |report| report["pass"] == true);
    let inner_args = args.to_internal_args(&root);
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
    if let Err(error) =
        crate::certification::admission::verify_godot_handoff(args.gate_bin.as_deref(), &root, &env)
    {
        return stopped_signal().map_or_else(|| refuse(scene, &error), signal_exit_code);
    }
    let host = match resolve_host(args, &root, &env) {
        Ok(host) => host,
        Err(error) => return refuse(scene, &error),
    };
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
    let mut config = match EndingRunConfig::with_host(&root, host) {
        Ok(cfg) => cfg,
        Err(error) => return refuse(scene, &error),
    };
    if args.backend == CaptureBackendKind::Godot {
        let display = if let Some(display) = &args.display {
            DisplayMode::configured(display.clone())
        } else {
            let Some(xvfb_path) = backends.xvfb_bin else {
                return refuse(scene, "missing Xvfb executable");
            };
            DisplayMode::xvfb_with(build_xvfb_config_with_trampoline(
                &config.flags,
                &xvfb_path,
                &self_exe,
            ))
        };
        config = config
            .with_display(display)
            .with_exit_leaks(backends.exit_leaks);
    }
    if let Some(sig) = stopped_signal() {
        reap_descendants();
        return signal_exit_code(sig);
    }

    let provenance = collect_git_provenance(&root);
    let receipt_dir = args
        .receipt_dir
        .clone()
        .unwrap_or_else(|| default_receipt_dir(&root, scene, SystemTime::now()));

    config = config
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
    // Ensure zero oracle host, Xvfb, Godot, or detached descendants outlive
    // this process before returning control to `psiv-gate lock run`.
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
