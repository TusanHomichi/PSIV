//! Kept-worktree pull request gate runner (`psiv-gate pr-gate`).
//!
//! Runs the full gate on `COMMIT` in the kept worktree `DIR` under `DIR.lock`,
//! archiving and building pinned `origin/main`'s `psiv-gate` from the Git
//! object database for worktree preparation and local-input linking, merging
//! `origin/main` into `COMMIT` when behind, isolating every step in a user
//! systemd scope, and writing a leak-free Markdown summary.

mod bootstrap;
mod scope;
mod summary;

#[cfg(test)]
mod tests;

use bootstrap::{TOOLS_FROM, build_main_gate, has, head_of, resolve, scrubbed_env};
use psiv_gate::output;
use psiv_gate::supervise;
use psiv_gate::tree_rss::format_utc;
use scope::{CGROUPS, TempDirGuard, run_step, scope_for, stop_scope};
use sha2::{Digest, Sha256};
use std::env;
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Write};
use std::os::unix::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, ExitCode};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use summary::{judge, read_receipt, summary};

const EXIT_PASSED: u8 = 0;
const EXIT_FAILED: u8 = 1;
const EXIT_USAGE: u8 = 2;
const EXIT_UNSUPERVISED: u8 = 126;
const EXIT_NOT_STARTED: u8 = 127;

const GATE_DIR: &str = "build/gate";
const RECEIPT_ENV: &str = "PSIV_GATE_RECEIPT";
const LOCK_POLL_STEP: Duration = Duration::from_millis(25);

const MERGER_ARGS: [&str; 6] = [
    "-c",
    "user.name=pr gate",
    "-c",
    "user.email=pr-gate@localhost",
    "-c",
    "commit.gpgSign=false",
];

static RUN_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug)]
pub(super) enum PrGateError {
    StepFailed(String),
    Unsupervised(String),
    Stopped(u8),
}

#[derive(Debug, PartialEq, Eq)]
enum CliAction {
    Help,
    Exec {
        started: PathBuf,
        command: Vec<String>,
    },
    Run {
        dir: PathBuf,
        commit: String,
        summary_path: Option<PathBuf>,
        gate: Vec<String>,
    },
}

fn usage() -> &'static str {
    "pr gate: usage: psiv-gate pr-gate DIR COMMIT [--summary FILE] -- GATE..."
}

fn parse_args(args: &[String]) -> Result<CliAction, String> {
    if args.first().map(String::as_str) == Some("--exec") {
        let Some(started) = args.get(1) else {
            return Err("pr gate: --exec requires STARTED -- COMMAND...".into());
        };
        if args.get(2).map(String::as_str) != Some("--") || args.len() < 4 {
            return Err("pr gate: --exec requires STARTED -- COMMAND...".into());
        }
        return Ok(CliAction::Exec {
            started: PathBuf::from(started),
            command: args[3..].to_vec(),
        });
    }

    let split = args.iter().position(|a| a == "--");
    let before = match split {
        Some(idx) => &args[..idx],
        None => args,
    };
    if before.iter().any(|a| a == "-h" || a == "--help") {
        return Ok(CliAction::Help);
    }
    let Some(split) = split else {
        return Err(usage().into());
    };
    let gate = args[split + 1..].to_vec();

    let mut positional = Vec::new();
    let mut summary_path: Option<PathBuf> = None;
    let mut idx = 0;
    while idx < before.len() {
        let arg = &before[idx];
        if arg == "--summary" {
            let Some(val) = before.get(idx + 1) else {
                return Err(format!(
                    "pr gate: --summary requires a file path\n{}",
                    usage()
                ));
            };
            summary_path = Some(PathBuf::from(val));
            idx += 2;
        } else if let Some(val) = arg.strip_prefix("--summary=") {
            summary_path = Some(PathBuf::from(val));
            idx += 1;
        } else if arg.starts_with('-') {
            return Err(format!("pr gate: unknown option {arg}\n{}", usage()));
        } else {
            positional.push(arg.clone());
            idx += 1;
        }
    }
    if positional.len() != 2 {
        return Err(usage().into());
    }
    if gate.is_empty() {
        return Err("pr gate: nothing to run after --".into());
    }
    Ok(CliAction::Run {
        dir: PathBuf::from(&positional[0]),
        commit: positional[1].clone(),
        summary_path,
        gate,
    })
}

