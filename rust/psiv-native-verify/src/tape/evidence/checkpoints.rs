//! Chapter checkpoint validation, save-hash tracking, and typed wrappers over
//! `psiv-native-verify`'s frame-addressed observation contract.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::Value;

use super::EvidenceError;
use super::identity::sha256_file;

pub use psiv_data::tape_replay::{CheckpointSpec, ObservationRequest};

/// Load and validate a checkpoint list JSON file (`[{frame, label, expect_save}]`).
///
/// Fails closed on symlinks, non-arrays, empty lists, non-integer or
/// non-ascending frames, empty or duplicate labels, or unknown fields.
pub fn load_checkpoints(path: &Path) -> Result<Vec<CheckpointSpec>, EvidenceError> {
    crate::scan::Scan::Complete.load_checkpoints(path)
}

impl crate::scan::Scan<'_> {
    pub(crate) fn load_checkpoints(
        self,
        path: &Path,
    ) -> Result<Vec<CheckpointSpec>, EvidenceError> {
        let text = self.read_declarations(path, "checkpoints")?;
        let specs: Vec<CheckpointSpec> = self.json(text.as_bytes()).map_err(|error| {
            EvidenceError::new(format!(
                "invalid checkpoints in {}: {error}",
                path.display()
            ))
        })?;
        psiv_data::tape_replay::validate_checkpoints(&specs).map_err(EvidenceError::new)?;
        Ok(specs)
    }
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

/// SHA-256 of every chapter save named by `checkpoints`, keyed by label.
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

/// Decode directly into the shared wire types to reject duplicate fields
/// before they can be collapsed into a JSON object.
pub fn load_observation_requests(
    path: Option<&Path>,
    tape_sha256: Option<&str>,
) -> Result<Vec<ObservationRequest>, EvidenceError> {
    crate::scan::Scan::Complete.load_observation_requests(path, tape_sha256)
}

impl crate::scan::Scan<'_> {
    pub(crate) fn load_observation_requests(
        self,
        path: Option<&Path>,
        tape_sha256: Option<&str>,
    ) -> Result<Vec<ObservationRequest>, EvidenceError> {
        let Some(path) = path else {
            return Ok(Vec::new());
        };
        let text = self.read_declarations(path, "observations")?;
        let request = self
            .json::<crate::ObservationInput>(text.as_bytes())
            .map_err(|error| {
                EvidenceError::new(format!(
                    "invalid observations in {}: {error}",
                    path.display()
                ))
            })?;
        request.validate(tape_sha256).map_err(EvidenceError::new)
    }

    fn read_declarations(self, path: &Path, kind: &str) -> Result<String, EvidenceError> {
        String::from_utf8(self.read_input(path, kind)?)
            .map_err(|error| EvidenceError::new(format!("cannot read {}: {error}", path.display())))
    }
}

/// Verify observation results and capture SHA-256s by delegating directly to
/// [`crate::receipt`].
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
