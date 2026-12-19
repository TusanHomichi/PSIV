//! Native campaign route verifier (`psiv-native-verify route`, `#887`).
//!
//! Runs continuous route replays and `--continue-probes` on the headless Bevy
//! host (`psiv-bevy-tape`).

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
pub use runner::ProbeCutter;
