//! Typed CLI parser and validation contract for `psiv-native-verify route` (`#887`).

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::tape::TapeBackend;

/// Default whole-route replay wall-clock timeout in seconds (6 hours).
pub const DEFAULT_ROUTE_TIMEOUT_SECS: i64 = 21_600;

/// Help text printed for `psiv-native-verify route -h` / `--help`.
pub const ROUTE_USAGE: &str = "\
usage: psiv-native-verify route --run-dir DIR --out DIR [OPTIONS]

Replay a whole campaign run on the headless Bevy host (`psiv-bevy-tape`) and
compare every chapter save.

Options:
  --backend NAME                 capture backend: bevy (default)
  --bevy-host PATH               psiv-bevy-tape executable (or PSIV_BEVY_HOST)
  --no-build                     skip building psiv-bevy-tape
  --run-dir DIR                  completed `psiv-campaign run --save-dir` (required)
  --out DIR                      fresh directory for receipts and summary (required)
  --observations PATH            named frame-addressed capture/state requests (native tape JSON)
  --until-chapter ID             replay the prefix of the tape that ends with this chapter
  --pack DIR                     runtime pack directory (default: <root>/runtime-pack)
  --timeout SECS                 seconds for the whole replay or each probe (default: 21600)
  --drop-pad-at INDEX            negative control: replace one pad byte with neutral
  --continue-probes              load every chapter save in its own fresh process via CONTINUE
  --campaign-bin PATH            psiv-campaign binary that cuts probe tapes (default: release psiv-campaign)
  --root DIR                     repository root directory (default: discover from working directory)
  --gate-bin PATH                override the psiv-gate lock helper (default: PSIV_GATE_BINARY or built-in)
  -h, --help                     show this help message and exit";

/// Parsed arguments for running `psiv-native-verify route`.
#[derive(Debug, Clone, PartialEq)]
pub struct RouteArgs {
    pub bevy_host: Option<PathBuf>,
    pub no_build: bool,
    pub run_dir: PathBuf,
    pub out: PathBuf,
    pub observations: Option<PathBuf>,
    pub until_chapter: Option<String>,
    pub pack: Option<PathBuf>,
    pub timeout: i64,
    pub drop_pad_at: Option<i64>,
    pub continue_probes: bool,
    pub campaign_bin: Option<PathBuf>,
    pub root: Option<PathBuf>,
    pub gate_bin: Option<PathBuf>,
    /// Internal handoff flag set when invoked under `psiv-gate lock run --class capture --slots 1`.
    pub internal_held_route: bool,
}

pub(super) const SUMMARY: &str = "summary.json";
pub(super) const CONTINUE_SUMMARY: &str = "continue-summary.json";

impl RouteArgs {
    pub(super) fn summary_path(&self) -> PathBuf {
        self.out.join(if self.continue_probes {
            CONTINUE_SUMMARY
        } else {
            SUMMARY
        })
    }

    /// Construct minimal valid arguments for `--run-dir` and `--out` with defaults.
    #[must_use]
    pub fn new(run_dir: impl Into<PathBuf>, out: impl Into<PathBuf>) -> Self {
        Self {
            bevy_host: None,
            no_build: false,
            run_dir: run_dir.into(),
            out: out.into(),
            observations: None,
            until_chapter: None,
            pack: None,
            timeout: DEFAULT_ROUTE_TIMEOUT_SECS,
            drop_pad_at: None,
            continue_probes: false,
            campaign_bin: None,
            root: None,
            gate_bin: None,
            internal_held_route: false,
        }
    }

    /// Validate numeric limits and cross-option invariants before admission.
    pub fn validate_options(&self) -> Result<(), String> {
        if self.continue_probes && self.observations.is_some() {
            return Err(
                "--observations addresses the continuous replay, not --continue-probes".to_owned(),
            );
        }
        if self.continue_probes && self.drop_pad_at.is_some() {
            return Err("--continue-probes consumes zero frames and cannot drop input".to_owned());
        }
        if self.timeout <= 0 {
            return Err("--timeout must be positive".to_owned());
        }
        Ok(())
    }

