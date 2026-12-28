//! Desktop PSIV launcher binary (`psiv-bevy`) with OS user-data / portable
//! path discovery, first-run `PackSetup` ROM builder, Sandbox launcher, and
//! startup `ModErrorScreen` recovery.

use std::num::NonZeroU64;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use kit_bevy_host::AdapterPolicy;
use psiv_bevy_preview::launcher::mods_cli::{ModsCliArgs, run_mods_cli};
use psiv_bevy_preview::launcher::{
    LauncherConfig, LauncherEnv, LauncherMode, run_launcher, run_self_check_cli,
};
use psiv_bevy_preview::windowed::WindowedExitReason;

#[derive(Subcommand)]
enum LauncherCommand {
    /// Inspect, validate, or scaffold PSIV mods (with Naga WGSL validation).
    Mods(ModsCliArgs),
}

#[derive(Parser)]
#[command(
    name = "psiv-bevy",
    about = "PSIV Bevy desktop runtime and first-run ROM setup launcher"
)]
struct Cli {
    #[command(subcommand)]
    command: Option<LauncherCommand>,

    /// Optional US Genesis ROM file to build immediately if no pack is present.
    #[arg(value_name = "ROM")]
    rom: Option<PathBuf>,

    /// Explicit pack directory overriding OS/portable runtime-pack discovery.
    #[arg(long, value_name = "DIR", conflicts_with_all = ["runtime_pack", "sandbox"])]
    pack: Option<PathBuf>,

    /// Explicit retail runtime pack directory.
    #[arg(long, value_name = "DIR", conflicts_with_all = ["pack", "sandbox"])]
    runtime_pack: Option<PathBuf>,

    /// Prepare and launch the MIT zero-ROM starter pack.
    #[arg(long, conflicts_with_all = ["pack", "runtime_pack", "open_setup"])]
    sandbox: bool,

    /// Portable data root overriding PSIV_DATA_DIR and OS per-user folders.
    #[arg(long, value_name = "DIR")]
    data_dir: Option<PathBuf>,

    /// Explicit save directory overriding PSIV_SAVE_DIR and default placement.
    #[arg(long, value_name = "DIR")]
    save_dir: Option<PathBuf>,

    /// Explicit settings.json file overriding PSIV_SETTINGS and <data_root>/settings.json.
    #[arg(long, value_name = "FILE")]
    settings: Option<PathBuf>,

    /// Initial integer window scale (1..=8 multiple of 320x224).
    #[arg(long, value_parser = clap::value_parser!(u8).range(1..=8))]
    scale: Option<u8>,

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

    /// Force the first-run PackSetup overlay open on startup.
    #[arg(long, conflicts_with = "sandbox")]
    open_setup: bool,

    /// Run headless startup/pack/simulation/settings/saves/audio self-check and exit.
    #[arg(long)]
    self_check: bool,

    /// Enable event-driven mod hot reload (F5 reload, F6 auto-reload toggle).
    #[arg(long)]
    dev: bool,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    if let Some(LauncherCommand::Mods(mods_args)) = cli.command {
        return run_mods_cli(mods_args);
    }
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

    let config = LauncherConfig {
        cli_rom: cli.rom,
        pack_override: cli.pack.or(cli.runtime_pack),
        sandbox: cli.sandbox,
        data_dir_override: cli.data_dir,
        save_dir_override: cli.save_dir,
        settings_override: cli.settings,
        window_scale: cli.scale,
        adapter,
        max_frames: cli.max_frames,
        max_steps: cli.max_steps,
        open_setup: cli.open_setup,
        dev: cli.dev,
        env: LauncherEnv::from_process(),
    };

    if cli.self_check {
        let code = run_self_check_cli(&config);
        return ExitCode::from(u8::try_from(code).unwrap_or(1));
    }

    match run_launcher(config) {
        Ok(outcome) => {
            let reason = outcome.exit_reason.unwrap_or(WindowedExitReason::Closed);
            let mode = outcome.mode.unwrap_or(LauncherMode::PackSetup);
            let mods_part = if outcome.active_mods.is_empty() {
                String::new()
            } else {
                format!(" mods={}", outcome.active_mods.join(","))
            };
            match &outcome.adapter {
                Some(adapter) => println!(
                    "launcher-exit reason={reason} mode={mode} frames={} setup_frames={} mod_error_frames={} steps={} adapter={} backend={} device_type={}{} data_root={}",
                    outcome.presented_frames,
                    outcome.setup_frames,
                    outcome.mod_error_frames,
                    outcome.sim_steps,
                    adapter.name,
                    adapter.backend,
                    adapter.device_type,
                    mods_part,
                    outcome.data_root.display(),
                ),
                None => println!(
                    "launcher-exit reason={reason} mode={mode} frames={} setup_frames={} mod_error_frames={} steps={}{} data_root={}",
                    outcome.presented_frames,
                    outcome.setup_frames,
                    outcome.mod_error_frames,
                    outcome.sim_steps,
                    mods_part,
                    outcome.data_root.display(),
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
