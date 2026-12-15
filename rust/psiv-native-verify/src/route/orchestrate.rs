//! Production CLI orchestration for `psiv-native-verify route` (`#887`).
//!
//! Coordinates preflight validation, outer heavy-lock admission through
//! `psiv-gate lock run --class godot --slots 1`, supervision via
//! [`crate::certification::orchestrate`], in-process execution over
//! [`super::runner`] and [`crate::tape::replay_tape`], and summary output.

use std::fs;
use std::io::{ErrorKind, Write};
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
use crate::godot::{GodotEnv, VERSION_FILE, is_executable_file, resolve};
use crate::scan::Scan;
use crate::tape::runner::resolve_regular_input;
use crate::tape::{TapeBackend, TapeRunConfig};

use super::chapters::{LoadedRun, load_scanned_chapters};
use super::cli::{ROUTE_USAGE, RouteAction, RouteArgs, parse_route_args};
use super::runner::{RouteRunConfig, run_continue_probes, verify_route_replay};

const EXIT_OK: u8 = 0;
const EXIT_FAIL: u8 = 1;
const EXIT_REFUSED: u8 = 2;
const EXIT_INTERRUPTED: u8 = 130;

fn refuse_cli(message: &str) -> u8 {
    let mut err = crate::output::stderr();
    let _ = writeln!(err, "psiv-native-verify route: {message}");
    let _ = err.flush();
    stopped_signal().map_or(EXIT_REFUSED, signal_exit_code)
}

fn refuse_route(message: &str) -> u8 {
    let mut out = crate::output::stdout();
    let _ = writeln!(out, "native route: REFUSED: {message}");
    let _ = out.flush();
    stopped_signal().map_or(EXIT_FAIL, signal_exit_code)
}

struct ResolvedRouteBackends {
    exit_leaks: ExitLeakBackend,
    xvfb_run_bin: Option<PathBuf>,
}

fn validate_optional_backends(args: &RouteArgs) -> Result<ResolvedRouteBackends, String> {
    let exit_leaks = match &args.exit_leaks_bin {
        Some(path) => ExitLeakBackend::Command(require_executable_path(path, "--exit-leaks-bin")?),
        None => ExitLeakBackend::InProcess,
    };
    let xvfb_run_bin = match &args.xvfb_run_bin {
        Some(path) => Some(require_executable_path(path, "--xvfb-run-bin")?),
        None => None,
    };
    Ok(ResolvedRouteBackends {
        exit_leaks,
        xvfb_run_bin,
    })
}

enum PreflightError {
    Cli(String),
    Route(String),
}

pub(super) struct PreflightedRoute {
    pub(super) run_dir: PathBuf,
    pub(super) loaded: LoadedRun,
    pub(super) tape: PathBuf,
    pub(super) pack: PathBuf,
    pub(super) campaign_bin: Option<PathBuf>,
}

fn preflight_route(args: &RouteArgs, root: &Path) -> Result<PreflightedRoute, PreflightError> {
    args.validate_options().map_err(PreflightError::Cli)?;

    let run_dir = fs::canonicalize(&args.run_dir).map_err(|error| {
        PreflightError::Route(format!(
            "cannot resolve --run-dir {}: {error}",
            args.run_dir.display()
        ))
    })?;
    if !run_dir.is_dir() {
        return Err(PreflightError::Route(format!(
            "--run-dir {} is not a directory",
            run_dir.display()
        )));
    }
    let scan = Scan::UntilStop(None);
    let loaded = load_scanned_chapters(&run_dir, args.until_chapter.as_deref(), scan)
        .map_err(|error| PreflightError::Route(error.to_string()))?;

    let tape = run_dir.join("run.tape");
    let campaign_bin = if args.continue_probes {
        let bin = args
            .campaign_bin
            .clone()
            .unwrap_or_else(|| root.join("rust/target/release/psiv-campaign"));
        if !bin.is_file() {
            return Err(PreflightError::Route(format!(
                "{} is missing; build it with `cargo build --release -p psiv-campaign`",
                bin.display()
            )));
        }
        if !is_executable_file(&bin) {
            return Err(PreflightError::Route(format!(
                "{} is not executable",
                bin.display()
            )));
        }
        let resolved = fs::canonicalize(&bin).map_err(|error| {
            PreflightError::Route(format!("cannot resolve {}: {error}", bin.display()))
        })?;
        Some(resolved)
    } else {
        if let Some(obs) = args.observations.as_deref() {
            let _ = resolve_regular_input(obs, "--observations")
                .map_err(|error| PreflightError::Cli(error.to_string()))?;
        }
        None
    };

    if fs::symlink_metadata(&args.out).is_ok() {
        return Err(PreflightError::Cli(format!(
            "output directory already exists: {}",
            args.out.display()
        )));
    }

    let pack = args
        .pack
        .clone()
        .unwrap_or_else(|| root.join("runtime-pack"));
    let _ = scan
        .pack_manifest_sha256(&pack)
        .map_err(|error| PreflightError::Cli(error.to_string()))?;

    let mut resolved = PreflightedRoute {
        run_dir,
        loaded,
        tape,
        pack,
        campaign_bin,
    };
    if let TapeBackend::Bevy { host } = &args.backend {
        resolved.pack = resolved
            .pack
            .canonicalize()
            .map_err(|e| PreflightError::Cli(e.to_string()))?;
        super::bevy::preflight(args, root, host, &resolved).map_err(PreflightError::Cli)?;
    }
    Ok(resolved)
}

