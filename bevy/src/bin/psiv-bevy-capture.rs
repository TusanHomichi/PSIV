//! Standalone scheduled live-planes GPU capture host binary for PSIV
//! certification.
//!
//! CLI contract: `--receipt PATH [--ending staff|credits | --scene meeting-rika]`. Runtime and save
//! configuration is consumed from the sanitized environment (`PSIV_RUNTIME_PACK`,
//! `PSIV_SAVE_DIR`, `PSIV_DEBUG_SHOT_SCHEDULE`, and `PSIV_DEBUG_*` selectors),
//! refusing `PSIV_SETTINGS`, symlinks, overlaps, duplicate outputs, or writes
//! outside the receipt parent before any side effects.

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, ValueEnum};
use psiv_bevy_preview::capture::{
    run_ending_capture_from_env, run_meeting_rika_from_env, run_scheduled_capture_from_env,
};
use psiv_frame::harness::EndingProbe;

#[derive(Clone, Copy, ValueEnum)]
enum Ending {
    Staff,
    Credits,
}

#[derive(Clone, Copy, ValueEnum)]
enum Scene {
    MeetingRika,
}

#[derive(Parser)]
#[command(
    name = "psiv-bevy-capture",
    about = "Live-planes GPU capture host for PSIV certification"
)]
struct Cli {
    /// Fresh non-existent receipt JSON path; all scheduled outputs and
    /// PSIV_SAVE_DIR must be direct children of this file's parent directory.
    #[arg(long, value_name = "PATH")]
    receipt: PathBuf,
    /// Capture completed ending phases instead of a pre-step shot schedule.
    #[arg(long, value_enum)]
    ending: Option<Ending>,
    /// Observe the isolated scene on every completed tick.
    #[arg(long, value_enum, conflicts_with = "ending")]
    scene: Option<Scene>,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let result = match (cli.scene, cli.ending) {
        (Some(Scene::MeetingRika), None) => run_meeting_rika_from_env(&cli.receipt),
        (Some(_), Some(_)) => unreachable!("clap rejects two capture modes"),
        (None, None) => run_scheduled_capture_from_env(&cli.receipt),
        (None, Some(Ending::Staff)) => {
            run_ending_capture_from_env(&cli.receipt, EndingProbe::staff())
        }
        (None, Some(Ending::Credits)) => {
            run_ending_capture_from_env(&cli.receipt, EndingProbe::credits())
        }
    };
    match result {
        Ok(_) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}
