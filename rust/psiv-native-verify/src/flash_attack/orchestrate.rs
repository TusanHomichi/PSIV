//! Production CLI orchestration for `psiv-native-verify flash-attack` (`#887`).
//!
//! Coordinates preflight validation, optional default `psiv-bevy-preview` build
//! under `psiv-gate lock run --class extension`, outer heavy-lock admission
//! through `psiv-gate lock run --class capture --slots 1`, and supervised
//! execution over [`super::bevy::run_bevy_flash_attack_cases`].

use std::io::Write;
use std::time::{Duration, SystemTime};

use crate::certification::admission::{
    AdmissionOutcome, GateAdmission, HEAVY_LOCK_HELD_ENV, ReceiptDirectory, WorkerReceipt,
    require_executable_path, resolve_gate_admission, resolve_repo_root,
    run_admitted_bevy_bin_build, run_admitted_capture_handoff,
};
use crate::certification::bevy::{self, BEVY_PREVIEW_BINARY};
use crate::certification::orchestrate::{
    HandoffMode, capture_environment, format_stop_signal, install_supervision, reap_descendants,
    signal_exit_code, stopped_signal,
};
use crate::certification::provenance::collect_git_provenance;
use crate::driver::validate_receipt_dir_available;

use super::RECEIPTS_RELATIVE_PATH;
use super::bevy::{BevyFlashConfig, run_bevy_flash_attack_cases};
use super::cli::{FLASH_ATTACK_USAGE, FlashAttackAction, FlashAttackArgs, parse_flash_attack_args};
use super::runner::FlashAttackError;
use super::verdict::{
    default_receipt_dir, format_case_line, format_interrupted_line, format_summary_line,
    load_receipt_enemy_ids,
};

const EXIT_OK: u8 = 0;
const EXIT_FAIL: u8 = 1;
const EXIT_REFUSED: u8 = 2;
const EXIT_INTERRUPTED: u8 = 130;

fn refuse(message: &str) -> u8 {
    let mut err = crate::output::stderr();
    let _ = writeln!(err, "flash attack: refused, {message}");
    let _ = err.flush();
    stopped_signal().map_or(EXIT_REFUSED, signal_exit_code)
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

    if let Err(error) = args.validate_options() {
        return refuse(&error);
    }
    if let Err(error) = load_receipt_enemy_ids(&root.join(RECEIPTS_RELATIVE_PATH)) {
        return refuse(&error);
    }
    if let Some(receipt_dir) = args.receipt_dir.as_deref()
        && let Err(error) = validate_receipt_dir_available(receipt_dir)
    {
        return refuse(&error);
    }
    let pack = match bevy::resolve_runtime_pack(&root) {
        Ok(pack) => pack,
        Err(error) => return refuse(&error),
    };
    if let Some(dir) = &args.receipt_dir
        && let Err(error) = bevy::check_destination(dir, &pack)
    {
        return refuse(&error.to_string());
    }
    let (program, bevy_build) = match bevy::resolve_or_plan_bevy_host(
        &root,
        args.bevy_host.as_deref(),
        &env,
        BEVY_PREVIEW_BINARY,
        args.no_build,
    ) {
        Ok(value) => value,
        Err(error) => return refuse(&error),
    };

    let gate = match resolve_gate_admission(args.gate_bin.as_deref(), &env) {
        Ok(gate) => gate,
        Err(error) => return refuse(&error),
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
            AdmissionOutcome::Refused(error) => return refuse(&error),
        }
        if let Err(error) = require_executable_path(&build.host_path, "built Bevy preview host") {
            return refuse(&error);
        }
    }

    let self_exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(error) => return refuse(&format!("cannot resolve current executable: {error}")),
    };
    if let Some(sig) = stopped_signal() {
        return signal_exit_code(sig);
    }

    args.bevy_host = Some(program);
    let destination = match ReceiptDirectory::try_select(&mut args.receipt_dir, || {
        let path = default_receipt_dir(&root, &collect_git_provenance(&root), SystemTime::now());
        bevy::default_destination(&root, &pack, &path)
    }) {
        Ok(destination) => destination,
        Err(error) => return refuse(&error),
    };
    let path = destination.file("receipt.json");
    let cases = args.effective_cases();
    let worker_receipt = WorkerReceipt::new(path, move |report| {
        report["backend"] == "bevy"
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
    match run_admitted_capture_handoff(&gate, &self_exe, 1, &inner_args, &root, &[], worker_receipt)
    {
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
    if let Err(error) = crate::certification::admission::verify_capture_handoff(
        args.gate_bin.as_deref(),
        &root,
        &env,
    ) {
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
    let result =
        run_bevy_flash_attack_cases(&cases, &receipt_dir, provenance, &config, |verdict| {
            let mut out = crate::output::stdout();
            let _ = writeln!(out, "{}", format_case_line(verdict));
            let _ = out.flush();
        });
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
