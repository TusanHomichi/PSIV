//! Native campaign route verifier (`psiv-native-verify route`, `#887`).
//!
//! The command and the Python entry point use [`crate::tape`] for each replay.
//! A continuous run checks chapter boundaries in order. CONTINUE probes
//! each load a fresh process with the same pinned pack and replay backend.
//! The library functions returning Godot receipts require the Godot backend.
//! Use the route command to select the CPU replay host.

mod bevy;
pub mod chapters;
pub mod cli;
pub mod orchestrate;
pub mod runner;

pub use chapters::{
    ChapterReceipt, ChapterRecord, ContinueProbeResult, ContinueSummary, LoadedRun,
    RECEIPT_VERSION, ReachedChapterDetail, RouteError, RouteSummary, chapter_receipts,
    checkpoint_list, fnv1a64, load_chapters, summary_table,
};
pub use cli::{DEFAULT_ROUTE_TIMEOUT_SECS, ROUTE_USAGE, RouteAction, RouteArgs, parse_route_args};
pub use orchestrate::run_route;
pub use runner::{
    ContinueProbesOutcome, ProbeCutter, RouteReplayOutcome, RouteRunConfig,
    continue_probe_with_hooks, run_continue_probes, run_continue_probes_with_hooks,
    verify_route_replay, verify_route_replay_with_runner,
};
