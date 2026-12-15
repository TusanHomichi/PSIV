//! Native JSON report reading, save-acknowledgement check, typed
//! `receipt.json` projection, fail-closed pass verdict, and atomic receipt
//! publication.

use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::run_root::RunRootRecord;

use super::EvidenceError;
use super::checkpoints::ObservationRequest;
use super::host_power::HostPower;
use super::identity::{FileIdentity, IdentitySnapshot, identities_stable};
use super::proc_maps::{MappedExtension, mapped_library_matches_preflight};
use super::source::SourceIdentity;

/// Read the JSON report a native run wrote at `path`, or `Ok(None)` when no
/// file was written.
///
/// A truncated or malformed JSON file returns an error naming `path` and `log`
/// (`<path> is not valid JSON (<err>); the run's log is <log>`), matching
/// `tools/verify_native_tape.py::read_json_report`. Symlinks and non-regular
/// files fail closed.
pub fn read_json_report(path: &Path, log: Option<&Path>) -> Result<Option<Value>, EvidenceError> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(EvidenceError::new(format!(
                    "refusing symbolic link report {}",
                    path.display()
                )));
            }
            if !meta.is_file() {
                return Err(EvidenceError::new(format!(
                    "report {} is not a regular file",
                    path.display()
                )));
            }
        }
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(EvidenceError::new(format!(
                "cannot inspect {}: {error}",
                path.display()
            )));
        }
    }
    let where_log = log
        .map(|log_path| format!("; the run's log is {}", log_path.display()))
        .unwrap_or_default();
    let text = fs::read_to_string(path).map_err(|error| {
        EvidenceError::new(format!(
            "{} is not valid JSON ({error}){where_log}",
            path.display()
        ))
    })?;
    serde_json::from_str(&text).map(Some).map_err(|error| {
        EvidenceError::new(format!(
            "{} is not valid JSON ({error}){where_log}",
            path.display()
        ))
    })
}

/// Whether the native report acknowledged an ordinary camp SAVE into slot 1
/// (`camp_save_acks` is a 3-element array whose slot-0 count is a positive
/// integer), matching `tools/verify_native_tape.py`.
#[must_use]
pub fn ordinary_save_acknowledged(result: Option<&Value>) -> bool {
    let Some(acks) = result
        .and_then(Value::as_object)
        .and_then(|obj| obj.get("camp_save_acks"))
        .and_then(Value::as_array)
    else {
        return false;
    };
    acks.len() == 3 && acks[0].as_u64().is_some_and(|count| count > 0)
}

/// Round elapsed seconds to three decimal places (`round(elapsed, 3)`),
/// rejecting negative or non-finite durations.
pub fn round_elapsed_s(elapsed_s: f64) -> Result<f64, EvidenceError> {
    if !elapsed_s.is_finite() || elapsed_s < 0.0 {
        return Err(EvidenceError::new(format!(
            "elapsed_s must be finite and non-negative, got {elapsed_s}"
        )));
    }
    Ok((elapsed_s * 1000.0).round() / 1000.0)
}

