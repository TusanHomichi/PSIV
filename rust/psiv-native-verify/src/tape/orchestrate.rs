//! Production CLI orchestration for `psiv-native-verify tape` (`#887`).
//!
//! Coordinates preflight validation, outer heavy-lock admission through
//! `psiv-gate lock run --class godot --slots 1`, run-root isolation,
//! `PR_SET_PDEATHSIG`-armed process execution via [`super::runner::replay_tape`],
//! and summary output matching `tools/verify_native_tape.py`.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::certification::admission::{
    AdmissionOutcome, GateAdmission, HEAVY_LOCK_HELD_ENV, WorkerReceipt, require_executable_path,
    resolve_gate_admission, resolve_repo_root, run_admitted_godot_handoff,
};
use crate::certification::orchestrate::{
    HandoffMode, capture_environment, format_stop_signal, install_supervision, reap_descendants,
    signal_exit_code, stopped_signal,
};
use crate::certification::runner::ExitLeakBackend;
use crate::godot::{GodotEnv, VERSION_FILE, resolve};

use super::cli::{TAPE_USAGE, TapeAction, TapeArgs, TapeBackend, parse_tape_args};
use super::env::format_tape_summary;
use super::evidence::pack_manifest_sha256;
use super::runner::{TapeError, TapeRunConfig, replay_tape, resolve_regular_input};

const EXIT_OK: u8 = 0;
const EXIT_FAIL: u8 = 1;
const EXIT_REFUSED: u8 = 2;
const EXIT_INTERRUPTED: u8 = 130;

pub(super) fn refuse(message: &str) -> u8 {
    let mut err = crate::output::stderr();
    let _ = writeln!(err, "psiv-native-verify tape: {message}");
    let _ = err.flush();
    stopped_signal().map_or(EXIT_REFUSED, signal_exit_code)
}

struct ResolvedTapeBackends {
    exit_leaks: ExitLeakBackend,
    xvfb_run_bin: Option<PathBuf>,
}

