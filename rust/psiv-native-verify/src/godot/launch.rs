//! CLI execution for `psiv-native-verify godot` (`#887`).
//!
//! Routes every operation through the shared [`crate::godot`],
//! [`crate::run_root`], [`psiv_exit_leaks`], and `psiv_gate::supervise` APIs
//! with single-pass Godot resolution, strict run-root ownership cleanup, and
//! OS-level signal forwarding and descendant reaping on interruption.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;
use std::time::SystemTime;

use crate::certification::admission::{resolve_repo_root, resolve_tool_os};
use crate::certification::orchestrate::{
    ChildOutcome, exit_status_u8, install_supervision, signal_exit_code, stopped_signal,
    supervise_launch,
};
use crate::certification::provenance::utc_stamp;
use crate::run_root::{RunRoot, RunRootError, RunRootOptions, create_for_launch};

use super::cli::{GODOT_USAGE, GodotAction, GodotPinArgs, GodotRunArgs, parse_godot_args};
use super::command::validate_options;
use super::{
    DOWNLOAD_TIMEOUT_SECS, DOWNLOADS_FILE, GodotCommandOptions, GodotEnv, GodotError, VERSION_FILE,
    godot_command_for, pin, pin_with_fetcher, required_version, resolve,
};

const EXIT_OK: u8 = 0;
const EXIT_FAIL: u8 = 1;
const EXIT_USAGE: u8 = 2;

// Keep below `psiv-gate lock run`'s 5s forward grace so an interrupted `godot
// run` running under `psiv-gate` always finishes escalating, reaping adopted
// orphans, and removing its run root before the outer lock escalates.
const RUN_FORWARD_GRACE: Duration = Duration::from_secs(2);

/// Entry point for `psiv-native-verify godot [OPTIONS] [SUBCOMMAND]`.
#[must_use]
pub fn run_godot(args: &[String]) -> u8 {
    let action = match parse_godot_args(args) {
        Ok(action) => action,
        Err(message) => {
            let mut err = crate::output::stderr();
            let _ = writeln!(err, "godot: {message}");
            let _ = writeln!(err, "{GODOT_USAGE}");
            let _ = err.flush();
            return EXIT_USAGE;
        }
    };

    let supervised = !matches!(action, GodotAction::Help | GodotAction::ExitLeaks(_));
    if supervised && let Err(error) = install_supervision() {
        return fail(error);
    }
    let code = match action {
        GodotAction::Help => {
            let mut out = crate::output::stdout();
            let _ = writeln!(out, "{GODOT_USAGE}");
            let _ = out.flush();
            EXIT_OK
        }
        GodotAction::Resolve { root } => execute_resolve(root.as_deref()),
        GodotAction::Check { root } => execute_check(root.as_deref()),
        GodotAction::Prepare { root } => execute_prepare(root.as_deref()),
        GodotAction::Pin(pin_args) => execute_pin(&pin_args),
        GodotAction::Run(run_args) => execute_run(&run_args),
        GodotAction::ExitLeaks(logs) => execute_exit_leaks(&logs),
    };
    if supervised {
        crate::certification::orchestrate::reap_descendants();
    }
    stopped_signal().map_or(code, signal_exit_code)
}

fn fail(message: impl std::fmt::Display) -> u8 {
    let mut err = crate::output::stderr();
    let _ = writeln!(err, "godot: {message}");
    let _ = err.flush();
    EXIT_FAIL
}

fn execute_resolve(root: Option<&Path>) -> u8 {
    let repo = match resolve_repo_root(root) {
        Ok(repo) => repo,
        Err(error) => return fail(error),
    };
    let env = GodotEnv::from_process();
    let godot = match resolve(&env, &repo.join(VERSION_FILE)) {
        Ok(godot) => godot,
        Err(error) => return fail(error),
    };
    let mut out = crate::output::stdout();
    let _ = writeln!(out, "{}", godot.path().display());
    let _ = out.flush();
    EXIT_OK
}

