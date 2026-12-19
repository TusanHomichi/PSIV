//! Capture and analyze signed-priority battle openings using `psiv-oracle`.
//!
//! Ported from the retired Python `priority_openings` module.

pub mod measurement;

pub use measurement::{
    ROM_LEN, ROM_SHA, TraceEvent, WINDOWS, analyze, at, events, one, ordered, require,
    seed_schedule, verify_rom, verify_windows,
};

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use crate::host_binary::{
    DEFAULT_CORE_REL, DEFAULT_HOST_DIR_REL, DEFAULT_RAM_MAP_REL, DEFAULT_ROM_NAME, HostConfig,
    ensure, repo_root,
};
use crate::paths::join_rel;
use crate::rng_trace::load_rows;
use crate::tape::{Step, emit_tape, expand_tape, trim_tape};

pub const WATCHES: &[u32] = &[
    0xB62A, 0xB650, 0xB662, 0xB670, 0x52D6, 0x530E, 0x5316, 0x5326, 0x5350, 0x52C2, 0x52CA, 0x48F6,
    0x491E, 0x4974, 0x497A, 0x4996, 0x499C, 0xFBE, 0xFF8, 0x1228, 0x123C, 0x1246, 0x5380, 0x54CC,
    0x550A, 0x554E, 0x56A8, 0x56D8, 0x4239E,
];

pub const EXTRA_MAP: &[(&str, &str, u8)] = &[
    ("opening_continuation", "FFFF4102", 2),
    ("opening_timer", "FFFF4104", 2),
    ("opening_window_width", "FFFF418C", 2),
    ("opening_message_timer", "FFFFEE46", 2),
    ("opening_message_delay", "FFFFEE66", 2),
    ("party_fighter_routine", "FFFF4402", 2),
    ("enemy_fighter_routine", "FFFF4542", 2),
    ("name_routine", "FFFF4642", 2),
    ("enemy_6_reaction", "FFFF456A", 1),
    ("enemy_7_reaction", "FFFF45AA", 1),
];

const USAGE: &str = "\
usage:
  psiv-oracle priority-openings capture --kind <normal|preemptive|ambush> --out NEW_DIR
  psiv-oracle priority-openings analyze --capture DIR --kind <preemptive|ambush> --out NEW_JSON";

/// Compute lowercase hex SHA-256 of a file.
pub fn sha(path: &Path) -> Result<String, String> {
    let bytes = fs::read(path).map_err(|err| format!("reading {}: {err}", path.display()))?;
    Ok(measurement::sha256_hex(&bytes))
}

fn format_utc_epoch_secs(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let hour = rem / 3_600;
    let minute = (rem % 3_600) / 60;
    let second = rem % 60;

    // Howard Hinnant's civil-from-days algorithm for proleptic Gregorian UTC.
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(month <= 2);

    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}+00:00")
}

fn utc_timestamp_iso8601() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    format_utc_epoch_secs(secs)
}

fn collect_files_by_ext(dir: &Path, exts: &[&str]) -> Result<Vec<PathBuf>, String> {
    if !dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for entry in fs::read_dir(dir).map_err(|err| format!("reading {}: {err}", dir.display()))? {
        let path = entry.map_err(|err| err.to_string())?.path();
        if path.is_file()
            && let Some(ext) = path.extension().and_then(|e| e.to_str())
            && exts.contains(&ext)
        {
            out.push(path);
        }
    }
    out.sort();
    Ok(out)
}

fn collect_files_recursive(
    dir: &Path,
    root: &Path,
    out: &mut BTreeMap<String, String>,
) -> Result<(), String> {
    for entry in fs::read_dir(dir).map_err(|err| format!("reading {}: {err}", dir.display()))? {
        let path = entry.map_err(|err| err.to_string())?.path();
        if path.is_dir() {
            collect_files_recursive(&path, root, out)?;
        } else if path.is_file() {
            let rel = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            out.insert(rel, sha(&path)?);
        }
    }
    Ok(())
}

fn git_stdout(root: &Path, args: &[&str]) -> String {
    Command::new("git")
        .args(args)
        .current_dir(root)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default()
}

