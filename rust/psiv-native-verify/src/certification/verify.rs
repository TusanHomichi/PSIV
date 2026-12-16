//! Oracle frame identity checks, RMSE acceptance, and per-pair verdict rules.
//!
//! Process execution (oracle host, Godot, `presentation-rmse`, `psiv-exit-leaks`)
//! stays with the orchestrator; this module owns the hash checks, exact-zero
//! RMSE policy, exit-leak failure propagation, and receipt record shaping.

use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use super::types::{Pair, Recipe, Region, validate_pair_name, validate_sha256_hex};

/// Expected exact-zero RMSE text emitted by `presentation-rmse`.
pub const EXACT_ZERO_RMSE: &str = "0.000000";

/// Verify raw oracle frame bytes against their certified SHA-256 pin.
pub fn verify_oracle_bytes(bytes: &[u8], expected_digest: &str) -> Result<String, String> {
    verify_oracle_snapshot(crate::scan::Scan::Complete, bytes, expected_digest)
}

pub(super) fn verify_oracle_snapshot(
    scan: crate::scan::Scan<'_>,
    bytes: &[u8],
    expected_digest: &str,
) -> Result<String, String> {
    validate_sha256_hex(expected_digest)?;
    let actual = scan.sha256_bytes(bytes)?;
    if actual != expected_digest {
        return Err(format!(
            "oracle frame hash {actual} != certified {expected_digest}"
        ));
    }
    Ok(actual)
}

/// Verify an on-disk oracle frame against its certified SHA-256 pin.
pub fn verify_oracle_file(path: &Path, expected_digest: &str) -> Result<String, String> {
    validate_sha256_hex(expected_digest)?;
    if !path.exists() {
        return Err(format!("missing oracle frame {}", path.display()));
    }
    let bytes = crate::run_root::read_regular_input(path)
        .map_err(|error| format!("{}: {error}", path.display()))?;
    verify_oracle_bytes(&bytes, expected_digest)
}

