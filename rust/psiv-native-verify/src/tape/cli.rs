//! Typed CLI parser and validation contract for `psiv-native-verify tape` (`#887`).

use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// Default replay wall-clock timeout in seconds.
pub const DEFAULT_TIMEOUT_SECS: i64 = 600;

/// Help text printed for `psiv-native-verify tape -h` / `--help`.
pub const TAPE_USAGE: &str = "\
usage: psiv-native-verify tape --tape PATH --out DIR [OPTIONS]

Replay one campaign tape on the headless Bevy host (`psiv-bevy-tape`) and
compare saves. Linux is required.

Options:
  --backend NAME                 capture backend: bevy (default)
  --bevy-host PATH               psiv-bevy-tape executable (or PSIV_BEVY_HOST)
  --no-build                     skip building psiv-bevy-tape
  --tape PATH                    campaign tape to replay (required)
  --out DIR                      output directory for receipt and logs (required, must not exist)
  --from-save PATH               source save for a save-start tape
  --expect-save PATH             expected slot snapshot save
  --expect-written-save PATH     ordinary camp SAVE file to match in isolated PSIV_SAVE_DIR
  --expect-map INT               expected endpoint map id (decimal or 0x/0o/0b)
  --expect-cell X,Y              expected endpoint cell in decimal x,y
  --pack DIR                     runtime pack directory (default: <root>/runtime-pack)
  --timeout SECS                 replay wall-clock timeout in seconds (default: 600)
  --checkpoints PATH             JSON list of {frame, label, expect_save} chapter checkpoints
  --stop-at FRAMES               replay only the first N gameplay frames of the tape
  --observations PATH            JSON list or manifest of {frame, label, capture?} requests
                                 reads 320x224 live planes on captured frames
  --drop-pad-at INDEX            negative control: replace one pad byte with neutral
  --root DIR                     repository root directory (default: discover from working directory)
  --gate-bin PATH                override the psiv-gate lock helper (default: PSIV_GATE_BINARY or built-in)
  -h, --help                     show this help message and exit";

/// Capture backend for tape and route replay (Bevy only).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TapeBackend {
    Bevy { host: PathBuf },
}

impl TapeBackend {
    pub(crate) fn parse_opt(
        backend: Option<&str>,
        bevy_host: Option<PathBuf>,
    ) -> Result<Option<Self>, String> {
        match backend.unwrap_or("bevy") {
            "bevy" => Ok(bevy_host.map(|host| Self::Bevy { host })),
            other => Err(format!("unknown tape backend {other:?}; expected bevy")),
        }
    }
}

/// Parsed arguments for running `psiv-native-verify tape`.
#[derive(Debug, Clone, PartialEq)]
pub struct TapeArgs {
    pub bevy_host: Option<PathBuf>,
    pub no_build: bool,
    pub tape: PathBuf,
    pub from_save: Option<PathBuf>,
    pub expect_save: Option<PathBuf>,
    pub expect_written_save: Option<PathBuf>,
    pub expect_map: Option<i64>,
    pub expect_cell: Option<String>,
    pub pack: Option<PathBuf>,
    pub out: PathBuf,
    pub timeout: i64,
    pub checkpoints: Option<PathBuf>,
    pub stop_at: Option<i64>,
    pub observations: Option<PathBuf>,
    pub drop_pad_at: Option<i64>,
    pub root: Option<PathBuf>,
    pub gate_bin: Option<PathBuf>,
    /// Internal handoff flag set when invoked under `psiv-gate lock run --class capture --slots 1`.
    pub internal_held_replay: bool,
}

impl TapeArgs {
    /// Construct minimal valid arguments for `--tape` and `--out` with defaults.
    #[must_use]
    pub fn new(tape: impl Into<PathBuf>, out: impl Into<PathBuf>) -> Self {
        Self {
            bevy_host: None,
            no_build: false,
            tape: tape.into(),
            from_save: None,
            expect_save: None,
            expect_written_save: None,
            expect_map: None,
            expect_cell: None,
            pack: None,
            out: out.into(),
            timeout: DEFAULT_TIMEOUT_SECS,
            checkpoints: None,
            stop_at: None,
            observations: None,
            drop_pad_at: None,
            root: None,
            gate_bin: None,
            internal_held_replay: false,
        }
    }

