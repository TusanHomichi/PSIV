//! Sweep a tape's idle wait to find a value that dodges random battles.
//!
//! Ported from the retired Python `sweep_encounter` script.

use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, ExitCode, Stdio};

use crate::checks::load;
use crate::host_binary::{
    DEFAULT_CORE_REL, DEFAULT_RAM_MAP_REL, DEFAULT_ROM_NAME, ensure_once, repo_root,
};
use crate::paths::join_rel;

const USAGE: &str = "\
usage:
  psiv-oracle sweep-encounter <tape> <mark> <lo> <hi> <step> [--jobs N] [--cell X,Y]";

/// Replace the single `<digits> . <mark>` line with `<frames> . <mark>`.
pub fn variant(text: &str, mark: &str, frames: i64) -> Result<String, String> {
    let suffix = format!(" . {mark}");
    let mut matched = 0usize;
    let mut out = String::with_capacity(text.len());
    for chunk in text.split_inclusive('\n') {
        let (raw_line, nl) = chunk.strip_suffix('\n').map_or((chunk, ""), |l| (l, "\n"));
        let (line, cr) = raw_line
            .strip_suffix('\r')
            .map_or((raw_line, ""), |l| (l, "\r"));
        if let Some(prefix) = line.strip_suffix(&suffix)
            && !prefix.is_empty()
            && prefix.bytes().all(|b| b.is_ascii_digit())
        {
            matched += 1;
            out.push_str(&format!("{frames}{suffix}{cr}{nl}"));
        } else {
            out.push_str(chunk);
        }
    }
    if matched != 1 {
        return Err(format!("mark {mark:?} matched {matched} lines, expected 1"));
    }
    Ok(out)
}

/// Result of inspecting a sweep CSV for battles and final player cell.
pub struct SweepVerdict {
    pub battles: Vec<i64>,
    pub cell: (i64, i64),
    pub hit: bool,
}

/// Inspect a sweep CSV for battles and final player cell.
pub fn verdict(csv_path: &Path, want_cell: (i64, i64)) -> Result<SweepVerdict, String> {
    let rows = load(csv_path)?;
    let mut battles: Vec<i64> = Vec::new();
    for row in &rows {
        if row.get("game_mode").map(String::as_str) == Some("0014") {
            let f = row
                .get("frame")
                .ok_or_else(|| "missing 'frame'".to_owned())?
                .trim()
                .parse::<i64>()
                .map_err(|_| format!("invalid frame {:?}", row.get("frame")))?;
            if battles.last().is_none_or(|&prev| f - prev > 1) {
                battles.push(f);
            }
        }
    }
    let last = rows.last().ok_or_else(|| "empty sweep CSV".to_owned())?;
    let x = last["c1_x_px"]
        .trim()
        .parse::<i64>()
        .unwrap_or(0)
        .div_euclid(16);
    let y = last["c1_y_px"]
        .trim()
        .parse::<i64>()
        .unwrap_or(0)
        .div_euclid(16);
    let cell = (x, y);
    Ok(SweepVerdict {
        battles,
        cell,
        hit: cell == want_cell,
    })
}

fn require_value(args: &[String], index: &mut usize, flag: &str) -> Result<String, String> {
    if *index + 1 >= args.len() {
        return Err(format!("missing value for {flag}"));
    }
    *index += 1;
    Ok(args[*index].clone())
}

