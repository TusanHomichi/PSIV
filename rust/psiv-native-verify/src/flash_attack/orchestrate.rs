//! Production CLI orchestration for `psiv-native-verify flash-attack` (`#887`).
//!
//! Coordinates preflight validation, optional extension+verifier build under
//! `psiv-gate lock run --class extension`, outer heavy-lock admission through
//! `psiv-gate lock run --class godot --slots 1`, run-root isolation,
//! `PR_SET_PDEATHSIG`-armed process execution, and summary output matching
//! `tools/verify_native_flash_attack.py`.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::certification::admission::{
    AdmissionOutcome, GateAdmission, HEAVY_LOCK_HELD_ENV, ReceiptDirectory, WorkerReceipt,
    require_executable_path, resolve_gate_admission, resolve_repo_root, resolve_tool,
    run_admitted_extension_build, run_admitted_godot_handoff, verifier_path,
};
use crate::certification::bevy::{self, CaptureBackendKind};
use crate::certification::orchestrate::{
    HandoffMode, capture_environment, format_stop_signal, install_supervision, reap_descendants,
    signal_exit_code, stopped_signal,
};
use crate::certification::provenance::collect_git_provenance;
use crate::certification::runner::ExitLeakBackend;
use crate::godot::{GodotEnv, GodotExecutable, VERSION_FILE, resolve};

use super::bevy::{BevyFlashConfig, run_bevy_flash_attack_cases};
use super::cli::{FLASH_ATTACK_USAGE, FlashAttackAction, FlashAttackArgs, parse_flash_attack_args};
use super::runner::{FlashAttackError, FlashAttackRunConfig, run_flash_attack_cases};
use super::verdict::{
    default_receipt_dir, format_case_line, format_interrupted_line, format_summary_line,
    load_receipt_enemy_ids,
};
use super::{DRIVER_RELATIVE_PATH, RECEIPTS_RELATIVE_PATH};
use crate::driver::{read_regular_driver, validate_receipt_dir_available};

const EXIT_OK: u8 = 0;
const EXIT_FAIL: u8 = 1;
const EXIT_REFUSED: u8 = 2;
const EXIT_INTERRUPTED: u8 = 130;

const BUILD_PACKAGES: &[&str] = &["psiv-godot", "psiv-native-verify"];

enum FlashHost {
    Godot(GodotExecutable),
    Bevy { program: PathBuf, pack: PathBuf },
}

fn refuse(message: &str) -> u8 {
    let mut err = crate::output::stderr();
    let _ = writeln!(err, "flash attack: refused, {message}");
    let _ = err.flush();
    stopped_signal().map_or(EXIT_REFUSED, signal_exit_code)
}

fn validate_exit_leaks_backend(args: &FlashAttackArgs) -> Result<ExitLeakBackend, String> {
    match &args.exit_leaks_bin {
        Some(path) => Ok(ExitLeakBackend::Command(require_executable_path(
            path,
            "--exit-leaks-bin",
        )?)),
        None => Ok(ExitLeakBackend::InProcess),
    }
}

fn resolve_host(
    args: &FlashAttackArgs,
    root: &Path,
    env: &BTreeMap<String, String>,
) -> Result<FlashHost, String> {
    args.validate_options()?;
    let _ = load_receipt_enemy_ids(&root.join(RECEIPTS_RELATIVE_PATH))?;
    if let Some(receipt_dir) = args.receipt_dir.as_deref() {
        validate_receipt_dir_available(receipt_dir)?;
    }
    match args.backend {
        CaptureBackendKind::Godot => {
            let _ = read_regular_driver(&root.join(DRIVER_RELATIVE_PATH))?;
            resolve(&GodotEnv::from_process(), &root.join(VERSION_FILE))
                .map(FlashHost::Godot)
                .map_err(|error| error.to_string())
        }
        CaptureBackendKind::Bevy => {
            let program = bevy::resolve_bevy_host(args.bevy_host.as_deref(), env)?;
            let pack = bevy::resolve_runtime_pack(root)?;
            if let Some(dir) = &args.receipt_dir {
                bevy::check_destination(dir, &pack).map_err(|error| error.to_string())?;
            }
            Ok(FlashHost::Bevy { program, pack })
        }
    }
}

