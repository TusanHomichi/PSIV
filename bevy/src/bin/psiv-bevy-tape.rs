//! Standalone scheduled Bevy tape replay host binary.
//!
//! CLI contract: ONLY `--request ABS_JSON --out ABS_EXISTING_EMPTY_PRIVATE_DIR`.
//! Pack and isolated save directories come from `PSIV_RUNTIME_PACK` and
//! `PSIV_SAVE_DIR` (separate empty `0700` directory); `PSIV_SETTINGS` must be
//! absent. Publishes per-checkpoint `checkpoint-{index}.sram`,
//! `slot_1.snapshot.sram`, and strict portable `native.json`
//! (`psiv_data::tape_replay::TapeReplayReport`) atomically without replacing
//! existing files. Only requested screenshots initialize a GPU display.

use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use psiv_bevy_preview::tape::run_tape_replay_from_env;

#[derive(Debug, Parser)]
#[command(
    name = "psiv-bevy-tape",
    about = "Replay a tape with optional live-plane observations"
)]
struct Cli {
    /// Absolute path to the JSON TapeReplayRequest file.
    #[arg(long, value_name = "ABS_JSON")]
    request: PathBuf,

    /// Absolute path to a pre-created empty private (0700) output directory.
    #[arg(long, value_name = "ABS_EXISTING_EMPTY_PRIVATE_DIR")]
    out: PathBuf,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run_tape_replay_from_env(&cli.request, &cli.out) {
        Ok(_) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use clap::Parser;

    use super::Cli;

    #[test]
    fn parses_request_and_out_flags_only() {
        let cli = Cli::try_parse_from([
            "psiv-bevy-tape",
            "--request",
            "/tmp/req.json",
            "--out",
            "/tmp/out",
        ])
        .expect("valid CLI arguments");
        assert_eq!(cli.request, Path::new("/tmp/req.json"));
        assert_eq!(cli.out, Path::new("/tmp/out"));

        assert!(Cli::try_parse_from(["psiv-bevy-tape", "--request", "/tmp/req.json"]).is_err());
        assert!(Cli::try_parse_from(["psiv-bevy-tape", "--out", "/tmp/out"]).is_err());
        assert!(
            Cli::try_parse_from([
                "psiv-bevy-tape",
                "--request",
                "/tmp/req.json",
                "--out",
                "/tmp/out",
                "--rss-every",
                "10",
            ])
            .is_err()
        );
    }
}
