//! Structural and battle log checks for `oracle/verify.sh`.
//!
//! Ported verbatim from `oracle/verify.sh`'s two inline Python blocks so
//! `oracle/verify.sh` has no Python dependency. Every check prints
//! `  ok    <msg>` (or `  skip  <msg>`) on stdout and aborts with
//! `  FAIL  <msg>` on stderr and exit code 1.

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use crate::checks::Row;
use crate::host_binary::repo_root;

const USAGE: &str = "\
usage:
  psiv-oracle verify-checks <findings|battle-findings> <out-dir> [--repo-root DIR]

options:
  --repo-root DIR   repository root containing runtime-pack/ (default: auto-detected)
  -h, --help        show this help text";

pub(super) fn ok(out: &mut impl Write, msg: &str) -> Result<(), String> {
    writeln!(out, "  ok    {msg}").map_err(|e| format!("writing stdout: {e}"))
}

pub(super) fn skip(out: &mut impl Write, msg: &str) -> Result<(), String> {
    writeln!(out, "  skip  {msg}").map_err(|e| format!("writing stdout: {e}"))
}

pub(super) fn field<'a>(row: &'a Row, key: &str) -> Result<&'a str, String> {
    row.get(key)
        .map(String::as_str)
        .ok_or_else(|| format!("CSV row missing column '{key}'"))
}

pub(super) fn parse_i64(row: &Row, key: &str) -> Result<i64, String> {
    let raw = field(row, key)?;
    raw.trim()
        .parse::<i64>()
        .map_err(|_| format!("invalid integer {raw:?} in column '{key}'"))
}

pub(super) fn parse_hex_u32(row: &Row, key: &str) -> Result<u32, String> {
    let raw = field(row, key)?;
    let trimmed = raw.trim();
    let hex = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
        .unwrap_or(trimmed);
    u32::from_str_radix(hex, 16).map_err(|_| format!("invalid hex value {raw:?} in column '{key}'"))
}

pub(super) fn frame_of(row: &Row) -> Result<i64, String> {
    parse_i64(row, "frame")
}

pub(super) fn mark_frame(rows: &[Row], mark: &str) -> Result<i64, String> {
    for row in rows {
        if field(row, "mark")? == mark {
            return frame_of(row);
        }
    }
    Err(format!("missing mark '{mark}'"))
}

pub(super) fn row_at<'a>(
    byf: &'a std::collections::HashMap<i64, &'a Row>,
    frame: i64,
) -> Result<&'a Row, String> {
    byf.get(&frame)
        .copied()
        .ok_or_else(|| format!("missing frame {frame}"))
}

pub(super) fn text_tuple(row: &Row) -> Result<Vec<&str>, String> {
    let mut out = Vec::with_capacity(24);
    for i in 0..24 {
        let key = format!("tb{i:02}");
        out.push(field(row, &key)?);
    }
    Ok(out)
}

pub(super) fn format_hex_obj_id(val: u32) -> String {
    format!("{val:#x}")
}

pub(super) fn is_battle_mode(mode: &str) -> bool {
    matches!(mode, "0010" | "0014")
}

pub(super) fn fmt_str_list(items: &[String]) -> String {
    let quoted: Vec<String> = items.iter().map(|s| format!("'{s}'")).collect();
    format!("[{}]", quoted.join(", "))
}

pub(super) fn fmt_i64_list(items: &[i64]) -> String {
    let parts: Vec<String> = items.iter().map(i64::to_string).collect();
    format!("[{}]", parts.join(", "))
}

pub(super) fn fmt_usize_list(items: &[usize]) -> String {
    let parts: Vec<String> = items.iter().map(usize::to_string).collect();
    format!("[{}]", parts.join(", "))
}

pub(super) fn fmt_gains(gains: &[(&str, i64)]) -> String {
    let parts: Vec<String> = gains.iter().map(|(k, v)| format!("'{k}': {v}")).collect();
    format!("{{{}}}", parts.join(", "))
}

mod battle;
mod chests;
mod findings;

pub use battle::check_battle_findings;
pub use findings::check_findings;

/// CLI handler for `psiv-oracle verify-checks <findings|battle-findings> <out-dir> [--repo-root DIR]`.
pub fn run_cli(args: &[String]) -> ExitCode {
    let mut positional: Vec<&str> = Vec::new();
    let mut root_override: Option<PathBuf> = None;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "-h" | "--help" => {
                println!("{USAGE}");
                return ExitCode::SUCCESS;
            }
            "--repo-root" => {
                if index + 1 >= args.len() {
                    eprintln!("psiv-oracle verify-checks: missing value for --repo-root\n{USAGE}");
                    return ExitCode::from(2);
                }
                index += 1;
                root_override = Some(PathBuf::from(&args[index]));
            }
            other if other.starts_with('-') => {
                eprintln!("psiv-oracle verify-checks: unknown argument: {other}\n{USAGE}");
                return ExitCode::from(2);
            }
            other => positional.push(other),
        }
        index += 1;
    }

    if positional.len() != 2 {
        eprintln!(
            "psiv-oracle verify-checks: expected <findings|battle-findings> <out-dir>\n{USAGE}"
        );
        return ExitCode::from(2);
    }
    let mode = positional[0];
    let out_dir = Path::new(positional[1]);
    let root = root_override.unwrap_or_else(repo_root);
    let mut stdout = io::stdout().lock();
    let result = match mode {
        "findings" => check_findings(out_dir, &root, &mut stdout),
        "battle-findings" => check_battle_findings(out_dir, &mut stdout),
        other => {
            eprintln!("psiv-oracle verify-checks: unknown mode '{other}'\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("  FAIL  {msg}");
            ExitCode::FAILURE
        }
    }
}
