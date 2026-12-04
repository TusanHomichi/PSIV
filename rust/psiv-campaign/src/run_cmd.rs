//! The `run` and `replay` subcommands.
//!
//! Exit status for these two: 0 the run completed (or the replay played), 2 the
//! run halted (a report was written), 1 a usage or setup error. (`validate`
//! and `plan` keep their own, older statuses: see `main.rs`.)

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use psiv_campaign::driver::MemberAtEnd;
use psiv_campaign::prefix::check_prefix;
use psiv_campaign::probe::{Outcome, ProbeConfig, probe};
use psiv_campaign::replay::replay_observing;
use psiv_campaign::route::Route;
use psiv_campaign::runner::{RunConfig, run};
use psiv_campaign::split::{ChapterCut, chapters_of, report_chapters, split_tape};
use psiv_campaign::tape::Tape;

use super::{Args, pack_dir, write_file};

/// The save directory when `--save-dir` is not given: under `build/`, which the
/// repository ignores.
const DEFAULT_SAVE_DIR: &str = "build/campaign";

/// `run <route> [--from-chapter ID] [--until-chapter ID] [--save-dir DIR]
/// [--tape OUT] [--report OUT] [--pack DIR]`.
pub fn cmd_run(args: &[String]) -> ExitCode {
    match run_inner(args) {
        Ok(code) => code,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::from(1)
        }
    }
}

fn run_inner(args: &[String]) -> Result<ExitCode, String> {
    let args = Args::parse(
        args,
        &[
            "from-chapter",
            "until-chapter",
            "save-dir",
            "tape",
            "report",
            "pack",
        ],
    )?;
    let [path] = args.positional.as_slice() else {
        return Err(super::USAGE.to_owned());
    };
    let text = std::fs::read_to_string(path).map_err(|e| format!("cannot read {path}: {e}"))?;
    let route = Route::parse(&text).map_err(|e| format!("{path}: {e}"))?;
    let save_dir = PathBuf::from(args.one("save-dir").unwrap_or(DEFAULT_SAVE_DIR));
    let first_index = args
        .one("from-chapter")
        .and_then(|id| route.chapters.iter().position(|c| c.id == id))
        .unwrap_or(0);
    let config = RunConfig {
        route,
        pack: pack_dir(&args),
        from_chapter: args.one("from-chapter").map(str::to_owned),
        until_chapter: args.one("until-chapter").map(str::to_owned),
        save_dir: save_dir.clone(),
        verbose: true,
    };
    let result = run(&config).map_err(|e| e.to_string())?;
    let tape_path = args
        .one("tape")
        .map_or_else(|| save_dir.join("run.tape"), PathBuf::from);
    write_file(&tape_path, &result.tape.render())?;
    for chapter in &result.chapters {
        println!(
            "chapter {}: {} frames, {} battles, saved {}; party {}",
            chapter.id,
            chapter.frames,
            chapter.battles,
            chapter.save.display(),
            chapter.party
        );
        for battle in &chapter.event_battles {
            println!("  {}", battle.end_line());
        }
    }
    println!(
        "tape {} ({} frames); digest {}",
        tape_path.display(),
        result.tape.pads.len(),
        result.digest
    );
    if let Some(report) = &result.report {
        let report_path = args
            .one("report")
            .map_or_else(|| save_dir.join("halt-report.json"), PathBuf::from);
        let json = serde_json::to_string_pretty(report).map_err(|e| e.to_string())?;
        write_file(&report_path, &json)?;
        println!(
            "HALTED in chapter {} at objective {} ({}): {} -- {}\nreport {}",
            report["chapter"].as_str().unwrap_or("?"),
            report["objective_index"],
            report["objective_kind"].as_str().unwrap_or("?"),
            report["halt"]["kind"].as_str().unwrap_or("?"),
            report["halt"]["detail"].as_str().unwrap_or("?"),
            report_path.display()
        );
        return Ok(ExitCode::from(2));
    }
    if let Some(path) = args.one("report") {
        let chapters = report_chapters(first_index, &result.chapters)
            .map_err(|e| format!("cannot hash a chapter save: {e}"))?;
        let event_battles: Vec<serde_json::Value> = result
            .chapters
            .iter()
            .flat_map(|chapter| {
                chapter.event_battles.iter().map(|b| {
                    serde_json::json!({
                        "chapter": chapter.id, "id": b.id, "start_frame": b.start_frame,
                        "end_frame": b.end_frame,
                        "party_at_end": b.party_at_end.iter().map(MemberAtEnd::to_json).collect::<Vec<_>>(),
                    })
                })
            })
            .collect();
        let report = serde_json::json!({
            "result": "completed",
            "digest": result.digest.to_string(),
            "frames": result.tape.pads.len(),
            "chapters": chapters,
            "event_battles": event_battles,
            "game_cleared": result.game_cleared,
        });
        write_file(Path::new(path), &report.to_string())?;
    }
    println!("COMPLETED");
    Ok(ExitCode::SUCCESS)
}

