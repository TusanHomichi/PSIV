//! The resume check: every resume of a campaign route finishes, or halts
//! where the resume manifest says it does.
//!
//! ```text
//! psiv-campaign resume-check --run DIR [--route FILE] [--manifest FILE]
//!     [--pack DIR] [--binary FILE] [--out DIR] [--jobs N]
//! psiv-campaign resume-check --evaluate DIR [--route FILE] [--manifest FILE]
//! ```
//!
//! Run from the repository root. The cartridge's random draws are one stream,
//! and a fresh process that resumes from a chapter save starts that stream
//! again, so every chapter save is the start of another stream: a route that
//! finishes on one stream only is not a route
//! (`docs/campaign/CAMPAIGN_RUNNER.md`). `--run DIR` names a completed run of
//! the route (its `report.json` lists every chapter's save). For each chapter
//! `i` from 1 to the last, the check copies chapter `i - 1`'s save into a fresh
//! directory and runs `psiv-campaign run ROUTE --from-chapter <chapter i>` to
//! the route's end with `--binary` (default: the binary running the check).
//! The resumes are independent fresh processes, each in its own directory;
//! `--jobs N` runs up to `N` at once (default: the cores this process may use
//! less two, at least one).
//!
//! A resume completes or halts. A halt is classified by where and how it
//! stopped, all from the run's halt report: the chapter, the objective index,
//! the objective's kind, the halt kind and, for a lost battle, the battle
//! (`event:N` for scripted battle `N`, `random` for an encounter; absent for
//! any other halt). The manifest (default
//! `rust/psiv-campaign/routes/resume_manifest.json`) lists the halts the route
//! has today, each with that key, the resume points it occurs from, the GitHub
//! issue that owns it and the date it was recorded ([`manifest`]). The check
//! fails on:
//!
//! - a halt the manifest does not list, or lists only from other resume points;
//! - a listed resume point that no longer halts there (a stale entry: the
//!   defect it records is gone or has moved, so the manifest changes with it);
//! - an entry without an issue link or a date, or otherwise malformed;
//! - a resume that did not run (a setup error, no report).
//!
//! `--evaluate DIR` judges the outcomes an earlier check left in `DIR` against
//! the manifest without running anything, so a manifest edit is checked in
//! seconds.
//!
//! The check writes `DIR/NN-<chapter>/` for each resume (the copied save, the
//! chapter saves, tape, report, logs and exit status), `summary.json` (the
//! route, run, manifest and binary with their SHA-256, each resume's outcome in
//! resume order, the scripted battles each resume won and lost, and the
//! problems; the same bytes whatever `--jobs` is), `timing.json` (when the
//! check ran, the jobs, and each resume's seconds) and `resume_check.log`;
//! `--evaluate` writes `evaluate-summary.json` and `evaluate.log` beside them
//! and changes nothing else. It reads the run's saves and never writes them.
//! Exit status: 0 when the outcomes match the manifest, 1 when they do not, 2
//! when the check cannot run (a usage error, no completed run, a run of another
//! route, an unreadable manifest, an output directory in use). The resumes are
//! headless runs of about 40 MB each, so the check takes no heavy lock;
//! `tools/verify_candidate.py` runs it with the default jobs.

mod files;
pub mod manifest;
pub mod outcome;
mod resumes;
mod text;

use std::collections::BTreeMap;
use std::io::Write as _;
use std::num::NonZeroUsize;
use std::path::{Component, Path, PathBuf};
use std::time::{Instant, SystemTime};

use serde::Serialize;
use serde_json::Number;

use crate::route::Route;
use crate::runner::chapter_save_dir;
use crate::verify_continue::sha256_hex;

use files::{replace_file, tenths, utc_iso, utc_stamp, write_new};
use manifest::{Manifest, judge, load_manifest};
use outcome::{End, Fights, Outcome, fight_table, outcome_of};
use resumes::{Resumes, in_order, seed_saves};

/// Exit status: the outcomes match the manifest.
pub const EXIT_OK: u8 = 0;
/// Exit status: the outcomes and the manifest disagree.
pub const EXIT_PROBLEMS: u8 = 1;
/// Exit status: the check cannot run.
pub const EXIT_REFUSED: u8 = 2;

/// The route the check resumes by default.
pub const ROUTE: &str = "rust/psiv-campaign/routes/main.json";
/// The manifest the check judges by default.
pub const MANIFEST: &str = "rust/psiv-campaign/routes/resume_manifest.json";
/// Where a check's directory goes by default: `<OUT_ROOT>/<UTC stamp>`.
pub const OUT_ROOT: &str = "build/resume-check";

/// The check cannot run; the message says why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused(pub String);

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Refused {}

/// What the check judges.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// Resume the route from every chapter save of this completed run.
    Run(PathBuf),
    /// Judge the outcomes an earlier check left in this directory.
    Evaluate(PathBuf),
}

