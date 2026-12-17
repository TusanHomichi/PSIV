//! Typed CLI parser and validation contract for `psiv-native-verify flash-attack` (`#887`).
//!
//! Preserves `--no-build` and repeatable `--case NAME=FORMATION` from
//! `tools/verify_native_flash_attack.py`, plus non-conflicting root, receipt,
//! timeout, and tool binary overrides for hermetic testing and `psiv-gate`
//! outer heavy-lock admission.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::certification::bevy::CaptureBackendKind;

use super::verdict::FlashAttackCase;
use super::{DEFAULT_CASE_TIMEOUT_SECS, DEFAULT_CASES};

/// Help text printed for `psiv-native-verify flash-attack -h` / `--help`.
pub const FLASH_ATTACK_USAGE: &str = "\
usage: psiv-native-verify flash-attack [OPTIONS]

Run the flash-only enemy attack check natively through headless Godot or Bevy.

Options:
  --backend NAME            godot (default) or bevy (prebuilt psiv-bevy-preview host)
  --bevy-host PATH          psiv-bevy-preview for --backend bevy (or PSIV_BEVY_HOST)
  --no-build                skip `cargo build -p psiv-godot -p psiv-native-verify`
  --case NAME=FORMATION     run this formation (hex) instead of the default cases (repeatable)
  --case-timeout SECS       wall-clock timeout in seconds per case (default: 300)
  --root DIR                repository root directory (default: discover from working directory)
  --receipt-dir DIR         write receipt artifacts to DIR instead of build/flash-attack/<UTC>-<sha>
  --gate-bin PATH           override the psiv-gate lock helper (default: PSIV_GATE_BINARY or built-in)
  --cargo-bin PATH          override the cargo executable used for the default build
  --exit-leaks-bin PATH     use an external psiv-exit-leaks binary instead of in-process scan
  -h, --help                show this help message and exit";

/// Parsed arguments for running `psiv-native-verify flash-attack`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlashAttackArgs {
    pub backend: CaptureBackendKind,
    pub bevy_host: Option<PathBuf>,
    pub no_build: bool,
    pub cases: Vec<FlashAttackCase>,
    pub case_timeout_secs: u64,
    pub root: Option<PathBuf>,
    pub receipt_dir: Option<PathBuf>,
    pub gate_bin: Option<PathBuf>,
    pub cargo_bin: Option<PathBuf>,
    pub exit_leaks_bin: Option<PathBuf>,
    /// Internal handoff flag set when invoked under `psiv-gate lock run --class godot --slots 1`.
    pub internal_held_flash_attack: bool,
}

impl Default for FlashAttackArgs {
    fn default() -> Self {
        Self {
            backend: CaptureBackendKind::Godot,
            bevy_host: None,
            no_build: false,
            cases: Vec::new(),
            case_timeout_secs: DEFAULT_CASE_TIMEOUT_SECS,
            root: None,
            receipt_dir: None,
            gate_bin: None,
            cargo_bin: None,
            exit_leaks_bin: None,
            internal_held_flash_attack: false,
        }
    }
}

impl FlashAttackArgs {
    /// Effective cases to run: caller-specified `--case` list or [`DEFAULT_CASES`].
    #[must_use]
    pub fn effective_cases(&self) -> Vec<FlashAttackCase> {
        if self.cases.is_empty() {
            DEFAULT_CASES
                .iter()
                .map(|&(name, formation)| FlashAttackCase::new(name, formation))
                .collect()
        } else {
            self.cases.clone()
        }
    }

