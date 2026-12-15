//! Typed CLI parser and validation contract for `psiv-native-verify route` (`#887`).
//!
//! Supports the flags and defaults of `tools/verify_native_route.py`.
//! Rejects replay-only controls for zero-frame probes and delegates cadence to
//! [`crate::native_rss::cadence_error`], plus non-conflicting tool/root
//! overrides matching `psiv-native-verify tape` for hermetic testing and
//! `psiv-gate` outer heavy-lock admission.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::native_rss;
use crate::tape::TapeBackend;

/// Default whole-route replay wall-clock timeout in seconds (6 hours).
pub const DEFAULT_ROUTE_TIMEOUT_SECS: i64 = 21_600;

/// Help text printed for `psiv-native-verify route -h` / `--help`.
pub const ROUTE_USAGE: &str = "\
usage: psiv-native-verify route --run-dir DIR --out DIR [OPTIONS]

Replay a whole campaign run natively and compare every chapter save.

Options:
  --backend NAME                 godot (default) or bevy (CPU replay)
  --bevy-host PATH               required with bevy: the psiv-bevy-tape executable
  --run-dir DIR                  completed `psiv-campaign run --save-dir` (required)
  --out DIR                      fresh directory for receipts and summary (required)
  --observations PATH            named frame-addressed capture/state requests (native tape JSON)
  --until-chapter ID             replay the prefix of the tape that ends with this chapter
  --pack DIR                     runtime pack directory (default: <root>/runtime-pack)
  --timeout SECS                 seconds for the whole replay or each probe (default: 21600)
  --rss-every FRAMES             record Godot's resident memory every N gameplay frames (#92)
  --rss-warmup-frames FRAMES     frames before the RSS baseline
  --rss-bound-mb MB              memory bound in MB past warm-up (psiv-native-verify)
  --drop-pad-at INDEX            negative control: replace one pad byte with neutral
  --continue-probes              load every chapter save in its own fresh Godot process via CONTINUE
  --library PATH                 built extension library to replay or probe with (default: debug library)
  --campaign-bin PATH            psiv-campaign binary that cuts probe tapes (default: release psiv-campaign)
  --root DIR                     repository root directory (default: discover from working directory)
  --gate-bin PATH                override the psiv-gate lock helper (default: PSIV_GATE_BINARY or built-in)
  --xvfb-run-bin PATH            override the xvfb-run executable when observations capture frames
  --exit-leaks-bin PATH          use an external psiv-exit-leaks binary instead of in-process scan
  -h, --help                     show this help message and exit";

