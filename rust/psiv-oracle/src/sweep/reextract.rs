//! Re-extracting a sweep's fixtures from the captures it already took.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Mutex;

use serde_json::Value;

use super::forced_cases::{
    self, Case, CommandRunner, ProcessCommandRunner, extract_argv as case_extract_argv,
};
use super::jobs::{self, Options};
use crate::force::read_text_lf;
use crate::host_binary::repo_root;
use crate::paths::join_rel;

/// A formation's `(log, trace)` CSVs, as the capture wrote them.
pub fn captures(directory: &Path) -> Result<(PathBuf, PathBuf), String> {
    let capture_dir = directory.join("capture");
    let mut found = Vec::new();
    if capture_dir.is_dir() {
        for entry in fs::read_dir(&capture_dir)
            .map_err(|err| format!("reading {}: {err}", capture_dir.display()))?
        {
            let entry = entry.map_err(|err| format!("reading {}: {err}", capture_dir.display()))?;
            let path = entry.path();
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if name.starts_with("forced_") && name.ends_with(".csv") && !name.contains("_rolls") {
                found.push(path);
            }
        }
    }
    if found.len() != 1 {
        return Err(format!(
            "{} holds {} capture log(s), expected one",
            directory.display(),
            found.len()
        ));
    }
    let log = found.remove(0);
    let stem = log
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let trace = log.with_file_name(format!("{stem}_rolls.csv"));
    if !trace.exists() {
        return Err(format!("{} has no roll trace beside it", log.display()));
    }
    Ok((log, trace))
}

/// The extraction command for one formation, from its own `report.json`.
pub fn extractor_argv(
    work: &Path,
    directory: &Path,
    options: &Options,
) -> Result<Vec<String>, String> {
    let report_path = directory.join("report.json");
    let text = read_text_lf(&report_path).map_err(|err| err.to_string())?;
    let mut report: Value = serde_json::from_str(&text)
        .map_err(|err| format!("parsing {}: {err}", report_path.display()))?;
    let (log, trace) = captures(directory)?;
    let formation = report
        .get("formation")
        .and_then(Value::as_i64)
        .ok_or_else(|| format!("{}: missing formation id", report_path.display()))?;
    let tape_name = report
        .get("tape")
        .and_then(Value::as_str)
        .map(|s| s.rsplit(['/', '\\']).next().unwrap_or(s).to_owned())
        .ok_or_else(|| format!("{}: missing tape name", report_path.display()))?;
    if let Some(obj) = report.as_object_mut() {
        obj.insert(
            "log".to_owned(),
            Value::String(log.to_string_lossy().into_owned()),
        );
        obj.insert(
            "trace".to_owned(),
            Value::String(trace.to_string_lossy().into_owned()),
        );
        obj.insert("tape".to_owned(), Value::String(tape_name));
        if !options.durable {
            obj.insert("durable".to_owned(), Value::Null);
        }
    }
    let max_rounds = report
        .get("max_rounds")
        .and_then(Value::as_i64)
        .unwrap_or(options.max_rounds);
    let dir_name = directory
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| format!("formation_{formation:02X}"));
    let mut case = Case::new(dir_name, "reextract Motavia capture", None, max_rounds);
    case.formation = Some(formation);
    case.ram_map = Some(options.ram_map.to_string_lossy().into_owned());
    case_extract_argv(
        &case,
        work,
        &jobs::fixture_path(options, formation),
        Some(&report),
    )
}

/// Every `formation_*` directory under `work` with a `report.json`, sorted by name.
#[must_use]
pub fn directories(work: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(work) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name.starts_with("formation_") && path.join("report.json").exists() {
            out.push(path);
        }
    }
    out.sort_by(|a, b| a.file_name().cmp(&b.file_name()));
    out
}