    /// Validate pure argument invariants (backend combinations, positive timeout, valid & unique case names).
    pub fn validate_options(&self) -> Result<(), String> {
        let effective = self.effective_cases();
        match self.backend {
            CaptureBackendKind::Godot if self.bevy_host.is_some() => {
                return Err("--bevy-host requires --backend bevy".into());
            }
            CaptureBackendKind::Bevy => {
                for (flag, present) in [
                    ("--cargo-bin", self.cargo_bin.is_some()),
                    ("--exit-leaks-bin", self.exit_leaks_bin.is_some()),
                ] {
                    if present {
                        return Err(format!("{flag} is incompatible with --backend bevy"));
                    }
                }
                validate_bevy_cases(&effective)?;
            }
            CaptureBackendKind::Godot => {}
        }
        if self.case_timeout_secs == 0 {
            return Err("--case-timeout must be positive".to_owned());
        }
        validate_cases(&effective)
    }

    /// Absolutize all caller-supplied paths relative to the current working
    /// directory before handing off to `psiv-gate lock run` (which sets `cwd`
    /// to `root`).
    pub fn absolutize(&self) -> Result<Self, String> {
        let mut out = self.clone();
        out.bevy_host = absolutize_opt(self.bevy_host.as_deref())?;
        out.root = absolutize_opt(self.root.as_deref())?;
        out.receipt_dir = absolutize_opt(self.receipt_dir.as_deref())?;
        out.gate_bin = absolutize_opt(self.gate_bin.as_deref())?;
        out.cargo_bin = absolutize_opt(self.cargo_bin.as_deref())?;
        out.exit_leaks_bin = absolutize_opt(self.exit_leaks_bin.as_deref())?;
        Ok(out)
    }

    /// Serialize into inner CLI arguments for the `psiv-gate lock run --class
    /// godot --slots 1 -- <self> flash-attack ...` handoff.
    #[must_use]
    pub fn to_internal_args(&self, resolved_root: &Path) -> Vec<OsString> {
        let mut out = vec![
            OsString::from("flash-attack"),
            OsString::from("--internal-held-flash-attack"),
            OsString::from("--no-build"),
            OsString::from("--root"),
            resolved_root.as_os_str().to_os_string(),
            OsString::from("--case-timeout"),
            OsString::from(self.case_timeout_secs.to_string()),
        ];
        if self.backend == CaptureBackendKind::Bevy {
            out.push(OsString::from("--backend=bevy"));
            push_opt_path(&mut out, "--bevy-host", self.bevy_host.as_deref());
        }
        for case in &self.cases {
            out.push(OsString::from("--case"));
            out.push(OsString::from(format!(
                "{}={:#x}",
                case.name, case.formation
            )));
        }
        push_opt_path(&mut out, "--receipt-dir", self.receipt_dir.as_deref());
        push_opt_path(&mut out, "--gate-bin", self.gate_bin.as_deref());
        push_opt_path(&mut out, "--exit-leaks-bin", self.exit_leaks_bin.as_deref());
        out
    }
}

/// Top-level action decoded from `psiv-native-verify flash-attack` arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FlashAttackAction {
    Help,
    Run(Box<FlashAttackArgs>),
}

/// Validate a case name so per-case output artifacts (`<name>-saves`,
/// `<name>-report.json`, `<name>-run.log`, `<name>-godot.log`) stay strictly
/// inside the receipt directory.
pub fn validate_case_name(name: &str) -> Result<(), String> {
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.contains(['/', '\\', '\0'])
        || name.bytes().any(|b| b.is_ascii_control())
    {
        return Err(format!(
            "invalid case name {name:?}: must be a single safe filename component"
        ));
    }
    Ok(())
}

pub(super) fn validate_cases(cases: &[FlashAttackCase]) -> Result<(), String> {
    let mut seen = BTreeSet::new();
    for case in cases {
        validate_case_name(&case.name)?;
        if !seen.insert(case.name.clone()) {
            return Err(format!("duplicate --case name {:?}", case.name));
        }
    }
    Ok(())
}