/// Complete typed projection of `receipt.json` preserving every key name, type,
/// and semantic contract emitted by `tools/verify_native_tape.py`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TapeReceipt {
    pub command: Vec<String>,
    pub exit_code: i32,
    pub elapsed_s: f64,
    pub started_at_utc: String,
    pub ended_at_utc: String,
    pub code_identity_before: BTreeMap<String, FileIdentity>,
    pub code_identity_after: BTreeMap<String, FileIdentity>,
    pub source_identity_before: SourceIdentity,
    pub source_identity_after: Option<SourceIdentity>,
    pub identity_stable: bool,
    pub mapped_extension: Option<MappedExtension>,
    pub mapped_library_matches_preflight: bool,
    pub pack_manifest_sha256_before: String,
    pub tape_sha256_before: String,
    pub effective_psiv_env: BTreeMap<String, String>,
    pub removed_inherited_psiv_keys: Vec<String>,
    pub run_root: RunRootRecord,
    pub tape: String,
    pub tape_sha256: Option<String>,
    pub source_save: Option<String>,
    pub source_sha256_before: Option<String>,
    pub source_sha256_after: Option<String>,
    pub live_slot_sha256: Option<String>,
    pub expected_save: Option<String>,
    pub expected_sha256: Option<String>,
    pub expected_written_save: Option<String>,
    pub expected_written_sha256: Option<String>,
    pub ordinary_save_matches: bool,
    pub ordinary_save_acknowledged: bool,
    pub snapshot_sha256: Option<String>,
    pub pack: String,
    pub pack_manifest_sha256: Option<String>,
    /// The private copy disappeared or no longer matched its recorded manifest.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub launch_pack_unverified: bool,
    pub native_report: Option<Value>,
    pub godot_log: String,
    pub run_log: String,
    pub capture: Option<String>,
    pub exit_leaks: Vec<String>,
    pub checkpoints_file: Option<String>,
    pub checkpoint_saves_sha256: BTreeMap<String, String>,
    pub checkpoint_saves_stable: bool,
    pub checkpoints_passed: bool,
    pub observations: Vec<ObservationRequest>,
    pub observations_passed: bool,
    pub host_power: HostPower,
    pub rss_probe_save: Option<String>,
    pub rss_probe_save_sha256_before: Option<String>,
    pub rss_probe_save_sha256_after: Option<String>,
    pub rss: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interrupted: Option<String>,
    /// Absent on the normal Python-compatible path. A failure keeps the
    /// driver's original report together with the independent diagnostics.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub evidence_errors: Vec<String>,
    pub pass: bool,
}

impl TapeReceipt {
    /// The run root records the selected library before preflight. Compare
    /// that pin with the file fingerprint used to verify the mapped inode.
    pub(crate) fn verified_library_digest(&self) -> Option<&str> {
        let digest = &self.run_root.library_sha256;
        let before = self.code_identity_before.get("extension")?;
        let after = self.code_identity_after.get("extension")?;
        (before.sha256 == *digest && after.sha256 == *digest).then_some(digest.as_str())
    }

    /// Only attest to the pack when the launch snapshot and both input
    /// observations identify the same manifest.
    pub(crate) fn verified_pack_digest(&self) -> Option<&str> {
        let digest = self.run_root.pack_sha256.as_deref()?;
        (!self.launch_pack_unverified
            && self.pack_manifest_sha256_before == digest
            && self.pack_manifest_sha256.as_deref() == Some(digest))
        .then_some(digest)
    }

    fn identities_match(&self) -> bool {
        if self.verified_library_digest().is_none() || self.verified_pack_digest().is_none() {
            return false;
        }
        let (Some(source), Some(pack_manifest_sha256), Some(tape_sha256)) = (
            &self.source_identity_after,
            &self.pack_manifest_sha256,
            &self.tape_sha256,
        ) else {
            return false;
        };
        identities_stable(
            &IdentitySnapshot {
                code: &self.code_identity_before,
                source: &self.source_identity_before,
                pack_manifest_sha256: &self.pack_manifest_sha256_before,
                tape_sha256: &self.tape_sha256_before,
            },
            &IdentitySnapshot {
                code: &self.code_identity_after,
                source,
                pack_manifest_sha256,
                tape_sha256,
            },
        )
    }

    pub(crate) fn interrupt(&mut self, reason: String) {
        self.interrupted.get_or_insert(reason);
        self.identity_stable = false;
        self.pass = false;
    }

