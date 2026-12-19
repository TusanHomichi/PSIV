//! Classify each frame of an oracle log by how many RNG calls it made.
//!
//! Ported from the retired Python `analyze_rng` script.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::process::ExitCode;

use crate::checks::{load, rng_calls};

const USAGE: &str = "\
usage:
  psiv-oracle analyze-rng <log.csv> [--phases]";

/// How many `UpdateRNGSeed` applications turn `a` into `b` (up to 32), or `None`.
#[must_use]
pub fn calls_between(a: u32, b: u32) -> Option<usize> {
    rng_calls(a, b, 32)
}

fn sort_key(k: &Option<usize>) -> (u8, usize) {
    match k {
        Some(n) => (0, *n),
        None => (1, 0),
    }
}

/// Analyze an oracle CSV log and print the RNG-call census.
pub fn run(log: &Path, phases: bool) -> Result<(), String> {
    let rows = load(log)?;
    let mut byf: HashMap<i64, u32> = HashMap::with_capacity(rows.len());
    for row in &rows {
        let frame = row
            .get("frame")
            .ok_or_else(|| "missing 'frame' column".to_owned())?
            .trim()
            .parse::<i64>()
            .map_err(|_| format!("invalid frame {:?}", row.get("frame")))?;
        let seed_raw = row
            .get("rng_seed")
            .ok_or_else(|| "missing 'rng_seed' column".to_owned())?
            .trim();
        let seed = u32::from_str_radix(seed_raw, 16)
            .map_err(|_| format!("invalid rng_seed {seed_raw:?}"))?;
        byf.insert(frame, seed);
    }
    let mut frames: Vec<i64> = byf.keys().copied().collect();
    frames.sort_unstable();

    let mut census: BTreeMap<Option<usize>, usize> = BTreeMap::new();
    for &f in frames.iter().take(frames.len().saturating_sub(1)) {
        if let (Some(&a), Some(&b)) = (byf.get(&f), byf.get(&(f + 1))) {
            *census.entry(calls_between(a, b)).or_insert(0) += 1;
        }
    }
    let total: usize = census.values().sum();
    println!("{}: {total} frame transitions", log.display());
    let mut entries: Vec<(Option<usize>, usize)> = census.into_iter().collect();
    entries.sort_by_key(|(k, _)| sort_key(k));
    for (k, v) in entries {
        let label = match k {
            None => "unexplained".to_owned(),
            Some(n) => format!("{n} UpdateRNGSeed call(s)"),
        };
        let pct = if total > 0 {
            100.0 * (v as f64) / (total as f64)
        } else {
            0.0
        };
        println!("  {label:<28} {v:6}  ({pct:5.1}%)");
    }

    if phases {
        let marks: Vec<(&str, i64)> = rows
            .iter()
            .filter_map(|r| {
                let mark = r.get("mark")?.as_str();
                if mark.is_empty() {
                    return None;
                }
                let frame = r.get("frame")?.trim().parse::<i64>().ok()?;
                Some((mark, frame))
            })
            .collect();
        println!("\nper-phase:");
        let last_frame = frames.last().copied().unwrap_or(0);
        for (i, &(name, start)) in marks.iter().enumerate() {
            let end = marks.get(i + 1).map_or(last_frame, |&(_, f)| f);
            if end - start < 20 {
                continue;
            }
            let mut c: BTreeMap<Option<usize>, usize> = BTreeMap::new();
            for f in start..end {
                if let (Some(&a), Some(&b)) = (byf.get(&f), byf.get(&(f + 1))) {
                    *c.entry(calls_between(a, b)).or_insert(0) += 1;
                }
            }
            let n: usize = c.values().sum();
            let mut items: Vec<(Option<usize>, usize)> = c.into_iter().collect();
            items.sort_by_key(|(k, _)| sort_key(k));
            let desc: Vec<String> = items
                .into_iter()
                .map(|(k, v)| match k {
                    None => format!("?x on {v}"),
                    Some(calls) => format!("{calls}x on {v}"),
                })
                .collect();
            println!("  {name:<22} f{start:<6} n={n:<5} {}", desc.join(", "));
        }
    }
    Ok(())
}

/// CLI handler for `psiv-oracle analyze-rng`.
pub fn run_cli(args: &[String]) -> ExitCode {
    if args.is_empty() || matches!(args[0].as_str(), "-h" | "--help") {
        println!("{USAGE}");
        return if args.is_empty() {
            ExitCode::from(2)
        } else {
            ExitCode::SUCCESS
        };
    }
    let mut log: Option<&str> = None;
    let mut phases = false;
    for arg in args {
        match arg.as_str() {
            "--phases" => phases = true,
            "-h" | "--help" => {
                println!("{USAGE}");
                return ExitCode::SUCCESS;
            }
            other if !other.starts_with('-') && log.is_none() => log = Some(other),
            other => {
                eprintln!("psiv-oracle analyze-rng: unknown argument: {other}\n{USAGE}");
                return ExitCode::from(2);
            }
        }
    }
    let Some(log) = log else {
        eprintln!("psiv-oracle analyze-rng: missing log path\n{USAGE}");
        return ExitCode::from(2);
    };
    match run(Path::new(log), phases) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("psiv-oracle analyze-rng: {err}");
            ExitCode::FAILURE
        }
    }
}
