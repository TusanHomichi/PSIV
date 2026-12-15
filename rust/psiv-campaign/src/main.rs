//! `psiv-campaign`: validate a route file, print a walking plan, play a route
//! headlessly with pad presses, or replay a recorded tape.
//!
//! ```text
//! psiv-campaign validate <route.json> [--pack DIR]
//! psiv-campaign plan (--from-map M --from-cell X,Y | --from-save FILE) --to-map N [--to-cell X,Y]
//!                    [--flag bank:id]... [--vehicle N] [--pack DIR]
//! psiv-campaign presentation-route <main.json> <out.json>
//! psiv-campaign run <route.json> [--from-chapter ID] [--until-chapter ID]
//!                   [--save-dir DIR] [--tape OUT] [--report OUT] [--pack DIR]
//! psiv-campaign sweep NAME [--level CHAPTER=N]... [--money CHAPTER=N]... [--drop ID]...
//!                     [--seed RUN --from-chapter ID] [--until-chapter ID] [--route FILE]
//!                     [--pack DIR] [--binary FILE] [--out-root DIR] [--replace]
//! psiv-campaign sweep --summarize RUN...
//! psiv-campaign replay <tape> [--from-save FILE] [--pack DIR] [--map-every N]
//! psiv-campaign inspect <slot.sram> [--pack DIR]
//! psiv-campaign save-probe-tape <slot.sram> <out.tape> [neutral-frames]
//! psiv-campaign split-tape <run.tape> <report.json> <out-dir>
//! psiv-campaign prefix-check <base.tape> <base-report.json> <run.tape> <run-save-dir>
//! psiv-campaign verify-continue --source FILE --source-sha256 HEX --resaved FILE
//!                               --receipt FILE --out FILE
//! psiv-campaign resume-check (--run DIR | --evaluate DIR) [--route FILE] [--manifest FILE]
//!                            [--pack DIR] [--binary FILE] [--out DIR] [--jobs N]
//! ```
//!
//! Map ids are decimal or `0x` hex. The pack defaults to `$PSIV_PACK`, then
//! `runtime-pack` beside the repository root.
//!
//! Exit status. `validate` and `plan`: 0 success, 1 a failed validation or an
//! impossible plan, 2 a usage or input error. `run` and `replay`: 0 the run
//! completed, 2 the run halted (a report was written), 1 a usage or setup
//! error. `sweep` returns the run status, or 2 for a refused sweep.
//! `verify-continue` returns 0 when the resave passes, 1 when it fails and 2
//! for usage or input errors. `resume-check` returns 0 when the outcomes match
//! the manifest, 1 on a mismatch and 2 when the check cannot run
//! (`psiv_campaign::resume_check`). The `validate`/`plan` and `run`/`replay`
//! families differ because `validate` and `plan` shipped first with R0, and a
//! verified command's statuses are not changed under it.

mod presentation_cmd;
mod resume_cmd;
mod run_cmd;
mod sweep;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use psiv_campaign::cell_plan::Mover;
use psiv_campaign::route::{FlagRef, Route};
use psiv_campaign::validate::validate;
use psiv_campaign::{MapGraph, Plan, Position, Target};
use psiv_core::{Cell, Direction};
use psiv_data::{BattleFiles, GameData};
use psiv_runtime::tape::{Tape, TapeStart, fnv1a64};

