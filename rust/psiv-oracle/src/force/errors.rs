//! The one error type the force tool raises for a request it cannot satisfy.
//!
//! Direct port of `oracle/force/errors.py`.

use std::fmt;

use crate::fixture::FixtureError;

/// The request cannot be satisfied; the message is the reason.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForceError(pub String);

impl ForceError {
    /// Construct a `ForceError` from any message.
    #[must_use]
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl fmt::Display for ForceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ForceError {}

impl From<String> for ForceError {
    fn from(message: String) -> Self {
        Self(message)
    }
}

impl From<&str> for ForceError {
    fn from(message: &str) -> Self {
        Self(message.to_owned())
    }
}

impl From<FixtureError> for ForceError {
    fn from(err: FixtureError) -> Self {
        Self(err.0)
    }
}
