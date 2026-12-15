//! Typed CLI parser and validation contract for `psiv-native-verify ending` (`#887`).
//!
//! Parameterizes both `tools/verify_ending_staff.py` (`ending staff`) and
//! `tools/verify_ending_credits.py` (`ending credits`) behind one subcommand,
//! preserving `--no-build` plus non-conflicting root, receipt, timeout,
//! display, oracle, and tool binary overrides matching `certify` and
//! `flash-attack`.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::certification::bevy::CaptureBackendKind;
use crate::certification::schedule::validate_display_name;

use super::{DEFAULT_NATIVE_TIMEOUT_SECS, EndingScene};

/// Help text printed for `psiv-native-verify ending -h` / `--help`.
pub const ENDING_USAGE: &str = "\
usage: psiv-native-verify ending <staff|credits> [OPTIONS]

Regenerate an Ending scene's oracle frames and native captures in one scene run
and verify pinned oracle identity, observations, exact RMSE, negative control,
and Godot exit leaks when running the shipped client.

Scenes:
  staff                     six Ending staff roll observations (tape 47)
  credits                   eight Ending credits observations (tape 48)

Options:
  --backend NAME            godot (default) or bevy (prebuilt live-planes host)
  --bevy-host PATH          psiv-bevy-capture for --backend bevy (or PSIV_BEVY_HOST)
  --no-build                skip `cargo build -p psiv-godot -p psiv-compare -p psiv-native-verify`
  --native-timeout SECS     wall-clock timeout in seconds for the native scene run (default: 1200)
  --oracle-host PATH        use PATH to regenerate oracle frames (or PSIV_ORACLE_HOST)
  --oracle-timeout SECS     timeout in seconds for oracle regeneration
  --display :N              use an already-running X11 display instead of Xvfb
  --xvfb-bin PATH           override the Xvfb executable (default: Xvfb)
  --root DIR                repository root directory (default: discover from working directory)
  --receipt-dir DIR         write receipt artifacts to DIR instead of build/ending-<scene>/<UTC>
  --gate-bin PATH           override the psiv-gate lock helper (default: PSIV_GATE_BINARY or built-in)
  --cargo-bin PATH          override the cargo executable used for the default build
  --compare-bin PATH        use an external presentation-rmse binary instead of in-process compare
  --exit-leaks-bin PATH     use an external psiv-exit-leaks binary instead of in-process scan
  -h, --help                show this help message and exit";

/// Parsed arguments for running `psiv-native-verify ending <staff|credits>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EndingArgs {
    pub scene: EndingScene,
    pub backend: CaptureBackendKind,
    pub bevy_host: Option<PathBuf>,
    pub no_build: bool,
    pub native_timeout_secs: u64,
    pub oracle_host: Option<PathBuf>,
    pub oracle_timeout_secs: Option<u64>,
    pub display: Option<String>,
    pub xvfb_bin: Option<PathBuf>,
    pub root: Option<PathBuf>,
    pub receipt_dir: Option<PathBuf>,
    pub gate_bin: Option<PathBuf>,
    pub cargo_bin: Option<PathBuf>,
    pub compare_bin: Option<PathBuf>,
    pub exit_leaks_bin: Option<PathBuf>,
    /// Internal handoff flag set when invoked under `psiv-gate lock run --class godot --slots 1`.
    pub internal_held_ending: bool,
}

impl EndingArgs {
    /// Construct default arguments for `scene`.
    #[must_use]
    pub fn new(scene: EndingScene) -> Self {
        Self {
            scene,
            backend: CaptureBackendKind::Godot,
            bevy_host: None,
            no_build: false,
            native_timeout_secs: DEFAULT_NATIVE_TIMEOUT_SECS,
            oracle_host: None,
            oracle_timeout_secs: None,
            display: None,
            xvfb_bin: None,
            root: None,
            receipt_dir: None,
            gate_bin: None,
            cargo_bin: None,
            compare_bin: None,
            exit_leaks_bin: None,
            internal_held_ending: false,
        }
    }

    /// Validate pure argument invariants (positive timeouts, display name,
    /// display vs `--xvfb-bin` conflict).
    pub fn validate_options(&self) -> Result<(), String> {
        match self.backend {
            CaptureBackendKind::Godot if self.bevy_host.is_some() => {
                return Err("--bevy-host requires --backend bevy".into());
            }
            CaptureBackendKind::Bevy => {
                for (flag, present) in [
                    ("--cargo-bin", self.cargo_bin.is_some()),
                    ("--display", self.display.is_some()),
                    ("--xvfb-bin", self.xvfb_bin.is_some()),
                    ("--exit-leaks-bin", self.exit_leaks_bin.is_some()),
                ] {
                    if present {
                        return Err(format!("{flag} is incompatible with --backend bevy"));
                    }
                }
            }
            CaptureBackendKind::Godot => {}
        }
        if self.native_timeout_secs == 0 {
            return Err("--native-timeout must be positive".to_owned());
        }
        if self.oracle_timeout_secs == Some(0) {
            return Err("--oracle-timeout must be positive".to_owned());
        }
        if let Some(display) = &self.display {
            validate_display_name(display)?;
            if self.xvfb_bin.is_some() {
                return Err("--display conflicts with --xvfb-bin".to_owned());
            }
        }
        Ok(())
    }

