//! Subprocess execution, retry/resume loop, and CLI for `forced_cases`.

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use super::{
    Case, FIXTURE_ROOT_REL, capture_argv, captures_table, case_fingerprint, extract_argv,
    load_cases, validate, verify_file_hash,
};
use crate::force::{read_text_lf, sha256};
use crate::host_binary::repo_root;
use crate::paths::join_rel;

/// Outcome of executing one capture or extract command.
#[derive(Clone, Debug)]
pub struct CommandResult {
    pub command: Vec<String>,
    pub exit: i32,
    pub seconds: f64,
    pub utc: String,
    pub log: String,
    pub log_sha256: String,
}

impl CommandResult {
    /// Receipt JSON representation matching the Python runner.
    #[must_use]
    pub fn to_json(&self) -> Value {
        json!({
            "command": self.command,
            "exit": self.exit,
            "seconds": self.seconds,
            "utc": self.utc,
            "log": self.log,
            "log_sha256": self.log_sha256,
        })
    }
}

/// Abstraction for executing `psiv-oracle force` / `psiv-oracle fixture`
/// commands (swappable in tests).
pub trait CommandRunner {
    fn run(&mut self, argv: &[String], log: &Path) -> Result<i32, String>;
}

/// Default runner that spawns `argv[0]` with `cwd = repo_root()`.
#[derive(Clone, Copy, Debug, Default)]
pub struct ProcessCommandRunner;

impl CommandRunner for ProcessCommandRunner {
    fn run(&mut self, argv: &[String], log: &Path) -> Result<i32, String> {
        let Some((program, rest)) = argv.split_first() else {
            return Err("empty command argv".to_owned());
        };
        if let Some(parent) = log.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)
                .map_err(|err| format!("creating {}: {err}", parent.display()))?;
        }
        let file = File::create(log).map_err(|err| format!("creating {}: {err}", log.display()))?;
        let stderr_file = file
            .try_clone()
            .map_err(|err| format!("cloning log handle {}: {err}", log.display()))?;
        let status = Command::new(program)
            .args(rest)
            .current_dir(repo_root())
            .stdout(Stdio::from(file))
            .stderr(Stdio::from(stderr_file))
            .status()
            .map_err(|err| format!("spawning {program}: {err}"))?;
        Ok(status.code().unwrap_or(-1))
    }
}

/// Format current UTC wall-clock time as ISO-8601 (`YYYY-MM-DDTHH:MM:SS.mmmZ`).
#[must_use]
pub fn utc_now_iso() -> String {
    let dur = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let total_secs = dur.as_secs() as i64;
    let millis = dur.subsec_millis();
    let days = total_secs.div_euclid(86_400);
    let secs_of_day = total_secs.rem_euclid(86_400);
    let hour = secs_of_day / 3_600;
    let minute = (secs_of_day % 3_600) / 60;
    let second = secs_of_day % 60;
    // Howard Hinnant's civil_from_days algorithm.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { y + 1 } else { y };
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
}

/// Execute one command through `runner`, capturing receipt timing and log hash.
pub fn command_with(
    argv: &[String],
    log: &Path,
    runner: &mut dyn CommandRunner,
) -> Result<CommandResult, String> {
    if let Some(parent) = log.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|err| format!("creating {}: {err}", parent.display()))?;
    }
    let started = Instant::now();
    let exit = runner.run(argv, log)?;
    let elapsed = (started.elapsed().as_secs_f64() * 1000.0).round() / 1000.0;
    let log_sha256 = if log.exists() {
        sha256(log).map_err(|err| err.to_string())?
    } else {
        String::new()
    };
    Ok(CommandResult {
        command: argv.to_vec(),
        exit,
        seconds: elapsed,
        utc: utc_now_iso(),
        log: log.to_string_lossy().into_owned(),
        log_sha256,
    })
}

/// Execute one command using [`ProcessCommandRunner`].
pub fn command(argv: &[String], log: &Path) -> Result<CommandResult, String> {
    let mut runner = ProcessCommandRunner;
    command_with(argv, log, &mut runner)
}

