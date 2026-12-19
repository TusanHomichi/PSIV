//! Best-effort lock diagnostics and wait reporting; never part of a lock's
//! granting policy.
//!
//! A kernel lock-table or `/proc` read can stall under load. Discovery runs
//! asynchronously in [`Snapshot`] on an injectable [`HolderObserver`] so
//! callers format completed observations or report them as pending without
//! delaying kernel grants or duplicating owner-lookup / procfs code.
//!
//! Two distinct reporting channels are modeled:
//! - **Native human output** ([`NativeChannel`], [`wait_line`], [`still_line`],
//!   [`gate_wait_line`], [`gate_refusal_line`], [`bounded_output`],
//!   [`BoundedWriter`]): heavy-lock waits write to `stderr`, gate waits and
//!   `status` censuses write to `stdout`, and bounded publication protects
//!   callers against both wedged observers and blocked output sinks.
//! - **Job-runner wait notices** ([`RunnerWait`], [`RUNNER_WAIT_ENV`]): a
//!   best-effort flocked file in `PROJ_WAIT_DIR` containing a path-free label
//!   for the duration of an active wait.

mod bounded;
mod channels;
mod format;
mod observer;
mod snapshot;

#[cfg(test)]
mod tests;

use std::time::Duration;

/// Default refresh period for background holder observations.
pub const DEFAULT_REFRESH_INTERVAL: Duration = Duration::from_secs(60);

/// Default interval between periodic `still waiting` lines.
pub const DEFAULT_WAIT_REPORT_INTERVAL: Duration = Duration::from_secs(60);

/// Default deadline for `psiv-gate lock status` diagnostic output.
pub const DEFAULT_STATUS_TIMEOUT: Duration = Duration::from_secs(1);

/// Default deadline for bounded diagnostic output writes.
pub const DEFAULT_WRITE_TIMEOUT: Duration = Duration::from_secs(1);

/// Maximum character length of a holder command line shown in wait lines.
pub const DEFAULT_COMMAND_CHARS: usize = 160;

/// Environment variable naming a job runner's wait directory (`PROJ_WAIT_DIR`).
pub const RUNNER_WAIT_ENV: &str = "PROJ_WAIT_DIR";

/// Explicit notice printed when `status` exceeds its diagnostic deadline.
pub const STATUS_PENDING_NOTICE: &str =
    "heavy lock status: holder diagnostics pending (scan still running)";

/// Path-free runner wait label used while a gate waits for its lock.
pub const GATE_LOCK_RUNNER_LABEL: &str = "PSIV's gate lock, while another gate runs";

pub use bounded::{
    BoundedOutputStatus, BoundedWriter, WriteStatus, bounded_output, bounded_output_to_writer,
};
pub use channels::{
    GateWaitReporter, HeavyWaitReporter, NativeChannel, RunnerWait, RunnerWaitOps,
    SystemRunnerWaitOps, is_runner_wait_env,
};
pub use format::{
    QueueSummary, WaitRank, format_duration, gate_refusal_line, gate_wait_line,
    heavy_lock_runner_label, still_line, wait_line, waiter_description,
};
pub use observer::{
    HolderObservation, HolderObserver, LockOwner, OwnerReadPolicy, ProcessMetadata, format_cmdline,
    normalize_mode, normalize_mode_bytes, observe_holders, observe_holders_excluding,
};
pub use snapshot::Snapshot;
