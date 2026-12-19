//! The Motavia sweep's command line: arguments, runner wiring, and exit status.

use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;
use std::process::ExitCode;

use serde_json::json;

use super::batch::Sweep;
use super::forced_cases::{CommandRunner, ProcessCommandRunner};
use super::jobs::{FIXTURES_REL, Options};
use super::plan::{FOOT_GROUPS, VEHICLE_GROUPS, list_formations, write_list};
use super::reextract;
use crate::force::runs::{DEFAULT_DATA_DIR_REL, DEFAULT_RAM_MAP_JSON_REL, DEFAULT_TAPE_REL};
use crate::force::{Pack, parse_int_auto};
use crate::host_binary::repo_root;
use crate::paths::join_rel;

/// Usage text printed for `psiv-oracle sweep --help`.
pub const USAGE: &str = "\
usage:
  psiv-oracle sweep [options]
  psiv-oracle sweep <air-castle|arc|coverage|endgame|event-bosses|forced-cases|manifest|observed|player-abilities|reextract|route-abilities|zelan> [args]

options:
  --out DIR         sweep working directory (default: build/lane-evidence/sweep)
  --fixtures DIR    where extracted fixtures are written
  --list PATH       write the formation list JSON here
  --jobs N          captures in parallel (default: 3)
  --max-rounds N    round cap per capture (default: 5)
  --repeats N       policy blocks per capture tape (default: 900)
  --policy POLICY   attack (default) or defend
  --no-durable      do not patch the party's HP
  --base-tape PATH  base tape path
  --data-dir DIR    runtime pack directory
  --ram-map PATH    RAM map JSON path
  --only IDS        comma-separated formation ids (decimal or 0x-prefixed)
  --limit N         stop after this many formations (0 = all)
  --force           capture every formation again
  --reextract DIR   do not capture: re-extract captures from DIR
  -h, --help        show this help text";

fn require_value(args: &[String], index: &mut usize, flag: &str) -> Result<String, String> {
    if *index + 1 >= args.len() {
        return Err(format!("missing value for {flag}"));
    }
    *index += 1;
    Ok(args[*index].clone())
}

