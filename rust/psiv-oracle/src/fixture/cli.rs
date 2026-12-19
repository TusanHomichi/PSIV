//! CLI entry point for `psiv-oracle fixture`.
//!
//! Direct port of `oracle/fixture/__main__.py`.

use std::fs;
use std::path::PathBuf;
use std::process::ExitCode;

use super::assembly::{FixtureMeta, build_fixture};
use super::errors::FixtureError;
use super::logs::{Log, load_ram_map, load_rows, portable_basename, provenance_lines, sha256};
use super::player_state::attach_start_ram;
use super::{BATTLE_FIRST, BATTLE_LAST};
use crate::host_binary::repo_root;
use crate::paths::join_rel;

const DEFAULT_TAPE: &str = "oracle/tapes/07_first_battle.tape";
const DEFAULT_CORE: &str = "Genesis Plus GX 2d7131c (libretro/Genesis-Plus-GX)";
const DEFAULT_PATCH: &str = "oracle/patches/0001-rng-hv-trace.patch";

const USAGE: &str = "\
usage:
  psiv-oracle fixture --trace PATH --log PATH --out PATH [options]

options:
  --trace PATH              CSV from psiv_oracle --rng-trace (required)
  --log PATH                RAM log CSV from the same run (required)
  --out PATH                fixture JSON to write (required)
  --ram-map PATH            path to oracle/ram_map.json (default: <repo-root>/oracle/ram_map.json)
  --tape NAME               tape name recorded by basename only
  --core NAME               core provenance string
  --patch NAME              patch provenance string
  --battle-first N          first battle frame (default: 24794)
  --battle-last N           last battle frame (default: 30428)
  --max-rounds N            cap extraction at N rounds (0 = all)
  --minified                write compact single-line JSON
  --hp-patch N              durable HP patch value recorded in provenance (0 = none)
  --event-battle N          Event_Battle_Index forced by the capture
  --start-ram PATH          stock-host 65536-byte RAM dump at logged start frame
  --start-ram-sha256 HEX    required expected SHA-256 digest of --start-ram
  -h, --help                show this help text";

#[derive(Debug)]
struct FixtureCli {
    trace: PathBuf,
    log: PathBuf,
    out: PathBuf,
    ram_map: PathBuf,
    tape: String,
    core: String,
    patch: String,
    battle_first: i64,
    battle_last: i64,
    max_rounds: usize,
    minified: bool,
    hp_patch: i64,
    event_battle: Option<i64>,
    start_ram: Option<PathBuf>,
    start_ram_sha256: Option<String>,
}

fn require_value(args: &[String], index: &mut usize, flag: &str) -> Result<String, String> {
    if *index + 1 >= args.len() {
        return Err(format!("missing value for {flag}"));
    }
    *index += 1;
    Ok(args[*index].clone())
}

fn parse_i64(flag: &str, raw: &str) -> Result<i64, String> {
    raw.parse::<i64>()
        .map_err(|_| format!("invalid integer for {flag}: {raw:?}"))
}

fn parse_usize(flag: &str, raw: &str) -> Result<usize, String> {
    raw.parse::<usize>()
        .map_err(|_| format!("invalid non-negative integer for {flag}: {raw:?}"))
}

