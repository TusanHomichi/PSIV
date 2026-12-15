//! Chapter checkpoint validation, save-hash tracking, and typed wrappers over
//! `psiv-native-verify`'s frame-addressed observation contract.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::EvidenceError;
use super::identity::sha256_file;

/// One declared chapter checkpoint (`{frame, label, expect_save}`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CheckpointSpec {
    pub frame: u64,
    pub label: String,
    pub expect_save: PathBuf,
}

/// One validated frame-addressed observation request (`{frame, label, capture?}`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ObservationRequest {
    pub frame: u64,
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capture: Option<bool>,
}

/// Load and validate a checkpoint list JSON file (`[{frame, label, expect_save}]`).
///
/// Fails closed on symlinks, non-arrays, empty lists, non-integer or
/// non-ascending frames, empty or duplicate labels, or unknown fields.
pub fn load_checkpoints(path: &Path) -> Result<Vec<CheckpointSpec>, EvidenceError> {
    let text = read_declarations(path, "checkpoints")?;
    let raw: Value = serde_json::from_str(&text).map_err(|error| {
        EvidenceError::new(format!("{} is not valid JSON ({error})", path.display()))
    })?;
    let rows = raw.as_array().ok_or_else(|| {
        EvidenceError::new(format!(
            "checkpoint list {} must be a JSON array",
            path.display()
        ))
    })?;
    if rows.is_empty() {
        return Err(EvidenceError::new(format!(
            "checkpoint list {} must not be empty",
            path.display()
        )));
    }
    let mut specs = Vec::with_capacity(rows.len());
    let mut previous_frame = 0u64;
    let mut labels = BTreeSet::new();
    for row in rows {
        let obj = row
            .as_object()
            .ok_or_else(|| EvidenceError::new("checkpoint entry must be a JSON object"))?;
        for key in obj.keys() {
            if !matches!(key.as_str(), "frame" | "label" | "expect_save") {
                return Err(EvidenceError::new(format!(
                    "unknown checkpoint field {key:?}"
                )));
            }
        }
        let frame = obj
            .get("frame")
            .and_then(Value::as_u64)
            .ok_or_else(|| EvidenceError::new("checkpoint frame must be a positive integer"))?;
        if frame <= previous_frame {
            return Err(EvidenceError::new(format!(
                "checkpoint frame {frame} must be positive and strictly ascending"
            )));
        }
        let label = obj
            .get("label")
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
            .ok_or_else(|| EvidenceError::new("checkpoint label must be a non-empty string"))?;
        if !labels.insert(label.to_owned()) {
            return Err(EvidenceError::new(format!(
                "duplicate checkpoint label {label:?}"
            )));
        }
        let expect_save = obj
            .get("expect_save")
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
            .ok_or_else(|| {
                EvidenceError::new(format!(
                    "checkpoint {label:?} expect_save must be a non-empty string"
                ))
            })?;
        previous_frame = frame;
        specs.push(CheckpointSpec {
            frame,
            label: label.to_owned(),
            expect_save: PathBuf::from(expect_save),
        });
    }
    Ok(specs)
}

/// Bind the replay to the declarations and save digests seen before launch.
/// The command uses a private list, so editing the original cannot redirect
/// the driver to another save with the same label and frame.
pub(crate) struct ReplayCheckpoints {
    declared: Vec<CheckpointSpec>,
    original: Option<PathBuf>,
    pub(crate) frozen: Option<PathBuf>,
    pub(crate) hashes: BTreeMap<String, String>,
}

impl ReplayCheckpoints {
    pub(crate) fn prepare(path: Option<&Path>, out: &Path) -> Result<Self, EvidenceError> {
        let declared = path.map(load_checkpoints).transpose()?.unwrap_or_default();
        let hashes = checkpoint_save_hashes_for(&declared)?;
        let frozen = if path.is_some() {
            let text = serde_json::to_string_pretty(&declared)
                .map_err(|e| EvidenceError::new(format!("cannot encode checkpoints: {e}")))?;
            Some(
                crate::certification::provenance::write_json_atomic(out, "checkpoints.json", &text)
                    .map_err(EvidenceError::new)?,
            )
        } else {
            None
        };
        Ok(Self {
            declared,
            hashes,
            original: path.map(Path::to_path_buf),
            frozen,
        })
    }

    pub(crate) fn stable(&self) -> bool {
        self.original
            .iter()
            .chain(&self.frozen)
            .all(|path| load_checkpoints(path).is_ok_and(|after| self.declared == after))
            && checkpoint_save_hashes_for(&self.declared).is_ok_and(|after| self.hashes == after)
    }

    pub(crate) fn passed(&self, result: Option<&Value>) -> bool {
        checkpoints_passed_for(result, &self.declared, &self.hashes)
    }
}