fn validate_optional_backends(args: &TapeArgs) -> Result<ResolvedTapeBackends, String> {
    let exit_leaks = match &args.exit_leaks_bin {
        Some(path) => ExitLeakBackend::Command(require_executable_path(path, "--exit-leaks-bin")?),
        None => ExitLeakBackend::InProcess,
    };
    let xvfb_run_bin = match &args.xvfb_run_bin {
        Some(path) => Some(require_executable_path(path, "--xvfb-run-bin")?),
        None => None,
    };
    Ok(ResolvedTapeBackends {
        exit_leaks,
        xvfb_run_bin,
    })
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
    if let Some(p) = args.rss_probe_save.as_deref() {
        let _ = resolve_regular_input(p, "--rss-probe-save").map_err(|e| e.to_string())?;
    }
    if let Some(p) = args.checkpoints.as_deref() {
        let _ = resolve_regular_input(p, "--checkpoints").map_err(|e| e.to_string())?;
    }
    let pack = args
        .pack
        .clone()
        .unwrap_or_else(|| root.join("runtime-pack"));
    let _ = pack_manifest_sha256(&pack).map_err(|e| e.to_string())?;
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

    // Preflight arguments, inputs, Godot, and optional binaries before acquiring
    // any heavy-lock slot so refusals never block on or disturb active holders.
    if let Err(error) = preflight_inputs(&args, &root) {
        return refuse(&error);
    }
    let extra_env = match &args.backend {
        TapeBackend::Godot => {
            let godot_env = GodotEnv::from_process();
            let godot = match resolve(&godot_env, &root.join(VERSION_FILE)) {
                Ok(godot) => godot,
                Err(error) => return refuse(&error.to_string()),
            };
            if let Err(error) = validate_optional_backends(&args) {
                return refuse(&error);
            }
            // Keep the probed editor when the worker changes to the checkout root.
            vec![(
                crate::godot::ENV.to_owned(),
                godot.path().as_os_str().to_os_string(),
            )]
        }
        TapeBackend::Bevy { host } => {
            if let Err(error) = super::bevy::preflight(&args, &root, host) {
                return refuse(&error);
            }
            Vec::new()
        }
    };

    let gate = match resolve_gate_admission(args.gate_bin.as_deref(), &env) {
        Ok(gate) => gate,
        Err(error) => return refuse(&error),
    };
    let self_exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(error) => return refuse(&format!("cannot resolve current executable: {error}")),
    };
    // Pin an environment override before the handoff changes the working
    // directory. The worker must query the helper that actually admitted it.
    if let GateAdmission::External(path) = &gate {
        args.gate_bin = Some(path.clone());
    }
    let worker_receipt = WorkerReceipt::new(args.out.join("receipt.json"), |report| {
        report["pass"] == true
    });
    let inner_args = args.to_internal_replay_args(&root);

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
    if let Err(error) =
        crate::certification::admission::verify_godot_handoff(args.gate_bin.as_deref(), &root, &env)
    {
        return stopped_signal().map_or_else(|| refuse(&error), signal_exit_code);
    }
    if let TapeBackend::Bevy { host } = &args.backend {
        if let Err(error) = preflight_inputs(args, &root) {
            return refuse(&error);
        }
        return super::bevy::run(args, &root, host, env, cancel.as_deref());
    }
    let godot_env = GodotEnv::from_process();
    let godot = match resolve(&godot_env, &root.join(VERSION_FILE)) {
        Ok(godot) => godot,
        Err(error) => return refuse(&error.to_string()),
    };
    let backends = match validate_optional_backends(args) {
        Ok(backends) => backends,
        Err(error) => return refuse(&error),
    };
    let self_exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(error) => return refuse(&format!("cannot resolve current executable: {error}")),
    };
    if let Some(sig) = stopped_signal() {
        reap_descendants();
        return signal_exit_code(sig);
    }

    let mut config = TapeRunConfig::new(&root, &self_exe, godot)
        .with_exit_leaks(backends.exit_leaks)
        .with_inherited_env(env)
        .with_pdeathsig_self_exe(&self_exe);
    if let Some(xvfb_run) = backends.xvfb_run_bin {
        config = config.with_xvfb_run_bin(xvfb_run);
    }
    if let Some(flag) = cancel {
        config = config.with_cancel(flag);
    }

    let result = replay_tape(args, &config);
    // Ensure zero replay, xvfb-run, or detached descendants outlive this
    // process before returning control to psiv-gate lock run.
    reap_descendants();

    let stop_sig = stopped_signal();
    match result {
        Ok(mut outcome) => {
            let mut out = crate::output::stdout();
            if stop_sig.is_none() {
                for line in format_tape_summary(&outcome) {
                    let _ = writeln!(out, "{line}");
                }
                let _ = out.flush();
            }
            if let Some(sig) = stop_sig.or_else(stopped_signal) {
                outcome.receipt.interrupt(format_stop_signal(sig));
                if let Err(error) = super::evidence::write_receipt(&args.out, &outcome.receipt) {
                    let _ = writeln!(
                        crate::output::stderr(),
                        "cannot record tape interruption: {error}"
                    );
                }
                let _ = writeln!(
                    out,
                    "native tape: {}; {:.2}s; receipt={}",
                    format_stop_signal(sig),
                    outcome.elapsed_s,
                    outcome.receipt_path.display()
                );
                let _ = out.flush();
                return signal_exit_code(sig);
            }
            if outcome.receipt.pass {
                EXIT_OK
            } else {
                EXIT_FAIL
            }
        }
        Err(TapeError::Validation(message)) => {
            if let Some(sig) = stop_sig {
                return signal_exit_code(sig);
            }
            refuse(&message)
        }
        Err(TapeError::Runtime(message)) => {
            if let Some(sig) = stop_sig {
                let mut err = crate::output::stderr();
                let _ = writeln!(
                    err,
                    "psiv-native-verify tape: {} ({message})",
                    format_stop_signal(sig)
                );
                let _ = err.flush();
                return signal_exit_code(sig);
            }
            let mut out = crate::output::stdout();
            let _ = writeln!(out, "native tape: {message}");
            let _ = out.flush();
            stopped_signal().map_or(EXIT_FAIL, signal_exit_code)
        }
        Err(TapeError::Interrupted(message)) => {
            let mut out = crate::output::stdout();
            let _ = writeln!(out, "native tape: {message}");
            let _ = out.flush();
            match stop_sig.or_else(stopped_signal) {
                Some(sig) => signal_exit_code(sig),
                None => EXIT_INTERRUPTED,
            }
        }
    }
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
        TapeAction::Run(_) if !cfg!(target_os = "linux") => refuse(
            "native tape verification requires Linux process supervision and Godot uses /proc mapping evidence",
        ),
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
