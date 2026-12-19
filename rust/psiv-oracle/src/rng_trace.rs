//! Check an RNG trace from `psiv_oracle --rng-trace` against its RAM log.
//!
//! Ported from the retired Python `rng_trace` module.
//!
//! Usage:
//! `psiv-oracle rng-trace check <trace.csv> <ram-log.csv>`

use std::collections::{BTreeSet, HashMap};
use std::io::Write;
use std::path::Path;
use std::process::ExitCode;

use crate::checks::{Row, by_frame as checks_by_frame, load, update_rng_seed};

pub const TRACE_COLUMNS: &[&str] = &[
    "frame",
    "call_index_in_frame",
    "pc",
    "hv",
    "frame_count",
    "seed_before",
    "roll",
    "seed_after",
];
pub const LOG_COLUMNS: &[&str] = &["frame", "rng_seed", "main_frame_count"];

const USAGE: &str = "\
usage:
  psiv-oracle rng-trace check <trace.csv> <ram-log.csv>";

/// Summary counters accumulated while verifying frames.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CheckState {
    pub frames: usize,
    pub rolls: usize,
    pub skipped: usize,
    pub ambiguous: usize,
}

/// Load a trace or RAM log as row maps, skipping `#` comment lines.
pub fn load_rows(path: &Path) -> Result<Vec<Row>, String> {
    load(path)
}

/// Index rows by decimal `frame`.
pub fn by_frame(rows: &[Row]) -> Result<HashMap<i64, &Row>, String> {
    checks_by_frame(rows)
}

/// `ror (RNG_Seed).w`: rotate the high 16-bit word right by 1; carry low word.
#[must_use]
pub const fn rotate_seed(seed: u32) -> u32 {
    let hi = (seed >> 16) & 0xFFFF;
    let lo = seed & 0xFFFF;
    let rot = ((hi >> 1) | ((hi & 1) << 15)) & 0xFFFF;
    (rot << 16) | lo
}

/// `UpdateRNGSeed2`'s roll (`ps4.asm:86097`, ROM `$04239E`).
///
/// `(RNG_Seed).w` is the big-endian high half of the longword at `$FFFFEF0C`:
/// `roll = (hv + frame_count - (seed >> 16)) & 0xFFFF`.
#[must_use]
pub const fn roll_for(hv: u16, frame_count: u16, seed: u32) -> u16 {
    hv.wrapping_add(frame_count)
        .wrapping_sub((seed >> 16) as u16)
}

fn parse_hex_u32(row: &Row, col: &str) -> Result<u32, String> {
    let raw = row
        .get(col)
        .ok_or_else(|| format!("missing column {col:?}"))?
        .trim();
    let stripped = raw
        .strip_prefix("0x")
        .or_else(|| raw.strip_prefix("0X"))
        .unwrap_or(raw);
    u32::from_str_radix(stripped, 16).map_err(|_| format!("invalid hex {col} value {raw:?}"))
}

fn parse_hex_u16(row: &Row, col: &str) -> Result<u16, String> {
    let val = parse_hex_u32(row, col)?;
    u16::try_from(val).map_err(|_| format!("{col} value {val:#x} out of u16 range"))
}

fn parse_dec_i64(row: &Row, col: &str) -> Result<i64, String> {
    let raw = row
        .get(col)
        .ok_or_else(|| format!("missing column {col:?}"))?
        .trim();
    raw.parse::<i64>()
        .map_err(|_| format!("invalid integer {col} value {raw:?}"))
}

/// Recompute `(roll, seed_after)` from a trace row's input columns.
pub fn roll_arithmetic(row: &Row) -> Result<(u16, u32), String> {
    let hv = parse_hex_u16(row, "hv")?;
    let frame_count = u16::try_from(parse_dec_i64(row, "frame_count")?)
        .map_err(|_| format!("frame_count out of u16 range: {:?}", row.get("frame_count")))?;
    let seed = parse_hex_u32(row, "seed_before")?;
    Ok((roll_for(hv, frame_count, seed), rotate_seed(seed)))
}

/// Group trace rows by `frame` in file order, rejecting non-contiguous frames.
pub fn group_frames<'a>(rows: &'a [Row]) -> Result<HashMap<i64, Vec<&'a Row>>, String> {
    let mut grouped: HashMap<i64, Vec<&'a Row>> = HashMap::new();
    let mut last: Option<i64> = None;
    for row in rows {
        let frame = parse_dec_i64(row, "frame")?;
        if Some(frame) != last {
            if grouped.contains_key(&frame) {
                return Err(format!("frame {frame} rows are not written together"));
            }
            grouped.insert(frame, Vec::new());
            last = Some(frame);
        }
        grouped.get_mut(&frame).expect("frame inserted").push(row);
    }
    Ok(grouped)
}

