//! Typed CLI parser and validation contract for `psiv-native-verify tape` (`#887`).
//!
//! The same parser handles direct calls, the compatibility launcher and
//! the handoff to a worker under a Godot reservation.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::native_rss;

/// Default replay wall-clock timeout in seconds.
pub const DEFAULT_TIMEOUT_SECS: i64 = 600;

/// Help text printed for `psiv-native-verify tape -h` / `--help`.
pub const TAPE_USAGE: &str = "\
usage: psiv-native-verify tape --tape PATH --out DIR [OPTIONS]

Replay one campaign tape and compare saves. Godot is the default.
The Bevy host verifies CPU state, saves, and captured live-plane observations. Linux is required.

Options:
  --backend NAME                 godot (default) or bevy
  --bevy-host PATH               required with bevy: the psiv-bevy-tape executable
  --tape PATH                    campaign tape to replay (required)
  --out DIR                      output directory for receipt and logs (required, must not exist)
  --from-save PATH               source save for a save-start tape
  --expect-save PATH             expected slot snapshot save
  --expect-written-save PATH     ordinary camp SAVE file to match in isolated PSIV_SAVE_DIR
  --expect-map INT               expected endpoint map id (decimal or 0x/0o/0b)
  --expect-cell X,Y              expected endpoint cell in decimal x,y
  --pack DIR                     runtime pack directory (default: <root>/runtime-pack)
  --library PATH                 built extension library to snapshot (default: debug library)
  --timeout SECS                 replay wall-clock timeout in seconds (default: 600)
  --checkpoints PATH             JSON list of {frame, label, expect_save} chapter checkpoints
  --stop-at FRAMES               replay only the first N gameplay frames of the tape
  --rss-every FRAMES             record resident memory every N gameplay frames
  --rss-warmup-frames FRAMES     frames before the RSS baseline
  --rss-bound-mb MB              fail when memory grows more than this past warm-up
  --rss-object-bound N           Godot object-count bound outside named caches (measured default)
  --rss-probe-save PATH          save loaded via CONTINUE before and after the tape (required with --rss-bound-mb)
  --observations PATH            JSON list or manifest of {frame, label, capture?} requests
                                 bevy reads 320x224 live planes on captured frames
  --render-capture               Godot only: render via xvfb-run and capture selected-1280x800.png
  --drop-pad-at INDEX            negative control: replace one pad byte with neutral
  --root DIR                     repository root directory (default: discover from working directory)
  --gate-bin PATH                override the psiv-gate lock helper (default: PSIV_GATE_BINARY or built-in)
  --xvfb-run-bin PATH            Godot only: override xvfb-run for rendered capture
  --exit-leaks-bin PATH          use an external psiv-exit-leaks binary instead of in-process scan
  -h, --help                     show this help message and exit";

/// The native client is the default. CPU replay always names its own host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TapeBackend {
    Godot,
    Bevy { host: PathBuf },
}

impl TapeBackend {
    pub(crate) fn parse(backend: Option<&str>, bevy_host: Option<PathBuf>) -> Result<Self, String> {
        match (backend.unwrap_or("godot"), bevy_host) {
            ("godot", None) => Ok(Self::Godot),
            ("bevy", Some(host)) => Ok(Self::Bevy { host }),
            ("bevy", None) => Err("--backend bevy requires --bevy-host".to_owned()),
            ("godot", Some(_)) => Err("--bevy-host requires --backend bevy".to_owned()),
            (other, _) => Err(format!("unknown tape backend {other:?}")),
        }
    }

    pub(crate) fn push_flags(&self, out: &mut Vec<OsString>) {
        if let Self::Bevy { host } = self {
            out.push(OsString::from("--backend=bevy"));
            push_opt_path(out, "--bevy-host", Some(host));
        }
    }
}

