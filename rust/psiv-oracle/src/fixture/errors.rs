//! The fixture extractor's own error type.

use std::fmt;

/// The inputs do not describe a battle this module can hand over.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FixtureError(pub String);

impl FixtureError {
    #[must_use]
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl fmt::Display for FixtureError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for FixtureError {}