const USAGE: &str = "usage:\n  psiv-campaign validate <route.json> [--pack DIR]\n  \
psiv-campaign plan (--from-map M --from-cell X,Y | --from-save FILE) --to-map N [--to-cell X,Y] [--flag bank:id]... [--vehicle N] [--pack DIR]\n  \
psiv-campaign presentation-route <main.json> <out.json>\n  \
psiv-campaign run <route.json> [--from-chapter ID] [--until-chapter ID] [--save-dir DIR] [--tape OUT] [--report OUT] [--pack DIR]\n  \
psiv-campaign sweep NAME [--level CHAPTER=N]... [--money CHAPTER=N]... [--drop ID]... [--seed RUN --from-chapter ID] [--until-chapter ID] [--route FILE] [--pack DIR] [--binary FILE] [--out-root DIR] [--replace]\n  \
psiv-campaign sweep --summarize RUN...\n  \
psiv-campaign replay <tape> [--from-save FILE] [--pack DIR] [--map-every N]\n  \
psiv-campaign save-probe-tape <slot.sram> <out.tape> [neutral-frames]\n  \
psiv-campaign split-tape <run.tape> <report.json> <out-dir>\n  \
psiv-campaign prefix-check <base.tape> <base-report.json> <run.tape> <run-save-dir>\n  \
psiv-campaign probe <route.json> --chapter ID --from-save FILE --trials N [--spacing FRAMES] [--work-dir DIR] [--report OUT] [--pack DIR]\n  \
psiv-campaign verify-continue --source FILE --source-sha256 HEX --resaved FILE --receipt FILE --out FILE\n  \
psiv-campaign resume-check (--run DIR | --evaluate DIR) [--route FILE] [--manifest FILE] [--pack DIR] [--binary FILE] [--out DIR] [--jobs N]";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("presentation-route") => run_cli(1, || presentation_cmd::prepare(&args[1..])),
        Some("run") => run_cmd::cmd_run(&args[1..]),
        Some("sweep") => sweep::cmd_sweep(&args[1..]),
        Some("replay") => run_cmd::cmd_replay(&args[1..]),
        Some("inspect") => run_cmd::cmd_inspect(&args[1..]),
        Some("save-probe-tape") => cmd_save_probe_tape(&args[1..]),
        Some("split-tape") => run_cmd::cmd_split_tape(&args[1..]),
        Some("prefix-check") => run_cmd::cmd_prefix_check(&args[1..]),
        Some("probe") => run_cmd::cmd_probe(&args[1..]),
        Some("verify-continue") => cmd_verify_continue(&args[1..]),
        Some("resume-check") => resume_cmd::cmd_resume_check(&args[1..]),
        _ => run_cli(2, || run(&args)),
    }
}

fn run_cli(error_code: u8, f: impl FnOnce() -> Result<ExitCode, String>) -> ExitCode {
    match f() {
        Ok(code) => code,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::from(error_code)
        }
    }
}

fn read_text(path: &str) -> Result<String, String> {
    std::fs::read_to_string(path).map_err(|e| format!("cannot read {path}: {e}"))
}

fn read_route(path: &str) -> Result<Route, String> {
    Route::parse(&read_text(path)?).map_err(|e| format!("{path}: {e}"))
}

fn read_tape(path: &str) -> Result<Tape, String> {
    Tape::parse(&read_text(path)?).map_err(|e| format!("{path}: {e}"))
}

fn read_json(path: &str) -> Result<serde_json::Value, String> {
    serde_json::from_str(&read_text(path)?).map_err(|e| format!("{path}: {e}"))
}

const MAX_SAVE_PROBE_FRAMES: usize = 600;

fn probe_frame_count(value: Option<&String>) -> Result<usize, String> {
    let Some(value) = value else { return Ok(0) };
    let frames = value
        .parse::<usize>()
        .map_err(|_| "neutral-frames must be decimal".to_owned())?;
    if frames > MAX_SAVE_PROBE_FRAMES {
        return Err(format!("neutral-frames exceeds {MAX_SAVE_PROBE_FRAMES}"));
    }
    Ok(frames)
}

/// Make an ordinary CONTINUE probe through the shared tape codec. Zero pads
/// check loading only; neutral pads allow the normal title fade to render.
fn cmd_save_probe_tape(args: &[String]) -> ExitCode {
    run_cli(1, || {
        let (source, output, count) = match args {
            [source, output] => (source, output, None),
            [source, output, count] => (source, output, Some(count)),
            _ => return Err(USAGE.to_owned()),
        };
        let frames = probe_frame_count(count)?;
        let bytes = std::fs::read(source).map_err(|e| format!("cannot read {source}: {e}"))?;
        let mut tape = Tape::new(TapeStart::Save {
            hash: fnv1a64(&bytes),
        });
        tape.pads.resize(frames, 0);
        create_new_file(Path::new(output), &tape.render())?;
        println!("CONTINUE probe {output}: {frames} neutral pads from {source}");
        Ok(ExitCode::SUCCESS)
    })
}