/// CLI handler for `psiv-oracle sweep-encounter`.
pub fn run_cli(args: &[String]) -> ExitCode {
    let mut positional: Vec<String> = Vec::new();
    let mut jobs = 6usize;
    let mut cell_str = "41,8".to_owned();

    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        match arg {
            "-h" | "--help" => {
                println!("{USAGE}");
                return ExitCode::SUCCESS;
            }
            "--jobs" => match require_value(args, &mut i, arg).and_then(|v| {
                v.parse::<usize>()
                    .ok()
                    .filter(|&n| n >= 1)
                    .ok_or_else(|| format!("invalid --jobs {v:?}"))
            }) {
                Ok(n) => jobs = n,
                Err(err) => {
                    eprintln!("psiv-oracle sweep-encounter: {err}\n{USAGE}");
                    return ExitCode::from(2);
                }
            },
            "--cell" => match require_value(args, &mut i, arg) {
                Ok(v) => cell_str = v,
                Err(err) => {
                    eprintln!("psiv-oracle sweep-encounter: {err}\n{USAGE}");
                    return ExitCode::from(2);
                }
            },
            other if other.starts_with('-') => {
                eprintln!("psiv-oracle sweep-encounter: unknown argument: {other}\n{USAGE}");
                return ExitCode::from(2);
            }
            other => positional.push(other.to_owned()),
        }
        i += 1;
    }

    if positional.len() != 5 {
        eprintln!("psiv-oracle sweep-encounter: expected <tape> <mark> <lo> <hi> <step>\n{USAGE}");
        return ExitCode::from(2);
    }
    let tape_arg = &positional[0];
    let mark = &positional[1];
    let (Ok(lo), Ok(hi), Ok(step)) = (
        positional[2].parse::<i64>(),
        positional[3].parse::<i64>(),
        positional[4].parse::<i64>(),
    ) else {
        eprintln!("psiv-oracle sweep-encounter: lo, hi, and step must be integers");
        return ExitCode::from(2);
    };
    if step <= 0 {
        eprintln!("psiv-oracle sweep-encounter: step must be positive");
        return ExitCode::from(2);
    }
    let coords: Result<Vec<i64>, _> = cell_str
        .split(',')
        .map(|s| s.trim().parse::<i64>())
        .collect();
    let Ok(coords) = coords else {
        eprintln!("psiv-oracle sweep-encounter: invalid --cell {cell_str:?}");
        return ExitCode::from(2);
    };
    if coords.len() != 2 {
        eprintln!("psiv-oracle sweep-encounter: --cell expects x,y");
        return ExitCode::from(2);
    }
    let want = (coords[0], coords[1]);

    let root = repo_root();
    let res = (|| -> Result<(), String> {
        let text =
            fs::read_to_string(tape_arg).map_err(|err| format!("reading {tape_arg}: {err}"))?;
        let mut values = Vec::new();
        let mut v = lo;
        while v <= hi {
            values.push(v);
            v += step;
        }
        let tmp = join_rel(&root, "oracle/tmp_sweep");
        fs::create_dir_all(&tmp).map_err(|err| format!("creating {}: {err}", tmp.display()))?;
        let host = ensure_once().map_err(|e| e.to_string())?;
        let core = join_rel(&root, DEFAULT_CORE_REL);
        let rom = join_rel(&root, DEFAULT_ROM_NAME);
        let map = join_rel(&root, DEFAULT_RAM_MAP_REL);

        for batch in values.chunks(jobs) {
            let mut procs = Vec::with_capacity(batch.len());
            for &val in batch {
                let tp = tmp.join(format!("v{val}.tape"));
                let csv = tmp.join(format!("v{val}.csv"));
                fs::write(&tp, variant(&text, mark, val)?)
                    .map_err(|err| format!("writing {}: {err}", tp.display()))?;
                let child = Command::new(host.path())
                    .args([
                        "--core",
                        &core.to_string_lossy(),
                        "--rom",
                        &rom.to_string_lossy(),
                        "--map",
                        &map.to_string_lossy(),
                        "--tape",
                        &tp.to_string_lossy(),
                        "--out",
                        &csv.to_string_lossy(),
                        "--groups",
                        "core,pos",
                    ])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                    .map_err(|err| format!("spawning oracle host: {err}"))?;
                procs.push((val, tp, csv, child));
            }
            for (val, tp, csv, mut child) in procs {
                let status = child
                    .wait()
                    .map_err(|err| format!("waiting on host: {err}"))?;
                if !status.success() {
                    return Err(format!(
                        "{mark}={val}: the oracle host exited {:?} on {}",
                        status.code(),
                        tp.display()
                    ));
                }
                let v = verdict(&csv, want)?;
                let tag = if v.hit && v.battles.is_empty() {
                    "CLEAN"
                } else {
                    ""
                };
                println!(
                    "{mark}={val:5}  battles={:?}  end={:?}  {tag}",
                    v.battles, v.cell
                );
                let _ = std::io::stdout().flush();
            }
        }
        Ok(())
    })();

    match res {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("psiv-oracle sweep-encounter: {err}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn variant_replaces_exact_mark_line_and_rejects_ambiguous() {
        let tape = "10 .\n120 . wait_here\n4 C\n";
        assert_eq!(
            variant(tape, "wait_here", 240).unwrap(),
            "10 .\n240 . wait_here\n4 C\n"
        );
        assert!(variant(tape, "missing", 240).is_err());
        assert!(variant("10 . m\n20 . m\n", "m", 30).is_err());
        // Substring suffix must not match.
        assert!(variant("10 . pre_wait\n", "wait", 30).is_err());
        // Preserve CRLF line endings on Windows tapes.
        assert_eq!(
            variant("10 . dodge\r\n20 A\r\n", "dodge", 42).unwrap(),
            "42 . dodge\r\n20 A\r\n"
        );
    }
}