/// Capture a signed-priority opening trace into a new directory `out`.
pub fn capture(out: &Path, kind: &str) -> Result<PathBuf, String> {
    if !matches!(kind, "normal" | "preemptive" | "ambush") {
        return Err(format!("unknown kind: {kind:?}"));
    }
    let root = repo_root();
    let rom = join_rel(&root, DEFAULT_ROM_NAME);
    let core = join_rel(&root, DEFAULT_CORE_REL);
    let rom_bytes = fs::read(&rom).map_err(|err| format!("reading {}: {err}", rom.display()))?;
    verify_rom(&rom_bytes)?;

    let patches: Vec<String> = if kind == "normal" {
        Vec::new()
    } else {
        let high = if kind == "preemptive" { "58B4" } else { "58B3" };
        vec![format!("24840:FFFFEF0C:{high}")]
    };
    let end_frame = if kind == "preemptive" { 24904 } else { 24866 };
    let dump_frames = (24835..end_frame)
        .map(|f| f.to_string())
        .collect::<Vec<_>>()
        .join(",");

    let out_abs = std::path::absolute(out).unwrap_or_else(|_| out.to_path_buf());
    if out_abs.exists() {
        return Err(format!(
            "output directory already exists: {}",
            out_abs.display()
        ));
    }
    fs::create_dir_all(&out_abs).map_err(|err| format!("creating {}: {err}", out_abs.display()))?;
    let out_dir = fs::canonicalize(&out_abs).unwrap_or(out_abs);

    let base = join_rel(&root, "oracle/tapes/07_first_battle.tape");
    let base_text =
        fs::read_to_string(&base).map_err(|err| format!("reading {}: {err}", base.display()))?;
    let mut steps = trim_tape(&expand_tape(&base_text)?, 24870);
    steps.push(Step::new(500, ".", "opening_idle"));
    let tape = out_dir.join("input.tape");
    fs::write(&tape, emit_tape(&steps, ""))
        .map_err(|err| format!("writing {}: {err}", tape.display()))?;

    let ram_map_src = join_rel(&root, DEFAULT_RAM_MAP_REL);
    let mut ram_map_text = fs::read_to_string(&ram_map_src)
        .map_err(|err| format!("reading {}: {err}", ram_map_src.display()))?;
    ram_map_text.push('\n');
    for &(name, addr, size) in EXTRA_MAP {
        ram_map_text.push_str(&format!("{name}\t{addr}\t{size}\topening\thex\n"));
    }
    let ram_map = out_dir.join("ram_map.tsv");
    fs::write(&ram_map, ram_map_text)
        .map_err(|err| format!("writing {}: {err}", ram_map.display()))?;

    let host = ensure(&HostConfig::for_repo(&root)).map_err(|e| e.to_string())?;
    let host_path = host.path().to_path_buf();

    let mut command: Vec<String> = vec![
        host_path.to_string_lossy().into_owned(),
        "--core".to_owned(),
        core.to_string_lossy().into_owned(),
        "--rom".to_owned(),
        rom.to_string_lossy().into_owned(),
        "--map".to_owned(),
        ram_map.to_string_lossy().into_owned(),
        "--tape".to_owned(),
        tape.to_string_lossy().into_owned(),
        "--groups".to_owned(),
        "core,rng,battle,opening,bcmd,enemy".to_owned(),
        "--out".to_owned(),
        out_dir.join("frames.csv").to_string_lossy().into_owned(),
        "--rng-trace".to_owned(),
        out_dir.join("rng.csv").to_string_lossy().into_owned(),
        "--pc-trace".to_owned(),
        out_dir.join("pc.csv").to_string_lossy().into_owned(),
        "--pc-trace-from".to_owned(),
        "24800".to_owned(),
    ];
    for &pc in WATCHES {
        command.push("--pc-watch".to_owned());
        command.push(format!("{pc:06X}"));
    }
    for patch in &patches {
        command.push("--ram-patch".to_owned());
        command.push(patch.clone());
    }
    if !dump_frames.is_empty() {
        command.push("--dump-frames".to_owned());
        command.push(dump_frames);
        command.push("--dump-frames-dir".to_owned());
        command.push(out_dir.join("video").to_string_lossy().into_owned());
    }

    let mut sources = collect_files_by_ext(&join_rel(&root, DEFAULT_HOST_DIR_REL), &["c", "h"])?;
    sources.extend(collect_files_by_ext(
        &join_rel(&root, "oracle/patches"),
        &["patch"],
    )?);
    for rel in [
        "rust/psiv-oracle/src/priority_openings/mod.rs",
        "rust/psiv-oracle/src/priority_openings/measurement.rs",
        "rust/psiv-oracle/src/tape.rs",
        "rust/psiv-oracle/src/rng_trace.rs",
        "rust/psiv-oracle/src/checks.rs",
        "oracle/build_core.sh",
    ] {
        sources.push(join_rel(&root, rel));
    }
    let mut source_sha256 = BTreeMap::new();
    for path in sources {
        let rel = path
            .strip_prefix(&root)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        source_sha256.insert(rel, sha(&path)?);
    }
    let input_sha256 = json!({
        "rom": sha(&rom)?,
        "core": sha(&core)?,
        "host": sha(&host_path)?,
        "tape": sha(&tape)?,
        "base_tape": sha(&base)?,
        "ram_map": sha(&ram_map)?,
    });
    let started_utc = utc_timestamp_iso8601();
    let started = Instant::now();
    let stdout_file = fs::File::create(out_dir.join("stdout.log"))
        .map_err(|err| format!("creating stdout.log: {err}"))?;
    let stderr_file = stdout_file
        .try_clone()
        .map_err(|err| format!("cloning stdout.log handle: {err}"))?;
    let status = Command::new(&command[0])
        .args(&command[1..])
        .current_dir(&root)
        .stdout(Stdio::from(stdout_file))
        .stderr(Stdio::from(stderr_file))
        .status()
        .map_err(|err| format!("spawning oracle host: {err}"))?;
    let exit_status = status.code().unwrap_or(-1);
    let elapsed_seconds = started.elapsed().as_secs_f64();
    let ended_utc = utc_timestamp_iso8601();

    let mut output_sha256 = BTreeMap::new();
    collect_files_recursive(&out_dir, &out_dir, &mut output_sha256)?;

    let windows_json: Vec<Value> = WINDOWS
        .iter()
        .map(|&(name, start, len, digest)| json!([name, start, len, digest]))
        .collect();
    let receipt = json!({
        "command": command,
        "cwd": root.to_string_lossy(),
        "patches": patches,
        "kind": kind,
        "us_windows": windows_json,
        "measurement": "tape07_prefix_then_idle_with_explicit_ram_fixture",
        "source_revision": git_stdout(&root, &["rev-parse", "HEAD"]).trim(),
        "source_status": git_stdout(&root, &["status", "--porcelain"]),
        "input_sha256": input_sha256,
        "source_sha256": source_sha256,
        "started_utc": started_utc,
        "exit_status": exit_status,
        "elapsed_seconds": elapsed_seconds,
        "ended_utc": ended_utc,
        "output_sha256": output_sha256,
    });
    let mut text = serde_json::to_string_pretty(&receipt).map_err(|e| e.to_string())?;
    text.push('\n');
    fs::write(out_dir.join("receipt.json"), text)
        .map_err(|err| format!("writing receipt.json: {err}"))?;
    if exit_status != 0 {
        return Err(format!(
            "oracle exited {exit_status}; see {}",
            out_dir.join("stdout.log").display()
        ));
    }
    Ok(out_dir)
}