/// `replay <tape> [--from-save FILE] [--pack DIR] [--map-every N]`.
///
/// `--map-every N` prints `map-sample <frames> <map> <activity>` after every N
/// frames: the map and the session's activity the native RSS samples were
/// taken on, for re-judging recorded
/// samples (`tools/verify_native_tape.py`, #92).
pub fn cmd_replay(args: &[String]) -> ExitCode {
    match replay_inner(args) {
        Ok(code) => code,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::from(1)
        }
    }
}

fn replay_inner(args: &[String]) -> Result<ExitCode, String> {
    let args = Args::parse(args, &["from-save", "pack", "map-every"])?;
    let [path] = args.positional.as_slice() else {
        return Err(super::USAGE.to_owned());
    };
    let text = std::fs::read_to_string(path).map_err(|e| format!("cannot read {path}: {e}"))?;
    let tape = Tape::parse(&text).map_err(|e| format!("{path}: {e}"))?;
    let from_save = args.one("from-save").map(Path::new);
    let map_every = match args.one("map-every") {
        Some(text) => match text.parse::<usize>() {
            Ok(every) if every > 0 => Some(every),
            _ => {
                return Err(format!(
                    "--map-every needs a positive frame count, not {text:?}"
                ));
            }
        },
        None => None,
    };
    let result = replay_observing(&pack_dir(&args), &tape, from_save, |frames, session| {
        if map_every.is_some_and(|every| frames % every == 0) {
            println!(
                "map-sample {frames} {} {}",
                session.runtime().map_id().0,
                session.activity().name()
            );
        }
    })
    .map_err(|e| e.to_string())?;
    for (frame, fault) in &result.faults {
        println!("fault at frame {frame}: {fault}");
    }
    println!(
        "replayed {} frames; digest {}; game cleared: {}",
        result.frames,
        result.digest,
        if result.game_cleared { "yes" } else { "no" }
    );
    Ok(ExitCode::SUCCESS)
}

/// `split-tape <run.tape> <report.json> <out-dir>`: one save-start tape per
/// chapter of a completed run, named `NN-id.tape` by route position. The
/// pieces concatenate to the run's tape; a piece replayed from the previous
/// chapter's save plays other battles (a slot holds no RNG state), so the
/// route is verified as one tape, not piece by piece (see `split.rs`).
pub fn cmd_split_tape(args: &[String]) -> ExitCode {
    match split_inner(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::from(1)
        }
    }
}

fn split_inner(args: &[String]) -> Result<(), String> {
    let [tape_path, report_path, out_dir] = args else {
        return Err(super::USAGE.to_owned());
    };
    let text =
        std::fs::read_to_string(tape_path).map_err(|e| format!("cannot read {tape_path}: {e}"))?;
    let tape = Tape::parse(&text).map_err(|e| format!("{tape_path}: {e}"))?;
    let text = std::fs::read_to_string(report_path)
        .map_err(|e| format!("cannot read {report_path}: {e}"))?;
    let report: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| format!("{report_path}: {e}"))?;
    let chapters = chapters_of(&report).map_err(|e| format!("{report_path}: {e}"))?;
    let pieces = split_tape(&tape, &chapters).map_err(|e| e.to_string())?;
    let dir = Path::new(out_dir);
    for chapter in &chapters {
        let path = dir.join(format!("{:02}-{}.tape", chapter.index, chapter.id));
        if path.exists() {
            return Err(format!(
                "{} exists; choose a fresh directory",
                path.display()
            ));
        }
    }
    for (chapter, piece) in chapters.iter().zip(&pieces) {
        let path = dir.join(format!("{:02}-{}.tape", chapter.index, chapter.id));
        write_file(&path, &piece.render())?;
        println!(
            "{}: {} frames, ends on save {:016x}",
            path.display(),
            piece.pads.len(),
            chapter.save_fnv
        );
    }
    Ok(())
}

/// `prefix-check <base.tape> <base-report.json> <run.tape> <run-save-dir>`: the
/// run's tape begins with every pad of the base's, and each base chapter's save
/// hashes the same in the run's save directory. 0 they match, 2 they differ, 1
/// a usage or input error.
pub fn cmd_prefix_check(args: &[String]) -> ExitCode {
    let [base_tape, base_report, run_tape, run_saves] = args else {
        eprintln!("{}", super::USAGE);
        return ExitCode::from(1);
    };
    let (base, chapters, run) = match prefix_inputs(base_tape, base_report, run_tape) {
        Ok(inputs) => inputs,
        Err(message) => {
            eprintln!("{message}");
            return ExitCode::from(1);
        }
    };
    match check_prefix(&base, &chapters, &run, Path::new(run_saves)) {
        Ok(found) => {
            println!(
                "prefix matches: {} chapters, {} frames, every pad and every chapter save",
                found.chapters, found.frames
            );
            ExitCode::SUCCESS
        }
        Err(error) => {
            println!("prefix differs: {error}");
            ExitCode::from(2)
        }
    }
}