fn parse_args(args: &[String]) -> Result<Option<FixtureCli>, String> {
    let mut trace: Option<PathBuf> = None;
    let mut log: Option<PathBuf> = None;
    let mut out: Option<PathBuf> = None;
    let mut ram_map: Option<PathBuf> = None;
    let mut tape = DEFAULT_TAPE.to_owned();
    let mut core = DEFAULT_CORE.to_owned();
    let mut patch = DEFAULT_PATCH.to_owned();
    let mut battle_first = BATTLE_FIRST;
    let mut battle_last = BATTLE_LAST;
    let mut max_rounds = 0usize;
    let mut minified = false;
    let mut hp_patch = 0i64;
    let mut event_battle = None;
    let mut start_ram = None;
    let mut start_ram_sha256 = None;

    let mut index = 0;
    while index < args.len() {
        let arg = args[index].as_str();
        match arg {
            "-h" | "--help" => return Ok(None),
            "--trace" => trace = Some(PathBuf::from(require_value(args, &mut index, "--trace")?)),
            "--log" => log = Some(PathBuf::from(require_value(args, &mut index, "--log")?)),
            "--out" => out = Some(PathBuf::from(require_value(args, &mut index, "--out")?)),
            "--ram-map" => {
                ram_map = Some(PathBuf::from(require_value(args, &mut index, "--ram-map")?));
            }
            "--tape" => tape = require_value(args, &mut index, "--tape")?,
            "--core" => core = require_value(args, &mut index, "--core")?,
            "--patch" => patch = require_value(args, &mut index, "--patch")?,
            "--battle-first" => {
                let raw = require_value(args, &mut index, "--battle-first")?;
                battle_first = parse_i64("--battle-first", &raw)?;
            }
            "--battle-last" => {
                let raw = require_value(args, &mut index, "--battle-last")?;
                battle_last = parse_i64("--battle-last", &raw)?;
            }
            "--max-rounds" => {
                let raw = require_value(args, &mut index, "--max-rounds")?;
                max_rounds = parse_usize("--max-rounds", &raw)?;
            }
            "--minified" => minified = true,
            "--hp-patch" => {
                let raw = require_value(args, &mut index, "--hp-patch")?;
                hp_patch = parse_i64("--hp-patch", &raw)?;
            }
            "--event-battle" => {
                let raw = require_value(args, &mut index, "--event-battle")?;
                event_battle = Some(parse_i64("--event-battle", &raw)?);
            }
            "--start-ram" => {
                start_ram = Some(PathBuf::from(require_value(
                    args,
                    &mut index,
                    "--start-ram",
                )?));
            }
            "--start-ram-sha256" => {
                start_ram_sha256 = Some(require_value(args, &mut index, "--start-ram-sha256")?);
            }
            other => return Err(format!("unknown argument: {other}")),
        }
        index += 1;
    }

    let trace = trace.ok_or_else(|| "missing required argument: --trace".to_owned())?;
    let log = log.ok_or_else(|| "missing required argument: --log".to_owned())?;
    let out = out.ok_or_else(|| "missing required argument: --out".to_owned())?;
    let ram_map = ram_map.unwrap_or_else(|| join_rel(&repo_root(), "oracle/ram_map.json"));

    Ok(Some(FixtureCli {
        trace,
        log,
        out,
        ram_map,
        tape,
        core,
        patch,
        battle_first,
        battle_last,
        max_rounds,
        minified,
        hp_patch,
        event_battle,
        start_ram,
        start_ram_sha256,
    }))
}

fn format_py_list<T: std::fmt::Display>(items: &[T]) -> String {
    let body = items
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(", ");
    format!("[{body}]")
}