/// Parsed arguments for running `psiv-native-verify route`.
#[derive(Debug, Clone, PartialEq)]
pub struct RouteArgs {
    pub backend: TapeBackend,
    pub run_dir: PathBuf,
    pub out: PathBuf,
    pub observations: Option<PathBuf>,
    pub until_chapter: Option<String>,
    pub pack: Option<PathBuf>,
    pub timeout: i64,
    pub rss_every: Option<i64>,
    pub rss_warmup_frames: Option<i64>,
    pub rss_bound_mb: Option<f64>,
    pub drop_pad_at: Option<i64>,
    pub continue_probes: bool,
    pub library: Option<PathBuf>,
    pub campaign_bin: Option<PathBuf>,
    pub root: Option<PathBuf>,
    pub gate_bin: Option<PathBuf>,
    pub xvfb_run_bin: Option<PathBuf>,
    pub exit_leaks_bin: Option<PathBuf>,
    /// Internal handoff flag set when invoked under `psiv-gate lock run --class godot --slots 1`.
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
            backend: TapeBackend::Godot,
            run_dir: run_dir.into(),
            out: out.into(),
            observations: None,
            until_chapter: None,
            pack: None,
            timeout: DEFAULT_ROUTE_TIMEOUT_SECS,
            rss_every: None,
            rss_warmup_frames: None,
            rss_bound_mb: None,
            drop_pad_at: None,
            continue_probes: false,
            library: None,
            campaign_bin: None,
            root: None,
            gate_bin: None,
            xvfb_run_bin: None,
            exit_leaks_bin: None,
            internal_held_route: false,
        }
    }

    /// Validate numeric limits and cross-option invariants before admission.
    pub fn validate_options(&self) -> Result<(), String> {
        if matches!(self.backend, TapeBackend::Bevy { .. }) {
            for (name, present) in [
                ("--library", self.library.is_some()),
                ("--xvfb-run-bin", self.xvfb_run_bin.is_some()),
                ("--exit-leaks-bin", self.exit_leaks_bin.is_some()),
                ("--rss-every", self.rss_every.is_some()),
                ("--rss-warmup-frames", self.rss_warmup_frames.is_some()),
                ("--rss-bound-mb", self.rss_bound_mb.is_some()),
            ] {
                if present {
                    return Err(format!("{name} needs the Godot backend"));
                }
            }
        }
        if self.continue_probes && self.observations.is_some() {
            return Err(
                "--observations addresses the continuous replay, not --continue-probes".to_owned(),
            );
        }
        if self.continue_probes
            && (self.drop_pad_at.is_some()
                || self.rss_every.is_some()
                || self.rss_warmup_frames.is_some()
                || self.rss_bound_mb.is_some())
        {
            return Err(
                "--continue-probes consumes zero frames and cannot drop input or measure replay RSS"
                    .to_owned(),
            );
        }
        if self.timeout <= 0 {
            return Err("--timeout must be positive".to_owned());
        }
        if let Some(bound_mb) = self.rss_bound_mb {
            if !bound_mb.is_finite() {
                return Err("--rss-bound-mb must be finite".to_owned());
            }
            let (Some(rss_every), Some(warmup)) = (self.rss_every, self.rss_warmup_frames) else {
                return Err(
                    "--rss-bound-mb needs --rss-every and --rss-warmup-frames of at least \
                     --rss-every"
                        .to_owned(),
                );
            };
            if warmup < rss_every {
                return Err(
                    "--rss-bound-mb needs --rss-every and --rss-warmup-frames of at least \
                     --rss-every"
                        .to_owned(),
                );
            }
            if let Some(problem) = native_rss::cadence_error(rss_every, native_rss::FLOOR_FRAMES) {
                return Err(format!("--rss-every: {problem}"));
            }
        } else if let Some(rss_every) = self.rss_every
            && rss_every < 1
        {
            return Err("--rss-every must be a positive frame count".to_owned());
        }
        Ok(())
    }

    /// Absolutize all caller-supplied paths relative to the current working
    /// directory before handing off to `psiv-gate lock run` (which sets `cwd`
    /// to `root`).
    pub fn absolutize(&self) -> Result<Self, String> {
        let mut out = self.clone();
        if let TapeBackend::Bevy { host } = &mut out.backend {
            *host = absolutize_path(host)?;
        }
        out.run_dir = absolutize_path(&self.run_dir)?;
        out.out = absolutize_path(&self.out)?;
        out.observations = absolutize_opt(self.observations.as_deref())?;
        out.pack = absolutize_opt(self.pack.as_deref())?;
        out.library = absolutize_opt(self.library.as_deref())?;
        out.campaign_bin = absolutize_opt(self.campaign_bin.as_deref())?;
        out.root = absolutize_opt(self.root.as_deref())?;
        out.gate_bin = absolutize_opt(self.gate_bin.as_deref())?;
        out.xvfb_run_bin = absolutize_opt(self.xvfb_run_bin.as_deref())?;
        out.exit_leaks_bin = absolutize_opt(self.exit_leaks_bin.as_deref())?;
        Ok(out)
    }

    /// Serialize into inner CLI arguments for the `psiv-gate lock run --class
    /// godot --slots 1 -- <self> route ...` handoff.
    #[must_use]
    pub fn to_internal_route_args(&self, resolved_root: &Path) -> Vec<OsString> {
        let mut out = vec![
            OsString::from("route"),
            OsString::from("--internal-held-route"),
            OsString::from("--root"),
            resolved_root.as_os_str().to_os_string(),
            OsString::from("--run-dir"),
            self.run_dir.as_os_str().to_os_string(),
            OsString::from("--out"),
            self.out.as_os_str().to_os_string(),
            OsString::from("--timeout"),
            OsString::from(self.timeout.to_string()),
        ];
        self.backend.push_flags(&mut out);
        push_opt_path(&mut out, "--observations", self.observations.as_deref());
        if let Some(until) = &self.until_chapter {
            out.push(OsString::from("--until-chapter"));
            out.push(OsString::from(until));
        }
        push_opt_path(&mut out, "--pack", self.pack.as_deref());
        if let Some(rss_every) = self.rss_every {
            out.push(OsString::from("--rss-every"));
            out.push(OsString::from(rss_every.to_string()));
        }
        if let Some(warmup) = self.rss_warmup_frames {
            out.push(OsString::from("--rss-warmup-frames"));
            out.push(OsString::from(warmup.to_string()));
        }
        if let Some(bound_mb) = self.rss_bound_mb {
            out.push(OsString::from("--rss-bound-mb"));
            out.push(OsString::from(bound_mb.to_string()));
        }
        if let Some(drop_at) = self.drop_pad_at {
            out.push(OsString::from("--drop-pad-at"));
            out.push(OsString::from(drop_at.to_string()));
        }
        if self.continue_probes {
            out.push(OsString::from("--continue-probes"));
        }
        push_opt_path(&mut out, "--library", self.library.as_deref());
        push_opt_path(&mut out, "--campaign-bin", self.campaign_bin.as_deref());
        push_opt_path(&mut out, "--gate-bin", self.gate_bin.as_deref());
        push_opt_path(&mut out, "--xvfb-run-bin", self.xvfb_run_bin.as_deref());
        push_opt_path(&mut out, "--exit-leaks-bin", self.exit_leaks_bin.as_deref());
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
///
/// Handling `-h` / `--help` never invokes `godot`, `psiv-gate`, or `cargo`.
pub fn parse_route_args(args: &[String]) -> Result<RouteAction, String> {
    let mut backend = None;
    let mut bevy_host = None;
    let mut run_dir: Option<PathBuf> = None;
    let mut out: Option<PathBuf> = None;
    let mut observations: Option<PathBuf> = None;
    let mut until_chapter: Option<String> = None;
    let mut pack: Option<PathBuf> = None;
    let mut timeout: Option<i64> = None;
    let mut rss_every: Option<i64> = None;
    let mut rss_warmup_frames: Option<i64> = None;
    let mut rss_bound_mb: Option<f64> = None;
    let mut drop_pad_at: Option<i64> = None;
    let mut continue_probes = false;
    let mut library: Option<PathBuf> = None;
    let mut campaign_bin: Option<PathBuf> = None;
    let mut root: Option<PathBuf> = None;
    let mut gate_bin: Option<PathBuf> = None;
    let mut xvfb_run_bin: Option<PathBuf> = None;
    let mut exit_leaks_bin: Option<PathBuf> = None;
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
            "--rss-every" => take_i64(args, &mut index, flag, inline, &mut rss_every)?,
            "--rss-warmup-frames" => {
                take_i64(args, &mut index, flag, inline, &mut rss_warmup_frames)?;
            }
            "--rss-bound-mb" => {
                let raw = take_str_once(args, &mut index, flag, inline, rss_bound_mb.is_some())?;
                let parsed: f64 = raw
                    .parse()
                    .map_err(|_| format!("invalid --rss-bound-mb value {raw:?}"))?;
                if !parsed.is_finite() {
                    return Err(format!("invalid --rss-bound-mb value {raw:?}"));
                }
                rss_bound_mb = Some(parsed);
            }
            "--drop-pad-at" => take_i64(args, &mut index, flag, inline, &mut drop_pad_at)?,
            "--continue-probes" => {
                reject_inline(flag, inline)?;
                continue_probes = true;
            }
            "--library" => take_path(args, &mut index, flag, inline, &mut library)?,
            "--campaign-bin" => take_path(args, &mut index, flag, inline, &mut campaign_bin)?,
            "--root" => take_path(args, &mut index, flag, inline, &mut root)?,
            "--gate-bin" => take_path(args, &mut index, flag, inline, &mut gate_bin)?,
            "--xvfb-run-bin" => take_path(args, &mut index, flag, inline, &mut xvfb_run_bin)?,
            "--exit-leaks-bin" => take_path(args, &mut index, flag, inline, &mut exit_leaks_bin)?,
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

    Ok(RouteAction::Run(Box::new(RouteArgs {
        backend: TapeBackend::parse(backend, bevy_host)?,
        run_dir,
        out,
        observations,
        until_chapter,
        pack,
        timeout: timeout.unwrap_or(DEFAULT_ROUTE_TIMEOUT_SECS),
        rss_every,
        rss_warmup_frames,
        rss_bound_mb,
        drop_pad_at,
        continue_probes,
        library,
        campaign_bin,
        root,
        gate_bin,
        xvfb_run_bin,
        exit_leaks_bin,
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