/// Chain one frame's calls and compare both ends against the RAM log.
pub fn check_frame(
    frame: i64,
    rows: &[&Row],
    log: &HashMap<i64, &Row>,
    state: &mut CheckState,
) -> Result<(), String> {
    check_frame_with(frame, rows, log, state, update_rng_seed)
}

/// Same as [`check_frame`], with an injectable `UpdateRNGSeed` function for
/// testing ambiguous anchors where `update(seed) == seed`.
pub fn check_frame_with<F>(
    frame: i64,
    rows: &[&Row],
    log: &HashMap<i64, &Row>,
    state: &mut CheckState,
    update_seed: F,
) -> Result<(), String>
where
    F: Fn(u32) -> u32,
{
    let (Some(previous), Some(current)) = (log.get(&(frame - 1)), log.get(&frame)) else {
        state.skipped += 1;
        return Ok(());
    };

    let opened = parse_hex_u32(previous, "rng_seed")?;
    let closed = parse_hex_u32(current, "rng_seed")?;
    let frame_count = parse_dec_i64(current, "main_frame_count")?;
    let prev_count = parse_dec_i64(previous, "main_frame_count")?;

    for (index, row) in rows.iter().enumerate() {
        let call_idx = parse_dec_i64(row, "call_index_in_frame")?;
        if call_idx != index as i64 {
            return Err(format!("f{frame}: call {index} is numbered {call_idx}"));
        }
        let row_count = parse_dec_i64(row, "frame_count")?;
        if row_count != frame_count {
            return Err(format!(
                "f{frame} call {index}: frame_count {row_count} is not the log's Main_Frame_Count {frame_count}"
            ));
        }
        let seed = parse_hex_u32(row, "seed_before")?;
        let (want_roll, want_after) = roll_arithmetic(row)?;
        let got_roll = parse_hex_u16(row, "roll")?;
        if got_roll != want_roll {
            let roll_raw = row.get("roll").map_or("", String::as_str);
            return Err(format!(
                "f{frame} call {index}: roll {roll_raw} is not (hv + frame_count - seed_high) & $FFFF = {want_roll:04X}"
            ));
        }
        let got_after = parse_hex_u32(row, "seed_after")?;
        if got_after != want_after {
            let after_raw = row.get("seed_after").map_or("", String::as_str);
            let before_raw = row.get("seed_before").map_or("", String::as_str);
            return Err(format!(
                "f{frame} call {index}: seed_after {after_raw} is not ror16 of seed_before {before_raw} = {want_after:08X}"
            ));
        }
        if index > 0 {
            let prev_after = parse_hex_u32(rows[index - 1], "seed_after")?;
            if prev_after != seed {
                return Err(format!(
                    "f{frame} call {index}: starts from {seed:08X}, the previous call left {prev_after:08X}"
                ));
            }
        }
    }

    let first = parse_hex_u32(rows[0], "seed_before")?;
    let multiplied = update_seed(opened);
    let mut anchors: Vec<&'static str> = Vec::new();
    if opened == first {
        anchors.push("kept");
    }
    if multiplied == first {
        anchors.push("multiplied");
    }
    if anchors.is_empty() {
        return Err(format!(
            "f{frame} call 0: starts from {first:08X}, neither the frame's seed {opened:08X} nor it after UpdateRNGSeed {multiplied:08X}"
        ));
    }

    let stepped = (frame_count as u16) == (prev_count as u16).wrapping_add(1);
    if anchors.len() == 1 && (anchors[0] == "multiplied") != stepped {
        let anchor_word = anchors[0];
        let step_word = if stepped { "stepped" } else { "did not step" };
        return Err(format!(
            "f{frame}: the calls start from a {anchor_word} seed, but Main_Frame_Count {step_word}"
        ));
    }
    if anchors.len() == 2 {
        state.ambiguous += 1;
    }

    let last = parse_hex_u32(rows[rows.len() - 1], "seed_after")?;
    if last != closed {
        return Err(format!(
            "f{frame}: {} call(s) chain to {last:08X}, the log's rng_seed for the frame is {closed:08X}",
            rows.len()
        ));
    }
    state.frames += 1;
    state.rolls += rows.len();
    Ok(())
}

/// Check a trace CSV against its RAM log CSV, returning exit status `0`, `1`, or `2`.
pub fn check(trace_path: &Path, log_path: &Path, out: &mut dyn Write) -> i32 {
    check_with(trace_path, log_path, out, update_rng_seed)
}