fn execute_check(root: Option<&Path>) -> u8 {
    let repo = match resolve_repo_root(root) {
        Ok(repo) => repo,
        Err(error) => return fail(error),
    };
    let env = GodotEnv::from_process();
    let godot = match resolve(&env, &repo.join(VERSION_FILE)) {
        Ok(godot) => godot,
        Err(error) => return fail(error),
    };
    let mut err = crate::output::stderr();
    let _ = writeln!(err, "godot: {} is the pinned Godot", godot.path().display());
    let _ = err.flush();
    EXIT_OK
}

fn execute_prepare(root: Option<&Path>) -> u8 {
    let repo = match resolve_repo_root(root) {
        Ok(repo) => repo,
        Err(error) => return fail(error),
    };
    let env = GodotEnv::from_process();
    if let Err(error) = resolve(&env, &repo.join(VERSION_FILE)) {
        return fail(error);
    }
    if let Some(sig) = stopped_signal() {
        return signal_exit_code(sig);
    }
    let wrote = match crate::run_root::prepare(&repo.join("godot")) {
        Ok(wrote) => wrote,
        Err(error) => return fail(error),
    };
    let mut err = crate::output::stderr();
    let status = if wrote {
        "prepared"
    } else {
        "already prepared"
    };
    let _ = writeln!(err, "godot: godot/ {status}");
    let _ = err.flush();
    EXIT_OK
}

fn fetch_sums_with_curl(curl: &Path, url: &str) -> Result<String, GodotError> {
    let timeout = DOWNLOAD_TIMEOUT_SECS.to_string();
    let output = crate::preflight_output(
        Command::new(curl)
            .args([
                "--fail",
                "--location",
                "--silent",
                "--show-error",
                "--max-time",
                &timeout,
                url,
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped()),
    )
    .map_err(|error| GodotError::new(format!("cannot fetch {url}: {error}")))?;
    if !output.status.success() {
        let detail = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        let reason = if detail.is_empty() {
            format!("curl exited {}", exit_status_u8(output.status))
        } else {
            detail
        };
        return Err(GodotError::new(format!("cannot fetch {url}: {reason}")));
    }
    if stopped_signal().is_some() {
        return Err(GodotError::new("checksum download interrupted"));
    }
    String::from_utf8(output.stdout)
        .map_err(|error| GodotError::new(format!("cannot fetch {url}: {error}")))
}

fn execute_pin(pin_args: &GodotPinArgs) -> u8 {
    let repo = match resolve_repo_root(pin_args.root.as_deref()) {
        Ok(repo) => repo,
        Err(error) => return fail(error),
    };
    let version = match required_version(&repo.join(VERSION_FILE)) {
        Ok(version) => version,
        Err(error) => return fail(error),
    };
    let downloads_path = repo.join(DOWNLOADS_FILE);
    let written = if let Some(sums_file) = &pin_args.sums_file {
        let sums_text = match crate::run_root::open_input(sums_file).and_then(|file| {
            if !file.metadata()?.is_file() {
                return Err(std::io::Error::other("not a regular file"));
            }
            std::io::read_to_string(file)
        }) {
            Ok(text) => text,
            Err(error) => {
                return fail(format!("cannot read {}: {error}", sums_file.display()));
            }
        };
        match pin(&version, &downloads_path, &sums_text) {
            Ok(pins) => pins,
            Err(error) => return fail(error),
        }
    } else {
        let env = GodotEnv::from_process();
        let curl = match resolve_tool_os(pin_args.curl_bin.as_deref(), "curl", "curl", env.path()) {
            Ok(path) => path,
            Err(error) => return fail(error),
        };
        match pin_with_fetcher(&version, &downloads_path, |url| {
            fetch_sums_with_curl(&curl, url)
        }) {
            Ok(pins) => pins,
            Err(error) => return fail(error),
        }
    };
    let mut err = crate::output::stderr();
    let _ = writeln!(
        err,
        "godot: pinned {}, {} in {DOWNLOADS_FILE}",
        written.editor.file, written.templates.file
    );
    let _ = err.flush();
    EXIT_OK
}

fn default_run_root(repo: &Path, when: SystemTime, pid: u32) -> PathBuf {
    repo.join("build")
        .join("run-roots")
        .join(format!("{}-{pid}", utc_stamp(when)))
}

struct FullRunRootGuard<'a> {
    run_root: Option<&'a RunRoot>,
}