/// Everything a check needs.
#[derive(Debug, Clone)]
pub struct Config {
    /// A run to resume, or an earlier check to judge again.
    pub source: Source,
    /// The route file.
    pub route: PathBuf,
    /// The resume manifest.
    pub manifest: PathBuf,
    /// The pack the resumes load (`None`: the binary's own default).
    pub pack: Option<PathBuf>,
    /// The `psiv-campaign` binary each resume runs.
    pub binary: PathBuf,
    /// The check's directory for a run (`None`: [`OUT_ROOT`]`/<UTC stamp>`).
    pub out: Option<PathBuf>,
    /// Resumes run at once.
    pub jobs: NonZeroUsize,
}

/// A check that ran to its verdict.
#[derive(Debug, Clone)]
pub struct Checked {
    /// Where the outcomes and the manifest disagree, one line each; empty
    /// when they match.
    pub problems: Vec<String>,
    /// The summary the check wrote.
    pub summary: PathBuf,
}

/// The default `--jobs`: the cores this process may use less two, at least one.
#[must_use]
pub fn default_jobs() -> NonZeroUsize {
    let cores = std::thread::available_parallelism().map_or(1, NonZeroUsize::get);
    NonZeroUsize::new(cores.saturating_sub(2)).unwrap_or(NonZeroUsize::MIN)
}

/// The route at `path`, refused unless it has two chapters or more and every
/// chapter id can name a directory.
///
/// # Errors
///
/// [`Refused`] naming the route and what is wrong with it.
pub fn read_route(path: &Path) -> Result<Route, Refused> {
    let route = std::fs::read_to_string(path)
        .map_err(|e| e.to_string())
        .and_then(|text| Route::parse(&text))
        .map_err(|e| Refused(format!("cannot read the route {}: {e}", path.display())))?;
    if route.chapters.len() < 2 {
        return Err(Refused(format!(
            "{} has fewer than two chapters: nothing to resume",
            path.display()
        )));
    }
    if let Some(chapter) = route.chapters.iter().find(|c| !plain_name(&c.id)) {
        return Err(Refused(format!(
            "{}: chapter id {:?} cannot name a directory (each resume's directory is NN-<id>)",
            path.display(),
            chapter.id
        )));
    }
    Ok(route)
}

/// Whether `id` is one ordinary path component: no separator, not `.` or `..`.
fn plain_name(id: &str) -> bool {
    let mut components = Path::new(id).components();
    matches!(
        (components.next(), components.next()),
        (Some(Component::Normal(name)), None) if name == id
    )
}

/// The summary's bytes: the same whatever `--jobs` was.
#[derive(Serialize)]
struct Summary<'a> {
    route: String,
    route_sha256: Option<String>,
    run: Option<String>,
    manifest: String,
    manifest_sha256: Option<String>,
    binary: String,
    binary_sha256: Option<String>,
    pack: Option<String>,
    evaluated_only: bool,
    resumes: &'a [Outcome],
    completed: usize,
    fights: BTreeMap<u64, Fights>,
    problems: &'a [String],
    result: &'static str,
}

/// When the check ran and how long each resume took.
#[derive(Serialize)]
struct Timing {
    started: String,
    ended: String,
    jobs: usize,
    wall_seconds: Number,
    /// Each resume's seconds, in resume order.
    #[serde(serialize_with = "in_resume_order")]
    resume_seconds: Vec<(String, Number)>,
}

fn in_resume_order<S: serde::Serializer>(
    pairs: &[(String, Number)],
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.collect_map(pairs.iter().map(|(id, seconds)| (id, seconds)))
}

fn sha256_of(path: &Path) -> Option<String> {
    path.is_file()
        .then(|| std::fs::read(path).ok())
        .flatten()
        .map(|bytes| sha256_hex(&bytes))
}

fn shown(path: &Path) -> String {
    path.display().to_string()
}