/// Same as [`check`], with an injectable `UpdateRNGSeed` function.
pub fn check_with<F>(trace_path: &Path, log_path: &Path, out: &mut dyn Write, update_seed: F) -> i32
where
    F: Fn(u32) -> u32,
{
    let rows = match load_rows(trace_path) {
        Ok(rows) => rows,
        Err(err) => {
            let _ = writeln!(out, "  FAIL  {err}");
            return 2;
        }
    };
    if rows.is_empty() {
        let _ = writeln!(
            out,
            "  FAIL  {} has no rolls to check",
            trace_path.display()
        );
        return 1;
    }
    let missing_trace: Vec<&str> = TRACE_COLUMNS
        .iter()
        .copied()
        .filter(|col| !rows[0].contains_key(*col))
        .collect();
    if !missing_trace.is_empty() {
        let _ = writeln!(
            out,
            "  FAIL  {} has no {} column",
            trace_path.display(),
            missing_trace.join(", ")
        );
        return 2;
    }

    let log_rows = match load_rows(log_path) {
        Ok(rows) => rows,
        Err(err) => {
            let _ = writeln!(out, "  FAIL  {err}");
            return 2;
        }
    };
    if log_rows.is_empty() {
        let _ = writeln!(out, "  FAIL  {} has no frames", log_path.display());
        return 1;
    }
    let missing_log: Vec<&str> = LOG_COLUMNS
        .iter()
        .copied()
        .filter(|col| !log_rows[0].contains_key(*col))
        .collect();
    if !missing_log.is_empty() {
        let _ = writeln!(
            out,
            "  FAIL  {} has no {} column (run the oracle with --groups rng)",
            log_path.display(),
            missing_log.join(", ")
        );
        return 2;
    }
    let log = match by_frame(&log_rows) {
        Ok(log) => log,
        Err(err) => {
            let _ = writeln!(out, "  FAIL  {err}");
            return 1;
        }
    };

    let mut state = CheckState::default();
    let frames = match group_frames(&rows) {
        Ok(frames) => frames,
        Err(err) => {
            let _ = writeln!(out, "  FAIL  {err}");
            return 1;
        }
    };
    let mut frame_keys: Vec<i64> = frames.keys().copied().collect();
    frame_keys.sort_unstable();
    let min_frame = frame_keys[0];
    let max_frame = frame_keys[frame_keys.len() - 1];
    let _ = writeln!(
        out,
        "  ok    {}: {} roll(s) in {} frame(s), frames {min_frame}-{max_frame}",
        trace_path.display(),
        rows.len(),
        frames.len()
    );
    for frame in frame_keys {
        if let Err(err) = check_frame_with(frame, &frames[&frame], &log, &mut state, &update_seed) {
            let _ = writeln!(out, "  FAIL  {err}");
            return 1;
        }
    }

    let pcs: BTreeSet<String> = rows
        .iter()
        .filter_map(|row| row.get("pc").map(|pc| format!("${pc}")))
        .collect();
    let pcs_joined: Vec<String> = pcs.into_iter().collect();
    let _ = writeln!(
        out,
        "  ok    every row is the cartridge's arithmetic (roll and ror16 of the seed)"
    );
    let _ = writeln!(
        out,
        "  ok    {} frame(s) chain to the log's rng_seed exactly, {} roll(s) in total",
        state.frames, state.rolls
    );
    let _ = writeln!(out, "  ok    HV reads come from {}", pcs_joined.join("/"));
    if state.skipped > 0 {
        let _ = writeln!(
            out,
            "  note  {} frame(s) skipped: the log has no seed for them or for the frame before them",
            state.skipped
        );
    }
    if state.ambiguous > 0 {
        let _ = writeln!(
            out,
            "  note  {} frame(s) where the frame's seed and its UpdateRNGSeed are the same",
            state.ambiguous
        );
    }
    0
}

/// CLI handler for `psiv-oracle rng-trace`.
pub fn run_cli(args: &[String]) -> ExitCode {
    if matches!(args.first().map(String::as_str), Some("-h" | "--help")) {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    if args.len() != 3 || args[0] != "check" {
        eprintln!("psiv-oracle rng-trace: expected `check <trace.csv> <ram-log.csv>`\n{USAGE}");
        return ExitCode::from(2);
    }
    let mut stdout = std::io::stdout();
    let code = check(Path::new(&args[1]), Path::new(&args[2]), &mut stdout);
    ExitCode::from(u8::try_from(code).unwrap_or(1))
}