    /// Absolutize all caller-supplied paths relative to the current working
    /// directory before handing off to `psiv-gate lock run` (which sets `cwd`
    /// to `root`).
    pub fn absolutize(&self) -> Result<Self, String> {
        let mut out = self.clone();
        out.bevy_host = absolutize_opt(self.bevy_host.as_deref())?;
        out.run_dir = absolutize_path(&self.run_dir)?;
        out.out = absolutize_path(&self.out)?;
        out.observations = absolutize_opt(self.observations.as_deref())?;
        out.pack = absolutize_opt(self.pack.as_deref())?;
        out.campaign_bin = absolutize_opt(self.campaign_bin.as_deref())?;
        out.root = absolutize_opt(self.root.as_deref())?;
        out.gate_bin = absolutize_opt(self.gate_bin.as_deref())?;
        Ok(out)
    }

    /// Serialize into inner CLI arguments for the `psiv-gate lock run --class
    /// capture --slots 1 -- <self> route ...` handoff.
    #[must_use]
    pub fn to_internal_route_args(&self, resolved_root: &Path) -> Vec<OsString> {
        let mut out = vec![
            OsString::from("route"),
            OsString::from("--internal-held-route"),
            OsString::from("--no-build"),
            OsString::from("--root"),
            resolved_root.as_os_str().to_os_string(),
            OsString::from("--run-dir"),
            self.run_dir.as_os_str().to_os_string(),
            OsString::from("--out"),
            self.out.as_os_str().to_os_string(),
            OsString::from("--timeout"),
            OsString::from(self.timeout.to_string()),
            OsString::from("--backend=bevy"),
        ];
        push_opt_path(&mut out, "--bevy-host", self.bevy_host.as_deref());
        push_opt_path(&mut out, "--observations", self.observations.as_deref());
        if let Some(until) = &self.until_chapter {
            out.push(OsString::from("--until-chapter"));
            out.push(OsString::from(until));
        }
        push_opt_path(&mut out, "--pack", self.pack.as_deref());
        if let Some(drop_at) = self.drop_pad_at {
            out.push(OsString::from("--drop-pad-at"));
            out.push(OsString::from(drop_at.to_string()));
        }
        if self.continue_probes {
            out.push(OsString::from("--continue-probes"));
        }
        push_opt_path(&mut out, "--campaign-bin", self.campaign_bin.as_deref());
        push_opt_path(&mut out, "--gate-bin", self.gate_bin.as_deref());
        out
    }
}

/// Top-level action decoded from `psiv-native-verify route` arguments.
#[derive(Debug, Clone, PartialEq)]
pub enum RouteAction {
    Help,
    Run(Box<RouteArgs>),
}