/// Where a run's check goes: `out`, which must be absent or an empty
/// directory, created here.
fn prepare_out(out: &Path) -> Result<std::fs::File, Refused> {
    match std::fs::read_dir(out) {
        Ok(mut entries) => {
            if entries.next().is_some() {
                return Err(Refused(format!("{} is not empty", out.display())));
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(Refused(format!("cannot use {}: {error}", out.display()))),
    }
    std::fs::create_dir_all(out)
        .map_err(|e| Refused(format!("cannot create {}: {e}", out.display())))?;
    // Two checks can both see an empty directory. Only the one that creates
    // the log may start workers here, even when both pass the check above.
    files::create_new(&out.join("resume_check.log"))
        .map_err(|e| Refused(format!("cannot reserve {}: {e}", out.display())))
}

/// Runs the check `config` describes, handing `say` each line it prints: one
/// per resume in resume order as the resumes finish, the problems, and last
/// the verdict with the summary's path (`; summary=<path>`).
///
/// # Errors
///
/// [`Refused`] when the check cannot run: an unreadable route or manifest, no
/// completed run of the route, no binary, an output directory in use, or an
/// output that cannot be written.
pub fn check(config: &Config, say: &mut dyn FnMut(&str)) -> Result<Checked, Refused> {
    let route = read_route(&config.route)?;
    let ids: Vec<String> = route.chapters.iter().map(|c| c.id.clone()).collect();
    let Manifest {
        entries,
        mut problems,
    } = load_manifest(&config.manifest, &ids)?;
    let started = SystemTime::now();
    let (out, run) = match &config.source {
        Source::Evaluate(dir) => {
            if !dir.is_dir() {
                return Err(Refused(format!(
                    "{} is not a check directory",
                    dir.display()
                )));
            }
            (dir.clone(), None)
        }
        Source::Run(run) => {
            let saves = seed_saves(run, &ids)?;
            if !config.binary.is_file() {
                return Err(Refused(format!(
                    "no campaign binary at {}",
                    config.binary.display()
                )));
            }
            let out = config
                .out
                .clone()
                .unwrap_or_else(|| Path::new(OUT_ROOT).join(utc_stamp(started)));
            let log = prepare_out(&out)?;
            (out, Some((saves, log)))
        }
    };
    let evaluated = run.is_none();
    let resumes = run.as_ref().map(|(saves, _)| Resumes {
        binary: &config.binary,
        route_path: &config.route,
        route: &route,
        saves,
        out: &out,
        pack: config.pack.as_deref(),
    });
    let began = Instant::now();
    let mut outcomes = Vec::with_capacity(ids.len() - 1);
    let mut log = Vec::new();
    let mut seconds = Vec::new();
    // Read in resume order, so the outcomes, the log and the summary never
    // depend on which resume finished first.
    in_order(
        config.jobs,
        ids.len() - 1,
        |n| resumes.as_ref().map(|resumes| resumes.run(n + 1)),
        |n, ran| {
            let index = n + 1;
            let result = ran.map(|(elapsed, result)| {
                seconds.push((ids[index].clone(), tenths(elapsed)));
                result
            });
            let outcome = match result {
                Some(Err(error)) => Outcome {
                    start: ids[index].clone(),
                    end: End::Error {
                        detail: error.to_string(),
                    },
                },
                Some(Ok(())) | None => {
                    let directory = chapter_save_dir(&out, index, &route.chapters[index]);
                    outcome_of(&directory, &ids[index])
                }
            };
            let line = outcome.line(index);
            say(&line);
            log.push(line);
            outcomes.push(outcome);
        },
    );
    problems.extend(judge(&outcomes, &entries));
    let completed = outcomes.iter().filter(|o| o.completed()).count();
    let verdict = if problems.is_empty() {
        "OK".to_owned()
    } else {
        format!("{} problem(s)", problems.len())
    };
    let summary_line = format!(
        "resume check: {completed} of {} resumes completed; manifest {}: {verdict}",
        outcomes.len(),
        config.manifest.display()
    );
    for problem in &problems {
        let line = format!("problem: {problem}");
        say(&line);
        log.push(line);
    }
    log.push(summary_line.clone());
    let summary = Summary {
        route: shown(&config.route),
        route_sha256: sha256_of(&config.route),
        run: match &config.source {
            Source::Run(run) => Some(shown(run)),
            Source::Evaluate(_) => None,
        },
        manifest: shown(&config.manifest),
        manifest_sha256: sha256_of(&config.manifest),
        binary: shown(&config.binary),
        binary_sha256: sha256_of(&config.binary),
        pack: config.pack.as_deref().map(shown),
        evaluated_only: evaluated,
        resumes: &outcomes,
        completed,
        fights: fight_table(&outcomes),
        problems: &problems,
        result: if problems.is_empty() {
            "ok"
        } else {
            "problems"
        },
    };
    let log_bytes = format!("{}\n", log.join("\n"));
    let summary_bytes = files::pretty_json(&summary)?;
    let write_error = |e| Refused(format!("cannot write check in {}: {e}", out.display()));
    let summary = if let Some((_, mut run_log)) = run {
        let timing = Timing {
            started: utc_iso(started),
            ended: utc_iso(SystemTime::now()),
            jobs: config.jobs.get(),
            wall_seconds: tenths(began.elapsed()),
            resume_seconds: seconds,
        };
        let summary = out.join("summary.json");
        write_new(&summary, &summary_bytes).map_err(write_error)?;
        write_new(&out.join("timing.json"), &files::pretty_json(&timing)?).map_err(write_error)?;
        run_log
            .write_all(log_bytes.as_bytes())
            .map_err(write_error)?;
        summary
    } else {
        let summary = out.join("evaluate-summary.json");
        replace_file(&summary, &summary_bytes).map_err(write_error)?;
        replace_file(&out.join("evaluate.log"), log_bytes.as_bytes()).map_err(write_error)?;
        summary
    };
    say(&format!("{summary_line}; summary={}", summary.display()));
    Ok(Checked { problems, summary })
}
