//! Opt-in windowed Bevy 0.20.1 binary for PSIV's zero-ROM MIT synthetic
//! sandbox pack.
//!
//! Never reads `PSIV_RUNTIME_PACK`, `PSIV_SAVE_DIR`, or `PSIV_SETTINGS`:
//! requires a fresh `--scratch` directory outside `--pack` (creating private
//! `<scratch>/saves` via `IsolatedPaths`), refuses any non-sandbox or non-zero
//! ROM pack before window or GPU initialization, runs 60 Hz fixed simulation
//! over shared `PsivSessionResource`/`LivePlanes`, defaults to nearest integer
//! scaling, clears on error, and exits cleanly on window close, `Ctrl+Q`,
//! `Alt+F4`, or finite `--max-frames`/`--max-steps` bounds.

use std::num::NonZeroU64;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use kit_bevy_host::AdapterPolicy;
use psiv_bevy_preview::controls::default_sandbox_pack;
use psiv_bevy_preview::windowed::{
    DEFAULT_WINDOW_SCALE, WindowedConfig, WindowedExitReason, run_windowed,
};

#[derive(Parser)]
#[command(
    name = "psiv-bevy-window",
    about = "Opt-in windowed Bevy 0.20.1 synthetic sandbox host for PSIV (zero-ROM MIT sandbox only)"
)]
struct Cli {
    /// Explicit path to a zero-ROM MIT synthetic sandbox pack directory.
    #[arg(long, default_value_os_t = default_sandbox_pack())]
    pack: PathBuf,

    /// Fresh non-existent scratch directory outside --pack (isolated saves live under <scratch>/saves).
    #[arg(long)]
    scratch: PathBuf,

    /// Initial integer window scale (1..=8 multiple of 320x224; default 3 -> 960x672).
    #[arg(
        long,
        default_value_t = DEFAULT_WINDOW_SCALE,
        value_parser = clap::value_parser!(u8).range(1..=8)
    )]
    scale: u8,

    /// Boot directly onto SandboxTown field instead of Title.
    #[arg(long)]
    field: bool,

    /// Optional read-only source save file copied into <scratch>/saves/slot_1.sram.
    #[arg(long)]
    seed_slot_0: Option<PathBuf>,

    /// Require a software Vulkan CPU adapter (e.g. Mesa lavapipe under Xvfb).
    #[arg(long)]
    software_vulkan: bool,

    /// Require DX12 WARP on Windows or a Vulkan CPU adapter on Linux.
    #[cfg(any(target_os = "linux", windows))]
    #[arg(long, conflicts_with = "software_vulkan")]
    platform_fallback: bool,

    /// Cleanly exit after presenting at least N frames (for finite verification runs).
    #[arg(long)]
    max_frames: Option<NonZeroU64>,

    /// Cleanly exit after reaching at least N 60 Hz simulation steps.
    #[arg(long)]
    max_steps: Option<NonZeroU64>,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let scratch_display = cli.scratch.display().to_string();
    let adapter = if cli.software_vulkan {
        AdapterPolicy::SoftwareVulkan
    } else {
        AdapterPolicy::Auto
    };
    #[cfg(any(target_os = "linux", windows))]
    let adapter = if cli.platform_fallback {
        AdapterPolicy::PlatformFallback
    } else {
        adapter
    };
    let config = WindowedConfig {
        pack_dir: cli.pack,
        scratch_dir: cli.scratch,
        start_at_title: !cli.field,
        seed_slot_0: cli.seed_slot_0,
        window_scale: cli.scale,
        adapter,
        max_frames: cli.max_frames,
        max_steps: cli.max_steps,
    };

    match run_windowed(config) {
        Ok(outcome) => {
            let reason = outcome.exit_reason.unwrap_or(WindowedExitReason::Closed);
            match &outcome.adapter {
                Some(adapter) => println!(
                    "windowed-exit reason={reason} frames={} steps={} adapter={} backend={} device_type={} scratch={scratch_display}",
                    outcome.presented_frames,
                    outcome.sim_steps,
                    adapter.name,
                    adapter.backend,
                    adapter.device_type,
                ),
                None => println!(
                    "windowed-exit reason={reason} frames={} steps={} scratch={scratch_display}",
                    outcome.presented_frames, outcome.sim_steps,
                ),
            }
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}