/// Check a native CONTINUE's resave against its source and the driver's
/// receipt (`psiv_campaign::verify_continue`).
fn cmd_verify_continue(args: &[String]) -> ExitCode {
    run_cli(2, || {
        let args = Args::parse(
            args,
            &["source", "source-sha256", "resaved", "receipt", "out"],
        )?;
        let read = |name: &str| -> Result<(String, Vec<u8>), String> {
            let path = args.require(name)?;
            let bytes = std::fs::read(path).map_err(|e| format!("cannot read {path}: {e}"))?;
            Ok((path.to_owned(), bytes))
        };
        let (source_path, source) = read("source")?;
        let (_, resaved) = read("resaved")?;
        let (receipt_path, receipt) = read("receipt")?;
        let receipt: serde_json::Value = serde_json::from_slice(&receipt)
            .map_err(|e| format!("cannot parse {receipt_path}: {e}"))?;
        let source_path = std::fs::canonicalize(&source_path)
            .map_err(|e| format!("cannot resolve {source_path}: {e}"))?;
        let sha256 = args.require("source-sha256")?;
        let out = PathBuf::from(args.require("out")?);
        let report =
            match psiv_campaign::verify_continue::verify(&source, sha256, &resaved, &receipt) {
                Ok(report) => report.to_json(&source_path.display().to_string()),
                Err(error) => {
                    eprintln!("verify-continue: {error}");
                    return Ok(ExitCode::from(1));
                }
            };
        write_file(&out, &format!("{report:#}\n"))?;
        println!("{report}");
        Ok(ExitCode::SUCCESS)
    })
}

fn run(args: &[String]) -> Result<ExitCode, String> {
    match args.first().map(String::as_str) {
        Some("validate") => cmd_validate(&args[1..]),
        Some("plan") => cmd_plan(&args[1..]),
        _ => Err(USAGE.to_owned()),
    }
}

/// `--name value` pairs and bare positionals.
struct Args {
    positional: Vec<String>,
    options: Vec<(String, String)>,
}

impl Args {
    /// Parses `args`, refusing any option `allowed` does not name: a
    /// misspelt option is an error, never silently ignored.
    fn parse(args: &[String], allowed: &[&str]) -> Result<Args, String> {
        let parsed = Args::parse_any(args)?;
        parsed.reject_unknown(allowed)?;
        Ok(parsed)
    }

    fn parse_any(args: &[String]) -> Result<Args, String> {
        let mut parsed = Args {
            positional: Vec::new(),
            options: Vec::new(),
        };
        let mut it = args.iter();
        while let Some(arg) = it.next() {
            if let Some(name) = arg.strip_prefix("--") {
                let value = it
                    .next()
                    .ok_or_else(|| format!("--{name} needs a value\n{USAGE}"))?;
                parsed.options.push((name.to_owned(), value.clone()));
            } else {
                parsed.positional.push(arg.clone());
            }
        }
        Ok(parsed)
    }

    fn reject_unknown(&self, allowed: &[&str]) -> Result<(), String> {
        match self
            .options
            .iter()
            .find(|(name, _)| !allowed.contains(&name.as_str()))
        {
            Some((name, _)) => Err(format!("unknown option --{name}\n{USAGE}")),
            None => Ok(()),
        }
    }

    fn one(&self, name: &str) -> Option<&str> {
        self.options
            .iter()
            .rev()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }

