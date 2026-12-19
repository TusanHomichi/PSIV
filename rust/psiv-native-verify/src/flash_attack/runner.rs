//! Shared flash-attack error and outcome types (`#887`).

use std::error::Error;
use std::fmt;
use std::path::PathBuf;

use super::verdict::FlashAttackReceipt;

/// Typed failure surfaced by flash-attack verification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FlashAttackError {
    /// Invalid arguments or missing/malformed inputs (exit 2).
    Validation(String),
    /// Runtime error spawning/polling the host or writing the receipt (exit 1).
    Runtime(String),
    /// Cooperative cancellation stopped the run before receipt setup completed.
    Interrupted(String),
}

impl fmt::Display for FlashAttackError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Validation(msg) | Self::Runtime(msg) | Self::Interrupted(msg) => {
                formatter.write_str(msg)
            }
        }
    }
}

impl Error for FlashAttackError {}

/// Completed flash-attack verification outcome.
#[derive(Debug, Clone, PartialEq)]
pub struct FlashAttackOutcome {
    pub receipt: FlashAttackReceipt,
    pub receipt_path: PathBuf,
    pub interrupted: Option<String>,
}

impl FlashAttackOutcome {
    #[must_use]
    pub fn all_passed(&self) -> bool {
        self.interrupted.is_none() && self.receipt.all_passed()
    }
}
