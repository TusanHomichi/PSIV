//! Standalone scheduled live-planes GPU capture host binary for PSIV
//! certification.
//!
//! CLI contract: ONLY `--receipt PATH`. All runtime/schedule/save/debug
//! configuration is consumed from the sanitized environment (`PSIV_RUNTIME_PACK`,
//! `PSIV_SAVE_DIR`, `PSIV_DEBUG_SHOT_SCHEDULE`, and `PSIV_DEBUG_*` selectors),
//! refusing `PSIV_SETTINGS`, symlinks, overlaps, duplicate outputs, or writes
//! outside the receipt parent before any side effects.

use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use psiv_bevy_preview::capture::run_scheduled_capture_from_env;

#[derive(Parser)]
#[command(
    name = "psiv-bevy-capture",
    about = "Scheduled live-planes GPU capture host for PSIV certification"
)]
struct Cli {
    /// Fresh non-existent receipt JSON path; all scheduled outputs and
    /// PSIV_SAVE_DIR must be direct children of this file's parent directory.
    #[arg(long, value_name = "PATH")]
    receipt: PathBuf,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run_scheduled_capture_from_env(&cli.receipt) {
        Ok(_) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}