fn run_outer(args: &FlashAttackArgs, handoff: HandoffMode) -> u8 {
    if handoff == HandoffMode::Cli
        && let Err(error) = install_supervision()
    {
        return refuse(&error);
    }
    if let Some(sig) = stopped_signal() {
        return signal_exit_code(sig);
    }
    let mut args = match args.absolutize() {
        Ok(args) => args,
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

    // Preflight arguments, inputs, host, and tool overrides before running any
    // build or acquiring any heavy-lock slot so refusals exit 2 cleanly.
    let mut extra_env = Vec::new();
    let mut resolved_pack = None;
    match resolve_host(&args, &root, &env) {
        Ok(FlashHost::Godot(godot)) => extra_env.push((
            crate::godot::ENV.to_owned(),
            godot.path().as_os_str().to_owned(),
        )),
        Ok(FlashHost::Bevy { program, pack }) => {
            args.bevy_host = Some(program);
            resolved_pack = Some(pack);
        }
        Err(error) => return refuse(&error),
    }
    if let Err(error) = validate_exit_leaks_backend(&args) {
        return refuse(&error);
    }

    let gate = match resolve_gate_admission(args.gate_bin.as_deref(), &env) {
        Ok(gate) => gate,
        Err(error) => return refuse(&error),
    };

    if let GateAdmission::External(path) = &gate {
        args.gate_bin = Some(path.clone());
    }
    let cargo_bin: Option<PathBuf> = if args.backend == CaptureBackendKind::Godot && !args.no_build
    {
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

    let self_exe = if let Some(cargo_bin) = cargo_bin {
        match run_admitted_extension_build(&gate, &cargo_bin, &root, BUILD_PACKAGES) {
            AdmissionOutcome::Exit(0) => {}
            AdmissionOutcome::Exit(code) => return code,
            AdmissionOutcome::Refused(error) => return refuse(&error),
        }
        match require_executable_path(&verifier_path(&root), "built verifier") {
            Ok(path) => path,
            Err(error) => return refuse(&error),
        }
    } else {
        match std::env::current_exe() {
            Ok(exe) => exe,
            Err(error) => return refuse(&format!("cannot resolve current executable: {error}")),
        }
    };
    if let Some(sig) = stopped_signal() {
        return signal_exit_code(sig);
    }

    let destination = match ReceiptDirectory::try_select(&mut args.receipt_dir, || {
        let path = default_receipt_dir(&root, &collect_git_provenance(&root), SystemTime::now());
        match args.backend {
            CaptureBackendKind::Godot => Ok(path),
            CaptureBackendKind::Bevy => {
                let pack = resolved_pack.as_deref().ok_or_else(|| {
                    "missing resolved runtime pack for Bevy default receipt".to_owned()
                })?;
                bevy::default_destination(&root, pack, &path)
            }
        }
    }) {
        Ok(destination) => destination,
        Err(error) => return refuse(&error),
    };
    let path = destination.file("receipt.json");
    let cases = args.effective_cases();
    let expected_backend = args.backend;
    let worker_receipt = WorkerReceipt::new(path, move |report| {
        let backend_matches = match expected_backend {
            CaptureBackendKind::Godot => report.get("backend").is_none(),
            CaptureBackendKind::Bevy => report["backend"] == "bevy",
        };
        backend_matches
            && report["cases"].as_array().is_some_and(|rows| {
                rows.len() == cases.len()
                    && rows.iter().zip(&cases).all(|(row, case)| {
                        row["case"] == case.name
                            && row["formation"] == case.formation_hex()
                            && row["pass"] == true
                    })
            })
    });
    let inner_args = args.to_internal_args(&root);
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
        AdmissionOutcome::Refused(error) => refuse(&error),
    }
}

fn run_locked_flash_attack(args: &FlashAttackArgs) -> u8 {
    let cancel = match install_supervision() {
        Ok(flag) => flag,
        Err(error) => return refuse(&error),
    };
    if let Some(sig) = stopped_signal() {
        return signal_exit_code(sig);
    }
    let env = match capture_environment() {
        Ok(env) => env,
        Err(error) => return refuse(&error),
    };
    if env
        .get(HEAVY_LOCK_HELD_ENV)
        .is_none_or(|value| value.is_empty())
    {
        return refuse(&format!(
            "--internal-held-flash-attack requires {HEAVY_LOCK_HELD_ENV} from psiv-gate lock"
        ));
    }

    if let Err(error) = args.validate_options() {
        return refuse(&error);
    }
    let root = match resolve_repo_root(args.root.as_deref()) {
        Ok(root) => root,
        Err(error) => return refuse(&error),
    };
    if let Err(error) =
        crate::certification::admission::verify_godot_handoff(args.gate_bin.as_deref(), &root, &env)
    {
        return stopped_signal().map_or_else(|| refuse(&error), signal_exit_code);
    }
    let self_exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(error) => return refuse(&format!("cannot resolve current executable: {error}")),
    };
    if let Some(sig) = stopped_signal() {
        reap_descendants();
        return signal_exit_code(sig);
    }

    let provenance = collect_git_provenance(&root);
    let receipt_dir = args
        .receipt_dir
        .clone()
        .unwrap_or_else(|| default_receipt_dir(&root, &provenance, SystemTime::now()));
    let cases = args.effective_cases();

    let result = match args.backend {
        CaptureBackendKind::Godot => {
            let godot = match resolve(&GodotEnv::from_process(), &root.join(VERSION_FILE)) {
                Ok(godot) => godot,
                Err(error) => return refuse(&error.to_string()),
            };
            let exit_leaks = match validate_exit_leaks_backend(args) {
                Ok(backend) => backend,
                Err(error) => return refuse(&error),
            };
            let mut config = FlashAttackRunConfig::new(&root, godot)
                .with_case_timeout(Duration::from_secs(args.case_timeout_secs))
                .with_exit_leaks(exit_leaks)
                .with_inherited_env(env)
                .with_pdeathsig_self_exe(&self_exe);
            if let Some(flag) = cancel {
                config = config.with_cancel(flag);
            }
            run_flash_attack_cases(&cases, &receipt_dir, provenance, &config, |verdict| {
                let mut out = crate::output::stdout();
                let _ = writeln!(out, "{}", format_case_line(verdict));
                let _ = out.flush();
            })
        }
        CaptureBackendKind::Bevy => {
            let bevy_host = match bevy::resolve_bevy_host(args.bevy_host.as_deref(), &env) {
                Ok(path) => path,
                Err(error) => return refuse(&error),
            };
            let runtime_pack = match bevy::resolve_runtime_pack(&root) {
                Ok(pack) => pack,
                Err(error) => return refuse(&error),
            };
            let mut config = BevyFlashConfig::new(&root, bevy_host, runtime_pack)
                .with_case_timeout(Duration::from_secs(args.case_timeout_secs))
                .with_inherited_env(env)
                .with_pdeathsig_self_exe(&self_exe);
            if let Some(flag) = cancel {
                config = config.with_cancel(flag);
            }
            run_bevy_flash_attack_cases(&cases, &receipt_dir, provenance, &config, |verdict| {
                let mut out = crate::output::stdout();
                let _ = writeln!(out, "{}", format_case_line(verdict));
                let _ = out.flush();
            })
        }
    };
    // Ensure zero Godot or detached descendants outlive this process before
    // returning control to `psiv-gate lock run`.
    reap_descendants();

    let stop_sig = stopped_signal();
    match result {
        Ok(mut outcome) => {
            let mut out = crate::output::stdout();
            if stop_sig.is_none() && outcome.interrupted.is_none() {
                let _ = writeln!(
                    out,
                    "{}",
                    format_summary_line(&outcome.receipt, &receipt_dir, &root)
                );
                let _ = out.flush();
            }
            // A stop may arrive while reaping or waiting for the output reader.
            // Revoke any previously published success before the lock is released.
            let stop = stop_sig.or_else(stopped_signal);
            if let Some(sig) = stop
                && outcome.receipt.interrupted.is_none()
            {
                outcome.receipt.interrupt(format_stop_signal(sig));
                if let Err(error) = super::verdict::write_receipt(&receipt_dir, &outcome.receipt) {
                    let _ = writeln!(
                        crate::output::stderr(),
                        "cannot record flash interruption: {error}"
                    );
                }
            }
            if let Some(reason) = outcome.receipt.interrupted.as_deref() {
                let _ = writeln!(
                    out,
                    "{}",
                    format_interrupted_line(
                        reason,
                        outcome.receipt.cases.len(),
                        cases.len(),
                        &receipt_dir,
                        &root,
                    )
                );
                let _ = out.flush();
                return stop.map_or(EXIT_INTERRUPTED, signal_exit_code);
            }
            if outcome.all_passed() {
                EXIT_OK
            } else {
                EXIT_FAIL
            }
        }
        Err(FlashAttackError::Validation(message)) => {
            if let Some(sig) = stop_sig {
                return signal_exit_code(sig);
            }
            refuse(&message)
        }
        Err(FlashAttackError::Runtime(message)) => {
            if let Some(sig) = stop_sig {
                let mut err = crate::output::stderr();
                let _ = writeln!(err, "flash attack: {} ({message})", format_stop_signal(sig));
                let _ = err.flush();
                return signal_exit_code(sig);
            }
            let mut err = crate::output::stderr();
            let _ = writeln!(err, "flash attack: {message}");
            let _ = err.flush();
            stopped_signal().map_or(EXIT_FAIL, signal_exit_code)
        }
        Err(FlashAttackError::Interrupted(message)) => {
            let mut out = crate::output::stdout();
            let _ = writeln!(out, "flash attack: {message}");
            let _ = out.flush();
            stop_sig
                .or_else(stopped_signal)
                .map_or(EXIT_INTERRUPTED, signal_exit_code)
        }
    }
}

/// Entry point for `psiv-native-verify flash-attack [ARGS...]`.
pub fn run_flash_attack(args: &[String], handoff: HandoffMode) -> u8 {
    let action = match parse_flash_attack_args(args) {
        Ok(action) => action,
        Err(error) => {
            let mut err = crate::output::stderr();
            let _ = writeln!(err, "psiv-native-verify flash-attack: {error}");
            let _ = writeln!(err, "{FLASH_ATTACK_USAGE}");
            let _ = err.flush();
            return EXIT_REFUSED;
        }
    };
    match action {
        FlashAttackAction::Help => {
            let mut out = crate::output::stdout();
            let _ = writeln!(out, "{FLASH_ATTACK_USAGE}");
            let _ = out.flush();
            EXIT_OK
        }
        FlashAttackAction::Run(parsed) => {
            if parsed.internal_held_flash_attack {
                match parsed.absolutize() {
                    Ok(args) => crate::certification::admission::worker_exit(
                        run_locked_flash_attack(&args),
                        || {
                            args.receipt_dir
                                .as_ref()
                                .map(|dir| dir.join("receipt.json"))
                        },
                    ),
                    Err(error) => refuse(&error),
                }
            } else {
                run_outer(&parsed, handoff)
            }
        }
    }
}