    /// Absolutize all caller-supplied paths relative to the current working
    /// directory before handing off to `psiv-gate lock run` (which sets `cwd`
    /// to `root`).
    pub fn absolutize(&self) -> Result<Self, String> {
        let mut out = self.clone();
        out.bevy_host = absolutize_opt(self.bevy_host.as_deref())?;
        out.oracle_host = absolutize_opt(self.oracle_host.as_deref())?;
        out.xvfb_bin = absolutize_opt(self.xvfb_bin.as_deref())?;
        out.root = absolutize_opt(self.root.as_deref())?;
        out.receipt_dir = absolutize_opt(self.receipt_dir.as_deref())?;
        out.gate_bin = absolutize_opt(self.gate_bin.as_deref())?;
        out.cargo_bin = absolutize_opt(self.cargo_bin.as_deref())?;
        out.compare_bin = absolutize_opt(self.compare_bin.as_deref())?;
        out.exit_leaks_bin = absolutize_opt(self.exit_leaks_bin.as_deref())?;
        Ok(out)
    }

    /// Serialize into inner CLI arguments for the `psiv-gate lock run --class
    /// godot --slots 1 -- <self> ending <scene> ...` handoff.
    #[must_use]
    pub fn to_internal_args(&self, resolved_root: &Path) -> Vec<OsString> {
        let mut out = vec![
            OsString::from("ending"),
            OsString::from(self.scene.as_str()),
            OsString::from("--internal-held-ending"),
            OsString::from("--no-build"),
            OsString::from("--root"),
            resolved_root.as_os_str().to_os_string(),
            OsString::from("--native-timeout"),
            OsString::from(self.native_timeout_secs.to_string()),
        ];
        if self.backend == CaptureBackendKind::Bevy {
            out.push("--backend=bevy".into());
            push_opt_path(&mut out, "--bevy-host", self.bevy_host.as_deref());
        }
        if let Some(secs) = self.oracle_timeout_secs {
            out.push(OsString::from("--oracle-timeout"));
            out.push(OsString::from(secs.to_string()));
        }
        if let Some(display) = &self.display {
            out.push(OsString::from("--display"));
            out.push(OsString::from(display));
        }
        push_opt_path(&mut out, "--oracle-host", self.oracle_host.as_deref());
        push_opt_path(&mut out, "--gate-bin", self.gate_bin.as_deref());
        push_opt_path(&mut out, "--xvfb-bin", self.xvfb_bin.as_deref());
        push_opt_path(&mut out, "--receipt-dir", self.receipt_dir.as_deref());
        push_opt_path(&mut out, "--compare-bin", self.compare_bin.as_deref());
        push_opt_path(&mut out, "--exit-leaks-bin", self.exit_leaks_bin.as_deref());
        out
    }
}

/// Top-level action decoded from `psiv-native-verify ending` arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EndingAction {
    Help,
    Run(Box<EndingArgs>),
}