/// Resolve a path the way Python's `Path.resolve(strict=False)` does:
/// canonicalize existing prefixes (including symlinks) and normalize `.`/`..`
/// even when trailing components do not yet exist.
pub(super) fn resolve_path(path: &Path) -> io::Result<PathBuf> {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        env::current_dir()?.join(path)
    };
    let mut out = PathBuf::new();
    for component in abs.components() {
        match component {
            Component::Prefix(p) => out.push(p.as_os_str()),
            Component::RootDir => out.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(part) => {
                out.push(part);
                if let Ok(canon) = fs::canonicalize(&out) {
                    out = canon;
                }
            }
        }
    }
    Ok(out)
}

fn lock_path_for(worktree: &Path) -> Result<PathBuf, PrGateError> {
    let Some(name) = worktree.file_name() else {
        return Err(PrGateError::Unsupervised(
            "the gate's worktree path has no file name".into(),
        ));
    };
    let mut lock_name = name.to_os_string();
    lock_name.push(".lock");
    Ok(worktree.with_file_name(lock_name))
}

fn log_stderr(msg: &str) {
    let mut err = output::stderr();
    let _ = writeln!(err, "pr gate: {msg}");
    let _ = err.flush();
}

fn check_stopped() -> Result<(), PrGateError> {
    match supervise::stopped() {
        Ok(Some(sig)) => Err(PrGateError::Stopped(sig)),
        Ok(None) => Ok(()),
        Err(err) => {
            log_stderr(&format!("cannot inspect stop signal: {err}"));
            Err(PrGateError::Unsupervised(
                "stop signal state couldn't be checked".into(),
            ))
        }
    }
}

fn acquire_worktree_lock(lock_path: &Path) -> Result<File, PrGateError> {
    check_stopped()?;
    if let Some(parent) = lock_path.parent() {
        fs::create_dir_all(parent).map_err(|err| {
            log_stderr(&format!(
                "cannot create lock directory {}: {err}",
                parent.display()
            ));
            PrGateError::Unsupervised("the worktree lock directory couldn't be created".into())
        })?;
    }
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(lock_path)
        .map_err(|err| {
            log_stderr(&format!(
                "cannot open lock file {}: {err}",
                lock_path.display()
            ));
            PrGateError::Unsupervised("the worktree lock couldn't be opened".into())
        })?;
    let name = lock_path.file_name().map_or_else(
        || "worktree.lock".to_owned(),
        |n| n.to_string_lossy().into_owned(),
    );
    let mut out = output::stdout();
    let _ = writeln!(out, "pr gate: waiting for {name}");
    let _ = out.flush();
    check_stopped()?;

    match file.try_lock() {
        Ok(()) => {
            check_stopped()?;
            return Ok(file);
        }
        Err(TryLockError::WouldBlock) => {}
        Err(TryLockError::Error(err)) => {
            log_stderr(&format!("cannot lock {}: {err}", lock_path.display()));
            return Err(PrGateError::Unsupervised(
                "the worktree lock couldn't be acquired".into(),
            ));
        }
    }

    let (tx, rx) = mpsc::channel();
    thread::Builder::new()
        .spawn(move || {
            let res = match file.lock() {
                Ok(()) => Ok(file),
                Err(err) => {
                    drop(file);
                    Err(err)
                }
            };
            let _ = tx.send(res);
        })
        .map_err(|err| {
            log_stderr(&format!("cannot start lock waiter: {err}"));
            PrGateError::Unsupervised("the worktree lock waiter couldn't start".into())
        })?;

    loop {
        check_stopped()?;
        match rx.recv_timeout(LOCK_POLL_STEP) {
            Ok(Ok(held)) => {
                if let Err(stopped) = check_stopped() {
                    drop(held);
                    return Err(stopped);
                }
                return Ok(held);
            }
            Ok(Err(err)) => {
                log_stderr(&format!("cannot lock {}: {err}", lock_path.display()));
                return Err(PrGateError::Unsupervised(
                    "the worktree lock couldn't be acquired".into(),
                ));
            }
            Err(RecvTimeoutError::Disconnected) => {
                return Err(PrGateError::Unsupervised(
                    "the worktree lock waiter stopped unexpectedly".into(),
                ));
            }
            Err(RecvTimeoutError::Timeout) => {}
        }
    }
}