impl<'a> FullRunRootGuard<'a> {
    fn new(run_root: &'a RunRoot, remove_on_exit: bool) -> Self {
        Self {
            run_root: remove_on_exit.then_some(run_root),
        }
    }

    fn finish(mut self) -> Result<(), RunRootError> {
        if let Some(run_root) = self.run_root.take() {
            run_root.remove()?;
        }
        Ok(())
    }
}

impl Drop for FullRunRootGuard<'_> {
    fn drop(&mut self) {
        if let Some(run_root) = self.run_root.take() {
            let _ = run_root.remove();
        }
    }
}

fn execute_run(run_args: &GodotRunArgs) -> u8 {
    if let Some(sig) = stopped_signal() {
        return signal_exit_code(sig);
    }

    let repo = match resolve_repo_root(run_args.root.as_deref()) {
        Ok(repo) => repo,
        Err(error) => return fail(error),
    };

    // Validate forwarded Godot arguments (for example refusing `--path`
    // escapes) before probing Godot or touching `--replace` / the run root.
    let cmd_options =
        GodotCommandOptions::new().with_args(run_args.godot_args.iter().map(String::as_str));
    if let Err(error) = validate_options(&cmd_options) {
        return fail(error);
    }

    // Resolve Godot once and pass the verified handle straight into
    // `godot_command_for` so a missing/wrong Godot leaves no run root and
    // `--version` is never probed twice.
    let env = GodotEnv::from_process();
    let godot = match resolve(&env, &repo.join(VERSION_FILE)) {
        Ok(godot) => godot,
        Err(error) => return fail(error),
    };

    let root_path = match &run_args.run_root {
        Some(path) => path.clone(),
        None => default_run_root(&repo, SystemTime::now(), std::process::id()),
    };

    if let Some(sig) = stopped_signal() {
        return signal_exit_code(sig);
    }

    let mut rr_opts = RunRootOptions::new(&repo).with_profile(run_args.profile);
    if let Some(library) = &run_args.library {
        rr_opts = rr_opts.with_library(library);
    }
    let made = match create_for_launch(&root_path, &rr_opts, run_args.replace) {
        Ok(made) => made,
        Err(error) => return fail(error),
    };
    let cleanup_guard = FullRunRootGuard::new(&made, !run_args.keep);

    let status = godot_command_for(&made, godot, &cmd_options)
        .map_err(|error| error.to_string())
        .and_then(|command| {
            supervise_launch(
                &mut command.to_std_command(),
                Path::new(command.program()),
                RUN_FORWARD_GRACE,
                || {
                    let _ = writeln!(
                        crate::output::stderr(),
                        "godot: run root {}, library sha256 {}",
                        made.root.display(),
                        made.library_sha256
                    );
                },
            )
        });
    if let Err(error) = cleanup_guard.finish() {
        let _ = writeln!(
            crate::output::stderr(),
            "godot: could not remove {}: {error}",
            made.root.display()
        );
    }

    match status {
        Ok(ChildOutcome::Stopped(sig)) => signal_exit_code(sig),
        Ok(ChildOutcome::Exited(code)) => exit_status_u8(code),
        Err(error) => fail(error),
    }
}

fn execute_exit_leaks(logs: &[PathBuf]) -> u8 {
    match psiv_exit_leaks::logged_exit_leaks(logs) {
        Ok(found) if found.is_empty() => EXIT_OK,
        Ok(found) => {
            let mut out = crate::output::stdout();
            for line in found {
                let _ = writeln!(out, "{line}");
            }
            let _ = out.flush();
            EXIT_FAIL
        }
        Err(error) => {
            let mut err = crate::output::stderr();
            let _ = writeln!(err, "godot: psiv-exit-leaks: {error}");
            let _ = err.flush();
            EXIT_USAGE
        }
    }
}