/// Re-extract every capture under `work` using an injectable [`CommandRunner`].
pub fn run_reextract_with<R, F>(
    work: &Path,
    options: &Options,
    jobs_count: usize,
    make_runner: F,
) -> i32
where
    R: CommandRunner,
    F: Fn() -> R + Sync,
{
    let found = directories(work);
    if found.is_empty() {
        eprintln!(
            "reextract: {} holds no formation directory with a report",
            work.display()
        );
        return 2;
    }
    let workers = jobs_count.max(1).min(found.len());
    let results: Vec<Mutex<Option<(i32, String)>>> =
        (0..found.len()).map(|_| Mutex::new(None)).collect();
    let next_idx = Mutex::new(0usize);
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                loop {
                    let idx = {
                        let mut guard = next_idx.lock().unwrap();
                        if *guard >= found.len() {
                            break;
                        }
                        let cur = *guard;
                        *guard += 1;
                        cur
                    };
                    let directory = &found[idx];
                    let outcome = match extractor_argv(work, directory, options) {
                        Ok(argv) => {
                            let log = directory.join("extract.log");
                            let mut runner = make_runner();
                            match forced_cases::command_with(&argv, &log, &mut runner) {
                                Ok(res) => (res.exit, jobs::tail(&log, 1)),
                                Err(err) => (2, err),
                            }
                        }
                        Err(err) => (2, err),
                    };
                    *results[idx].lock().unwrap() = Some(outcome);
                }
            });
        }
    });
    let mut failures = 0usize;
    for (directory, slot) in found.iter().zip(results) {
        let (status, note) = slot
            .into_inner()
            .unwrap()
            .unwrap_or((2, "skipped".to_owned()));
        let name = directory
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if status == 0 {
            println!("reextract: {name}: exit 0");
        } else {
            println!("reextract: {name}: exit {status} - {note}");
            failures += 1;
        }
    }
    println!(
        "reextract: {}/{} extracted from {}",
        found.len() - failures,
        found.len(),
        work.display()
    );
    if failures == 0 { 0 } else { 1 }
}

/// Re-extract every capture under `work` with the default subprocess runner.
pub fn run_reextract(work: &Path, options: &Options, jobs_count: usize) -> i32 {
    run_reextract_with(work, options, jobs_count, || ProcessCommandRunner)
}

/// CLI entry point for `psiv-oracle sweep reextract`.
pub fn run_cli(args: &[String]) -> ExitCode {
    let root = repo_root();
    let mut work: Option<PathBuf> = None;
    let mut fixtures = join_rel(&root, jobs::FIXTURES_REL);
    let mut max_rounds = 5_i64;
    let mut no_durable = false;
    let mut jobs_count = 3_usize;
    let mut ram_map = join_rel(&root, crate::force::runs::DEFAULT_RAM_MAP_JSON_REL);
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                println!(
                    "usage: psiv-oracle sweep reextract <WORK_DIR> [--fixtures DIR] [--jobs N] [--max-rounds N] [--no-durable] [--ram-map PATH]"
                );
                return ExitCode::SUCCESS;
            }
            "--fixtures" => {
                if i + 1 >= args.len() {
                    eprintln!("reextract: missing value for --fixtures");
                    return ExitCode::from(2);
                }
                i += 1;
                fixtures = PathBuf::from(&args[i]);
            }
            "--jobs" => {
                if i + 1 >= args.len() {
                    eprintln!("reextract: missing value for --jobs");
                    return ExitCode::from(2);
                }
                i += 1;
                match args[i].parse::<usize>() {
                    Ok(n) => jobs_count = n,
                    Err(_) => {
                        eprintln!("reextract: invalid --jobs value: {}", args[i]);
                        return ExitCode::from(2);
                    }
                }
            }
            "--max-rounds" => {
                if i + 1 >= args.len() {
                    eprintln!("reextract: missing value for --max-rounds");
                    return ExitCode::from(2);
                }
                i += 1;
                match args[i].parse::<i64>() {
                    Ok(n) => max_rounds = n,
                    Err(_) => {
                        eprintln!("reextract: invalid --max-rounds value: {}", args[i]);
                        return ExitCode::from(2);
                    }
                }
            }
            "--no-durable" => no_durable = true,
            "--ram-map" => {
                if i + 1 >= args.len() {
                    eprintln!("reextract: missing value for --ram-map");
                    return ExitCode::from(2);
                }
                i += 1;
                ram_map = PathBuf::from(&args[i]);
            }
            other if other.starts_with('-') => {
                eprintln!("reextract: unknown argument: {other}");
                return ExitCode::from(2);
            }
            other => {
                if work.is_some() {
                    eprintln!("reextract: unexpected extra argument: {other}");
                    return ExitCode::from(2);
                }
                work = Some(PathBuf::from(other));
            }
        }
        i += 1;
    }
    let Some(work) = work else {
        eprintln!("reextract: missing work directory");
        return ExitCode::from(2);
    };
    let mut options = Options::new(work.clone(), fixtures);
    options.max_rounds = max_rounds;
    options.durable = !no_durable;
    options.ram_map = ram_map;
    let code = run_reextract(&work, &options, jobs_count);
    ExitCode::from(code as u8)
}
