//! Typed CLI parser and usage contract for `psiv-native-verify certify` (`#887`).
//!
//! Serves `tools/certify.py` semantics (`--no-build`, `--jobs`, `--only`,
//! `--list`, legacy `--build`) plus typed progress, oracle, display, and tool
//! executable override flags without pulling in an argument-parsing crate.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::bevy::CaptureBackendKind;
use super::flags::DEFAULT_JOBS;
use super::schedule::validate_display_name;

/// Help text printed for `psiv-native-verify certify -h` / `--help`.
pub const CERTIFY_USAGE: &str = "\
usage: psiv-native-verify certify [OPTIONS]

Run the certified presentation pairs: native capture vs GPGX oracle frame.

Options:
  --backend BACKEND         capture backend: godot (default) or bevy
  --bevy-host PATH          prebuilt headless Bevy capture host executable (or PSIV_BEVY_HOST)
  --no-build                skip `cargo build -p psiv-godot -p psiv-compare -p psiv-native-verify`
  --jobs N                  capture workers, one godot slot each (default: min(3, godot slot cap))
  --only NAME [NAME ...]    run only these pairs (repeatable)
  --list                    print the certified pairs and exit
  --progress[=MODE]         progress output: plain (default), verbose (--progress), or quiet
  --quiet, --no-progress    suppress progress output (receipt and errors still emitted)
  --oracle-host PATH        use PATH to regenerate missing oracle frames (or PSIV_ORACLE_HOST)
  --oracle-timeout SECS     timeout in seconds for each oracle regeneration
  --no-oracle-regen         verify existing oracle frames only; never regenerate missing frames
  --display :N              use an already-running X11 display instead of Xvfb (repeatable)
  --xvfb-bin PATH           override the Xvfb executable (default: Xvfb)
  --gate-bin PATH           override the psiv-gate lock helper (default: PSIV_GATE_BINARY / linked reservation)
  --cargo-bin PATH          override the cargo executable used for the default build
  --compare-bin PATH        use an external presentation-rmse binary instead of in-process compare
  --exit-leaks-bin PATH     use an external psiv-exit-leaks binary instead of in-process scan
  --root DIR                repository root directory (default: discover from working directory)
  --receipt-dir DIR         write receipt artifacts to DIR instead of build/certify/<UTC>-<sha>
  -h, --help                show this help message and exit";

/// Output verbosity for certification progress lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ProgressMode {
    /// Standard `tools/certify.py` progress lines (banner, run root, verdicts, summary).
    #[default]
    Plain,
    /// Standard lines plus phase-level progress markers.
    Verbose,
    /// Suppress progress output; only emit refusal/fatal errors and write `certify.json`.
    Quiet,
}

impl ProgressMode {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Plain => "plain",
            Self::Verbose => "verbose",
            Self::Quiet => "quiet",
        }
    }

    pub fn parse(value: &str) -> Result<Self, String> {
        match value {
            "plain" => Ok(Self::Plain),
            "verbose" => Ok(Self::Verbose),
            "quiet" => Ok(Self::Quiet),
            other => Err(format!(
                "invalid --progress mode {other:?}; expected plain, verbose, or quiet"
            )),
        }
    }
}

/// Oracle regeneration policy selected on the CLI.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum OracleOption {
    /// Use `PSIV_ORACLE_HOST` if set, else lazily ensure the repo oracle host
    /// in-process via `psiv_oracle::host_binary` only when a selected
    /// recipe-backed oracle frame is missing.
    #[default]
    Auto,
    /// Never regenerate missing oracle frames; verify existing files only.
    VerifyOnly,
    /// Always invoke this explicit oracle host binary when regeneration is needed.
    HostCommand(PathBuf),
}

/// Validated arguments for running `psiv-native-verify certify`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CertifyArgs {
    pub backend: CaptureBackendKind,
    pub bevy_host: Option<PathBuf>,
    pub no_build: bool,
    pub jobs: Option<usize>,
    pub only: Vec<String>,
    pub progress: ProgressMode,
    pub oracle: OracleOption,
    pub oracle_timeout: Option<Duration>,
    pub root: Option<PathBuf>,
    pub receipt_dir: Option<PathBuf>,
    pub gate_bin: Option<PathBuf>,
    pub cargo_bin: Option<PathBuf>,
    pub xvfb_bin: Option<PathBuf>,
    pub displays: Vec<String>,
    pub compare_bin: Option<PathBuf>,
    pub exit_leaks_bin: Option<PathBuf>,
    /// Internal handoff flag set when invoked under `psiv-gate lock run --class godot`.
    pub internal_held_capture: bool,
    /// Internal handoff flag indicating the outer caller was already inside a heavy lock.
    pub internal_lock_nested: bool,
}