/// Parsed arguments for running `psiv-native-verify tape`.
#[derive(Debug, Clone, PartialEq)]
pub struct TapeArgs {
    pub backend: TapeBackend,
    pub tape: PathBuf,
    pub from_save: Option<PathBuf>,
    pub expect_save: Option<PathBuf>,
    pub expect_written_save: Option<PathBuf>,
    pub expect_map: Option<i64>,
    pub expect_cell: Option<String>,
    pub pack: Option<PathBuf>,
    pub out: PathBuf,
    pub library: Option<PathBuf>,
    pub timeout: i64,
    pub checkpoints: Option<PathBuf>,
    pub stop_at: Option<i64>,
    pub rss_every: Option<i64>,
    pub rss_warmup_frames: Option<i64>,
    pub rss_bound_mb: Option<f64>,
    pub rss_object_bound: Option<i64>,
    pub rss_probe_save: Option<PathBuf>,
    pub observations: Option<PathBuf>,
    pub render_capture: bool,
    pub drop_pad_at: Option<i64>,
    pub root: Option<PathBuf>,
    pub gate_bin: Option<PathBuf>,
    pub xvfb_run_bin: Option<PathBuf>,
    pub exit_leaks_bin: Option<PathBuf>,
    /// Internal handoff flag set when invoked under `psiv-gate lock run --class godot --slots 1`.
    pub internal_held_replay: bool,
}

impl TapeArgs {
    /// Construct minimal valid arguments for `--tape` and `--out` with defaults.
    #[must_use]
    pub fn new(tape: impl Into<PathBuf>, out: impl Into<PathBuf>) -> Self {
        Self {
            backend: TapeBackend::Godot,
            tape: tape.into(),
            from_save: None,
            expect_save: None,
            expect_written_save: None,
            expect_map: None,
            expect_cell: None,
            pack: None,
            out: out.into(),
            library: None,
            timeout: DEFAULT_TIMEOUT_SECS,
            checkpoints: None,
            stop_at: None,
            rss_every: None,
            rss_warmup_frames: None,
            rss_bound_mb: None,
            rss_object_bound: None,
            rss_probe_save: None,
            observations: None,
            render_capture: false,
            drop_pad_at: None,
            root: None,
            gate_bin: None,
            xvfb_run_bin: None,
            exit_leaks_bin: None,
            internal_held_replay: false,
        }
    }

