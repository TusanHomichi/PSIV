//! Command-line parsing and exit statuses for `psiv-oracle force`.
//!
//! Direct port of `oracle/force/cli.py` and `oracle/force/__main__.py`.

use std::path::PathBuf;
use std::process::ExitCode;

use super::pack::parse_int_auto;
use super::phases::{run, run_with};
use super::runs::{DEFAULT_DATA_DIR_REL, DEFAULT_RAM_MAP_JSON_REL, DEFAULT_TAPE_REL, OracleRunner};
use crate::host_binary::repo_root;
use crate::paths::join_rel;

/// Usage text printed for `-h`/`--help` and CLI errors.
pub const USAGE: &str = "\
usage:
  psiv-oracle force (--formation ID | --event IDX) --out DIR [options]

options:
  --formation ID          formation id, decimal or 0x-prefixed
  --event IDX             event battle Event_Battle_Index (exclusive with --formation)
  --out DIR               output directory (required)
  --policy POLICY         input policy: attack (default) or defend
  --party-script PATH     JSON per-player-round commands entered through live menus
  --prepare-script        cache the base tape's party/inventory RAM at the seam and stop
  --runtime-pack DIR      runtime pack directory for battle command definitions
  --ram-patch SPEC        explicit party/inventory fixture FRAME:ADDRESS:HEX (repeatable)
  --delay N               idle frames between field prefix and policy (default: 0)
  --repeats N             policy blocks (default: 900)
  --max-rounds N          capture up to N rounds and stop (default: 0 = whole battle)
  --durable               patch living party-side fighters' HP/max HP to 999
  --vehicle N             VehicleData record: 1 Land Rover, 2 Ice Digger, 3 Hydrofoil
  --base-tape PATH        base tape path (default: oracle/tapes/07_first_battle.tape)
  --data-dir DIR          runtime pack directory for battle/ tables (default: runtime-pack)
  --ram-map PATH          RAM map JSON path (default: oracle/ram_map.json)
  --require-ability ID    fail unless this enemy ability id was used (repeatable)
  --scout PATH            scout cache path (default: <out>/scout.json)
  --refresh-scout         rerun the scout even if cached
  --dry-run               write tape and selector patches, then stop
  -h, --help              show this help text";

/// Parsed arguments for `psiv-oracle force`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForceArgs {
    pub formation: Option<String>,
    pub event: Option<String>,
    pub out: PathBuf,
    pub policy: String,
    pub party_script: Option<PathBuf>,
    pub prepare_script: bool,
    pub runtime_pack: PathBuf,
    pub ram_patch: Vec<String>,
    pub delay: i64,
    pub repeats: i64,
    pub max_rounds: i64,
    pub durable: bool,
    pub vehicle: Option<i64>,
    pub base_tape: PathBuf,
    pub data_dir: PathBuf,
    pub ram_map: PathBuf,
    pub require_ability: Vec<i64>,
    pub scout: Option<PathBuf>,
    pub refresh_scout: bool,
    pub dry_run: bool,
}

fn require_value(args: &[String], index: &mut usize, flag: &str) -> Result<String, String> {
    if *index + 1 >= args.len() {
        return Err(format!("missing value for {flag}"));
    }
    *index += 1;
    Ok(args[*index].clone())
}