impl Default for CertifyArgs {
    fn default() -> Self {
        Self {
            backend: CaptureBackendKind::Godot,
            bevy_host: None,
            no_build: false,
            jobs: None,
            only: Vec::new(),
            progress: ProgressMode::Plain,
            oracle: OracleOption::Auto,
            oracle_timeout: None,
            root: None,
            receipt_dir: None,
            gate_bin: None,
            cargo_bin: None,
            xvfb_bin: None,
            displays: Vec::new(),
            compare_bin: None,
            exit_leaks_bin: None,
            internal_held_capture: false,
            internal_lock_nested: false,
        }
    }
}

impl CertifyArgs {
    /// Default worker count constant mirrored for callers/docs (`3`).
    pub const DEFAULT_JOBS: usize = DEFAULT_JOBS;

    /// Build the `certify` subcommand arguments passed to `<self> certify ...`
    /// inside `psiv-gate lock run --class godot --slots <jobs> -- ...`.
    #[must_use]
    pub fn to_internal_capture_args(
        &self,
        root: &Path,
        jobs: usize,
        nested: bool,
    ) -> Vec<OsString> {
        let mut out = vec![
            OsString::from("certify"),
            OsString::from("--internal-held-capture"),
            OsString::from("--no-build"),
            OsString::from("--root"),
            root.as_os_str().to_os_string(),
            OsString::from("--jobs"),
            OsString::from(jobs.to_string()),
            OsString::from(format!("--progress={}", self.progress.as_str())),
        ];
        if self.backend != CaptureBackendKind::Godot {
            out.push(OsString::from("--backend"));
            out.push(OsString::from(self.backend.as_str()));
        }
        if let Some(bevy_host) = &self.bevy_host {
            out.push(OsString::from("--bevy-host"));
            out.push(bevy_host.as_os_str().to_os_string());
        }
        if nested {
            out.push(OsString::from("--internal-lock-nested"));
        }
        if !self.only.is_empty() {
            out.push(OsString::from("--only"));
            for name in &self.only {
                out.push(OsString::from(name));
            }
        }
        match &self.oracle {
            OracleOption::Auto => {}
            OracleOption::VerifyOnly => out.push(OsString::from("--no-oracle-regen")),
            OracleOption::HostCommand(path) => {
                out.push(OsString::from("--oracle-host"));
                out.push(path.as_os_str().to_os_string());
            }
        }
        if let Some(timeout) = self.oracle_timeout {
            out.push(OsString::from("--oracle-timeout"));
            out.push(OsString::from(timeout.as_secs().to_string()));
        }
        if let Some(receipt_dir) = &self.receipt_dir {
            out.push(OsString::from("--receipt-dir"));
            out.push(receipt_dir.as_os_str().to_os_string());
        }
        if let Some(gate_bin) = &self.gate_bin {
            out.push(OsString::from("--gate-bin"));
            out.push(gate_bin.as_os_str().to_os_string());
        }
        if let Some(xvfb_bin) = &self.xvfb_bin {
            out.push(OsString::from("--xvfb-bin"));
            out.push(xvfb_bin.as_os_str().to_os_string());
        }
        for display in &self.displays {
            out.push(OsString::from("--display"));
            out.push(OsString::from(display));
        }
        if let Some(compare_bin) = &self.compare_bin {
            out.push(OsString::from("--compare-bin"));
            out.push(compare_bin.as_os_str().to_os_string());
        }
        if let Some(exit_leaks_bin) = &self.exit_leaks_bin {
            out.push(OsString::from("--exit-leaks-bin"));
            out.push(exit_leaks_bin.as_os_str().to_os_string());
        }
        out
    }
}

/// Top-level action decoded from `psiv-native-verify certify` arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CertifyAction {
    Help,
    List { only: Vec<String> },
    Run(Box<CertifyArgs>),
}

fn take_value<'a>(
    args: &'a [String],
    index: &mut usize,
    flag: &str,
    inline: Option<&'a str>,
) -> Result<&'a str, String> {
    let raw = match inline {
        Some(value) => value,
        None => {
            *index += 1;
            args.get(*index)
                .map(String::as_str)
                .ok_or_else(|| format!("{flag} requires a value"))?
        }
    };
    if raw.is_empty() {
        return Err(format!("{flag} value must not be empty"));
    }
    Ok(raw)
}