/// Parse CLI arguments following `psiv-native-verify ending`.
///
/// Handling `-h` / `--help` never invokes `godot`, `psiv-gate`, `cargo`,
/// `Xvfb`, or `python3`.
pub fn parse_ending_args(args: &[String]) -> Result<EndingAction, String> {
    let mut scene: Option<EndingScene> = None;
    let mut backend = None;
    let mut bevy_host = None;
    let mut no_build = false;
    let mut native_timeout_secs = DEFAULT_NATIVE_TIMEOUT_SECS;
    let mut native_timeout_set = false;
    let mut oracle_host: Option<PathBuf> = None;
    let mut oracle_timeout_secs: Option<u64> = None;
    let mut display: Option<String> = None;
    let mut xvfb_bin: Option<PathBuf> = None;
    let mut root: Option<PathBuf> = None;
    let mut receipt_dir: Option<PathBuf> = None;
    let mut gate_bin: Option<PathBuf> = None;
    let mut cargo_bin: Option<PathBuf> = None;
    let mut compare_bin: Option<PathBuf> = None;
    let mut exit_leaks_bin: Option<PathBuf> = None;
    let mut internal_held_ending = false;

    let mut positional_only = false;
    let mut index = 0;
    while index < args.len() {
        let arg = &args[index];
        if !positional_only && (arg == "-h" || arg == "--help") {
            return Ok(EndingAction::Help);
        }
        if !positional_only && arg == "--" {
            positional_only = true;
            index += 1;
            continue;
        }
        if positional_only || !arg.starts_with('-') {
            if scene.is_some() {
                return Err(format!("unexpected positional argument {arg:?}"));
            }
            scene = Some(EndingScene::parse(arg)?);
            index += 1;
            continue;
        }
        let (flag, inline) = match arg.split_once('=') {
            Some((name, value)) => (name, Some(value)),
            None => (arg.as_str(), None),
        };
        match flag {
            "--backend" => {
                let name = take_str_once(args, &mut index, flag, inline, backend.is_some())?;
                backend = Some(CaptureBackendKind::parse(name)?);
            }
            "--bevy-host" => take_path(args, &mut index, flag, inline, &mut bevy_host)?,
            "--no-build" => {
                reject_inline(flag, inline)?;
                no_build = true;
            }
            "--native-timeout" => {
                let raw = take_str_once(args, &mut index, flag, inline, native_timeout_set)?;
                let secs: u64 = raw
                    .parse()
                    .map_err(|_| format!("invalid --native-timeout value {raw:?}"))?;
                if secs == 0 {
                    return Err("--native-timeout must be positive".to_owned());
                }
                native_timeout_secs = secs;
                native_timeout_set = true;
            }
            "--oracle-timeout" => {
                let raw = take_str_once(
                    args,
                    &mut index,
                    flag,
                    inline,
                    oracle_timeout_secs.is_some(),
                )?;
                let secs: u64 = raw
                    .parse()
                    .map_err(|_| format!("invalid --oracle-timeout value {raw:?}"))?;
                if secs == 0 {
                    return Err("--oracle-timeout must be positive".to_owned());
                }
                oracle_timeout_secs = Some(secs);
            }
            "--display" => {
                let raw = take_str_once(args, &mut index, flag, inline, display.is_some())?;
                validate_display_name(raw)?;
                display = Some(raw.to_owned());
            }
            "--oracle-host" => take_path(args, &mut index, flag, inline, &mut oracle_host)?,
            "--xvfb-bin" => take_path(args, &mut index, flag, inline, &mut xvfb_bin)?,
            "--root" => take_path(args, &mut index, flag, inline, &mut root)?,
            "--receipt-dir" => take_path(args, &mut index, flag, inline, &mut receipt_dir)?,
            "--gate-bin" => take_path(args, &mut index, flag, inline, &mut gate_bin)?,
            "--cargo-bin" => take_path(args, &mut index, flag, inline, &mut cargo_bin)?,
            "--compare-bin" => take_path(args, &mut index, flag, inline, &mut compare_bin)?,
            "--exit-leaks-bin" => take_path(args, &mut index, flag, inline, &mut exit_leaks_bin)?,
            "--internal-held-ending" => {
                reject_inline(flag, inline)?;
                internal_held_ending = true;
            }
            _ => return Err(format!("unknown option {arg}")),
        }
        index += 1;
    }

    let Some(scene) = scene else {
        return Err("ending requires a scene (`staff` or `credits`)".to_owned());
    };
    let parsed = EndingArgs {
        scene,
        backend: backend.unwrap_or_default(),
        bevy_host,
        no_build,
        native_timeout_secs,
        oracle_host,
        oracle_timeout_secs,
        display,
        xvfb_bin,
        root,
        receipt_dir,
        gate_bin,
        cargo_bin,
        compare_bin,
        exit_leaks_bin,
        internal_held_ending,
    };
    parsed.validate_options()?;
    Ok(EndingAction::Run(Box::new(parsed)))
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
                .ok_or_else(|| format!("{flag} requires a value"))
        }
    }
}

fn take_str_once<'a>(
    args: &'a [String],
    index: &mut usize,
    flag: &str,
    inline: Option<&'a str>,
    already_set: bool,
) -> Result<&'a str, String> {
    if already_set {
        return Err(format!("duplicate option {flag}"));
    }
    take_str(args, index, flag, inline)
}

fn take_path(
    args: &[String],
    index: &mut usize,
    flag: &str,
    inline: Option<&str>,
    slot: &mut Option<PathBuf>,
) -> Result<(), String> {
    let raw = take_str_once(args, index, flag, inline, slot.is_some())?;
    if raw.is_empty() {
        return Err(format!("{flag} must not be empty"));
    }
    *slot = Some(PathBuf::from(raw));
    Ok(())
}

fn absolutize_opt(path: Option<&Path>) -> Result<Option<PathBuf>, String> {
    match path {
        Some(p) => std::path::absolute(p)
            .map(Some)
            .map_err(|error| format!("cannot absolutize {}: {error}", p.display())),
        None => Ok(None),
    }
}

fn push_opt_path(out: &mut Vec<OsString>, flag: &str, path: Option<&Path>) {
    if let Some(p) = path {
        out.push(OsString::from(flag));
        out.push(p.as_os_str().to_os_string());
    }
}