    /// Check numeric bounds and option combinations before taking a slot.
    pub fn validate_options(&self) -> Result<(), String> {
        self.bevy_endpoint()?;
        if self.timeout <= 0 {
            return Err("--timeout must be positive".to_owned());
        }
        if let Some(stop_at) = self.stop_at
            && stop_at < 1
        {
            return Err("--stop-at must be a positive frame count".to_owned());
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
        out.bevy_host = absolutize_opt(self.bevy_host.as_deref())?;
        out.tape = absolutize_path(&self.tape)?;
        out.out = absolutize_path(&self.out)?;
        out.from_save = absolutize_opt(self.from_save.as_deref())?;
        out.expect_save = absolutize_opt(self.expect_save.as_deref())?;
        out.expect_written_save = absolutize_opt(self.expect_written_save.as_deref())?;
        out.pack = absolutize_opt(self.pack.as_deref())?;
        out.checkpoints = absolutize_opt(self.checkpoints.as_deref())?;
        out.observations = absolutize_opt(self.observations.as_deref())?;
        out.root = absolutize_opt(self.root.as_deref())?;
        out.gate_bin = absolutize_opt(self.gate_bin.as_deref())?;
        Ok(out)
    }

    /// Serialize into inner CLI arguments for the `psiv-gate lock run --class
    /// capture --slots 1 -- <self> tape ...` handoff.
    #[must_use]
    pub fn to_internal_replay_args(&self, resolved_root: &Path) -> Vec<OsString> {
        let mut out = vec![
            OsString::from("tape"),
            OsString::from("--internal-held-replay"),
            OsString::from("--no-build"),
            OsString::from("--root"),
            resolved_root.as_os_str().to_os_string(),
            OsString::from("--tape"),
            self.tape.as_os_str().to_os_string(),
            OsString::from("--out"),
            self.out.as_os_str().to_os_string(),
            OsString::from("--timeout"),
            OsString::from(self.timeout.to_string()),
            OsString::from("--backend=bevy"),
        ];
        push_opt_path(&mut out, "--bevy-host", self.bevy_host.as_deref());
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
        push_opt_path(&mut out, "--checkpoints", self.checkpoints.as_deref());
        if let Some(stop_at) = self.stop_at {
            out.push(OsString::from("--stop-at"));
            out.push(OsString::from(stop_at.to_string()));
        }
        push_opt_path(&mut out, "--observations", self.observations.as_deref());
        if let Some(drop_at) = self.drop_pad_at {
            out.push(OsString::from("--drop-pad-at"));
            out.push(OsString::from(drop_at.to_string()));
        }
        push_opt_path(&mut out, "--gate-bin", self.gate_bin.as_deref());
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

/// Validate `--expect-cell` as decimal `x,y`.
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
pub fn parse_tape_args(args: &[String]) -> Result<TapeAction, String> {
    let mut backend = None;
    let mut bevy_host = None;
    let mut no_build = false;
    let mut tape: Option<PathBuf> = None;
    let mut from_save: Option<PathBuf> = None;
    let mut expect_save: Option<PathBuf> = None;
    let mut expect_written_save: Option<PathBuf> = None;
    let mut expect_map: Option<i64> = None;
    let mut expect_cell: Option<String> = None;
    let mut pack: Option<PathBuf> = None;
    let mut out: Option<PathBuf> = None;
    let mut timeout: Option<i64> = None;
    let mut checkpoints: Option<PathBuf> = None;
    let mut stop_at: Option<i64> = None;
    let mut observations: Option<PathBuf> = None;
    let mut drop_pad_at: Option<i64> = None;
    let mut root: Option<PathBuf> = None;
    let mut gate_bin: Option<PathBuf> = None;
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
            "--no-build" => {
                reject_inline(flag, inline)?;
                no_build = true;
            }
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
            "--timeout" => take_i64(args, &mut index, flag, inline, &mut timeout)?,
            "--checkpoints" => take_path(args, &mut index, flag, inline, &mut checkpoints)?,
            "--stop-at" => take_i64(args, &mut index, flag, inline, &mut stop_at)?,
            "--observations" => take_path(args, &mut index, flag, inline, &mut observations)?,
            "--drop-pad-at" => take_i64(args, &mut index, flag, inline, &mut drop_pad_at)?,
            "--root" => take_path(args, &mut index, flag, inline, &mut root)?,
            "--gate-bin" => take_path(args, &mut index, flag, inline, &mut gate_bin)?,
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
    let _ = TapeBackend::parse_opt(backend, bevy_host.clone())?;

    Ok(TapeAction::Run(Box::new(TapeArgs {
        bevy_host,
        no_build,
        tape,
        from_save,
        expect_save,
        expect_written_save,
        expect_map,
        expect_cell,
        pack,
        out,
        timeout: timeout.unwrap_or(DEFAULT_TIMEOUT_SECS),
        checkpoints,
        stop_at,
        observations,
        drop_pad_at,
        root,
        gate_bin,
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