/// Run the capture/extract loop using an injectable command executor.
pub fn run_case_with<F>(
    case: &Case,
    work: &Path,
    fixtures: &Path,
    capture: bool,
    extract: bool,
    scout: Option<&Path>,
    mut execute: F,
) -> Result<Value, String>
where
    F: FnMut(&[String], &Path) -> Result<CommandResult, String>,
{
    case.check()?;
    let default_scout = work.join(if case.script.is_some() {
        "script-scout.json"
    } else {
        "scout.json"
    });
    let scout_path = scout.unwrap_or(&default_scout);
    fs::create_dir_all(work).map_err(|err| format!("creating {}: {err}", work.display()))?;
    fs::create_dir_all(fixtures)
        .map_err(|err| format!("creating {}: {err}", fixtures.display()))?;

    let mut result = json!({
        "name": case.name,
        "status": "failed",
        "attempts": [],
    });
    let fingerprint = case_fingerprint(case)?;
    let end_delay = case.max_delay.unwrap_or(case.delay);

    for delay in case.delay..=end_delay {
        let mut attempt_case = case.clone();
        attempt_case.delay = delay;
        let attempt_work = if case.max_delay.is_none() {
            work.to_path_buf()
        } else {
            work.join(format!("delay-{delay}"))
        };
        let directory = attempt_work.join(&case.name);
        fs::create_dir_all(&directory)
            .map_err(|err| format!("creating {}: {err}", directory.display()))?;
        let mut attempt = json!({
            "delay": delay,
            "stage": "capture",
            "commands": {},
        });
        let outcome: Result<bool, String> = (|| {
            let identity = directory.join("case.sha256");
            if capture {
                let _ = fs::remove_file(&identity);
                let argv = capture_argv(&attempt_case, &attempt_work, Some(scout_path))?;
                let res = execute(&argv, &directory.join("force.log"))?;
                attempt["commands"]["force"] = json!(res.command);
                attempt["force"] = res.to_json();
                if res.exit != 0 {
                    attempt["error"] = json!("capture failed");
                    return Ok(res.exit == 1);
                }
                fs::write(&identity, format!("{fingerprint}\n"))
                    .map_err(|err| format!("writing {}: {err}", identity.display()))?;
            }
            if !extract {
                result["status"] = json!("captured");
                return Ok(false);
            }
            let saved = read_text_lf(&identity).map_err(|err| err.to_string())?;
            if saved.trim() != fingerprint {
                return Err("case changed since capture".to_owned());
            }
            let report_path = directory.join("report.json");
            let report_text = read_text_lf(&report_path).map_err(|err| err.to_string())?;
            let report: Value = serde_json::from_str(&report_text)
                .map_err(|err| format!("parsing {}: {err}", report_path.display()))?;
            if case.script.is_some() {
                super::super::party_fixture::verify_report(&report)?;
            } else if !capture {
                for key in ["trace", "log"] {
                    verify_file_hash(&report, key)?;
                }
            }
            attempt["stage"] = json!("extract");
            let temporary = directory.join(format!("{}.json", case.name));
            let _ = fs::remove_file(&temporary);
            let argv = extract_argv(&attempt_case, &attempt_work, &temporary, None)?;
            let res = execute(&argv, &directory.join("extract.log"))?;
            attempt["commands"]["extract"] = json!(res.command);
            attempt["extract"] = res.to_json();
            if res.exit != 0 {
                attempt["error"] = json!("extraction failed");
                return Ok(!capture);
            }
            if case.augment_cells {
                let log_str = report
                    .get("log")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "report missing log path".to_owned())?;
                super::super::arc_cells::augment(&temporary, Path::new(log_str))?;
            }
            let doc_text = read_text_lf(&temporary).map_err(|err| err.to_string())?;
            let document: Value = serde_json::from_str(&doc_text)
                .map_err(|err| format!("parsing {}: {err}", temporary.display()))?;
            if let Err(err) = validate(case, &document) {
                attempt["error"] = json!(err);
                return Ok(true);
            }
            let target = fixtures.join(format!("{}.json", case.name));
            let bytes = fs::read(&temporary)
                .map_err(|err| format!("reading {}: {err}", temporary.display()))?;
            fs::write(&target, &bytes)
                .map_err(|err| format!("writing {}: {err}", target.display()))?;
            result["status"] = json!("captured");
            result["fixture"] = json!(target.to_string_lossy());
            result["fixture_sha256"] = json!(crate::force::sha256_bytes(&bytes));
            result["report"] = json!(report_path.to_string_lossy());
            Ok(false)
        })();

        match outcome {
            Ok(should_continue) => {
                result["attempts"].as_array_mut().unwrap().push(attempt);
                if !should_continue {
                    break;
                }
            }
            Err(err) => {
                attempt["error"] = json!(err);
                result["attempts"].as_array_mut().unwrap().push(attempt);
                if capture {
                    break;
                }
            }
        }
    }

    let receipt_path = work.join(format!("{}.receipt.json", case.name));
    let mut receipt_text = serde_json::to_string_pretty(&result)
        .map_err(|err| format!("serializing receipt: {err}"))?;
    receipt_text.push('\n');
    fs::write(&receipt_path, receipt_text)
        .map_err(|err| format!("writing {}: {err}", receipt_path.display()))?;
    Ok(result)
}

/// Run the capture/extract loop with the default subprocess executor.
pub fn run_case(
    case: &Case,
    work: &Path,
    fixtures: &Path,
    capture: bool,
    extract: bool,
    scout: Option<&Path>,
) -> Result<Value, String> {
    run_case_with(case, work, fixtures, capture, extract, scout, command)
}