fn set_unique_path(
    args: &[String],
    index: &mut usize,
    flag: &str,
    inline: Option<&str>,
    slot: &mut Option<PathBuf>,
) -> Result<(), String> {
    if slot.is_some() {
        return Err(format!("duplicate option {flag}"));
    }
    let value = take_value(args, index, flag, inline)?;
    *slot = Some(PathBuf::from(value));
    Ok(())
}

/// Parse CLI arguments following `psiv-native-verify certify`.
pub fn parse_certify_args(args: &[String]) -> Result<CertifyAction, String> {
    let mut parsed = CertifyArgs::default();
    let mut list = false;
    let mut saw_backend_flag = false;
    let mut saw_build_flag = false;
    let mut saw_progress_flag = false;
    let mut oracle_host: Option<PathBuf> = None;
    let mut no_oracle_regen = false;

    let mut index = 0;
    while index < args.len() {
        let arg = &args[index];
        if arg == "-h" || arg == "--help" {
            return Ok(CertifyAction::Help);
        }
        let (flag, inline) = match arg.split_once('=') {
            Some((name, value)) if name.starts_with("--") => (name, Some(value)),
            _ => (arg.as_str(), None),
        };
        match flag {
            "--backend" => {
                if saw_backend_flag {
                    return Err("duplicate option --backend".to_owned());
                }
                saw_backend_flag = true;
                let raw = take_value(args, &mut index, "--backend", inline)?;
                parsed.backend = CaptureBackendKind::parse(raw)?;
            }
            "--bevy-host" => {
                set_unique_path(
                    args,
                    &mut index,
                    "--bevy-host",
                    inline,
                    &mut parsed.bevy_host,
                )?;
            }
            "--list" => {
                if inline.is_some() {
                    return Err("--list does not take a value".to_owned());
                }
                list = true;
            }
            "--no-build" => {
                if inline.is_some() {
                    return Err("--no-build does not take a value".to_owned());
                }
                if saw_build_flag {
                    return Err("--no-build conflicts with --build".to_owned());
                }
                parsed.no_build = true;
            }
            "--build" => {
                if inline.is_some() {
                    return Err("--build does not take a value".to_owned());
                }
                if parsed.no_build {
                    return Err("--build conflicts with --no-build".to_owned());
                }
                saw_build_flag = true;
            }
            "--jobs" => {
                if parsed.jobs.is_some() {
                    return Err("duplicate option --jobs".to_owned());
                }
                let raw = take_value(args, &mut index, "--jobs", inline)?;
                let value: usize = raw.parse().map_err(|_| {
                    format!("invalid --jobs value {raw:?}: expected a positive integer")
                })?;
                if value == 0 {
                    return Err("--jobs must be at least 1".to_owned());
                }
                parsed.jobs = Some(value);
            }
            "--only" => {
                if let Some(value) = inline {
                    if value.is_empty() {
                        return Err("--only requires at least one pair name".to_owned());
                    }
                    parsed.only.push(value.to_owned());
                } else {
                    let start = index + 1;
                    let mut cursor = start;
                    while let Some(next) = args.get(cursor) {
                        if next.starts_with('-') {
                            break;
                        }
                        if next.is_empty() {
                            return Err("--only pair name must not be empty".to_owned());
                        }
                        parsed.only.push(next.clone());
                        cursor += 1;
                    }
                    if cursor == start {
                        return Err("--only requires at least one pair name".to_owned());
                    }
                    index = cursor - 1;
                }
            }
            "--progress" => {
                if saw_progress_flag {
                    return Err("duplicate progress option".to_owned());
                }
                saw_progress_flag = true;
                parsed.progress = match inline {
                    Some(mode) => ProgressMode::parse(mode)?,
                    None => ProgressMode::Verbose,
                };
            }
            "--quiet" | "--no-progress" => {
                if inline.is_some() {
                    return Err(format!("{flag} does not take a value"));
                }
                if saw_progress_flag {
                    return Err("duplicate progress option".to_owned());
                }
                saw_progress_flag = true;
                parsed.progress = ProgressMode::Quiet;
            }
            "--oracle-host" => {
                set_unique_path(args, &mut index, "--oracle-host", inline, &mut oracle_host)?;
            }
            "--no-oracle-regen" => {
                if inline.is_some() {
                    return Err("--no-oracle-regen does not take a value".to_owned());
                }
                no_oracle_regen = true;
            }
            "--oracle-timeout" => {
                if parsed.oracle_timeout.is_some() {
                    return Err("duplicate option --oracle-timeout".to_owned());
                }
                let raw = take_value(args, &mut index, "--oracle-timeout", inline)?;
                let secs: u64 = raw.parse().map_err(|_| {
                    format!("invalid --oracle-timeout value {raw:?}: expected positive seconds")
                })?;
                if secs == 0 {
                    return Err("--oracle-timeout must be at least 1 second".to_owned());
                }
                parsed.oracle_timeout = Some(Duration::from_secs(secs));
            }
            "--display" => {
                let raw = take_value(args, &mut index, "--display", inline)?;
                for item in raw.split(',') {
                    let trimmed = item.trim();
                    validate_display_name(trimmed)?;
                    parsed.displays.push(trimmed.to_owned());
                }
            }
            "--xvfb-bin" => {
                set_unique_path(args, &mut index, "--xvfb-bin", inline, &mut parsed.xvfb_bin)?;
            }
            "--gate-bin" => {
                set_unique_path(args, &mut index, "--gate-bin", inline, &mut parsed.gate_bin)?;
            }
            "--cargo-bin" => {
                set_unique_path(
                    args,
                    &mut index,
                    "--cargo-bin",
                    inline,
                    &mut parsed.cargo_bin,
                )?;
            }
            "--compare-bin" => {
                set_unique_path(
                    args,
                    &mut index,
                    "--compare-bin",
                    inline,
                    &mut parsed.compare_bin,
                )?;
            }
            "--exit-leaks-bin" => {
                set_unique_path(
                    args,
                    &mut index,
                    "--exit-leaks-bin",
                    inline,
                    &mut parsed.exit_leaks_bin,
                )?;
            }
            "--root" => {
                set_unique_path(args, &mut index, "--root", inline, &mut parsed.root)?;
            }
            "--receipt-dir" => {
                set_unique_path(
                    args,
                    &mut index,
                    "--receipt-dir",
                    inline,
                    &mut parsed.receipt_dir,
                )?;
            }
            "--internal-held-capture" => {
                if inline.is_some() {
                    return Err("--internal-held-capture does not take a value".to_owned());
                }
                parsed.internal_held_capture = true;
            }
            "--internal-lock-nested" => {
                if inline.is_some() {
                    return Err("--internal-lock-nested does not take a value".to_owned());
                }
                parsed.internal_lock_nested = true;
            }
            other if other.starts_with('-') => {
                return Err(format!("unknown option {arg}"));
            }
            other => {
                return Err(format!("unexpected positional argument {other:?}"));
            }
        }
        index += 1;
    }

    if no_oracle_regen && oracle_host.is_some() {
        return Err("--no-oracle-regen conflicts with --oracle-host".to_owned());
    }
    if !parsed.displays.is_empty() && parsed.xvfb_bin.is_some() {
        return Err("--display conflicts with --xvfb-bin".to_owned());
    }
    match parsed.backend {
        CaptureBackendKind::Godot => {
            if parsed.bevy_host.is_some() {
                return Err("--bevy-host requires --backend bevy".to_owned());
            }
        }
        CaptureBackendKind::Bevy => {
            if saw_build_flag {
                return Err("--build conflicts with --backend bevy".to_owned());
            }
            if parsed.cargo_bin.is_some() {
                return Err("--cargo-bin conflicts with --backend bevy".to_owned());
            }
            if !parsed.displays.is_empty() {
                return Err("--display conflicts with --backend bevy".to_owned());
            }
            if parsed.xvfb_bin.is_some() {
                return Err("--xvfb-bin conflicts with --backend bevy".to_owned());
            }
            if parsed.exit_leaks_bin.is_some() {
                return Err("--exit-leaks-bin conflicts with --backend bevy".to_owned());
            }
        }
    }
    parsed.oracle = if no_oracle_regen {
        OracleOption::VerifyOnly
    } else if let Some(host) = oracle_host {
        OracleOption::HostCommand(host)
    } else {
        OracleOption::Auto
    };

    if list {
        return Ok(CertifyAction::List { only: parsed.only });
    }
    Ok(CertifyAction::Run(Box::new(parsed)))
}
