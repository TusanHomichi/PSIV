//! Native Ending presentation verifiers (`psiv-native-verify ending <staff|credits>`, `#887`).
//!
//! Both scenes run on the headless Bevy live-planes host (`psiv-bevy-capture`)
//! using the shared certification pipeline for reservations, oracle
//! regeneration, and comparison.

use std::fmt;

use serde_json::Value;

mod bevy;
pub mod cli;
pub mod orchestrate;
pub mod runner;

pub use crate::ending_shared::{ENDING_PATCHES, Ending, Frame};
pub use cli::{ENDING_USAGE, EndingAction, EndingArgs, parse_ending_args};
pub use orchestrate::run_ending;
pub use runner::{
    EndingError, EndingOutcome, EndingRunConfig, default_receipt_dir, run_ending_scene,
    run_ending_with_plan,
};

/// Default wall-clock budget in seconds for the native ending scene.
pub const DEFAULT_NATIVE_TIMEOUT_SECS: u64 = 1_200;

/// Which Ending presentation verifier to run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EndingScene {
    /// Ending staff roll palette fade and clear.
    Staff,
    /// Ending credits three-stage scroll, column scroll, ramp and tone rise.
    Credits,
}

impl EndingScene {
    /// Parse `"staff"` or `"credits"`.
    pub fn parse(text: &str) -> Result<Self, String> {
        match text {
            "staff" => Ok(Self::Staff),
            "credits" => Ok(Self::Credits),
            other => Err(format!(
                "unknown ending scene {other:?}; expected `staff` or `credits`"
            )),
        }
    }

    /// Canonical CLI scene token (`"staff"` or `"credits"`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Staff => crate::ending_staff::STAFF.kind,
            Self::Credits => crate::ending_credits::CREDITS.kind,
        }
    }

    /// JSON bridge operation name (`"ending-staff"` or `"ending-credits"`).
    #[must_use]
    pub const fn operation(self) -> &'static str {
        match self {
            Self::Staff => "ending-staff",
            Self::Credits => "ending-credits",
        }
    }

    /// JSON plan for capturing and comparing the reference frames.
    #[must_use]
    pub fn plan_json(self) -> Value {
        match self {
            Self::Staff => crate::ending_staff::STAFF.plan(),
            Self::Credits => crate::ending_credits::CREDITS.plan(),
        }
    }
}

impl fmt::Display for EndingScene {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}
