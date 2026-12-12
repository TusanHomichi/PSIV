//! The `resume-check` subcommand (`psiv_campaign::resume_check`).
//!
//! Exit status: 0 the outcomes match the manifest, 1 they do not, 2 the check
//! cannot run (a usage error included).

use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::process::ExitCode;

use psiv_campaign::resume_check::{
    Config, EXIT_PROBLEMS, EXIT_REFUSED, MANIFEST, ROUTE, Source, check, default_jobs,
};

use super::{Args, USAGE, run_cli};

/// `resume-check (--run DIR | --evaluate DIR) [--route FILE] [--manifest FILE]
/// [--pack DIR] [--binary FILE] [--out DIR] [--jobs N]`.
pub fn cmd_resume_check(args: &[String]) -> ExitCode {
    run_cli(EXIT_REFUSED, || {
        let config = config(args)?;
        let checked = check(&config, &mut |line| println!("{line}"))
            .map_err(|refused| format!("resume-check: {refused}"))?;
        Ok(if checked.problems.is_empty() {
            ExitCode::SUCCESS
        } else {
            ExitCode::from(EXIT_PROBLEMS)
        })
    })
}

fn config(args: &[String]) -> Result<Config, String> {
    let args = Args::parse(
        args,
        &[
            "run", "evaluate", "route", "manifest", "pack", "binary", "out", "jobs",
        ],
    )?;
    if !args.positional.is_empty() {
        return Err(USAGE.to_owned());
    }
    let source = match (args.one("run"), args.one("evaluate"), args.one("out")) {
        (Some(run), None, _) => Source::Run(PathBuf::from(run)),
        (None, Some(dir), None) => Source::Evaluate(PathBuf::from(dir)),
        (None, Some(_), Some(_)) => {
            return Err(format!(
                "--evaluate writes beside the check it judges; --out is for --run\n{USAGE}"
            ));
        }
        _ => {
            return Err(format!(
                "resume-check needs --run DIR or --evaluate DIR\n{USAGE}"
            ));
        }
    };
    let jobs = match args.one("jobs") {
        Some(text) => text
            .parse::<NonZeroUsize>()
            .map_err(|_| format!("--jobs needs a count of 1 or more, not {text:?}"))?,
        None => default_jobs(),
    };
    // The resumes run this binary unless told otherwise, so a check and its
    // resumes are one build.
    let binary = match args.one("binary") {
        Some(path) => PathBuf::from(path),
        None => std::env::current_exe().map_err(|e| format!("cannot find this binary: {e}"))?,
    };
    Ok(Config {
        source,
        route: PathBuf::from(args.one("route").unwrap_or(ROUTE)),
        manifest: PathBuf::from(args.one("manifest").unwrap_or(MANIFEST)),
        pack: args.one("pack").map(PathBuf::from),
        binary,
        out: args.one("out").map(PathBuf::from),
        jobs,
    })
}