/// The base tape, the base report's chapters and the run's tape.
fn prefix_inputs(
    base_tape: &str,
    base_report: &str,
    run_tape: &str,
) -> Result<(Tape, Vec<ChapterCut>, Tape), String> {
    let read = |path: &str| -> Result<String, String> {
        std::fs::read_to_string(path).map_err(|e| format!("cannot read {path}: {e}"))
    };
    let base = Tape::parse(&read(base_tape)?).map_err(|e| format!("{base_tape}: {e}"))?;
    let run = Tape::parse(&read(run_tape)?).map_err(|e| format!("{run_tape}: {e}"))?;
    let report: serde_json::Value =
        serde_json::from_str(&read(base_report)?).map_err(|e| format!("{base_report}: {e}"))?;
    let chapters = chapters_of(&report).map_err(|e| format!("{base_report}: {e}"))?;
    Ok((base, chapters, run))
}

/// `inspect <slot.sram> [--pack DIR]`: the save's position, party, pack and flags.
pub fn cmd_inspect(args: &[String]) -> ExitCode {
    let result = Args::parse(args, &["pack"]).and_then(|args| {
        let [path] = args.positional.as_slice() else {
            return Err(super::USAGE.to_owned());
        };
        psiv_campaign::inspect::inspect(&pack_dir(&args), Path::new(path))
            .map_err(|e| e.to_string())
    });
    match result {
        Ok(report) => {
            print!("{report}");
            ExitCode::SUCCESS
        }
        Err(message) => {
            eprintln!("{message}");
            ExitCode::from(1)
        }
    }
}

/// The probe's default spacing between trials' streams, in frames. An idle
/// field frame stirs the seed twice, so 65,536 frames put trials 131,072 draws
/// apart; the final battle with the ending is some 40,000 frames, at most two
/// draws each plus the battle's own rolls, so the windows do not overlap
/// ([retired probe](https://github.com/TusanHomichi/PSIV/blob/902868b517fd6b8eb0aee15b5dd500623cc7954c/rust/psiv-pack/examples/probe.rs)).
const DEFAULT_PROBE_SPACING: u64 = 65_536;

/// `probe <route> --chapter ID --from-save FILE --trials N [--spacing FRAMES]
/// [--work-dir DIR] [--report OUT] [--pack DIR]`: the boss-margin probe
/// (#154). Exit 0 when it ran (whatever the win rate), 1 on bad input.
pub fn cmd_probe(args: &[String]) -> ExitCode {
    match probe_inner(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::from(1)
        }
    }
}

fn probe_inner(args: &[String]) -> Result<(), String> {
    let args = Args::parse(
        args,
        &[
            "chapter",
            "from-save",
            "trials",
            "spacing",
            "work-dir",
            "report",
            "pack",
        ],
    )?;
    let [path] = args.positional.as_slice() else {
        return Err(super::USAGE.to_owned());
    };
    let text = std::fs::read_to_string(path).map_err(|e| format!("cannot read {path}: {e}"))?;
    let route = Route::parse(&text).map_err(|e| format!("{path}: {e}"))?;
    let number = |name: &str, default: Option<u64>| -> Result<u64, String> {
        match args.one(name) {
            Some(v) => v.parse().map_err(|_| format!("--{name} must be a number")),
            None => default.ok_or_else(|| format!("--{name} is required")),
        }
    };
    let chapter = args
        .one("chapter")
        .ok_or("--chapter is required")?
        .to_owned();
    let save = PathBuf::from(args.one("from-save").ok_or("--from-save is required")?);
    let trials = u32::try_from(number("trials", None)?).map_err(|_| "--trials is too large")?;
    let config = ProbeConfig {
        route,
        pack: pack_dir(&args),
        work_dir: PathBuf::from(
            args.one("work-dir")
                .map_or_else(|| format!("build/probe/{chapter}"), str::to_owned),
        ),
        chapter,
        save,
        trials,
        spacing: number("spacing", Some(DEFAULT_PROBE_SPACING))?,
    };
    let result = probe(&config).map_err(|e| e.to_string())?;
    let mut rows = Vec::new();
    for (index, trial) in result.trials.iter().enumerate() {
        let outcome = match &trial.outcome {
            Outcome::Won => "won".to_owned(),
            Outcome::Lost => "lost".to_owned(),
            Outcome::Halted(why) => format!("halted: {why}"),
        };
        println!(
            "trial {index:3}: lead {:7} frames, {:7} frames, {outcome}",
            trial.lead, trial.frames
        );
        rows.push(serde_json::json!({
            "trial": index, "lead": trial.lead, "frames": trial.frames, "outcome": outcome,
        }));
    }
    let lower = result.wilson_lower_ppm();
    println!(
        "{} trials: {} won, {} lost, {} halted; win rate {}/{}, Wilson 95% lower bound 0.{:03}",
        result.trials.len(),
        result.wins(),
        result.losses(),
        result.halted(),
        result.wins(),
        result.wins() + result.losses(),
        lower / 1000
    );
    if let Some(out) = args.one("report") {
        let report = serde_json::json!({
            "chapter": config.chapter, "save": config.save.display().to_string(),
            "spacing": config.spacing, "trials": rows, "wins": result.wins(),
            "losses": result.losses(), "halted": result.halted(), "wilson_lower_95_ppm": lower,
        });
        write_file(Path::new(out), &report.to_string())?;
    }
    Ok(())
}