    /// Check numeric bounds and option combinations before taking a slot.
    pub fn validate_options(&self) -> Result<(), String> {
        if matches!(self.backend, TapeBackend::Bevy { .. }) {
            for (name, set) in [
                ("--library", self.library.is_some()),
                ("--xvfb-run-bin", self.xvfb_run_bin.is_some()),
                ("--exit-leaks-bin", self.exit_leaks_bin.is_some()),
                ("--render-capture", self.render_capture),
                ("--rss-every", self.rss_every.is_some()),
                ("--rss-warmup-frames", self.rss_warmup_frames.is_some()),
                ("--rss-bound-mb", self.rss_bound_mb.is_some()),
                ("--rss-object-bound", self.rss_object_bound.is_some()),
                ("--rss-probe-save", self.rss_probe_save.is_some()),
            ] {
                if set {
                    return Err(format!("{name} needs the Godot backend"));
                }
            }
            self.bevy_endpoint()?;
        }
        if self.timeout <= 0 {
            return Err("--timeout must be positive".to_owned());
        }
        if let Some(stop_at) = self.stop_at
            && stop_at < 1
        {
            return Err("--stop-at must be a positive frame count".to_owned());
        }
        if let Some(rss_every) = self.rss_every
            && rss_every < 1
        {
            return Err("--rss-every must be a positive frame count".to_owned());
        }
        if let Some(bound_mb) = self.rss_bound_mb {
            if !bound_mb.is_finite() {
                return Err("--rss-bound-mb must be finite".to_owned());
            }
            let Some(rss_every) = self.rss_every else {
                return Err("--rss-bound-mb needs --rss-every".to_owned());
            };
            if self.rss_warmup_frames.is_none_or(|warm| warm < rss_every) {
                return Err(
                    "--rss-bound-mb needs --rss-warmup-frames of at least --rss-every: \
                     the verdict needs a warm-up sample, and memory grows while the first \
                     maps and battles load"
                        .to_owned(),
                );
            }
            if let Some(problem) = native_rss::cadence_error(rss_every, native_rss::FLOOR_FRAMES) {
                return Err(format!("--rss-every: {problem}"));
            }
            if self.rss_probe_save.is_none() {
                return Err(
                    "--rss-bound-mb needs --rss-probe-save: the memory bracket closes the check"
                        .to_owned(),
                );
            }
        }
        if self.rss_probe_save.is_some() && self.from_save.is_some() {
            return Err(
                "--rss-probe-save needs a new-game tape: a save-start tape owns slot 1".to_owned(),
            );
        }
        if let Some(cell) = &self.expect_cell {
            validate_expect_cell(cell)?;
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
        out.tape = absolutize_path(&self.tape)?;
        out.out = absolutize_path(&self.out)?;
        out.from_save = absolutize_opt(self.from_save.as_deref())?;
        out.expect_save = absolutize_opt(self.expect_save.as_deref())?;
        out.expect_written_save = absolutize_opt(self.expect_written_save.as_deref())?;
        out.pack = absolutize_opt(self.pack.as_deref())?;
        out.library = absolutize_opt(self.library.as_deref())?;
        out.checkpoints = absolutize_opt(self.checkpoints.as_deref())?;
        out.rss_probe_save = absolutize_opt(self.rss_probe_save.as_deref())?;
        out.observations = absolutize_opt(self.observations.as_deref())?;
        out.root = absolutize_opt(self.root.as_deref())?;
        out.gate_bin = absolutize_opt(self.gate_bin.as_deref())?;
        out.xvfb_run_bin = absolutize_opt(self.xvfb_run_bin.as_deref())?;
        out.exit_leaks_bin = absolutize_opt(self.exit_leaks_bin.as_deref())?;
        Ok(out)
    }

    /// Serialize into inner CLI arguments for the `psiv-gate lock run --class
    /// godot --slots 1 -- <self> tape ...` handoff.
    #[must_use]
    pub fn to_internal_replay_args(&self, resolved_root: &Path) -> Vec<OsString> {
        let mut out = vec![
            OsString::from("tape"),
            OsString::from("--internal-held-replay"),
            OsString::from("--root"),
            resolved_root.as_os_str().to_os_string(),
            OsString::from("--tape"),
            self.tape.as_os_str().to_os_string(),
            OsString::from("--out"),
            self.out.as_os_str().to_os_string(),
            OsString::from("--timeout"),
            OsString::from(self.timeout.to_string()),
        ];
        self.backend.push_flags(&mut out);
        push_opt_path(&mut out, "--from-save", self.from_save.as_deref());
        push_opt_path(&mut out, "--expect-save", self.expect_save.as_deref());
        push_opt_path(
            &mut out,
            "--expect-written-save",
            self.expect_written_save.as_deref(),
        );
        if let Some(map) = self.expect_map {
            out.push(OsString::from("--expect-map"));
            out.push(OsString::from(map.to_string()));
        }
        if let Some(cell) = &self.expect_cell {
            out.push(OsString::from("--expect-cell"));
            out.push(OsString::from(cell));
        }
        push_opt_path(&mut out, "--pack", self.pack.as_deref());
        push_opt_path(&mut out, "--library", self.library.as_deref());
        push_opt_path(&mut out, "--checkpoints", self.checkpoints.as_deref());
        if let Some(stop_at) = self.stop_at {
            out.push(OsString::from("--stop-at"));
            out.push(OsString::from(stop_at.to_string()));
        }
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
        if let Some(obj_bound) = self.rss_object_bound {
            out.push(OsString::from("--rss-object-bound"));
            out.push(OsString::from(obj_bound.to_string()));
        }
        push_opt_path(&mut out, "--rss-probe-save", self.rss_probe_save.as_deref());
        push_opt_path(&mut out, "--observations", self.observations.as_deref());
        if self.render_capture {
            out.push(OsString::from("--render-capture"));
        }
        if let Some(drop_at) = self.drop_pad_at {
            out.push(OsString::from("--drop-pad-at"));
            out.push(OsString::from(drop_at.to_string()));
        }
        push_opt_path(&mut out, "--gate-bin", self.gate_bin.as_deref());
        push_opt_path(&mut out, "--xvfb-run-bin", self.xvfb_run_bin.as_deref());
        push_opt_path(&mut out, "--exit-leaks-bin", self.exit_leaks_bin.as_deref());
        out
    }
}

pub(super) struct ExpectedEndpoint {
    pub map: Option<u16>,
    pub cell: Option<[u16; 2]>,
}

impl TapeArgs {
    pub(super) fn bevy_endpoint(&self) -> Result<ExpectedEndpoint, String> {
        let map = self
            .expect_map
            .map(u16::try_from)
            .transpose()
            .map_err(|_| "--expect-map must fit a 16-bit map id")?;
        let cell = self
            .expect_cell
            .as_deref()
            .map(|value| {
                let (x, y) = value
                    .split_once(',')
                    .ok_or("--expect-cell is decimal x,y")?;
                let coordinate = |raw: &str| {
                    raw.parse::<u16>()
                        .map_err(|_| "--expect-cell needs 16-bit coordinates")
                };
                Ok::<_, &str>([coordinate(x)?, coordinate(y)?])
            })
            .transpose()?;
        Ok(ExpectedEndpoint { map, cell })
    }
}

/// Top-level action decoded from `psiv-native-verify tape` arguments.
#[derive(Debug, Clone, PartialEq)]
pub enum TapeAction {
    Help,
    Run(Box<TapeArgs>),
}

/// Parse an integer with Python `int(value, 0)` base auto-detection (`0x`, `0o`,
/// `0b`, or decimal), rejecting leading-zero non-zero decimals.
pub fn parse_int_auto(raw: &str) -> Result<i64, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(format!("invalid integer value {raw:?}"));
    }
    let (negative, rest) = if let Some(tail) = trimmed.strip_prefix('-') {
        (true, tail)
    } else if let Some(tail) = trimmed.strip_prefix('+') {
        (false, tail)
    } else {
        (false, trimmed)
    };
    if rest.is_empty() {
        return Err(format!("invalid integer value {raw:?}"));
    }
    let (radix, digits) =
        if let Some(hex) = rest.strip_prefix("0x").or_else(|| rest.strip_prefix("0X")) {
            (16, hex)
        } else if let Some(oct) = rest.strip_prefix("0o").or_else(|| rest.strip_prefix("0O")) {
            (8, oct)
        } else if let Some(bin) = rest.strip_prefix("0b").or_else(|| rest.strip_prefix("0B")) {
            (2, bin)
        } else {
            if rest.len() > 1 && rest.starts_with('0') && !rest.bytes().all(|b| b == b'0') {
                return Err(format!("invalid integer value {raw:?}"));
            }
            (10, rest)
        };
    if digits.is_empty() || digits.starts_with('+') || digits.starts_with('-') {
        return Err(format!("invalid integer value {raw:?}"));
    }
    let magnitude =
        u64::from_str_radix(digits, radix).map_err(|_| format!("invalid integer value {raw:?}"))?;
    if negative {
        if magnitude == (i64::MAX as u64) + 1 {
            Ok(i64::MIN)
        } else {
            i64::try_from(magnitude)
                .map(|v| -v)
                .map_err(|_| format!("integer out of range {raw:?}"))
        }
    } else {
        i64::try_from(magnitude).map_err(|_| format!("integer out of range {raw:?}"))
    }
}