/// Check the reported frame, label and actual snapshot digest for every save.
pub fn checkpoints_passed(
    result: Option<&Value>,
    checkpoints: Option<&Path>,
) -> Result<bool, EvidenceError> {
    let Some(path) = checkpoints else {
        return Ok(true);
    };
    let declared = load_checkpoints(path)?;
    let hashes = checkpoint_save_hashes_for(&declared)?;
    Ok(checkpoints_passed_for(result, &declared, &hashes))
}

fn checkpoints_passed_for(
    result: Option<&Value>,
    declared: &[CheckpointSpec],
    hashes: &BTreeMap<String, String>,
) -> bool {
    if declared.is_empty() {
        return true;
    }
    let Some(reached) = result
        .and_then(|report| report.get("checkpoints"))
        .and_then(Value::as_array)
    else {
        return false;
    };
    let consumed = result
        .and_then(|report| report["frames_consumed"].as_u64())
        .unwrap_or(0);
    reached.len() == declared.len()
        && reached.iter().zip(declared).all(|(item, want)| {
            want.frame <= consumed
                && item.get("match").and_then(Value::as_bool) == Some(true)
                && item.get("label").and_then(Value::as_str) == Some(want.label.as_str())
                && item.get("frame").and_then(Value::as_u64) == Some(want.frame)
                && hashes.get(&want.label).is_some_and(|expected| {
                    item.get("snapshot_sha256").and_then(Value::as_str) == Some(expected.as_str())
                })
        })
}

/// SHA-256 of every chapter save named by `checkpoints`, keyed by label,
/// matching `tools/verify_native_tape.py::checkpoint_save_hashes`.
pub fn checkpoint_save_hashes(
    checkpoints: Option<&Path>,
) -> Result<BTreeMap<String, String>, EvidenceError> {
    let Some(path) = checkpoints else {
        return Ok(BTreeMap::new());
    };
    let declared = load_checkpoints(path)?;
    checkpoint_save_hashes_for(&declared)
}

/// Compute save hashes for already-loaded [`CheckpointSpec`]s, failing closed
/// on duplicate labels or missing/non-regular save files.
pub fn checkpoint_save_hashes_for(
    declared: &[CheckpointSpec],
) -> Result<BTreeMap<String, String>, EvidenceError> {
    let mut hashes = BTreeMap::new();
    for spec in declared {
        let digest = sha256_file(&spec.expect_save)?;
        if hashes.insert(spec.label.clone(), digest).is_some() {
            return Err(EvidenceError::new(format!(
                "duplicate checkpoint label {:?}",
                spec.label
            )));
        }
    }
    Ok(hashes)
}

/// Load and validate frame-addressed observation requests by delegating
/// directly to [`crate::requests`] (no duplicate schema rules).
pub fn load_observation_requests(
    path: Option<&Path>,
    tape_sha256: Option<&str>,
) -> Result<Vec<ObservationRequest>, EvidenceError> {
    let Some(path) = path else {
        return Ok(Vec::new());
    };
    let text = read_declarations(path, "observations")?;
    let raw: Value = serde_json::from_str(&text).map_err(|error| {
        EvidenceError::new(format!("{} is not valid JSON ({error})", path.display()))
    })?;
    let validated = crate::requests(&raw, tape_sha256).map_err(EvidenceError::new)?;
    serde_json::from_value(validated).map_err(|error| {
        EvidenceError::new(format!("cannot decode validated observations: {error}"))
    })
}

/// Verify observation results and capture SHA-256s by delegating directly to
/// [`crate::receipt`], matching `tools/tape_observations.py::passed`.
#[must_use]
pub fn observations_passed(
    requests: &[ObservationRequest],
    report: Option<&Value>,
    observation_dir: &Path,
) -> bool {
    if requests.is_empty() {
        return true;
    }
    let Some(report) = report else {
        return false;
    };
    let Ok(wanted) = serde_json::to_value(requests) else {
        return false;
    };
    let consumed = report["frames_consumed"].as_u64().unwrap_or(0);
    requests.iter().all(|request| request.frame <= consumed)
        && crate::receipt(&wanted, report, observation_dir).is_ok()
}

// Never wait for a pipe while the capture reservation is held.
fn read_declarations(path: &Path, kind: &str) -> Result<String, EvidenceError> {
    let meta = fs::symlink_metadata(path).map_err(|error| {
        EvidenceError::new(format!("cannot inspect {}: {error}", path.display()))
    })?;
    if meta.file_type().is_symlink() {
        return Err(EvidenceError::new(format!(
            "refusing symbolic link {kind} file {}",
            path.display()
        )));
    }
    if !meta.is_file() {
        return Err(EvidenceError::new(format!(
            "{kind} file {} is not a regular file",
            path.display()
        )));
    }
    fs::read_to_string(path)
        .map_err(|error| EvidenceError::new(format!("cannot read {}: {error}", path.display())))
}