/// Parse `psiv-oracle force` CLI arguments. Returns `Ok(None)` when `--help` is passed.
pub fn parse_args(args: &[String]) -> Result<Option<ForceArgs>, String> {
    let root = repo_root();
    let mut formation: Option<String> = None;
    let mut event: Option<String> = None;
    let mut out: Option<PathBuf> = None;
    let mut policy = "attack".to_owned();
    let mut party_script: Option<PathBuf> = None;
    let mut prepare_script = false;
    let mut runtime_pack = join_rel(&root, DEFAULT_DATA_DIR_REL);
    let mut ram_patch: Vec<String> = Vec::new();
    let mut delay = 0_i64;
    let mut repeats = 900_i64;
    let mut max_rounds = 0_i64;
    let mut durable = false;
    let mut vehicle: Option<i64> = None;
    let mut base_tape = join_rel(&root, DEFAULT_TAPE_REL);
    let mut data_dir = join_rel(&root, DEFAULT_DATA_DIR_REL);
    let mut ram_map = join_rel(&root, DEFAULT_RAM_MAP_JSON_REL);
    let mut require_ability: Vec<i64> = Vec::new();
    let mut scout: Option<PathBuf> = None;
    let mut refresh_scout = false;
    let mut dry_run = false;

    let mut index = 0;
    while index < args.len() {
        let arg = args[index].as_str();
        match arg {
            "-h" | "--help" => return Ok(None),
            "--formation" => formation = Some(require_value(args, &mut index, "--formation")?),
            "--event" => event = Some(require_value(args, &mut index, "--event")?),
            "--out" => out = Some(PathBuf::from(require_value(args, &mut index, "--out")?)),
            "--policy" => {
                let val = require_value(args, &mut index, "--policy")?;
                if val != "attack" && val != "defend" {
                    return Err(format!("invalid --policy {val:?} (choose attack, defend)"));
                }
                policy = val;
            }
            "--party-script" => {
                let val = require_value(args, &mut index, "--party-script")?;
                party_script = (!val.is_empty()).then(|| PathBuf::from(val));
            }
            "--prepare-script" => prepare_script = true,
            "--runtime-pack" => {
                runtime_pack = PathBuf::from(require_value(args, &mut index, "--runtime-pack")?);
            }
            "--ram-patch" => {
                ram_patch.push(require_value(args, &mut index, "--ram-patch")?);
            }
            "--delay" => {
                let val = require_value(args, &mut index, "--delay")?;
                delay = val
                    .parse::<i64>()
                    .map_err(|_| format!("invalid integer for --delay: {val:?}"))?;
            }
            "--repeats" => {
                let val = require_value(args, &mut index, "--repeats")?;
                repeats = val
                    .parse::<i64>()
                    .map_err(|_| format!("invalid integer for --repeats: {val:?}"))?;
            }
            "--max-rounds" => {
                let val = require_value(args, &mut index, "--max-rounds")?;
                max_rounds = val
                    .parse::<i64>()
                    .map_err(|_| format!("invalid integer for --max-rounds: {val:?}"))?;
            }
            "--durable" => durable = true,
            "--vehicle" => {
                let val = require_value(args, &mut index, "--vehicle")?;
                let parsed = val
                    .parse::<i64>()
                    .map_err(|_| format!("invalid integer for --vehicle: {val:?}"))?;
                vehicle = Some(parsed);
            }
            "--base-tape" => {
                base_tape = PathBuf::from(require_value(args, &mut index, "--base-tape")?);
            }
            "--data-dir" => {
                data_dir = PathBuf::from(require_value(args, &mut index, "--data-dir")?);
            }
            "--ram-map" => {
                ram_map = PathBuf::from(require_value(args, &mut index, "--ram-map")?);
            }
            "--require-ability" => {
                let val = require_value(args, &mut index, "--require-ability")?;
                let parsed = parse_int_auto(&val)
                    .map_err(|_| format!("invalid --require-ability value: {val:?}"))?;
                require_ability.push(parsed);
            }
            "--scout" => {
                let val = require_value(args, &mut index, "--scout")?;
                scout = (!val.is_empty()).then(|| PathBuf::from(val));
            }
            "--refresh-scout" => refresh_scout = true,
            "--dry-run" => dry_run = true,
            other => return Err(format!("unknown argument: {other}")),
        }
        index += 1;
    }

    let Some(out) = out else {
        return Err("the following arguments are required: --out".to_owned());
    };
    if formation.is_some() == event.is_some() {
        return Err("exactly one of --formation and --event is required".to_owned());
    }

    Ok(Some(ForceArgs {
        formation,
        event,
        out,
        policy,
        party_script,
        prepare_script,
        runtime_pack,
        ram_patch,
        delay,
        repeats,
        max_rounds,
        durable,
        vehicle,
        base_tape,
        data_dir,
        ram_map,
        require_ability,
        scout,
        refresh_scout,
        dry_run,
    }))
}

/// CLI handler returning process exit status (`0` pass, `1` fail/missing ability, `2` usage/`ForceError`).
pub fn run_cli(args: &[String]) -> ExitCode {
    let parsed = match parse_args(args) {
        Ok(Some(parsed)) => parsed,
        Ok(None) => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Err(err) => {
            eprintln!("psiv-oracle force: {err}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    match run(&parsed) {
        Ok(code) => ExitCode::from(u8::try_from(code).unwrap_or(1)),
        Err(err) => {
            eprintln!("force_battle: {err}");
            ExitCode::from(2)
        }
    }
}

/// Test-friendly CLI entry point accepting an injectable [`OracleRunner`].
pub fn run_cli_with(args: &[String], runner: &dyn OracleRunner) -> i32 {
    let parsed = match parse_args(args) {
        Ok(Some(parsed)) => parsed,
        Ok(None) => {
            println!("{USAGE}");
            return 0;
        }
        Err(err) => {
            eprintln!("psiv-oracle force: {err}\n{USAGE}");
            return 2;
        }
    };
    match run_with(&parsed, runner, None) {
        Ok(code) => code,
        Err(err) => {
            eprintln!("force_battle: {err}");
            2
        }
    }
}
