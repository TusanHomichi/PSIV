//! Typed CLI parser for `psiv-native-verify godot` (`#887`).
//!
//! Mirrors the CLI surface of `tools/godot.py` (bare resolve, `check`,
//! `prepare`, `pin`, `run [options] [-- <godot args>...]`) plus `exit-leaks`
//! over [`psiv_exit_leaks`] and `--root` / `--run-root` options for hermetic
//! callers without duplicating resolver, run-root, or exit-leak logic.

use std::path::PathBuf;

use crate::run_root::BuildProfile;

/// Help text printed for `psiv-native-verify godot -h` / `--help`.
pub const GODOT_USAGE: &str = "\
usage: psiv-native-verify godot [--root DIR]
       psiv-native-verify godot [--root DIR] check
       psiv-native-verify godot [--root DIR] prepare
       psiv-native-verify godot [--root DIR] pin [--sums-file FILE | --curl-bin PATH]
       psiv-native-verify godot [--root DIR] run [OPTIONS] [-- <GODOT ARGS>...]
       psiv-native-verify godot exit-leaks [--] <LOG>...

Resolve, check, prepare, pin, or launch Godot from an isolated run root, or
scan Godot logs for exit leaks.

Common options:
  --root DIR                repository root directory (default: discover from working directory)
  -h, --help                show this help message and exit

Pin options:
  --sums-file FILE          read SHA512-SUMS.txt from FILE instead of fetching with curl
  --curl-bin PATH           override the curl executable used to fetch SHA512-SUMS.txt

Run options:
  --dir DIR                 the run root (default: build/run-roots/<UTC>-<pid>)
  --run-root DIR            alias for --dir
  --replace                 remove the run root already at --dir / --run-root first
  --keep                    keep the run root when Godot exits (default: remove it)
  --profile debug|release   extension build profile to snapshot (default: debug)
  --library FILE            the library to snapshot (default: rust/target/<profile>/)
  -- <GODOT ARGS>...        arguments forwarded verbatim to Godot after --path <project>";

/// Parsed arguments for `psiv-native-verify godot pin`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GodotPinArgs {
    pub root: Option<PathBuf>,
    pub sums_file: Option<PathBuf>,
    pub curl_bin: Option<PathBuf>,
}

/// Parsed arguments for `psiv-native-verify godot run`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GodotRunArgs {
    pub root: Option<PathBuf>,
    pub run_root: Option<PathBuf>,
    pub replace: bool,
    pub keep: bool,
    pub profile: BuildProfile,
    pub library: Option<PathBuf>,
    pub godot_args: Vec<String>,
}

impl Default for GodotRunArgs {
    fn default() -> Self {
        Self {
            root: None,
            run_root: None,
            replace: false,
            keep: false,
            profile: BuildProfile::Debug,
            library: None,
            godot_args: Vec::new(),
        }
    }
}

/// Top-level action decoded from `psiv-native-verify godot` arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GodotAction {
    Help,
    Resolve { root: Option<PathBuf> },
    Check { root: Option<PathBuf> },
    Prepare { root: Option<PathBuf> },
    Pin(GodotPinArgs),
    Run(Box<GodotRunArgs>),
    ExitLeaks(Vec<PathBuf>),
}

/// Parse CLI arguments following `psiv-native-verify godot`.
///
/// Handling `-h` / `--help` (before any `--` separator) performs zero I/O and
/// never invokes Godot, `curl`, or `run_root`.
pub fn parse_godot_args(args: &[String]) -> Result<GodotAction, String> {
    let mut root: Option<PathBuf> = None;
    let mut index = 0;

    while index < args.len() {
        let arg = &args[index];
        if arg == "-h" || arg == "--help" {
            return Ok(GodotAction::Help);
        }
        if arg == "--" {
            return Err("unexpected `--`; only `run` and `exit-leaks` accept `--`".to_owned());
        }
        if !arg.starts_with('-') {
            let tail = &args[index + 1..];
            return match arg.as_str() {
                "check" => parse_root_only(tail, root).map(|action| match action {
                    Some(resolved_root) => GodotAction::Check {
                        root: resolved_root,
                    },
                    None => GodotAction::Help,
                }),
                "prepare" => parse_root_only(tail, root).map(|action| match action {
                    Some(resolved_root) => GodotAction::Prepare {
                        root: resolved_root,
                    },
                    None => GodotAction::Help,
                }),
                "pin" => parse_pin_args(tail, root),
                "run" => parse_run_args(tail, root),
                "exit-leaks" => parse_exit_leaks_args(tail, root.is_some()),
                other => Err(format!("unknown godot subcommand {other:?}")),
            };
        }
        let (flag, inline) = split_flag(arg);
        match flag {
            "--root" => take_path(args, &mut index, flag, inline, &mut root)?,
            _ => return Err(format!("unknown option {arg}")),
        }
        index += 1;
    }

    Ok(GodotAction::Resolve { root })
}

/// Returns `Ok(None)` for `-h` / `--help`, or `Ok(Some(root))` otherwise.
fn parse_root_only(
    args: &[String],
    mut root: Option<PathBuf>,
) -> Result<Option<Option<PathBuf>>, String> {
    let mut index = 0;
    while index < args.len() {
        let arg = &args[index];
        if arg == "-h" || arg == "--help" {
            return Ok(None);
        }
        if !arg.starts_with('-') {
            return Err(format!("unexpected positional argument {arg:?}"));
        }
        let (flag, inline) = split_flag(arg);
        match flag {
            "--root" => take_path(args, &mut index, flag, inline, &mut root)?,
            _ => return Err(format!("unknown option {arg}")),
        }
        index += 1;
    }
    Ok(Some(root))
}

