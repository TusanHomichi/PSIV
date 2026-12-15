//! Native Ending presentation verifiers (`psiv-native-verify ending <staff|credits>`, `#887`).
//!
//! Replaces the Python orchestration in `tools/ending_verify.py` and the two
//! thin entry points (`tools/verify_ending_staff.py` and
//! `tools/verify_ending_credits.py`) in safe Rust while reusing the existing
//! [`crate::ending_staff::STAFF`] and [`crate::ending_credits::CREDITS`] plans,
//! [`crate::certification`] display lease / oracle / compare / lock / provenance
//! primitives, [`crate::godot`] resolution, [`crate::run_root`] isolation, and
//! [`crate::tape::runner`] process-group supervision.

use std::fmt;

use serde_json::Value;

pub mod cli;
pub mod orchestrate;
pub mod runner;

pub use crate::ending_shared::{ENDING_PATCHES, Ending, Frame};
pub use cli::{ENDING_USAGE, EndingAction, EndingArgs, parse_ending_args};
pub use orchestrate::run_ending;
pub use runner::{
    EndingError, EndingOutcome, EndingRunConfig, build_ending_env, build_ending_godot_command,
    default_receipt_dir, run_ending_scene, run_ending_with_plan,
};

/// Default wall-clock budget in seconds for the native Ending scene run
/// (matching `NATIVE_TIMEOUT_S = 1200` in `tools/ending_verify.py`).
pub const DEFAULT_NATIVE_TIMEOUT_SECS: u64 = 1_200;

/// Which Ending presentation verifier to run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EndingScene {
    /// Ending staff roll palette fade and clear (`tools/verify_ending_staff.py`).
    Staff,
    /// Ending credits three-stage scroll, column scroll, ramp and tone rise
    /// (`tools/verify_ending_credits.py`).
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

    /// Environment variable naming the output directory for the native driver.
    #[must_use]
    pub const fn output_env(self) -> &'static str {
        match self {
            Self::Staff => crate::ending_staff::STAFF.output_env,
            Self::Credits => crate::ending_credits::CREDITS.output_env,
        }
    }

    /// Tick Godot quits at, past the scene's last observation.
    #[must_use]
    pub const fn quit_after(self) -> u64 {
        match self {
            Self::Staff => crate::ending_staff::STAFF.quit_after,
            Self::Credits => crate::ending_credits::CREDITS.quit_after,
        }
    }

    /// Repository-relative path to the Godot SceneTree driver script.
    #[must_use]
    pub const fn driver(self) -> &'static str {
        match self {
            Self::Staff => crate::ending_staff::STAFF.driver,
            Self::Credits => crate::ending_credits::CREDITS.driver,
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
