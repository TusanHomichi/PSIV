//! Native campaign route verifier (`psiv-native-verify route`, `#887`).
//!
//! Ports `tools/verify_native_route.py` into safe Rust by directly sharing
//! [`crate::tape`], [`crate::run_root`], [`crate::godot`],
//! [`crate::native_rss`], and [`crate::certification`] with zero duplicated
//! cadence, verdict, snapshot, evidence, file-list, or command logic.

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
    ContinueProbesOutcome, ProbeCutter, ProbeReplayOutcome, RouteReplayOutcome, RouteRunConfig,
    continue_probe_with_hooks, run_continue_probes, run_continue_probes_with_hooks,
    verify_route_replay, verify_route_replay_with_runner,
};