    fn all(&self, name: &str) -> Vec<&str> {
        self.options
            .iter()
            .filter(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
            .collect()
    }

    fn require(&self, name: &str) -> Result<&str, String> {
        self.one(name)
            .ok_or_else(|| format!("missing --{name}\n{USAGE}"))
    }

    fn single_positional(&self) -> Result<&str, String> {
        let [path] = self.positional.as_slice() else {
            return Err(USAGE.to_owned());
        };
        Ok(path)
    }
}

fn pack_dir(args: &Args) -> PathBuf {
    if let Some(dir) = args.one("pack") {
        return PathBuf::from(dir);
    }
    if let Some(dir) = std::env::var_os("PSIV_PACK") {
        return PathBuf::from(dir);
    }
    let beside_repo = psiv_testkit::runtime_pack_dir();
    if beside_repo.join("manifest.json").is_file() {
        beside_repo
    } else {
        PathBuf::from("runtime-pack")
    }
}

fn create_parent(path: &Path) -> Result<(), String> {
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => std::fs::create_dir_all(parent)
            .map_err(|e| format!("cannot create {}: {e}", parent.display())),
        _ => Ok(()),
    }
}

/// Writes `text` to `path`, creating its directory.
fn write_file(path: &Path, text: &str) -> Result<(), String> {
    create_parent(path)?;
    std::fs::write(path, text).map_err(|e| format!("cannot write {}: {e}", path.display()))
}

/// [`write_file`] to a file that must not exist yet.
fn create_new_file(path: &Path, text: &str) -> Result<(), String> {
    use std::io::Write;
    create_parent(path)?;
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|e| format!("cannot create {}: {e}", path.display()))?
        .write_all(text.as_bytes())
        .map_err(|e| format!("cannot write {}: {e}", path.display()))
}

fn load_pack(dir: &Path) -> Result<GameData, String> {
    psiv_campaign::start::load_data(dir).map_err(|e| e.to_string())
}

fn parse_map(text: &str) -> Result<u16, String> {
    match text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        Some(hex) => u16::from_str_radix(hex, 16),
        None => text.parse(),
    }
    .map_err(|_| format!("bad map id {text:?}"))
}

fn parse_cell(text: &str) -> Result<Cell, String> {
    let bad = || format!("bad cell {text:?}: expected X,Y");
    let (x, y) = text.split_once(',').ok_or_else(bad)?;
    Ok(Cell::new(
        x.trim().parse().map_err(|_| bad())?,
        y.trim().parse().map_err(|_| bad())?,
    ))
}

fn cmd_validate(args: &[String]) -> Result<ExitCode, String> {
    let args = Args::parse(args, &["pack"])?;
    let path = args.single_positional()?;
    let route = read_route(path)?;
    let dir = pack_dir(&args);
    let data = load_pack(&dir)?;
    let battle = BattleFiles::load(&dir).map_err(|e| format!("cannot load battle files: {e}"))?;
    let report = validate(&route, &data, &battle);
    for warning in &report.warnings {
        println!("warning: {warning}");
    }
    for (chapter, index) in route.unverified() {
        println!("verify: chapter {chapter:?} objective {index}");
    }
    for error in &report.errors {
        println!("error: {error}");
    }
    println!(
        "{} chapters, {} objectives, {} planned warps, {} planned steps, {} errors",
        route.chapters.len(),
        report.objectives,
        report.planned_warps,
        report.planned_steps,
        report.errors.len()
    );
    Ok(if report.is_ok() {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    })
}

