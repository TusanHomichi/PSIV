//! Shared input-resolution and error types for native tape replay (`#887`).

use std::error::Error;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

pub use crate::driver::{DEFAULT_CANCEL_GRACE, DEFAULT_TIMEOUT_GRACE};

/// Typed failure surfaced by native tape replay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TapeError {
    /// Invalid CLI arguments, missing inputs, or preflight refusal (exit 2).
    Validation(String),
    /// Runtime error during replay or receipt I/O (exit 1).
    Runtime(String),
    /// Cooperative cancellation stopped the replay and tore down its process group.
    Interrupted(String),
}

impl fmt::Display for TapeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Validation(msg) | Self::Runtime(msg) | Self::Interrupted(msg) => {
                formatter.write_str(msg)
            }
        }
    }
}

impl Error for TapeError {}

pub(crate) fn resolve_regular_input(path: &Path, label: &str) -> Result<PathBuf, TapeError> {
    let canonical = fs::canonicalize(path).map_err(|error| {
        TapeError::Validation(format!(
            "cannot resolve {label} {}: {error}",
            path.display()
        ))
    })?;
    let meta = fs::metadata(&canonical).map_err(|error| {
        TapeError::Validation(format!(
            "cannot inspect {label} {}: {error}",
            canonical.display()
        ))
    })?;
    if !meta.is_file() {
        return Err(TapeError::Validation(format!(
            "{label} {} is not a regular file",
            canonical.display()
        )));
    }
    Ok(canonical)
}
