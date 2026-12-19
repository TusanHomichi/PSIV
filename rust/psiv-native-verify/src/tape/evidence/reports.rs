//! Native JSON report reading, save-acknowledgement check, and elapsed-time
//! rounding helpers.

use std::fs;
use std::io::ErrorKind;
use std::path::Path;

use serde_json::Value;

use super::EvidenceError;

/// Read the JSON report a native run wrote at `path`, or `Ok(None)` when no
/// file was written.
///
/// A truncated or malformed JSON file returns an error naming `path` and `log`
/// so the user can inspect the run. Reject symlinks and non-regular files.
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
/// integer).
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