fn cmd_plan(args: &[String]) -> Result<ExitCode, String> {
    let args = Args::parse(
        args,
        &[
            "from-map",
            "from-cell",
            "from-save",
            "to-map",
            "to-cell",
            "flag",
            "vehicle",
            "pack",
        ],
    )?;
    // `--from-save` plans from a chapter save's position and flags; `--flag`
    // adds to them. The pack it reads them over is the one planned over.
    let mut loaded = None;
    let saved = match args.one("from-save") {
        Some(path) => {
            let data = load_pack(&pack_dir(&args))?;
            let position = psiv_campaign::inspect::save_position_with(&data, Path::new(path))
                .map_err(|e| e.to_string())?;
            loaded = Some(data);
            Some(position)
        }
        None => None,
    };
    let from = match (&saved, args.one("from-map"), args.one("from-cell")) {
        (None, Some(map), Some(cell)) => Position {
            map: parse_map(map)?,
            cell: parse_cell(cell)?,
        },
        (Some((map, cell, _)), None, None) => Position {
            map: *map,
            cell: *cell,
        },
        _ => {
            return Err(format!(
                "plan needs --from-map and --from-cell, or --from-save alone\n{USAGE}"
            ));
        }
    };
    let to_map = parse_map(args.require("to-map")?)?;
    let target = match args.one("to-cell") {
        Some(cell) => Target::Cell {
            map: to_map,
            cell: parse_cell(cell)?,
        },
        None => Target::Map(to_map),
    };
    let mut flags = saved.map_or_else(Vec::new, |(_, _, flags)| flags);
    for text in args.all("flag") {
        flags.push(FlagRef::try_from(text.to_owned())?.0);
    }
    let data = match loaded {
        Some(data) => data,
        None => load_pack(&pack_dir(&args))?,
    };
    let mover = match args.one("vehicle") {
        Some(text) => match text
            .parse::<u16>()
            .map_err(|_| format!("bad vehicle {text:?}"))?
        {
            0 => Mover::Foot,
            index => Mover::Vehicle(index),
        },
        None => Mover::Foot,
    };
    let mut graph = MapGraph::new(&data, &flags)
        .map_err(|e| e.to_string())?
        .with_mover(mover);
    match graph.plan(from, target) {
        Ok(plan) => {
            print_plan(&plan);
            Ok(ExitCode::SUCCESS)
        }
        Err(error) => {
            println!("no plan: {error}");
            Ok(ExitCode::from(1))
        }
    }
}

fn runs(steps: &[Direction]) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut i = 0;
    while i < steps.len() {
        let n = steps[i..].iter().take_while(|d| **d == steps[i]).count();
        out.push(format!("{:?} x{n}", steps[i]));
        i += n;
    }
    out.join(", ")
}

fn print_plan(plan: &Plan) {
    println!(
        "from map {:#05x} ({},{})",
        plan.from.map, plan.from.cell.x, plan.from.cell.y
    );
    for (n, leg) in plan.legs.iter().enumerate() {
        println!(
            "leg {}: map {:#05x} from ({},{}), {} steps: {}",
            n + 1,
            leg.map,
            leg.from.x,
            leg.from.y,
            leg.steps.len(),
            runs(&leg.steps)
        );
        println!(
            "  warp record {} (transition index {}) -> map {:#05x} arrive ({},{}) facing {:?}",
            leg.hop.record_offset,
            leg.hop.pack_index,
            leg.hop.target_map,
            leg.hop.arrival.x,
            leg.hop.arrival.y,
            leg.hop.facing
        );
    }
    if !plan.tail.is_empty() {
        println!(
            "final walk on map {:#05x}: {} steps: {}",
            plan.to.map,
            plan.tail.len(),
            runs(&plan.tail)
        );
    }
    println!(
        "arrive map {:#05x} ({},{}); {} warps, {} steps",
        plan.to.map,
        plan.to.cell.x,
        plan.to.cell.y,
        plan.legs.len(),
        plan.total_steps()
    );
}

#[cfg(test)]
mod save_probe_tests {
    use super::*;

    #[test]
    fn neutral_probe_count_defaults_to_zero_and_has_a_finite_limit() {
        assert_eq!(probe_frame_count(None), Ok(0));
        assert_eq!(probe_frame_count(Some(&"180".to_owned())), Ok(180));
        assert_eq!(probe_frame_count(Some(&"600".to_owned())), Ok(600));
        assert!(probe_frame_count(Some(&"601".to_owned())).is_err());
        assert!(probe_frame_count(Some(&"-1".to_owned())).is_err());
        assert!(probe_frame_count(Some(&"not-a-count".to_owned())).is_err());
    }

    #[test]
    fn create_parent_skips_empty_parent_for_bare_filenames() {
        assert_eq!(create_parent(Path::new("report.json")), Ok(()));
        assert_eq!(create_parent(Path::new("")), Ok(()));
    }
}