fn parse_pin_args(args: &[String], root: Option<PathBuf>) -> Result<GodotAction, String> {
    let mut parsed = GodotPinArgs {
        root,
        sums_file: None,
        curl_bin: None,
    };
    let mut index = 0;
    while index < args.len() {
        let arg = &args[index];
        if arg == "-h" || arg == "--help" {
            return Ok(GodotAction::Help);
        }
        if !arg.starts_with('-') {
            return Err(format!("unexpected positional argument {arg:?}"));
        }
        let (flag, inline) = split_flag(arg);
        match flag {
            "--root" => take_path(args, &mut index, flag, inline, &mut parsed.root)?,
            "--sums-file" => take_path(args, &mut index, flag, inline, &mut parsed.sums_file)?,
            "--curl-bin" => take_path(args, &mut index, flag, inline, &mut parsed.curl_bin)?,
            _ => return Err(format!("unknown option {arg}")),
        }
        index += 1;
    }
    if parsed.sums_file.is_some() && parsed.curl_bin.is_some() {
        return Err("--sums-file and --curl-bin cannot be combined".to_owned());
    }
    Ok(GodotAction::Pin(parsed))
}

fn parse_run_args(args: &[String], root: Option<PathBuf>) -> Result<GodotAction, String> {
    let (own, forwarded) = match args.iter().position(|arg| arg == "--") {
        Some(pos) => (&args[..pos], &args[pos + 1..]),
        None => (args, &[][..]),
    };

    let mut parsed = GodotRunArgs {
        root,
        godot_args: forwarded.to_vec(),
        ..GodotRunArgs::default()
    };
    let mut profile_set = false;
    let mut index = 0;
    while index < own.len() {
        let arg = &own[index];
        if arg == "-h" || arg == "--help" {
            return Ok(GodotAction::Help);
        }
        if !arg.starts_with('-') {
            return Err(format!("unexpected positional argument {arg:?}"));
        }
        let (flag, inline) = split_flag(arg);
        match flag {
            "--root" => take_path(own, &mut index, flag, inline, &mut parsed.root)?,
            "--dir" | "--run-root" => {
                take_run_root_path(own, &mut index, flag, inline, &mut parsed.run_root)?;
            }
            "--replace" => {
                reject_inline(flag, inline)?;
                parsed.replace = true;
            }
            "--keep" => {
                reject_inline(flag, inline)?;
                parsed.keep = true;
            }
            "--profile" => {
                if profile_set {
                    return Err("duplicate option --profile".to_owned());
                }
                let raw = take_str(own, &mut index, flag, inline)?;
                parsed.profile = BuildProfile::parse(raw).map_err(String::from)?;
                profile_set = true;
            }
            "--library" => take_path(own, &mut index, flag, inline, &mut parsed.library)?,
            _ => return Err(format!("unknown option {arg}")),
        }
        index += 1;
    }

    Ok(GodotAction::Run(Box::new(parsed)))
}

fn parse_exit_leaks_args(args: &[String], had_root: bool) -> Result<GodotAction, String> {
    let mut logs = Vec::new();
    let mut positional_only = false;
    for arg in args {
        if !positional_only && (arg == "-h" || arg == "--help") {
            return Ok(GodotAction::Help);
        }
        if !positional_only && arg == "--" {
            positional_only = true;
            continue;
        }
        if !positional_only && arg.starts_with('-') {
            return Err(format!("unknown option {arg}"));
        }
        if arg.is_empty() {
            return Err("exit-leaks log path must not be empty".to_owned());
        }
        logs.push(PathBuf::from(arg));
    }
    if had_root {
        return Err("exit-leaks does not accept --root".to_owned());
    }
    if logs.is_empty() {
        return Err("exit-leaks requires at least one <LOG>".to_owned());
    }
    Ok(GodotAction::ExitLeaks(logs))
}

fn split_flag(arg: &str) -> (&str, Option<&str>) {
    match arg.split_once('=') {
        Some((name, value)) => (name, Some(value)),
        None => (arg, None),
    }
}

fn reject_inline(flag: &str, inline: Option<&str>) -> Result<(), String> {
    if inline.is_some() {
        return Err(format!("{flag} does not take a value"));
    }
    Ok(())
}

fn take_str<'a>(
    args: &'a [String],
    index: &mut usize,
    flag: &str,
    inline: Option<&'a str>,
) -> Result<&'a str, String> {
    match inline {
        Some(value) => Ok(value),
        None => {
            *index += 1;
            args.get(*index)
                .map(String::as_str)
                .filter(|value| !value.starts_with('-') || *value == "-")
                .ok_or_else(|| format!("{flag} requires a value"))
        }
    }
}

fn take_path(
    args: &[String],
    index: &mut usize,
    flag: &str,
    inline: Option<&str>,
    slot: &mut Option<PathBuf>,
) -> Result<(), String> {
    if slot.is_some() {
        return Err(format!("duplicate option {flag}"));
    }
    let raw = take_str(args, index, flag, inline)?;
    if raw.is_empty() {
        return Err(format!("{flag} must not be empty"));
    }
    *slot = Some(PathBuf::from(raw));
    Ok(())
}

fn take_run_root_path(
    args: &[String],
    index: &mut usize,
    flag: &str,
    inline: Option<&str>,
    slot: &mut Option<PathBuf>,
) -> Result<(), String> {
    if slot.is_some() {
        return Err("duplicate run-root option (--dir / --run-root)".to_owned());
    }
    let raw = take_str(args, index, flag, inline)?;
    if raw.is_empty() {
        return Err(format!("{flag} must not be empty"));
    }
    *slot = Some(PathBuf::from(raw));
    Ok(())
}