fn short12(sha: &str) -> &str {
    sha.get(..12).unwrap_or(sha)
}

fn unique_hex12() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let seq = RUN_COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut hasher = Sha256::new();
    hasher.update(std::process::id().to_le_bytes());
    hasher.update(nanos.to_le_bytes());
    hasher.update(seq.to_le_bytes());
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(12);
    for byte in &digest[..6] {
        use std::fmt::Write as _;
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

fn utc_stamp() -> String {
    format_utc(SystemTime::now()).replace(['-', ':'], "")
}

fn run_pr_gate(
    here: &Path,
    worktree: &Path,
    commit: &str,
    gate: &[String],
) -> Result<(u8, String), PrGateError> {
    let Some(full) = resolve(here, commit)? else {
        return Ok((
            EXIT_FAILED,
            summary(
                commit,
                None,
                "failed before it ran: the commit isn't in this checkout",
                None,
            ),
        ));
    };
    let Some(main) = resolve(here, TOOLS_FROM)? else {
        return Ok((
            EXIT_FAILED,
            summary(
                &full,
                None,
                &format!("failed before it ran: {TOOLS_FROM} isn't in this checkout"),
                None,
            ),
        ));
    };
    let behind = if has(here, &main, &full)? {
        None
    } else {
        Some(main.clone())
    };

    let lock_path = lock_path_for(worktree)?;
    let _lock = acquire_worktree_lock(&lock_path)?;
    let scope = scope_for(worktree);

    let step_result: Result<(PathBuf, String, i32), PrGateError> = (|| {
        // Stop anything a previously SIGKILLed run left behind before touching DIR.
        stop_scope(&scope, Path::new(CGROUPS))?;
        let build_dir = TempDirGuard::new("pr-gate-main-").map_err(|err| {
            log_stderr(&format!("cannot create temporary build directory: {err}"));
            PrGateError::Unsupervised("the temporary build directory couldn't be created".into())
        })?;
        let main_bin = build_main_gate(here, &main, &scope, build_dir.path())?;
        let clean_env = scrubbed_env(env::vars_os(), &[]);

        let wt_cmd = vec![
            main_bin.to_string_lossy().into_owned(),
            "worktree".into(),
            worktree.to_string_lossy().into_owned(),
            full.clone(),
        ];
        let wt_exit = run_step(&wt_cmd, here, &scope, Some(&clean_env))?;
        if wt_exit >= i32::from(EXIT_UNSUPERVISED) {
            return Err(PrGateError::Unsupervised(format!(
                "trusted main's psiv-gate couldn't run (exit {wt_exit})"
            )));
        }
        if wt_exit != 0 {
            return Err(PrGateError::StepFailed(
                "the gate's worktree couldn't be prepared".into(),
            ));
        }

        if let Some(ref behind_main) = behind {
            let mut merge_cmd = vec!["git".to_owned()];
            merge_cmd.extend(MERGER_ARGS.iter().map(|s| (*s).to_owned()));
            merge_cmd.extend([
                "merge".into(),
                "--quiet".into(),
                "--no-ff".into(),
                "--no-edit".into(),
                "-m".into(),
                format!(
                    "pr gate: {} merged with main at {}",
                    short12(&full),
                    short12(behind_main)
                ),
                behind_main.clone(),
            ]);
            if run_step(&merge_cmd, worktree, &scope, None)? != 0 {
                let abort = vec!["git".into(), "merge".into(), "--abort".into()];
                let _ = run_step(&abort, worktree, &scope, None)?;
                return Err(PrGateError::StepFailed(format!(
                    "it doesn't merge cleanly with main at {}; merge main into the branch",
                    short12(behind_main)
                )));
            }
        }

        let inputs_cmd = vec![
            main_bin.to_string_lossy().into_owned(),
            "local-inputs".into(),
            "link".into(),
        ];
        let inputs_exit = run_step(&inputs_cmd, worktree, &scope, Some(&clean_env))?;
        if inputs_exit >= i32::from(EXIT_UNSUPERVISED) {
            return Err(PrGateError::Unsupervised(format!(
                "trusted main's psiv-gate couldn't run (exit {inputs_exit})"
            )));
        }
        if inputs_exit != 0 {
            return Err(PrGateError::StepFailed(
                "the local inputs couldn't be prepared".into(),
            ));
        }

        // Keep build_dir alive through both worktree and local-inputs steps.
        let candidate = head_of(worktree)?;
        let short7 = candidate.get(..7).unwrap_or(&candidate);
        let asked =
            worktree
                .join(GATE_DIR)
                .join(format!("{}-{short7}-pr-{}", utc_stamp(), unique_hex12()));
        let gate_env = scrubbed_env(
            env::vars_os(),
            &[(OsString::from(RECEIPT_ENV), asked.as_os_str().to_owned())],
        );
        let gate_exit = run_step(gate, worktree, &scope, Some(&gate_env))?;
        drop(build_dir);
        check_stopped()?;
        Ok((asked, candidate, gate_exit))
    })();

    match step_result {
        Ok((asked, candidate, gate_exit)) => {
            let receipt = read_receipt(&asked, &candidate);
            let (code, verdict) = judge(&candidate, receipt.as_ref(), gate_exit);
            let said = summary(&full, receipt.as_ref(), &verdict, behind.as_deref());
            check_stopped()?;
            Ok((code, said))
        }
        Err(PrGateError::StepFailed(reason)) => {
            check_stopped()?;
            Ok((
                EXIT_FAILED,
                summary(
                    &full,
                    None,
                    &format!("failed before it ran: {reason}"),
                    behind.as_deref(),
                ),
            ))
        }
        Err(PrGateError::Unsupervised(reason)) => {
            check_stopped()?;
            Ok((
                EXIT_UNSUPERVISED,
                summary(
                    &full,
                    None,
                    &format!("it couldn't run: {reason}"),
                    behind.as_deref(),
                ),
            ))
        }
        Err(PrGateError::Stopped(sig)) => Err(PrGateError::Stopped(sig)),
    }
}

fn write_summary_file(path: Option<&Path>, said: &str) -> Result<(), ()> {
    if let Some(target) = path
        && let Err(err) = fs::write(target, said)
    {
        log_stderr(&format!("cannot write summary {}: {err}", target.display()));
        return Err(());
    }
    Ok(())
}

fn write_first_line(said: &str) {
    let first = said.lines().next().unwrap_or("");
    let mut out = output::stdout();
    let _ = writeln!(out, "pr gate: {first}");
    let _ = out.flush();
}

/// Write summary and first-line status, rechecking stop signals so a stop
/// arriving during a blocked stdout write is never lost.
fn post_checked(path: Option<&Path>, said: &str) -> Result<(), PrGateError> {
    check_stopped()?;
    if write_summary_file(path, said).is_err() {
        check_stopped()?;
        return Err(PrGateError::Unsupervised(
            "the summary file couldn't be written".into(),
        ));
    }
    write_first_line(said);
    check_stopped()?;
    Ok(())
}

fn post_final(path: Option<&Path>, said: &str, code: u8) -> ExitCode {
    if write_summary_file(path, said).is_err() {
        write_first_line(said);
        return ExitCode::from(if code >= 128 { code } else { EXIT_UNSUPERVISED });
    }
    write_first_line(said);
    ExitCode::from(code)
}

fn run_exec(started: &Path, command: &[String]) -> ExitCode {
    if let Err(err) = File::create(started) {
        let _ = writeln!(
            io::stderr(),
            "pr gate: cannot write start marker {}: {err}",
            started.display()
        );
        return ExitCode::from(EXIT_UNSUPERVISED);
    }
    let err = Command::new(&command[0]).args(&command[1..]).exec();
    let _ = writeln!(
        io::stdout(),
        "pr gate: {} couldn't start: {err}",
        command[0]
    );
    let _ = io::stdout().flush();
    ExitCode::from(EXIT_NOT_STARTED)
}

pub fn run_cli(args: &[String]) -> ExitCode {
    let action = match parse_args(args) {
        Ok(action) => action,
        Err(msg) => {
            eprintln!("{msg}");
            return ExitCode::from(EXIT_USAGE);
        }
    };
    let (dir, commit, summary_path, gate) = match action {
        CliAction::Help => {
            println!("{}", usage());
            return ExitCode::SUCCESS;
        }
        CliAction::Exec { started, command } => return run_exec(&started, &command),
        CliAction::Run {
            dir,
            commit,
            summary_path,
            gate,
        } => (dir, commit, summary_path, gate),
    };

    if let Err(err) = supervise::install().and_then(|()| supervise::protect_descriptors()) {
        log_stderr(&format!("cannot install supervision: {err}"));
        let said = summary(
            &commit,
            None,
            "it couldn't run: supervision couldn't be installed",
            None,
        );
        return post_final(summary_path.as_deref(), &said, EXIT_UNSUPERVISED);
    }

    let here = match env::current_dir() {
        Ok(dir) => dir,
        Err(err) => {
            log_stderr(&format!("cannot read current directory: {err}"));
            let said = summary(
                &commit,
                None,
                "it couldn't run: the current directory couldn't be read",
                None,
            );
            return post_final(summary_path.as_deref(), &said, EXIT_UNSUPERVISED);
        }
    };
    let resolved = match resolve_path(&dir) {
        Ok(path) => path,
        Err(err) => {
            log_stderr(&format!(
                "cannot resolve worktree path {}: {err}",
                dir.display()
            ));
            let said = summary(
                &commit,
                None,
                "it couldn't run: the worktree path couldn't be resolved",
                None,
            );
            return post_final(summary_path.as_deref(), &said, EXIT_UNSUPERVISED);
        }
    };

    let finish_stopped = |sig: u8| {
        let said = summary(
            &commit,
            None,
            &format!("stopped by signal {sig}, so it didn't finish"),
            None,
        );
        post_final(summary_path.as_deref(), &said, 128u8.saturating_add(sig))
    };

    match run_pr_gate(&here, &resolved, &commit, &gate) {
        Ok((code, said)) => match post_checked(summary_path.as_deref(), &said) {
            Ok(()) => ExitCode::from(code),
            Err(PrGateError::Stopped(sig)) => finish_stopped(sig),
            Err(PrGateError::Unsupervised(_)) => ExitCode::from(EXIT_UNSUPERVISED),
            Err(PrGateError::StepFailed(_)) => ExitCode::from(EXIT_FAILED),
        },
        Err(PrGateError::Stopped(sig)) => finish_stopped(sig),
        Err(PrGateError::Unsupervised(reason)) => {
            let said = summary(&commit, None, &format!("it couldn't run: {reason}"), None);
            match post_checked(summary_path.as_deref(), &said) {
                Ok(()) => ExitCode::from(EXIT_UNSUPERVISED),
                Err(PrGateError::Stopped(sig)) => finish_stopped(sig),
                Err(_) => ExitCode::from(EXIT_UNSUPERVISED),
            }
        }
        Err(PrGateError::StepFailed(reason)) => {
            let said = summary(
                &commit,
                None,
                &format!("failed before it ran: {reason}"),
                None,
            );
            match post_checked(summary_path.as_deref(), &said) {
                Ok(()) => ExitCode::from(EXIT_FAILED),
                Err(PrGateError::Stopped(sig)) => finish_stopped(sig),
                Err(PrGateError::Unsupervised(_)) => ExitCode::from(EXIT_UNSUPERVISED),
                Err(PrGateError::StepFailed(_)) => ExitCode::from(EXIT_FAILED),
            }
        }
    }
}