fn run(cli: &FixtureCli) -> Result<(), FixtureError> {
    let trace_rows = load_rows(&cli.trace)?;
    let ram_map = load_ram_map(&cli.ram_map)?;
    let log = Log::new(load_rows(&cli.log)?, ram_map.clone())?;
    let trace_str = cli.trace.to_string_lossy();
    let meta = FixtureMeta {
        tape: portable_basename(&cli.tape).to_owned(),
        core: cli.core.clone(),
        patch: cli.patch.clone(),
        trace: portable_basename(&trace_str).to_owned(),
        trace_sha256: sha256(&cli.trace)?,
        log_sha256: sha256(&cli.log)?,
        trace_header: Some(provenance_lines(&cli.trace)?),
        log_header: Some(provenance_lines(&cli.log)?),
    };
    let hp_patch = (cli.hp_patch != 0).then_some(cli.hp_patch);
    let mut fixture = build_fixture(
        &trace_rows,
        &log,
        &ram_map,
        cli.battle_first,
        cli.battle_last,
        meta,
        cli.max_rounds,
        hp_patch,
    )?;
    if let Some(event_battle) = cli.event_battle {
        fixture.formation.event_battle_index = Some(event_battle);
    }
    if let Some(ref start_ram_path) = cli.start_ram {
        attach_start_ram(
            &mut fixture,
            start_ram_path,
            cli.start_ram_sha256.as_deref(),
        )?;
    } else if cli.start_ram_sha256.is_some() {
        return Err(FixtureError(
            "--start-ram-sha256 requires --start-ram".to_owned(),
        ));
    }

    let rendered = if cli.minified {
        fixture.to_json_minified()?
    } else {
        fixture.to_json_pretty()?
    };
    fs::write(&cli.out, &rendered)
        .map_err(|err| FixtureError(format!("writing {}: {err}", cli.out.display())))?;

    // Re-read what was written: the layout pass must not have changed the data.
    let reread_text = fs::read_to_string(&cli.out)
        .map_err(|err| FixtureError(format!("reading back {}: {err}", cli.out.display())))?;
    let reread_value: serde_json::Value = serde_json::from_str(&reread_text)
        .map_err(|err| FixtureError(format!("parsing back {}: {err}", cli.out.display())))?;
    let expected_value = serde_json::to_value(&fixture)
        .map_err(|err| FixtureError(format!("encoding fixture value: {err}")))?;
    if reread_value != expected_value {
        return Err(FixtureError(format!(
            "{} does not read back as the fixture that was built",
            cli.out.display()
        )));
    }

    println!("wrote {}", cli.out.display());
    println!(
        "  battle frames   {}",
        format_py_list(&fixture.provenance.battle_frames)
    );
    println!(
        "  rounds          {} at {}",
        fixture.rounds.len(),
        format_py_list(&fixture.provenance.round_frames)
    );
    println!(
        "  rolls           {} kept, {} outside the battle, {} row(s) whose roll column agrees with the cartridge's derivation",
        fixture.rolls.rows.len(),
        fixture.outside_rolls.rows.len(),
        fixture.provenance.roll_column.agrees
    );
    if fixture.provenance.vehicle_battle
        && let Some(ref vehicle) = fixture.vehicle
    {
        println!(
            "  vehicle         {} (index {}), fighter id {}, {} HP at the battle's start",
            vehicle.name, vehicle.index, vehicle.fighter_id, vehicle.hp
        );
    }
    let outcome = &fixture.outcome;
    let verdict = if outcome.truncated {
        format!("truncated at round {}", outcome.rounds_captured)
    } else if outcome.victory {
        "victory".to_owned()
    } else if outcome.defeat {
        "defeat".to_owned()
    } else {
        "the battle did not end".to_owned()
    };
    println!(
        "  outcome         {verdict}, {} exp, {} meseta",
        outcome.experience_total, outcome.meseta
    );
    for round in &fixture.rounds {
        println!(
            "    round {}: order {} ({} rolls) {} action(s)",
            round.round,
            format_py_list(&round.order),
            round.roll_count,
            round.actions.len()
        );
        for action in &round.actions {
            let mut shape = action.kind.to_owned();
            if shape != "attack" {
                use std::fmt::Write as _;
                let _ = write!(shape, " ${:02X}", action.ability);
            }
            println!(
                "      actor {} at f{}-{}: {shape}, {} roll(s), {} target(s)",
                action.actor,
                action.start_frame,
                action.end_frame,
                action.roll_count,
                action.targets.len()
            );
        }
    }
    Ok(())
}

/// Entry point invoked by `psiv-oracle fixture ...`.
pub fn run_cli(args: &[String]) -> ExitCode {
    let cli = match parse_args(args) {
        Ok(Some(cli)) => cli,
        Ok(None) => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Err(err) => {
            eprintln!("psiv-oracle fixture: {err}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    match run(&cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("psiv-oracle fixture: {err}");
            ExitCode::FAILURE
        }
    }
}