/// Resolve an oracle frame: regenerate through `regenerate` only when missing
/// and `recipe` is `Some`, then always hash-check against `expected_digest`.
///
/// A regenerated or edited frame that differs from `expected_digest` is refused
/// rather than silently re-baselined.
pub fn resolve_oracle_frame<F>(
    pair_name: &str,
    frame_path: &Path,
    expected_digest: &str,
    recipe: Option<&Recipe<'_>>,
    receipt: &Path,
    regenerate: F,
) -> Result<PathBuf, String>
where
    F: FnOnce(&Recipe<'_>, &Path, &Path) -> Result<i32, String>,
{
    validate_pair_name(pair_name)?;
    validate_sha256_hex(expected_digest)?;
    if !frame_path.exists()
        && let Some(recipe) = recipe
    {
        recipe.validate()?;
        let log = receipt.join(format!("{pair_name}-oracle.log"));
        let code = regenerate(recipe, frame_path, &log)?;
        if code != 0 {
            return Err(format!("oracle regeneration exited {code}"));
        }
    }
    verify_oracle_file(frame_path, expected_digest)?;
    Ok(frame_path.to_path_buf())
}

/// Extract the numeric `rmse=<value>` token from `presentation-rmse` stdout.
#[must_use]
pub fn parse_rmse(output: &str) -> Option<&str> {
    let mut metrics = output
        .split_ascii_whitespace()
        .filter_map(|field| field.strip_prefix("rmse="));
    let token = metrics.next()?;
    if metrics.next().is_some() {
        return None;
    }
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    match token.split_once('.') {
        Some((whole, fraction)) if digits(whole) && digits(fraction) => Some(token),
        None if digits(token) => Some(token),
        _ => None,
    }
}

/// Certified pairs pass only on the exact six-decimal zero string `0.000000`.
#[must_use]
pub fn is_exact_zero_rmse(rmse: &str) -> bool {
    rmse == EXACT_ZERO_RMSE
}

/// Observed execution output for one captured pair within its launch group.
#[derive(Debug, Clone, PartialEq)]
pub struct CapturedPair {
    pub godot_exit: i32,
    pub seconds: f64,
    pub capture_group: String,
    pub capture_sha256: Option<String>,
    pub rmse: Option<String>,
    pub compare: Option<String>,
    pub exit_leaks: Vec<String>,
}

/// Complete observation report handed to [`evaluate_pair`].
#[derive(Debug, Clone, PartialEq)]
pub struct PairCaptureReport {
    pub oracle_error: Option<String>,
    pub captured: Option<CapturedPair>,
}

/// Observed execution output for one Bevy-captured pair within its launch group.
#[derive(Debug, Clone, PartialEq)]
pub struct BevyCapturedPair {
    pub host_exit: i32,
    pub seconds: f64,
    pub capture_group: String,
    pub capture_sha256: Option<String>,
    pub rgb_sha256: Option<String>,
    pub rmse: Option<String>,
    pub compare: Option<String>,
    pub host_error: Option<String>,
}

/// Complete Bevy observation report handed to [`evaluate_bevy_pair`].
#[derive(Debug, Clone, PartialEq)]
pub struct BevyPairCaptureReport {
    pub oracle_error: Option<String>,
    pub captured: Option<BevyCapturedPair>,
}

/// Final certification verdict for one pair, shaped for `certify.json`.
#[derive(Debug, Clone, PartialEq)]
pub struct PairVerdict {
    pub pair: String,
    pub tick: u64,
    pub oracle: String,
    pub oracle_sha256: String,
    pub env: std::collections::BTreeMap<String, String>,
    pub region: Option<Region>,
    pub godot_exit: Option<i32>,
    pub host_exit: Option<i32>,
    pub seconds: Option<f64>,
    pub capture_group: Option<String>,
    pub capture_sha256: Option<String>,
    pub rgb_sha256: Option<String>,
    pub rmse: Option<String>,
    pub compare: Option<String>,
    pub exit_leaks: Option<Vec<String>>,
    pub error: Option<String>,
    pub pass: bool,
}

impl PairVerdict {
    /// Serialize to the per-pair entry written under `certify.json`'s `pairs`.
    #[must_use]
    pub fn to_json(&self) -> Value {
        let mut object = Map::new();
        object.insert("pair".into(), Value::String(self.pair.clone()));
        object.insert("tick".into(), Value::from(self.tick));
        object.insert("oracle".into(), Value::String(self.oracle.clone()));
        object.insert(
            "oracle_sha256".into(),
            Value::String(self.oracle_sha256.clone()),
        );
        object.insert("env".into(), json!(&self.env));
        if let Some(region) = self.region {
            object.insert("region".into(), region.to_json());
        }
        if let Some(code) = self.godot_exit {
            object.insert("godot_exit".into(), Value::from(code));
        }
        if let Some(code) = self.host_exit {
            object.insert("host_exit".into(), Value::from(code));
        }
        if let Some(seconds) = self.seconds {
            object.insert("seconds".into(), Value::from(seconds));
        }
        if let Some(group) = &self.capture_group {
            object.insert("capture_group".into(), Value::String(group.clone()));
        }
        if let Some(digest) = &self.capture_sha256 {
            object.insert("capture_sha256".into(), Value::String(digest.clone()));
        }
        if let Some(digest) = &self.rgb_sha256 {
            object.insert("rgb_sha256".into(), Value::String(digest.clone()));
        }
        if let Some(rmse) = &self.rmse {
            object.insert("rmse".into(), Value::String(rmse.clone()));
        } else if self.capture_sha256.is_some() {
            object.insert("rmse".into(), Value::Null);
        }
        if let Some(compare) = &self.compare {
            object.insert("compare".into(), Value::String(compare.clone()));
        }
        if let Some(leaks) = &self.exit_leaks {
            object.insert(
                "exit_leaks".into(),
                Value::Array(leaks.iter().cloned().map(Value::String).collect()),
            );
        }
        object.insert(
            "error".into(),
            self.error
                .as_ref()
                .map_or(Value::Null, |message| Value::String(message.clone())),
        );
        object.insert("pass".into(), Value::Bool(self.pass));
        Value::Object(object)
    }
}

/// Evaluate a pair's certification verdict.
///
/// - Any oracle preparation error fails the pair.
/// - A missing capture entry after preparation means interruption before capture finished.
/// - A launch whose capture PNG was not written fails with `no capture (godot exit N)`.
/// - Any exit leak reported for the pair's launch fails every pair of that launch.
/// - An unsuccessful Godot launch fails even when a completed capture exists.
/// - Only `error.is_none()` and `rmse == "0.000000"` with a valid capture digest passes.
pub fn evaluate_pair(pair: &Pair<'_>, report: &PairCaptureReport) -> Result<PairVerdict, String> {
    pair.validate()?;
    let env = pair.env_map()?;
    let mut verdict = PairVerdict {
        pair: pair.name.to_owned(),
        tick: pair.tick,
        oracle: pair.oracle_frame.to_owned(),
        oracle_sha256: pair.oracle_sha256.to_owned(),
        env,
        region: pair.region(),
        godot_exit: None,
        host_exit: None,
        seconds: None,
        capture_group: None,
        capture_sha256: None,
        rgb_sha256: None,
        rmse: None,
        compare: None,
        exit_leaks: None,
        error: report.oracle_error.clone(),
        pass: false,
    };

    if verdict.error.is_none() {
        match &report.captured {
            None => {
                verdict.error = Some("interrupted before its capture finished".to_owned());
            }
            Some(captured) => {
                if !captured.seconds.is_finite() || captured.seconds < 0.0 {
                    return Err(format!(
                        "pair {} seconds must be finite and non-negative",
                        pair.name
                    ));
                }
                if captured.capture_group.is_empty() {
                    return Err(format!(
                        "pair {} capture_group must not be empty",
                        pair.name
                    ));
                }
                verdict.godot_exit = Some(captured.godot_exit);
                verdict.seconds = Some(captured.seconds);
                verdict.capture_group = Some(captured.capture_group.clone());
                if let Some(digest) = &captured.capture_sha256 {
                    validate_sha256_hex(digest)?;
                    verdict.capture_sha256 = Some(digest.clone());
                    verdict.rmse = captured.rmse.clone();
                    verdict.compare = captured.compare.clone();
                } else {
                    verdict.error =
                        Some(format!("no capture (godot exit {})", captured.godot_exit));
                }
                if verdict.error.is_none() && captured.godot_exit != 0 {
                    verdict.error = Some(format!("Godot exited {}", captured.godot_exit));
                }
                verdict.exit_leaks = Some(captured.exit_leaks.clone());
                if verdict.error.is_none() && !captured.exit_leaks.is_empty() {
                    verdict.error = Some(format!(
                        "Godot reported at exit: {}",
                        captured.exit_leaks.join("; ")
                    ));
                }
            }
        }
    }

    verdict.pass = verdict.error.is_none()
        && verdict.capture_sha256.is_some()
        && verdict.rmse.as_deref().is_some_and(is_exact_zero_rmse);
    Ok(verdict)
}

/// Evaluate a pair's certification verdict for a headless Bevy host launch.
///
/// Shares the exact same oracle-error, interruption, digest, and exact-zero
/// RMSE acceptance policy as [`evaluate_pair`], and fails closed on any Bevy
/// host exit error or receipt/artifact validation failure.
pub fn evaluate_bevy_pair(
    pair: &Pair<'_>,
    report: &BevyPairCaptureReport,
) -> Result<PairVerdict, String> {
    pair.validate()?;
    let env = pair.env_map()?;
    let mut verdict = PairVerdict {
        pair: pair.name.to_owned(),
        tick: pair.tick,
        oracle: pair.oracle_frame.to_owned(),
        oracle_sha256: pair.oracle_sha256.to_owned(),
        env,
        region: pair.region(),
        godot_exit: None,
        host_exit: None,
        seconds: None,
        capture_group: None,
        capture_sha256: None,
        rgb_sha256: None,
        rmse: None,
        compare: None,
        exit_leaks: None,
        error: report.oracle_error.clone(),
        pass: false,
    };

    if verdict.error.is_none() {
        match &report.captured {
            None => {
                verdict.error = Some("interrupted before its capture finished".to_owned());
            }
            Some(captured) => {
                if !captured.seconds.is_finite() || captured.seconds < 0.0 {
                    return Err(format!(
                        "pair {} seconds must be finite and non-negative",
                        pair.name
                    ));
                }
                if captured.capture_group.is_empty() {
                    return Err(format!(
                        "pair {} capture_group must not be empty",
                        pair.name
                    ));
                }
                verdict.host_exit = Some(captured.host_exit);
                verdict.seconds = Some(captured.seconds);
                verdict.capture_group = Some(captured.capture_group.clone());
                if let Some(host_error) = &captured.host_error {
                    verdict.error = Some(host_error.clone());
                } else if let Some(digest) = &captured.capture_sha256 {
                    validate_sha256_hex(digest)?;
                    verdict.capture_sha256 = Some(digest.clone());
                    if let Some(rgb_digest) = &captured.rgb_sha256 {
                        validate_sha256_hex(rgb_digest)?;
                        verdict.rgb_sha256 = Some(rgb_digest.clone());
                    }
                    verdict.rmse = captured.rmse.clone();
                    verdict.compare = captured.compare.clone();
                } else {
                    verdict.error = Some(format!("no capture (bevy exit {})", captured.host_exit));
                }
                if verdict.error.is_none() && captured.host_exit != 0 {
                    verdict.error = Some(format!("Bevy host exited {}", captured.host_exit));
                }
                if verdict.error.is_none() && verdict.rgb_sha256.is_none() {
                    verdict.error = Some("missing verified Bevy RGB24 digest".to_owned());
                }
            }
        }
    }

    verdict.pass = verdict.error.is_none()
        && verdict.capture_sha256.is_some()
        && verdict.rgb_sha256.is_some()
        && verdict.rmse.as_deref().is_some_and(is_exact_zero_rmse);
    Ok(verdict)
}