/// Validate `--expect-cell` as decimal `x,y`, matching `verify_native_tape.py`.
pub fn validate_expect_cell(value: &str) -> Result<(), String> {
    let parts: Vec<&str> = value.split(',').collect();
    if parts.len() != 2
        || parts
            .iter()
            .any(|part| part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()))
    {
        return Err("--expect-cell is decimal x,y".to_owned());
    }
    Ok(())
}

/// Parse CLI arguments following `psiv-native-verify tape`.
///
/// Handling `-h` / `--help` never invokes `godot`, `psiv-gate`, or `cargo`.
pub fn parse_tape_args(args: &[String]) -> Result<TapeAction, String> {
    let mut backend = None;
    let mut bevy_host = None;
    let mut tape: Option<PathBuf> = None;
    let mut from_save: Option<PathBuf> = None;
    let mut expect_save: Option<PathBuf> = None;
    let mut expect_written_save: Option<PathBuf> = None;
    let mut expect_map: Option<i64> = None;
    let mut expect_cell: Option<String> = None;
    let mut pack: Option<PathBuf> = None;
    let mut out: Option<PathBuf> = None;
    let mut library: Option<PathBuf> = None;
    let mut timeout: Option<i64> = None;
    let mut checkpoints: Option<PathBuf> = None;
    let mut stop_at: Option<i64> = None;
    let mut rss_every: Option<i64> = None;
    let mut rss_warmup_frames: Option<i64> = None;
    let mut rss_bound_mb: Option<f64> = None;
    let mut rss_object_bound: Option<i64> = None;
    let mut rss_probe_save: Option<PathBuf> = None;
    let mut observations: Option<PathBuf> = None;
    let mut render_capture = false;
    let mut drop_pad_at: Option<i64> = None;
    let mut root: Option<PathBuf> = None;
    let mut gate_bin: Option<PathBuf> = None;
    let mut xvfb_run_bin: Option<PathBuf> = None;
    let mut exit_leaks_bin: Option<PathBuf> = None;
    let mut internal_held_replay = false;

    let mut index = 0;
    while index < args.len() {
        let arg = &args[index];
        if arg == "-h" || arg == "--help" {
            return Ok(TapeAction::Help);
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
                )?);
            }
            "--bevy-host" => take_path(args, &mut index, flag, inline, &mut bevy_host)?,
            "--tape" => take_path(args, &mut index, flag, inline, &mut tape)?,
            "--from-save" => take_path(args, &mut index, flag, inline, &mut from_save)?,
            "--expect-save" => take_path(args, &mut index, flag, inline, &mut expect_save)?,
            "--expect-written-save" => {
                take_path(args, &mut index, flag, inline, &mut expect_written_save)?;
            }
            "--expect-map" => {
                let raw = take_str_once(args, &mut index, flag, inline, expect_map.is_some())?;
                expect_map = Some(
                    parse_int_auto(raw)
                        .map_err(|_| format!("invalid --expect-map value {raw:?}"))?,
                );
            }
            "--expect-cell" => {
                let raw = take_str_once(args, &mut index, flag, inline, expect_cell.is_some())?;
                expect_cell = Some(raw.to_owned());
            }
            "--pack" => take_path(args, &mut index, flag, inline, &mut pack)?,
            "--out" => take_path(args, &mut index, flag, inline, &mut out)?,
            "--library" => take_path(args, &mut index, flag, inline, &mut library)?,
            "--timeout" => take_i64(args, &mut index, flag, inline, &mut timeout)?,
            "--checkpoints" => take_path(args, &mut index, flag, inline, &mut checkpoints)?,
            "--stop-at" => take_i64(args, &mut index, flag, inline, &mut stop_at)?,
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
            "--rss-object-bound" => {
                take_i64(args, &mut index, flag, inline, &mut rss_object_bound)?;
            }
            "--rss-probe-save" => take_path(args, &mut index, flag, inline, &mut rss_probe_save)?,
            "--observations" => take_path(args, &mut index, flag, inline, &mut observations)?,
            "--render-capture" => {
                reject_inline(flag, inline)?;
                render_capture = true;
            }
            "--drop-pad-at" => take_i64(args, &mut index, flag, inline, &mut drop_pad_at)?,
            "--root" => take_path(args, &mut index, flag, inline, &mut root)?,
            "--gate-bin" => take_path(args, &mut index, flag, inline, &mut gate_bin)?,
            "--xvfb-run-bin" => take_path(args, &mut index, flag, inline, &mut xvfb_run_bin)?,
            "--exit-leaks-bin" => take_path(args, &mut index, flag, inline, &mut exit_leaks_bin)?,
            "--internal-held-replay" => {
                reject_inline(flag, inline)?;
                internal_held_replay = true;
            }
            _ => return Err(format!("unknown option {arg}")),
        }
        index += 1;
    }

    let tape = tape.ok_or_else(|| "the following arguments are required: --tape".to_owned())?;
    let out = out.ok_or_else(|| "the following arguments are required: --out".to_owned())?;

    let backend = TapeBackend::parse(backend, bevy_host)?;
    Ok(TapeAction::Run(Box::new(TapeArgs {
        backend,
        tape,
        from_save,
        expect_save,
        expect_written_save,
        expect_map,
        expect_cell,
        pack,
        out,
        library,
        timeout: timeout.unwrap_or(DEFAULT_TIMEOUT_SECS),
        checkpoints,
        stop_at,
        rss_every,
        rss_warmup_frames,
        rss_bound_mb,
        rss_object_bound,
        rss_probe_save,
        observations,
        render_capture,
        drop_pad_at,
        root,
        gate_bin,
        xvfb_run_bin,
        exit_leaks_bin,
        internal_held_replay,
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
