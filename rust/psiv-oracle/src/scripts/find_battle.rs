//! Walk around an encounter map until a random battle fires, then fight it.
//!
//! Ported from the retired Python `find_battle` script.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use crate::checks::{Row, load};
use crate::host_binary::{
    DEFAULT_CORE_REL, DEFAULT_RAM_MAP_REL, DEFAULT_ROM_NAME, ensure_once, repo_root,
};
use crate::paths::join_rel;
use crate::tape::{emit_tape, expand_tape, trim_tape};

const USAGE: &str = "\
usage:
  psiv-oracle find-battle --prelude PATH --out PATH [--cells N] [--reps N] [--fight-presses N] [--approach STR]";

/// Build a back-and-forth patrol tape block.
#[must_use]
pub fn patrol(cells: i64, reps: usize) -> String {
    format!(
        "repeat {reps}\n{} R\n8 .\n{} L\n8 .\nend\n",
        cells * 8,
        cells * 8
    )
}

fn first_battle(rows: &[Row]) -> Option<(i64, &Row)> {
    for r in rows {
        if matches!(
            r.get("game_mode").map(String::as_str),
            Some("0010" | "0014")
        ) {
            let f = r.get("frame")?.trim().parse::<i64>().ok()?;
            return Some((f, r));
        }
    }
    None
}

fn run_host(root: &Path, tape_text: &str, out: &Path) -> Result<Vec<Row>, String> {
    let tape = join_rel(root, "oracle/tmp_findbattle.tape");
    fs::write(&tape, tape_text).map_err(|err| format!("writing {}: {err}", tape.display()))?;
    if let Some(parent) = out.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| format!("creating {}: {err}", parent.display()))?;
    }
    let host = ensure_once().map_err(|e| e.to_string())?;
    let output = Command::new(host.path())
        .args([
            "--core",
            &join_rel(root, DEFAULT_CORE_REL).to_string_lossy(),
            "--rom",
            &join_rel(root, DEFAULT_ROM_NAME).to_string_lossy(),
            "--map",
            &join_rel(root, DEFAULT_RAM_MAP_REL).to_string_lossy(),
            "--tape",
            &tape.to_string_lossy(),
            "--groups",
            "core,pos,battle,rng",
            "--out",
            &out.to_string_lossy(),
        ])
        .output()
        .map_err(|err| format!("running oracle host: {err}"))?;
    if !output.status.success() {
        return Err(format!(
            "oracle exited {:?}: {}",
            output.status.code(),
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    load(out)
}

fn require_value(args: &[String], index: &mut usize, flag: &str) -> Result<String, String> {
    if *index + 1 >= args.len() {
        return Err(format!("missing value for {flag}"));
    }
    *index += 1;
    Ok(args[*index].clone())
}

/// CLI handler for `psiv-oracle find-battle`.
pub fn run_cli(args: &[String]) -> ExitCode {
    let mut prelude_path: Option<PathBuf> = None;
    let mut out_path: Option<PathBuf> = None;
    let mut cells: i64 = 6;
    let mut reps: usize = 60;
    let mut fight_presses: usize = 400;
    let mut approach = String::new();

    let mut i = 0;
    while i < args.len() {
        let flag = args[i].as_str();
        let res = match flag {
            "-h" | "--help" => {
                println!("{USAGE}");
                return ExitCode::SUCCESS;
            }
            "--prelude" => {
                require_value(args, &mut i, flag).map(|v| prelude_path = Some(PathBuf::from(v)))
            }
            "--out" => require_value(args, &mut i, flag).map(|v| out_path = Some(PathBuf::from(v))),
            "--cells" => require_value(args, &mut i, flag).and_then(|v| {
                v.parse::<i64>()
                    .map(|n| cells = n)
                    .map_err(|_| format!("invalid --cells {v:?}"))
            }),
            "--reps" => require_value(args, &mut i, flag).and_then(|v| {
                v.parse::<usize>()
                    .map(|n| reps = n)
                    .map_err(|_| format!("invalid --reps {v:?}"))
            }),
            "--fight-presses" => require_value(args, &mut i, flag).and_then(|v| {
                v.parse::<usize>()
                    .map(|n| fight_presses = n)
                    .map_err(|_| format!("invalid --fight-presses {v:?}"))
            }),
            "--approach" => require_value(args, &mut i, flag).map(|v| approach = v),
            other => Err(format!("unknown argument: {other}")),
        };
        if let Err(err) = res {
            eprintln!("psiv-oracle find-battle: {err}\n{USAGE}");
            return ExitCode::from(2);
        }
        i += 1;
    }

    let (Some(prelude_path), Some(out_path)) = (prelude_path, out_path) else {
        eprintln!("psiv-oracle find-battle: --prelude and --out are required\n{USAGE}");
        return ExitCode::from(2);
    };

    let root = repo_root();
    let res = (|| -> Result<i32, String> {
        let prelude = format!(
            "{}\n",
            fs::read_to_string(&prelude_path)
                .map_err(|err| format!("reading {}: {err}", prelude_path.display()))?
                .trim_end()
        );
        let log = join_rel(&root, "oracle/logs/find_battle.csv");
        let approach_block = if approach.is_empty() {
            String::new()
        } else {
            let lines: Vec<&str> = approach.split(';').map(str::trim).collect();
            format!("\n{}\n60 . approached\n", lines.join("\n"))
        };
        let walk = format!(
            "{approach_block}\n60 . patrol_start\n{}",
            patrol(cells, reps)
        );
        let full = format!("{prelude}{walk}");
        let rows = run_host(&root, &full, &log)?;
        let Some((frame, row)) = first_battle(&rows) else {
            let last_map = rows
                .last()
                .and_then(|r| r.get("map_index"))
                .map_or("None", String::as_str);
            println!(
                "no battle in {reps} laps of {cells} cells; try more reps. last map={last_map}"
            );
            return Ok(1);
        };
        println!(
            "battle starts at f{frame} (map {}, game_mode={})",
            row.get("map_index").map_or("", String::as_str),
            row.get("game_mode").map_or("", String::as_str),
        );
        let fight = format!(
            "120 . battle_start\nrepeat {fight_presses}\n4 C\n12 .\nend\n600 . battle_done\n"
        );
        let walked = emit_tape(&trim_tape(&expand_tape(&full)?, frame), "");
        fs::write(&out_path, format!("{walked}{fight}"))
            .map_err(|err| format!("writing {}: {err}", out_path.display()))?;
        println!("wrote {}", out_path.display());
        Ok(0)
    })();

    match res {
        Ok(0) => ExitCode::SUCCESS,
        Ok(code) => ExitCode::from(u8::try_from(code).unwrap_or(1)),
        Err(err) => {
            eprintln!("psiv-oracle find-battle: {err}");
            ExitCode::FAILURE
        }
    }
}
