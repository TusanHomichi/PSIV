//! Scheduled and event captures on the live GPU planes use PSIV's shared
//! [`LaunchSelectors`], [`psiv_frame::harness::boot_session`],
//! [`psiv_frame::harness::HarnessStepper`], and
//! [`psiv_frame::harness::PendingCapture`].
//!
//! No game logic, artwork, or strict software backfilling lives here:
//! - all inputs (`--receipt`, `PSIV_SETTINGS` absence, `PSIV_RUNTIME_PACK`,
//!   `PSIV_SAVE_DIR`, `PSIV_DEBUG_SHOT_SCHEDULE`, and every scheduled `shot` /
//!   `state` output) are validated before any filesystem side effect or GPU
//!   initialization;
//! - every capture runs strictly on `DisplayPath::LivePlanes` over a verified
//!   [`kit_bevy_host::AdapterPolicy::SoftwareVulkan`] adapter, with strict
//!   `Renderer` disabled;
//! - intermediate ticks use [`HarnessStepper`] without rendering. Scheduled
//!   captures share one pre-input readback per tick. Ending probes request a
//!   readback after the frame that completes each observed phase. The meeting
//!   observes state before the tick that draws its deferred screenshot.
//! - every artifact and the signature JSON receipt are published atomically
//!   without replacing existing files, and the receipt is published only after
//!   every scheduled capture succeeds.

mod battle;
mod ending;
mod event;
mod meeting;
mod runner;
mod seed;
#[cfg(test)]
mod tests;
mod validate;

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use kit_bevy_host::AdapterReceipt;
use psiv_frame::harness::{LaunchSelectors, ShotSchedule};

use crate::isolation::FreshFileTarget;

pub use battle::run_battle_capture_from_env;
pub use ending::run_ending_capture_from_env;
pub use meeting::run_meeting_rika_from_env;
pub use runner::{run_scheduled_capture, run_scheduled_capture_from_env};

pub use psiv_data::capture::{
    BEVY_BACKEND_NAME as CAPTURE_BACKEND, BEVY_LIVE_PLANES_PATH as CAPTURE_PATH,
    CaptureEntryReceipt,
};

/// Scheduled output with the actual adapter used for readback.
pub type CaptureReceipt = psiv_data::capture::CaptureReceipt<AdapterReceipt>;

/// One validated schedule entry whose output paths are guaranteed to be fresh,
/// unique, non-symlink direct children of the receipt parent directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedCaptureEntry {
    pub tick: u64,
    pub raw_shot: String,
    pub shot: PathBuf,
    pub raw_state: Option<String>,
    pub state: Option<PathBuf>,
}

/// Fully validated capture request produced before any filesystem write or GPU
/// initialization.
#[derive(Debug, Clone)]
pub struct CapturePlan {
    pub receipt_path: PathBuf,
    pub receipt_parent: PathBuf,
    pub pack_dir: PathBuf,
    pub save_dir: PathBuf,
    pub schedule_path: PathBuf,
    pub selectors: LaunchSelectors,
    pub schedule: ShotSchedule,
    pub entries: Vec<PlannedCaptureEntry>,
    pub max_tick: u64,
    seed: Option<seed::CaptureSeed>,
    battle: Option<battle::BattleTape>,
    mounted: crate::isolation::MountedPack,
    receipt_target: FreshFileTarget,
    shot_lookup: BTreeMap<String, FreshFileTarget>,
    state_lookup: BTreeMap<String, FreshFileTarget>,
}

impl CapturePlan {
    /// Validates `--receipt PATH` and environment inputs before any filesystem
    /// write or GPU initialization.
    ///
    /// # Errors
    ///
    /// Returns an error if `PSIV_SETTINGS` is present, any required env var is
    /// missing or invalid, `PSIV_RUNTIME_PACK` or the receipt parent is a
    /// filesystem root, `PSIV_SAVE_DIR` is not a pre-created empty private
    /// direct child of the receipt parent, the schedule fails parsing, names
    /// `tick == 0`, or is unsorted (non-monotonic), or any path violates
    /// isolation (pack/save/schedule/receipt overlap, symlink or symlink
    /// ancestor, lexical aliasing, existing output, duplicate output, or write
    /// outside the receipt parent).
    pub fn prepare<F>(receipt_path: &Path, env_lookup: F) -> Result<Self, String>
    where
        F: FnMut(&str) -> Option<OsString>,
    {
        validate::prepare_plan(receipt_path, env_lookup)
    }

    /// Validated schedule entries matching `tick` in schedule order.
    pub fn entries_at(&self, tick: u64) -> impl Iterator<Item = &PlannedCaptureEntry> {
        self.entries.iter().filter(move |entry| entry.tick == tick)
    }

    /// Validated receipt target for atomic non-replacing publication.
    pub(crate) fn receipt_target(&self) -> &FreshFileTarget {
        &self.receipt_target
    }

    /// Resolves a raw scheduled shot path from [`psiv_frame::harness::PendingCapture`]
    /// to its validated canonical direct-child [`FreshFileTarget`].
    pub(crate) fn resolve_shot_target(&self, raw: &str) -> Result<&FreshFileTarget, String> {
        self.shot_lookup
            .get(raw)
            .ok_or_else(|| format!("unvalidated shot output path: {raw:?}"))
    }

    /// Resolves a raw scheduled state path from [`psiv_frame::harness::PendingCapture`]
    /// to its validated canonical direct-child [`FreshFileTarget`].
    pub(crate) fn resolve_state_target(&self, raw: &str) -> Result<&FreshFileTarget, String> {
        self.state_lookup
            .get(raw)
            .ok_or_else(|| format!("unvalidated state output path: {raw:?}"))
    }
}