    /// Fail-closed pass verdict matching `tools/verify_native_tape.py` while
    /// also re-verifying derived identity/mapping/save invariants so stale
    /// boolean fields cannot mask drift.
    #[must_use]
    pub fn compute_pass(&self) -> bool {
        let report_obj = self.native_report.as_ref().and_then(Value::as_object);
        let report_passed = report_obj
            .and_then(|obj| obj.get("result"))
            .and_then(Value::as_str)
            == Some("pass");

        let stable = self.identity_stable && self.identities_match();
        let mapped_ok = self.mapped_library_matches_preflight
            && self
                .code_identity_before
                .get("extension")
                .is_some_and(|ext| {
                    mapped_library_matches_preflight(self.mapped_extension.as_ref(), ext)
                });

        let source_ok = match &self.source_save {
            None => self.source_sha256_before.is_none() && self.source_sha256_after.is_none(),
            Some(_) => {
                self.source_sha256_before.is_some()
                    && self.source_sha256_before == self.source_sha256_after
                    && report_obj
                        .and_then(|obj| obj.get("source_hash_verified_before_copy"))
                        .and_then(Value::as_bool)
                        == Some(true)
                    && report_obj
                        .and_then(|obj| obj.get("source_copied"))
                        .and_then(Value::as_bool)
                        == Some(true)
            }
        };

        let probe_ok = match &self.rss_probe_save {
            None => {
                self.rss_probe_save_sha256_before.is_none()
                    && self.rss_probe_save_sha256_after.is_none()
            }
            Some(_) => {
                self.rss_probe_save_sha256_before.is_some()
                    && self.rss_probe_save_sha256_before == self.rss_probe_save_sha256_after
            }
        };

        let rss_ok = self.rss.as_ref().is_none_or(|verdict| {
            verdict
                .as_object()
                .and_then(|obj| obj.get("pass"))
                .and_then(Value::as_bool)
                == Some(true)
        });

        let expected_ok = match &self.expected_save {
            None => true,
            Some(_) => {
                self.expected_sha256.is_some() && self.snapshot_sha256 == self.expected_sha256
            }
        };

        let written_ok = match &self.expected_written_save {
            None => true,
            Some(_) => {
                self.expected_written_sha256.is_some()
                    && self.ordinary_save_acknowledged
                    && ordinary_save_acknowledged(self.native_report.as_ref())
                    && self.ordinary_save_matches
                    && self.live_slot_sha256 == self.expected_written_sha256
            }
        };

        self.interrupted.is_none()
            && self.evidence_errors.is_empty()
            && self.exit_code == 0
            && report_passed
            && self.exit_leaks.is_empty()
            && stable
            && mapped_ok
            && source_ok
            && probe_ok
            && self.snapshot_sha256.is_some()
            && self.checkpoints_passed
            && self.checkpoint_saves_stable
            && self.observations_passed
            && rss_ok
            && expected_ok
            && written_ok
    }

    /// Recompute derived booleans (`identity_stable`,
    /// `mapped_library_matches_preflight`, `ordinary_save_acknowledged`,
    /// `ordinary_save_matches`, `pass`) from the recorded evidence.
    #[must_use]
    pub fn finalize(mut self) -> Self {
        self.identity_stable = self.interrupted.is_none() && self.identities_match();
        self.mapped_library_matches_preflight = self
            .code_identity_before
            .get("extension")
            .is_some_and(|ext| {
                mapped_library_matches_preflight(self.mapped_extension.as_ref(), ext)
            });
        self.ordinary_save_acknowledged = ordinary_save_acknowledged(self.native_report.as_ref());
        self.ordinary_save_matches = self.expected_written_save.is_some()
            && self.live_slot_sha256.is_some()
            && self.live_slot_sha256 == self.expected_written_sha256;
        self.pass = self.compute_pass();
        self
    }

    /// Encode to a sorted-key JSON value, failing closed on non-finite timings.
    pub fn to_json(&self) -> Result<Value, EvidenceError> {
        let _ = round_elapsed_s(self.elapsed_s)?;
        let _ = self.run_root.to_json()?;
        serde_json::to_value(self)
            .map_err(|error| EvidenceError::new(format!("cannot encode receipt.json: {error}")))
    }

    /// Pretty-printed, sorted-key JSON with a trailing newline, matching
    /// `json.dumps(receipt, indent=2, sort_keys=True) + "\n"`.
    pub fn to_pretty_json_line(&self) -> Result<String, EvidenceError> {
        let value = self.to_json()?;
        let mut text = serde_json::to_string_pretty(&value).map_err(|error| {
            EvidenceError::new(format!("cannot serialize receipt.json: {error}"))
        })?;
        text.push('\n');
        Ok(text)
    }
}

/// Atomically publish `<out_dir>/receipt.json` via a private temporary file and
/// rename, refusing a symbolic link destination.
pub fn write_receipt(out_dir: &Path, receipt: &TapeReceipt) -> Result<PathBuf, EvidenceError> {
    crate::certification::provenance::write_json_atomic(
        out_dir,
        "receipt.json",
        &receipt.to_pretty_json_line()?,
    )
    .map_err(EvidenceError::new)
}