fn create_fresh_output_dir(out: &Path) -> Result<(), PreflightError> {
    if let Some(parent) = out.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|error| {
            PreflightError::Route(format!("cannot create {}: {error}", parent.display()))
        })?;
    }
    fs::create_dir(out).map_err(|error| {
        if error.kind() == ErrorKind::AlreadyExists {
            PreflightError::Cli(format!(
                "output directory already exists: {}",
                out.display()
            ))
        } else {
            PreflightError::Route(format!("cannot create {}: {error}", out.display()))
        }
    })
}

fn run_outer(args: &RouteArgs, handoff: HandoffMode) -> u8 {
    if handoff == HandoffMode::Cli
        && let Err(error) = install_supervision()
    {
        return refuse_cli(&error);
    }
    if let Some(sig) = stopped_signal() {
        return signal_exit_code(sig);
    }
    if let Err(error) = args.validate_options() {
        return refuse_cli(&error);
    }
    let mut args = match args.absolutize() {
        Ok(args) => args,
        Err(error) => return refuse_cli(&error),
    };
    let root = match resolve_repo_root(args.root.as_deref()) {
        Ok(root) => root,
        Err(error) => return refuse_cli(&error),
    };
    let env = match capture_environment() {
        Ok(env) => env,
        Err(error) => return refuse_cli(&error),
    };

    // Preflight run directory, chapters, tape, optional campaign binary, pack,
    // Godot, and optional binaries before acquiring any heavy-lock slot so
    // refusals never block on or disturb active holders.
    if let Err(error) = preflight_route(&args, &root) {
        return match error {
            PreflightError::Cli(msg) => refuse_cli(&msg),
            PreflightError::Route(msg) => refuse_route(&msg),
        };
    }

    let mut extra_env = Vec::new();
    if args.backend == TapeBackend::Godot {
        let godot_env = GodotEnv::from_process();
        let godot = match resolve(&godot_env, &root.join(VERSION_FILE)) {
            Ok(godot) => godot,
            Err(error) => return refuse_cli(&error.to_string()),
        };
        if let Err(error) = validate_optional_backends(&args) {
            return refuse_cli(&error);
        }
        extra_env.push((
            crate::godot::ENV.to_owned(),
            godot.path().as_os_str().to_os_string(),
        ));
    }
    let gate = match resolve_gate_admission(args.gate_bin.as_deref(), &env) {
        Ok(gate) => gate,
        Err(error) => return refuse_cli(&error),
    };
    let self_exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(error) => return refuse_cli(&format!("cannot resolve current executable: {error}")),
    };
    if let GateAdmission::External(path) = &gate {
        args.gate_bin = Some(path.clone());
    }
    let worker_receipt = WorkerReceipt::new(args.summary_path(), |report| report["pass"] == true);
    let inner_args = args.to_internal_route_args(&root);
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
        AdmissionOutcome::Refused(error) => refuse_cli(&error),
    }
}