/// Run the Motavia sweep CLI with an injectable command runner factory.
pub fn run_cli_with<R, F>(args: &[String], make_runner: F) -> ExitCode
where
    R: CommandRunner,
    F: Fn() -> R + Sync,
{
    let root = repo_root();
    let mut out = PathBuf::from("build").join("lane-evidence").join("sweep");
    let mut fixtures = join_rel(&root, FIXTURES_REL);
    let mut list_path: Option<PathBuf> = None;
    let mut jobs_count = 3_usize;
    let mut max_rounds = 5_i64;
    let mut repeats = 900_i64;
    let mut policy = "attack".to_owned();
    let mut durable = true;
    let mut base_tape = join_rel(&root, DEFAULT_TAPE_REL);
    let mut data_dir = join_rel(&root, DEFAULT_DATA_DIR_REL);
    let mut ram_map = join_rel(&root, DEFAULT_RAM_MAP_JSON_REL);
    let mut only_raw = String::new();
    let mut limit = 0_usize;
    let mut force = false;
    let mut reextract_dir: Option<PathBuf> = None;

    let parse: Result<bool, String> = (|| {
        let mut i = 0;
        while i < args.len() {
            match args[i].as_str() {
                "-h" | "--help" => {
                    println!("{USAGE}");
                    return Ok(true);
                }
                "--out" => out = PathBuf::from(require_value(args, &mut i, "--out")?),
                "--fixtures" => {
                    fixtures = PathBuf::from(require_value(args, &mut i, "--fixtures")?)
                }
                "--list" => {
                    let v = require_value(args, &mut i, "--list")?;
                    list_path = (!v.is_empty()).then(|| PathBuf::from(v));
                }
                "--jobs" => {
                    let v = require_value(args, &mut i, "--jobs")?;
                    jobs_count = v
                        .parse::<usize>()
                        .map_err(|_| format!("invalid --jobs value: {v:?}"))?;
                }
                "--max-rounds" => {
                    let v = require_value(args, &mut i, "--max-rounds")?;
                    max_rounds = v
                        .parse::<i64>()
                        .map_err(|_| format!("invalid --max-rounds value: {v:?}"))?;
                }
                "--repeats" => {
                    let v = require_value(args, &mut i, "--repeats")?;
                    repeats = v
                        .parse::<i64>()
                        .map_err(|_| format!("invalid --repeats value: {v:?}"))?;
                }
                "--policy" => {
                    let v = require_value(args, &mut i, "--policy")?;
                    if v != "attack" && v != "defend" {
                        return Err(format!(
                            "invalid --policy: {v:?} (expected attack or defend)"
                        ));
                    }
                    policy = v;
                }
                "--no-durable" => durable = false,
                "--base-tape" => {
                    base_tape = PathBuf::from(require_value(args, &mut i, "--base-tape")?)
                }
                "--data-dir" => {
                    data_dir = PathBuf::from(require_value(args, &mut i, "--data-dir")?)
                }
                "--ram-map" => ram_map = PathBuf::from(require_value(args, &mut i, "--ram-map")?),
                "--only" => only_raw = require_value(args, &mut i, "--only")?,
                "--limit" => {
                    let v = require_value(args, &mut i, "--limit")?;
                    limit = v
                        .parse::<usize>()
                        .map_err(|_| format!("invalid --limit value: {v:?}"))?;
                }
                "--force" => force = true,
                "--reextract" => {
                    let v = require_value(args, &mut i, "--reextract")?;
                    reextract_dir = (!v.is_empty()).then(|| PathBuf::from(v));
                }
                other => return Err(format!("unknown argument: {other}")),
            }
            i += 1;
        }
        Ok(false)
    })();

    match parse {
        Ok(true) => return ExitCode::SUCCESS,
        Ok(false) => {}
        Err(err) => {
            eprintln!("sweep: {err}\n{USAGE}");
            return ExitCode::from(2);
        }
    }

    if let Err(err) = fs::create_dir_all(&out) {
        eprintln!("sweep: creating {}: {err}", out.display());
        return ExitCode::from(2);
    }
    let options = Options {
        work: out.clone(),
        fixtures,
        max_rounds,
        repeats,
        policy,
        durable,
        base_tape,
        data_dir: data_dir.clone(),
        ram_map,
    };

    if let Some(ref reextract_path) = reextract_dir {
        let code = reextract::run_reextract_with(reextract_path, &options, jobs_count, make_runner);
        return ExitCode::from(code as u8);
    }

    let result: Result<ExitCode, String> = (|| {
        let pack = Pack::load(&data_dir).map_err(|err| err.to_string())?;
        let formations = list_formations(&pack).map_err(|err| err.to_string())?;
        let source = json!({
            "formations": "runtime-pack/battle/formations.json encounter_groups",
            "groups": {
                "foot": FOOT_GROUPS,
                "vehicle_tables": VEHICLE_GROUPS,
            },
            "note": "one entry per distinct formation id in those groups, ascending",
            "count": formations.len(),
        });
        if let Some(ref path) = list_path {
            write_list(path, &formations, &source).map_err(|err| err.to_string())?;
        }
        let mut only = BTreeSet::new();
        for piece in only_raw.split(',') {
            let trimmed = piece.trim();
            if !trimmed.is_empty() {
                let id = parse_int_auto(trimmed)
                    .map_err(|_| format!("invalid --only formation id: {trimmed:?}"))?;
                only.insert(id);
            }
        }
        let sweep_run = Sweep::new(out, options, formations, source);
        let document = sweep_run.run_with(
            jobs_count,
            force,
            limit,
            (!only.is_empty()).then_some(&only),
            make_runner,
        )?;
        let summary = &document["summary"];
        let captured = summary["captured"].as_u64().unwrap_or(0);
        let total = summary["formations"].as_u64().unwrap_or(0);
        let failed = summary["failed"].as_u64().unwrap_or(0);
        let truncated = summary["truncated"].as_u64().unwrap_or(0);
        println!("sweep: {captured}/{total} captured, {failed} failed, {truncated} truncated");
        if let Some(failures) = summary["failures"].as_array() {
            for failure in failures {
                let form = failure["formation"].as_i64().unwrap_or(0);
                let stage = failure["stage"].as_str().unwrap_or("?");
                let last_line = failure["error"]
                    .as_str()
                    .and_then(|e| e.lines().last())
                    .unwrap_or("");
                println!("  failed: #{form:02X} at {stage}: {last_line}");
            }
        }
        println!("sweep: record {}", sweep_run.path.display());
        Ok(if failed == 0 {
            ExitCode::SUCCESS
        } else {
            ExitCode::from(1)
        })
    })();

    match result {
        Ok(code) => code,
        Err(err) => {
            eprintln!("sweep: {err}");
            ExitCode::from(2)
        }
    }
}

/// CLI entry point for `psiv-oracle sweep`.
pub fn run_cli(args: &[String]) -> ExitCode {
    run_cli_with(args, || ProcessCommandRunner)
}
