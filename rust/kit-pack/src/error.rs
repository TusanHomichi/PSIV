//! [`ModError`]: every failure names the mod, the file and the reason.

use std::fmt;

/// Error produced while reading, layering, diffing, or validating a mod.
///
/// Always identifies the mod, the relative file, and the reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModError {
    /// Mod id (or folder path before `mod.json` is parsed).
    pub mod_id: String,
    /// Relative file path inside the mod or pack.
    pub file: String,
    /// Actionable failure detail (including schema/line location when present).
    pub detail: String,
}

impl ModError {
    /// Creates a structured mod error.
    #[must_use]
    pub fn new(
        mod_id: impl Into<String>,
        file: impl Into<String>,
        detail: impl Into<String>,
    ) -> Self {
        Self {
            mod_id: mod_id.into(),
            file: file.into(),
            detail: detail.into(),
        }
    }
}

impl fmt::Display for ModError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "mod `{}` ({}): {}", self.mod_id, self.file, self.detail)
    }
}

impl std::error::Error for ModError {}
