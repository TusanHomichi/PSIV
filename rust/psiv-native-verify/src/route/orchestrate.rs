//! Production CLI orchestration for `psiv-native-verify route` (`#887`).
//!
//! Coordinates preflight validation, optional default `psiv-bevy-tape` build
//! under `psiv-gate lock run --class extension`, outer heavy-lock admission
//! through `psiv-gate lock run --class capture --slots 1`, and supervised
//! execution over [`super::bevy::run`].

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::certification::admission::{
    AdmissionOutcome, GateAdmission, HEAVY_LOCK_HELD_ENV, WorkerReceipt, is_executable_file,
    require_executable_path, resolve_gate_admission, resolve_repo_root,
    run_admitted_bevy_bin_build, run_admitted_capture_handoff,
};
use crate::certification::bevy::{self, BEVY_TAPE_BINARY};
use crate::certification::orchestrate::{
    HandoffMode, capture_environment, format_stop_signal, install_supervision, reap_descendants,
    signal_exit_code, stopped_signal,
};
use crate::scan::Scan;
use crate::tape::runner::resolve_regular_input;

use super::chapters::{LoadedRun, load_scanned_chapters};
use super::cli::{ROUTE_USAGE, RouteAction, RouteArgs, parse_route_args};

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
    let pack = pack
        .canonicalize()
        .map_err(|e| PreflightError::Cli(e.to_string()))?;

    Ok(PreflightedRoute {
        run_dir,
        loaded,
        tape,
        pack,
        campaign_bin,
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

    let preflighted = match preflight_route(&args, &root) {
        Ok(value) => value,
        Err(PreflightError::Cli(msg)) => return refuse_cli(&msg),
        Err(PreflightError::Route(msg)) => return refuse_route(&msg),
    };
    let (host, bevy_build) = match bevy::resolve_or_plan_bevy_host(
        &root,
        args.bevy_host.as_deref(),
        &env,
        BEVY_TAPE_BINARY,
        args.no_build,
    ) {
        Ok(value) => value,
        Err(error) => return refuse_cli(&error),
    };
    if bevy_build.is_none()
        && let Err(error) = super::bevy::preflight(&args, &root, &host, &preflighted)
    {
        return refuse_cli(&error);
    }

    let gate = match resolve_gate_admission(args.gate_bin.as_deref(), &env) {
        Ok(gate) => gate,
        Err(error) => return refuse_cli(&error),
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
            AdmissionOutcome::Refused(error) => return refuse_cli(&error),
        }
        if let Err(error) = require_executable_path(&build.host_path, "built Bevy tape host") {
            return refuse_cli(&error);
        }
        if let Err(error) = super::bevy::preflight(&args, &root, &build.host_path, &preflighted) {
            return refuse_cli(&error);
        }
    }

    let self_exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(error) => return refuse_cli(&format!("cannot resolve current executable: {error}")),
    };
    args.bevy_host = Some(host);
    let worker_receipt = WorkerReceipt::new(args.summary_path(), |report| report["pass"] == true);
    let inner_args = args.to_internal_route_args(&root);
    match run_admitted_capture_handoff(&gate, &self_exe, 1, &inner_args, &root, &[], worker_receipt)
    {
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
    if let Err(error) = crate::certification::admission::verify_capture_handoff(
        args.gate_bin.as_deref(),
        &root,
        &env,
    ) {
        return refuse_cli(&error);
    }
    let preflighted = match preflight_route(args, &root) {
        Ok(preflighted) => preflighted,
        Err(PreflightError::Cli(msg)) => return refuse_cli(&msg),
        Err(PreflightError::Route(msg)) => return refuse_route(&msg),
    };
    let host = match bevy::resolve_bevy_host(args.bevy_host.as_deref(), &env) {
        Ok(path) => path,
        Err(error) => return refuse_cli(&error),
    };
    if let Err(error) = super::bevy::preflight(args, &root, &host, &preflighted) {
        return refuse_cli(&error);
    }
    let result = super::bevy::run(args, &root, &host, &preflighted, &env, cancel.as_deref());
    reap_descendants();
    result.unwrap_or_else(|error| {
        if let Some(sig) = stopped_signal() {
            signal_exit_code(sig)
        } else if crate::driver::interruption_reason(cancel.as_deref()).is_some() {
            EXIT_FAIL
        } else {
            refuse_route(&error)
        }
    })
}

pub(super) struct RouteReport {
    pub(super) header: String,
    pub(super) detail: String,
    pub(super) pass: bool,
    pub(super) interrupted: Option<String>,
}

impl RouteReport {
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
            refuse_cli("native route verification requires Linux process supervision")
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