fn run_locked_route(args: &RouteArgs) -> u8 {
    let cancel = match install_supervision() {
        Ok(flag) => flag,
        Err(error) => return refuse_cli(&error),
    };
    if let Some(sig) = stopped_signal() {
        return signal_exit_code(sig);
    }
    let env = match capture_environment() {
        Ok(env) => env,
        Err(error) => return refuse_cli(&error),
    };
    if env
        .get(HEAVY_LOCK_HELD_ENV)
        .is_none_or(|value| value.is_empty())
    {
        return refuse_cli(&format!(
            "--internal-held-route requires {HEAVY_LOCK_HELD_ENV} from psiv-gate lock"
        ));
    }

    let root = match resolve_repo_root(args.root.as_deref()) {
        Ok(root) => root,
        Err(error) => return refuse_cli(&error),
    };
    #[cfg(target_os = "linux")]
    if let Err(error) =
        crate::certification::admission::verify_godot_handoff(args.gate_bin.as_deref(), &root, &env)
    {
        return refuse_cli(&error);
    }
    let preflighted = match preflight_route(args, &root) {
        Ok(preflighted) => preflighted,
        Err(PreflightError::Cli(msg)) => return refuse_cli(&msg),
        Err(PreflightError::Route(msg)) => return refuse_route(&msg),
    };
    if let TapeBackend::Bevy { host } = &args.backend {
        let result = super::bevy::run(args, &root, host, &preflighted, &env, cancel.as_deref());
        reap_descendants();
        return result.unwrap_or_else(|error| {
            if let Some(sig) = stopped_signal() {
                signal_exit_code(sig)
            } else if crate::driver::interruption_reason(cancel.as_deref()).is_some() {
                EXIT_FAIL
            } else {
                refuse_route(&error)
            }
        });
    }
    let godot_env = GodotEnv::from_process();
    let godot = match resolve(&godot_env, &root.join(VERSION_FILE)) {
        Ok(godot) => godot,
        Err(error) => return refuse_cli(&error.to_string()),
    };
    let backends = match validate_optional_backends(args) {
        Ok(backends) => backends,
        Err(error) => return refuse_cli(&error),
    };
    let self_exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(error) => return refuse_cli(&format!("cannot resolve current executable: {error}")),
    };
    if let Some(sig) = stopped_signal() {
        reap_descendants();
        return signal_exit_code(sig);
    }

    let out = match std::path::absolute(&args.out) {
        Ok(path) => path,
        Err(error) => {
            return refuse_cli(&format!(
                "cannot resolve --out {}: {error}",
                args.out.display()
            ));
        }
    };
    if let Err(error) = create_fresh_output_dir(&out) {
        return match error {
            PreflightError::Cli(msg) => refuse_cli(&msg),
            PreflightError::Route(msg) => refuse_route(&msg),
        };
    }

    let mut tape_config = TapeRunConfig::new(&root, &self_exe, godot)
        .with_exit_leaks(backends.exit_leaks)
        .with_inherited_env(env)
        .with_pdeathsig_self_exe(&self_exe);
    if let Some(xvfb_run) = backends.xvfb_run_bin {
        tape_config = tape_config.with_xvfb_run_bin(xvfb_run);
    }
    if let Some(flag) = cancel {
        tape_config = tape_config.with_cancel(flag);
    }
    let config = RouteRunConfig::new(tape_config);

    if args.continue_probes {
        let campaign_bin = preflighted
            .campaign_bin
            .expect("campaign_bin validated for --continue-probes");
        let result = run_continue_probes(
            &preflighted.loaded,
            &out,
            &campaign_bin,
            &preflighted.pack,
            args,
            &config,
        );
        reap_descendants();
        let mut outcome = match result {
            Ok(outcome) => outcome,
            Err(error) => return refused_replay(error),
        };
        let passed = outcome
            .summary
            .chapters
            .iter()
            .filter(|item| item.passed())
            .count();
        let total = outcome.summary.chapters.len();
        let report = RouteReport {
            header: "native route: CONTINUE probes ".into(),
            detail: format!(
                "{passed}/{total} chapter saves load and re-encode identically; summary={}",
                outcome.summary_path.display()
            ),
            pass: outcome.summary.pass,
            interrupted: outcome.summary.interrupted.clone(),
        };
        report.finish(&mut crate::output::stdout(), stopped_signal, |reason| {
            outcome.summary.interrupt(reason);
            super::chapters::write_text_atomic(
                &outcome.summary_path,
                &outcome.summary.to_pretty_json_line()?,
            )
        })
    } else {
        let result = verify_route_replay(
            args,
            &preflighted.loaded,
            &preflighted.run_dir,
            &preflighted.tape,
            &preflighted.pack,
            &out,
            &config,
        );
        reap_descendants();
        let mut outcome = match result {
            Ok(outcome) => outcome,
            Err(error) => return refused_replay(error),
        };
        let diagnostic = outcome
            .summary
            .error
            .as_deref()
            .map(|msg| format!("native tape: {msg}\n"))
            .unwrap_or_default();
        let report = RouteReport {
            header: format!("{diagnostic}{}native route: ", outcome.table),
            detail: format!(
                "{}/{} chapters match; {:.1}s; summary={}",
                outcome.summary.chapters_matched,
                outcome.summary.chapters_total,
                outcome.wall_s,
                outcome.summary_path.display()
            ),
            pass: outcome.summary.pass,
            interrupted: outcome.summary.interrupted.clone(),
        };
        report.finish(&mut crate::output::stdout(), stopped_signal, |reason| {
            outcome.summary.interrupt(reason);
            super::chapters::write_text_atomic(
                &outcome.summary_path,
                &outcome.summary.to_pretty_json_line()?,
            )
        })
    }
}

