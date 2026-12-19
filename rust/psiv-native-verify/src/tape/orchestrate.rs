//! Production CLI orchestration for `psiv-native-verify tape` (`#887`).
//!
//! Coordinates preflight validation, optional default `psiv-bevy-tape` build
//! under `psiv-gate lock run --class extension`, outer heavy-lock admission
//! through `psiv-gate lock run --class capture --slots 1`, and supervised
//! execution over [`super::bevy::run`].

use std::fs;
use std::io::Write;
use std::path::Path;

use crate::certification::admission::{
    AdmissionOutcome, GateAdmission, HEAVY_LOCK_HELD_ENV, WorkerReceipt, require_executable_path,
    resolve_gate_admission, resolve_repo_root, run_admitted_bevy_bin_build,
    run_admitted_capture_handoff,
};
use crate::certification::bevy::{self, BEVY_TAPE_BINARY};
use crate::certification::orchestrate::{
    HandoffMode, capture_environment, install_supervision, signal_exit_code, stopped_signal,
};
use crate::scan::Scan;

use super::cli::{TAPE_USAGE, TapeAction, TapeArgs, parse_tape_args};
use super::runner::resolve_regular_input;

const EXIT_OK: u8 = 0;
const EXIT_REFUSED: u8 = 2;

pub(super) fn refuse(message: &str) -> u8 {
    let mut err = crate::output::stderr();
    let _ = writeln!(err, "psiv-native-verify tape: {message}");
    let _ = err.flush();
    stopped_signal().map_or(EXIT_REFUSED, signal_exit_code)
}

fn preflight_inputs(args: &TapeArgs, root: &Path) -> Result<(), String> {
    args.validate_options()?;
    let _ = resolve_regular_input(&args.tape, "--tape").map_err(|e| e.to_string())?;
    if let Some(p) = args.from_save.as_deref() {
        let _ = resolve_regular_input(p, "--from-save").map_err(|e| e.to_string())?;
    }
    if let Some(p) = args.expect_save.as_deref() {
        let _ = resolve_regular_input(p, "--expect-save").map_err(|e| e.to_string())?;
    }
    if let Some(p) = args.expect_written_save.as_deref() {
        let _ = resolve_regular_input(p, "--expect-written-save").map_err(|e| e.to_string())?;
    }
    if let Some(p) = args.checkpoints.as_deref() {
        let _ = resolve_regular_input(p, "--checkpoints").map_err(|e| e.to_string())?;
    }
    let pack = args
        .pack
        .clone()
        .unwrap_or_else(|| root.join("runtime-pack"));
    let _ = Scan::UntilStop(None)
        .pack_manifest_sha256(&pack)
        .map_err(|e| e.to_string())?;
    if fs::symlink_metadata(&args.out).is_ok() {
        return Err(format!(
            "output directory already exists: {}",
            args.out.display()
        ));
    }
    Ok(())
}

fn run_outer(args: &TapeArgs, handoff: HandoffMode) -> u8 {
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

    if let Err(error) = preflight_inputs(&args, &root) {
        return refuse(&error);
    }
    let (host, bevy_build) = match bevy::resolve_or_plan_bevy_host(
        &root,
        args.bevy_host.as_deref(),
        &env,
        BEVY_TAPE_BINARY,
        args.no_build,
    ) {
        Ok(value) => value,
        Err(error) => return refuse(&error),
    };
    if bevy_build.is_none()
        && let Err(error) = super::bevy::preflight(&args, &root, &host)
    {
        return refuse(&error);
    }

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
        if let Err(error) = require_executable_path(&build.host_path, "built Bevy tape host") {
            return refuse(&error);
        }
        if let Err(error) = super::bevy::preflight(&args, &root, &build.host_path) {
            return refuse(&error);
        }
    }

    let self_exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(error) => return refuse(&format!("cannot resolve current executable: {error}")),
    };
    args.bevy_host = Some(host);
    let worker_receipt = WorkerReceipt::new(args.out.join("receipt.json"), |report| {
        report["pass"] == true
    });
    let inner_args = args.to_internal_replay_args(&root);

    match run_admitted_capture_handoff(&gate, &self_exe, 1, &inner_args, &root, &[], worker_receipt)
    {
        AdmissionOutcome::Exit(code) => code,
        AdmissionOutcome::Refused(error) => refuse(&error),
    }
}

fn run_locked_replay(args: &TapeArgs) -> u8 {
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
            "--internal-held-replay requires {HEAVY_LOCK_HELD_ENV} from psiv-gate lock"
        ));
    }

    let root = match resolve_repo_root(args.root.as_deref()) {
        Ok(root) => root,
        Err(error) => return refuse(&error),
    };
    #[cfg(target_os = "linux")]
    if let Err(error) = crate::certification::admission::verify_capture_handoff(
        args.gate_bin.as_deref(),
        &root,
        &env,
    ) {
        return stopped_signal().map_or_else(|| refuse(&error), signal_exit_code);
    }
    if let Err(error) = preflight_inputs(args, &root) {
        return refuse(&error);
    }
    let host = match bevy::resolve_bevy_host(args.bevy_host.as_deref(), &env) {
        Ok(path) => path,
        Err(error) => return refuse(&error),
    };
    super::bevy::run(args, &root, &host, env, cancel.as_deref())
}

/// Entry point for `psiv-native-verify tape [ARGS...]`.
pub fn run_tape(args: &[String], handoff: HandoffMode) -> u8 {
    let action = match parse_tape_args(args) {
        Ok(action) => action,
        Err(error) => {
            let mut err = crate::output::stderr();
            let _ = writeln!(err, "psiv-native-verify tape: {error}");
            let _ = writeln!(err, "{TAPE_USAGE}");
            let _ = err.flush();
            return EXIT_REFUSED;
        }
    };
    match action {
        TapeAction::Help => {
            let mut out = crate::output::stdout();
            let _ = writeln!(out, "{TAPE_USAGE}");
            let _ = out.flush();
            EXIT_OK
        }
        TapeAction::Run(_) if !cfg!(target_os = "linux") => {
            refuse("native tape verification requires Linux process supervision")
        }
        TapeAction::Run(parsed) => {
            if parsed.internal_held_replay {
                match parsed.absolutize() {
                    Ok(args) => crate::certification::admission::worker_exit(
                        run_locked_replay(&args),
                        || Some(args.out.join("receipt.json")),
                    ),
                    Err(error) => refuse(&error),
                }
            } else {
                run_outer(&parsed, handoff)
            }
        }
    }
}