/// Recipe and case-file CLI shared by `arc`, `zelan`, `air_castle`, `endgame`,
/// `event_bosses`, and `forced_cases`.
pub fn run_cases(
    cases: &[Case],
    fixtures: &Path,
    default_work: &Path,
    description: &str,
    args: &[String],
) -> ExitCode {
    let mut cases_file: Option<PathBuf> = None;
    let mut work = default_work.to_path_buf();
    let mut scout: Option<PathBuf> = None;
    let mut list_only = false;
    let mut do_capture = false;
    let mut do_extract = false;
    let mut only: Option<String> = None;
    let mut table = false;
    let mut out = fixtures.to_path_buf();

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                println!(
                    "{description}\n\n\
                     options:\n  \
                     --cases PATH   load cases from JSON file\n  \
                     --work DIR     working directory\n  \
                     --scout PATH   scout cache path\n  \
                     --list         list cases and exit\n  \
                     --capture      run force captures\n  \
                     --extract      extract fixtures from captures\n  \
                     --only NAME    select one case by name\n  \
                     --table        print markdown capture summary table\n  \
                     --out DIR      output fixtures directory"
                );
                return ExitCode::SUCCESS;
            }
            "--cases" => {
                if i + 1 >= args.len() {
                    eprintln!("forced_cases: missing value for --cases");
                    return ExitCode::from(2);
                }
                i += 1;
                cases_file = Some(PathBuf::from(&args[i]));
            }
            "--work" => {
                if i + 1 >= args.len() {
                    eprintln!("forced_cases: missing value for --work");
                    return ExitCode::from(2);
                }
                i += 1;
                work = PathBuf::from(&args[i]);
            }
            "--scout" => {
                if i + 1 >= args.len() {
                    eprintln!("forced_cases: missing value for --scout");
                    return ExitCode::from(2);
                }
                i += 1;
                scout = Some(PathBuf::from(&args[i]));
            }
            "--list" => list_only = true,
            "--capture" => do_capture = true,
            "--extract" => do_extract = true,
            "--only" => {
                if i + 1 >= args.len() {
                    eprintln!("forced_cases: missing value for --only");
                    return ExitCode::from(2);
                }
                i += 1;
                only = Some(args[i].clone());
            }
            "--table" => table = true,
            "--out" => {
                if i + 1 >= args.len() {
                    eprintln!("forced_cases: missing value for --out");
                    return ExitCode::from(2);
                }
                i += 1;
                out = PathBuf::from(&args[i]);
            }
            other => {
                eprintln!("forced_cases: unknown argument: {other}");
                return ExitCode::from(2);
            }
        }
        i += 1;
    }

    let result: Result<ExitCode, String> = (|| {
        let loaded;
        let active: &[Case] = match cases_file {
            Some(ref path) => {
                loaded = load_cases(path)?;
                &loaded
            }
            None => cases,
        };
        let chosen: Vec<&Case> = active
            .iter()
            .filter(|c| only.as_deref().is_none_or(|name| c.name == name))
            .collect();
        if chosen.is_empty() {
            return Err(format!("no case named {}", only.as_deref().unwrap_or("")));
        }
        let unique: std::collections::BTreeSet<&str> =
            chosen.iter().map(|c| c.name.as_str()).collect();
        if unique.len() != chosen.len() {
            return Err("case names must be distinct".to_owned());
        }
        if table {
            let owned: Vec<Case> = chosen.into_iter().cloned().collect();
            println!("{}", captures_table(&owned, &work, &out)?);
            return Ok(ExitCode::SUCCESS);
        }
        if list_only || !(do_capture || do_extract) {
            for case in chosen {
                println!("{}: {}", case.name, case.note);
            }
            return Ok(ExitCode::SUCCESS);
        }
        let mut failed = false;
        for case in chosen {
            let res = run_case(case, &work, &out, do_capture, do_extract, scout.as_deref())?;
            let status = res
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("failed");
            println!("{}: {status}", case.name);
            if status != "captured" {
                failed = true;
            }
        }
        Ok(if failed {
            ExitCode::from(1)
        } else {
            ExitCode::SUCCESS
        })
    })();

    match result {
        Ok(code) => code,
        Err(err) => {
            eprintln!("forced_cases: {err}");
            ExitCode::from(2)
        }
    }
}

/// CLI entry point for `psiv-oracle sweep forced-cases`.
pub fn run_cli(args: &[String]) -> ExitCode {
    let root = repo_root();
    run_cases(
        &[],
        &join_rel(&root, FIXTURE_ROOT_REL),
        &join_rel(&root, "build/captures"),
        "Forced-capture recipes: one `psiv-oracle force` capture and one fixture per case.",
        args,
    )
}