/// Parse CLI arguments following `psiv-native-verify route`.
pub fn parse_route_args(args: &[String]) -> Result<RouteAction, String> {
    let mut backend = None;
    let mut bevy_host = None;
    let mut no_build = false;
    let mut run_dir: Option<PathBuf> = None;
    let mut out: Option<PathBuf> = None;
    let mut observations: Option<PathBuf> = None;
    let mut until_chapter: Option<String> = None;
    let mut pack: Option<PathBuf> = None;
    let mut timeout: Option<i64> = None;
    let mut drop_pad_at: Option<i64> = None;
    let mut continue_probes = false;
    let mut campaign_bin: Option<PathBuf> = None;
    let mut root: Option<PathBuf> = None;
    let mut gate_bin: Option<PathBuf> = None;
    let mut internal_held_route = false;

    let mut index = 0;
    while index < args.len() {
        let arg = &args[index];
        if arg == "-h" || arg == "--help" {
            return Ok(RouteAction::Help);
        }
        if !arg.starts_with('-') {
            return Err(format!("unexpected positional argument {arg:?}"));
        }
        let (flag, inline) = match arg.split_once('=') {
            Some((name, value)) => (name, Some(value)),
            None => (arg.as_str(), None),
        };
        match flag {
            "--backend" => {
                backend = Some(take_str_once(
                    args,
                    &mut index,
                    flag,
                    inline,
                    backend.is_some(),
                )?)
            }
            "--bevy-host" => take_path(args, &mut index, flag, inline, &mut bevy_host)?,
            "--no-build" => {
                reject_inline(flag, inline)?;
                no_build = true;
            }
            "--run-dir" => take_path(args, &mut index, flag, inline, &mut run_dir)?,
            "--out" => take_path(args, &mut index, flag, inline, &mut out)?,
            "--observations" => take_path(args, &mut index, flag, inline, &mut observations)?,
            "--until-chapter" => {
                let raw = take_str_once(args, &mut index, flag, inline, until_chapter.is_some())?;
                if raw.is_empty() {
                    return Err("--until-chapter must not be empty".to_owned());
                }
                until_chapter = Some(raw.to_owned());
            }
            "--pack" => take_path(args, &mut index, flag, inline, &mut pack)?,
            "--timeout" => take_i64(args, &mut index, flag, inline, &mut timeout)?,
            "--drop-pad-at" => take_i64(args, &mut index, flag, inline, &mut drop_pad_at)?,
            "--continue-probes" => {
                reject_inline(flag, inline)?;
                continue_probes = true;
            }
            "--campaign-bin" => take_path(args, &mut index, flag, inline, &mut campaign_bin)?,
            "--root" => take_path(args, &mut index, flag, inline, &mut root)?,
            "--gate-bin" => take_path(args, &mut index, flag, inline, &mut gate_bin)?,
            "--internal-held-route" => {
                reject_inline(flag, inline)?;
                internal_held_route = true;
            }
            _ => return Err(format!("unknown option {arg}")),
        }
        index += 1;
    }

    let run_dir =
        run_dir.ok_or_else(|| "the following arguments are required: --run-dir".to_owned())?;
    let out = out.ok_or_else(|| "the following arguments are required: --out".to_owned())?;
    let _ = TapeBackend::parse_opt(backend, bevy_host.clone())?;

    Ok(RouteAction::Run(Box::new(RouteArgs {
        bevy_host,
        no_build,
        run_dir,
        out,
        observations,
        until_chapter,
        pack,
        timeout: timeout.unwrap_or(DEFAULT_ROUTE_TIMEOUT_SECS),
        drop_pad_at,
        continue_probes,
        campaign_bin,
        root,
        gate_bin,
        internal_held_route,
    })))
}

fn reject_inline(flag: &str, inline: Option<&str>) -> Result<(), String> {
    if inline.is_some() {
        return Err(format!("{flag} does not take a value"));
    }
    Ok(())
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

fn take_i64(
    args: &[String],
    index: &mut usize,
    flag: &str,
    inline: Option<&str>,
    slot: &mut Option<i64>,
) -> Result<(), String> {
    let raw = take_str_once(args, index, flag, inline, slot.is_some())?;
    let parsed: i64 = raw
        .parse()
        .map_err(|_| format!("invalid {flag} integer value {raw:?}"))?;
    *slot = Some(parsed);
    Ok(())
}

fn absolutize_path(path: &Path) -> Result<PathBuf, String> {
    std::path::absolute(path)
        .map_err(|error| format!("cannot absolutize {}: {error}", path.display()))
}

fn absolutize_opt(path: Option<&Path>) -> Result<Option<PathBuf>, String> {
    match path {
        Some(p) => absolutize_path(p).map(Some),
        None => Ok(None),
    }
}

fn push_opt_path(out: &mut Vec<OsString>, flag: &str, path: Option<&Path>) {
    if let Some(p) = path {
        out.push(OsString::from(flag));
        out.push(p.as_os_str().to_os_string());
    }
}