fn refused_replay(error: super::RouteError) -> u8 {
    stopped_signal().map_or_else(|| refuse_route(&error.to_string()), signal_exit_code)
}

pub(super) struct RouteReport {
    pub(super) header: String,
    pub(super) detail: String,
    pub(super) pass: bool,
    pub(super) interrupted: Option<String>,
}

impl RouteReport {
    /// Output can block even after the runner has atomically published its
    /// result. Sample the stop request on both sides of each flush so the
    /// saved verdict and the process status agree.
    pub(super) fn finish(
        self,
        out: &mut impl Write,
        signal: impl Fn() -> Option<u8>,
        mut record: impl FnMut(String) -> Result<(), super::RouteError>,
    ) -> u8 {
        let mut stop = None;
        let mut observe_stop = || {
            if stop.is_none()
                && let Some(sig) = signal()
            {
                stop = Some(sig);
                if let Err(error) = record(format_stop_signal(sig)) {
                    let _ = writeln!(
                        crate::output::stderr(),
                        "cannot record route interruption: {error}"
                    );
                }
            }
            stop
        };
        observe_stop();
        let _ = out.write_all(self.header.as_bytes());
        let _ = out.flush();
        let reason = observe_stop().map(format_stop_signal).or(self.interrupted);
        let (verdict, code) = match reason.as_deref() {
            Some(reason) => (reason, EXIT_INTERRUPTED),
            None if self.pass => ("PASS", EXIT_OK),
            None => ("FAIL", EXIT_FAIL),
        };
        let _ = writeln!(out, "{verdict}; {}", self.detail);
        let _ = out.flush();
        observe_stop().map_or(code, signal_exit_code)
    }
}

/// Entry point for `psiv-native-verify route [ARGS...]`.
pub fn run_route(args: &[String], handoff: HandoffMode) -> u8 {
    let action = match parse_route_args(args) {
        Ok(action) => action,
        Err(error) => {
            let mut err = crate::output::stderr();
            let _ = writeln!(err, "psiv-native-verify route: {error}");
            let _ = writeln!(err, "{ROUTE_USAGE}");
            let _ = err.flush();
            return EXIT_REFUSED;
        }
    };
    match action {
        RouteAction::Help => {
            let mut out = crate::output::stdout();
            let _ = writeln!(out, "{ROUTE_USAGE}");
            let _ = out.flush();
            EXIT_OK
        }
        RouteAction::Run(_) if !cfg!(target_os = "linux") => {
            refuse_cli("native route verification requires Linux /proc mapping evidence")
        }
        RouteAction::Run(parsed) => {
            if parsed.internal_held_route {
                match parsed.absolutize() {
                    Ok(args) => crate::certification::admission::worker_exit(
                        run_locked_route(&args),
                        || Some(args.summary_path()),
                    ),
                    Err(error) => refuse_cli(&error),
                }
            } else {
                run_outer(&parsed, handoff)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::io;

    struct StopOnFlush<'a> {
        remaining: usize,
        signal: &'a Cell<Option<u8>>,
        output: Vec<u8>,
    }

    impl Write for StopOnFlush<'_> {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            self.output.write(data)
        }

        fn flush(&mut self) -> io::Result<()> {
            self.remaining = self.remaining.saturating_sub(1);
            if self.remaining == 0 {
                self.signal.set(Some(15));
            }
            Ok(())
        }
    }

    #[test]
    fn stop_during_table_or_verdict_flush_invalidates_the_published_result() {
        for stop_at in [1, 2, 3] {
            let signal = Cell::new(None);
            let mut writer = StopOnFlush {
                remaining: stop_at,
                signal: &signal,
                output: Vec::new(),
            };
            let mut corrections = Vec::new();
            let report = RouteReport {
                header: "native route: ".into(),
                detail: "summary=test".into(),
                pass: true,
                interrupted: None,
            };
            let code = report.finish(
                &mut writer,
                || signal.get(),
                |reason| {
                    corrections.push(reason);
                    Ok(())
                },
            );
            let output = String::from_utf8(writer.output).unwrap();
            if stop_at <= 2 {
                assert_eq!(code, 143);
                assert_eq!(corrections, [format_stop_signal(15)]);
                if stop_at == 1 {
                    assert!(!output.contains("PASS"));
                }
            } else {
                assert_eq!(code, EXIT_OK);
                assert!(corrections.is_empty());
                assert_eq!(output, "native route: PASS; summary=test\n");
            }
        }
    }
}