/// Analyze a retained capture directory using the default repo ROM path.
pub fn analyze_capture(directory: &Path, kind: &str) -> Result<Value, String> {
    let rom = join_rel(&repo_root(), DEFAULT_ROM_NAME);
    analyze_capture_with_rom(directory, kind, &rom)
}

/// Analyze a retained capture directory against an explicit `rom_path`.
pub fn analyze_capture_with_rom(
    directory: &Path,
    kind: &str,
    rom_path: &Path,
) -> Result<Value, String> {
    let receipt_path = directory.join("receipt.json");
    let receipt_text = fs::read_to_string(&receipt_path)
        .map_err(|err| format!("reading {}: {err}", receipt_path.display()))?;
    let receipt: Value = serde_json::from_str(&receipt_text)
        .map_err(|err| format!("parsing {}: {err}", receipt_path.display()))?;
    require(receipt["exit_status"].as_i64() == Some(0), "capture failed")?;
    require(
        receipt["input_sha256"]["rom"].as_str() == Some(sha(rom_path)?.as_str()),
        "capture ROM differs",
    )?;
    let expected_patch = format!(
        "24840:FFFFEF0C:{}",
        if kind == "preemptive" { "58B4" } else { "58B3" }
    );
    let patches: Vec<&str> = receipt["patches"]
        .as_array()
        .map(|arr| arr.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    require(
        patches == [expected_patch.as_str()],
        "unrecognized fixture assumptions",
    )?;
    if let Some(outputs) = receipt["output_sha256"].as_object() {
        for (name, expected) in outputs {
            let expected_str = expected.as_str().unwrap_or("");
            let path = join_rel(directory, name);
            require(
                sha(&path)? == expected_str,
                format!("capture artifact changed: {name}"),
            )?;
        }
    }
    for (name, file) in [("tape", "input.tape"), ("ram_map", "ram_map.tsv")] {
        let expected = receipt["input_sha256"][name].as_str().unwrap_or("");
        require(
            sha(&directory.join(file))? == expected,
            format!("input changed: {name}"),
        )?;
    }
    let frames = load_rows(&directory.join("frames.csv"))?;
    let pc_rows = load_rows(&directory.join("pc.csv"))?;
    let rng_rows = load_rows(&directory.join("rng.csv"))?;
    let result = analyze(&frames, &pc_rows, &rng_rows, kind)?;
    require(
        result["origin"].as_i64() == Some(24840),
        "priority draw moved away from the seed fixture frame",
    )?;
    Ok(result)
}

fn require_value(args: &[String], index: &mut usize, flag: &str) -> Result<String, String> {
    if *index + 1 >= args.len() {
        return Err(format!("missing value for {flag}"));
    }
    *index += 1;
    Ok(args[*index].clone())
}

/// CLI handler for `psiv-oracle priority-openings`.
pub fn run_cli(args: &[String]) -> ExitCode {
    if args.is_empty() || matches!(args[0].as_str(), "-h" | "--help") {
        println!("{USAGE}");
        return if args.is_empty() {
            ExitCode::from(2)
        } else {
            ExitCode::SUCCESS
        };
    }
    let sub = args[0].as_str();
    let mut out = None;
    let mut kind = None;
    let mut capture_dir = None;
    let mut i = 1;
    while i < args.len() {
        let flag = args[i].as_str();
        let res = match flag {
            "-h" | "--help" => {
                println!("{USAGE}");
                return ExitCode::SUCCESS;
            }
            "--out" => require_value(args, &mut i, flag).map(|v| out = Some(PathBuf::from(v))),
            "--kind" => require_value(args, &mut i, flag).map(|v| kind = Some(v)),
            "--capture" if sub == "analyze" => {
                require_value(args, &mut i, flag).map(|v| capture_dir = Some(PathBuf::from(v)))
            }
            other => Err(format!("unknown argument: {other}")),
        };
        if let Err(err) = res {
            eprintln!("psiv-oracle priority-openings: {err}\n{USAGE}");
            return ExitCode::from(2);
        }
        i += 1;
    }

    match sub {
        "capture" => {
            let (Some(out), Some(kind)) = (out, kind) else {
                eprintln!(
                    "psiv-oracle priority-openings capture: --out and --kind are required\n{USAGE}"
                );
                return ExitCode::from(2);
            };
            match capture(&out, &kind) {
                Ok(dir) => {
                    println!("{}", dir.display());
                    ExitCode::SUCCESS
                }
                Err(err) => {
                    eprintln!("psiv-oracle priority-openings: {err}");
                    ExitCode::FAILURE
                }
            }
        }
        "analyze" => {
            let (Some(dir), Some(kind), Some(out)) = (capture_dir, kind, out) else {
                eprintln!(
                    "psiv-oracle priority-openings analyze: --capture, --kind, and --out are required\n{USAGE}"
                );
                return ExitCode::from(2);
            };
            let rom = join_rel(&repo_root(), DEFAULT_ROM_NAME);
            let result = fs::read(&rom)
                .map_err(|err| format!("reading {}: {err}", rom.display()))
                .and_then(|bytes| verify_rom(&bytes))
                .and_then(|()| analyze_capture_with_rom(&dir, &kind, &rom));
            let value = match result {
                Ok(v) => v,
                Err(err) => {
                    eprintln!("psiv-oracle priority-openings: {err}");
                    return ExitCode::FAILURE;
                }
            };
            let mut text = match serde_json::to_string_pretty(&value) {
                Ok(t) => t,
                Err(err) => {
                    eprintln!("psiv-oracle priority-openings: {err}");
                    return ExitCode::FAILURE;
                }
            };
            text.push('\n');
            let mut file = match OpenOptions::new().write(true).create_new(true).open(&out) {
                Ok(f) => f,
                Err(err) => {
                    eprintln!(
                        "psiv-oracle priority-openings: creating {}: {err}",
                        out.display()
                    );
                    return ExitCode::FAILURE;
                }
            };
            if let Err(err) = file.write_all(text.as_bytes()) {
                eprintln!(
                    "psiv-oracle priority-openings: writing {}: {err}",
                    out.display()
                );
                return ExitCode::FAILURE;
            }
            let summary = json!({
                "kind": value["kind"],
                "endpoint": value["endpoint"],
                "after_origin": value["after_origin"],
                "phases": value["phases"],
            });
            println!(
                "{}",
                serde_json::to_string_pretty(&summary).unwrap_or_default()
            );
            ExitCode::SUCCESS
        }
        other => {
            eprintln!("psiv-oracle priority-openings: unknown subcommand {other:?}\n{USAGE}");
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_utc_epoch_secs_emits_iso8601_utc() {
        assert_eq!(format_utc_epoch_secs(0), "1970-01-01T00:00:00+00:00");
        assert_eq!(
            format_utc_epoch_secs(1_700_000_000),
            "2023-11-14T22:13:20+00:00"
        );
    }
}