pub(super) fn validate_bevy_cases(cases: &[FlashAttackCase]) -> Result<(), String> {
    for case in cases {
        if matches!(
            case.name.as_str(),
            "receipt.json" | crate::certification::bevy::ReceiptClaim::MARKER
        ) {
            return Err(format!(
                "reserved case name {:?} is not allowed with --backend bevy",
                case.name
            ));
        }
    }
    Ok(())
}

/// Parse one `--case NAME=FORMATION` value where `FORMATION` is hexadecimal
/// with an optional `0x` / `0X` prefix (matching `tools/verify_native_flash_attack.py`).
pub fn parse_case(text: &str) -> Result<FlashAttackCase, String> {
    let Some((name, formation_raw)) = text.split_once('=') else {
        return Err(format!("{text:?}: expected NAME=FORMATION (hex)"));
    };
    if name.is_empty() || formation_raw.is_empty() {
        return Err(format!("{text:?}: expected NAME=FORMATION (hex)"));
    }
    validate_case_name(name)?;
    let digits = formation_raw
        .strip_prefix("0x")
        .or_else(|| formation_raw.strip_prefix("0X"))
        .unwrap_or(formation_raw);
    if digits.is_empty() || digits.starts_with('+') || digits.starts_with('-') {
        return Err(format!("{text:?}: invalid hex formation {formation_raw:?}"));
    }
    let formation = u16::from_str_radix(digits, 16)
        .map_err(|_| format!("{text:?}: invalid hex formation {formation_raw:?}"))?;
    Ok(FlashAttackCase::new(name, formation))
}

/// Parse CLI arguments following `psiv-native-verify flash-attack`.
///
/// Handling `-h` / `--help` never invokes `godot`, `psiv-gate`, or `cargo`.
pub fn parse_flash_attack_args(args: &[String]) -> Result<FlashAttackAction, String> {
    let mut parsed = FlashAttackArgs::default();
    let mut backend = None;
    let mut case_timeout_set = false;
    let mut index = 0;
    while index < args.len() {
        let arg = &args[index];
        if arg == "-h" || arg == "--help" {
            return Ok(FlashAttackAction::Help);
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
                let name = take_str_once(args, &mut index, flag, inline, backend.is_some())?;
                backend = Some(CaptureBackendKind::parse(name)?);
            }
            "--bevy-host" => take_path(args, &mut index, flag, inline, &mut parsed.bevy_host)?,
            "--no-build" => {
                reject_inline(flag, inline)?;
                parsed.no_build = true;
            }
            "--case" => {
                let raw = take_str(args, &mut index, flag, inline)?;
                parsed.cases.push(parse_case(raw)?);
            }
            "--case-timeout" => {
                let raw = take_str_once(args, &mut index, flag, inline, case_timeout_set)?;
                let secs: u64 = raw
                    .parse()
                    .map_err(|_| format!("invalid --case-timeout value {raw:?}"))?;
                if secs == 0 {
                    return Err("--case-timeout must be positive".to_owned());
                }
                parsed.case_timeout_secs = secs;
                case_timeout_set = true;
            }
            "--root" => take_path(args, &mut index, flag, inline, &mut parsed.root)?,
            "--receipt-dir" => take_path(args, &mut index, flag, inline, &mut parsed.receipt_dir)?,
            "--gate-bin" => take_path(args, &mut index, flag, inline, &mut parsed.gate_bin)?,
            "--cargo-bin" => take_path(args, &mut index, flag, inline, &mut parsed.cargo_bin)?,
            "--exit-leaks-bin" => {
                take_path(args, &mut index, flag, inline, &mut parsed.exit_leaks_bin)?;
            }
            "--internal-held-flash-attack" => {
                reject_inline(flag, inline)?;
                parsed.internal_held_flash_attack = true;
            }
            _ => return Err(format!("unknown option {arg}")),
        }
        index += 1;
    }

    if let Some(kind) = backend {
        parsed.backend = kind;
    }
    parsed.validate_options()?;
    Ok(FlashAttackAction::Run(Box::new(parsed)))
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
