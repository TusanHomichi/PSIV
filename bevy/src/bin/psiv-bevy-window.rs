//! Windowed PSIV preview. Defaults to the synthetic sandbox. The only way
//! to select an extracted pack is the explicit `--runtime-pack` option.
//! Neither mode reads ambient pack, save or settings paths. Both require
//! a fresh scratch directory and run the same 60 Hz session and live planes.

use std::num::NonZeroU64;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use kit_bevy_host::AdapterPolicy;
use psiv_bevy_preview::controls::default_sandbox_pack;
use psiv_bevy_preview::shell::ShellInitialOverlay;
use psiv_bevy_preview::windowed::{
    WindowMods, WindowStart, WindowedConfig, WindowedExitReason, run_windowed,
};

#[derive(Parser)]
#[command(
    name = "psiv-bevy-window",
    about = "PSIV windowed Bevy preview with isolated saves"
)]
struct Cli {
    /// Zero-ROM sandbox (defaults to the bundled sandbox).
    #[arg(long)]
    pack: Option<PathBuf>,

    /// Boot a local US runtime pack at the title screen.
    #[arg(long, conflicts_with_all = ["pack", "field"])]
    runtime_pack: Option<PathBuf>,

    /// Fresh non-existent scratch directory outside the pack (isolated saves live under <scratch>/saves).
    #[arg(long)]
    scratch: PathBuf,

    /// Initial integer window scale (1..=8 multiple of 320x224; overrides settings.graphics.window_scale, defaults to 3).
    #[arg(
        long,
        value_parser = clap::value_parser!(u8).range(1..=8)
    )]
    scale: Option<u8>,

    /// Explicit settings.json file managed through kit-settings::Store
    /// (ambient settings are never read; no-op runs leave files untouched).
    #[arg(long)]
    settings: Option<PathBuf>,

    /// Explicit read-only mod overlay directory, enabled in order (repeatable; ambient PSIV_MODS is never read).
    #[arg(long = "mod", value_name = "DIR", conflicts_with = "mods_dir")]
    mod_paths: Vec<PathBuf>,

    /// Explicit read-only mods directory scanned for overlays controlled by --settings (ambient mods/ is never read).
    #[arg(long, value_name = "DIR", conflicts_with = "mod_paths")]
    mods_dir: Option<PathBuf>,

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

    /// Open the shell Pause / System drawer immediately at startup.
    #[arg(long)]
    open_pause_drawer: bool,

    /// Open the shell four-tab Options overlay immediately at startup.
    #[arg(long, conflicts_with_all = ["open_pause_drawer", "open_mods"])]
    open_options: bool,

    /// Open the shell Installed Mods overlay immediately at startup.
    #[arg(long, conflicts_with_all = ["open_pause_drawer", "open_options"])]
    open_mods: bool,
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
    let start = match cli.runtime_pack {
        Some(path) => WindowStart::Runtime(path),
        None => WindowStart::Sandbox {
            pack_dir: cli.pack.unwrap_or_else(default_sandbox_pack),
            field: cli.field,
        },
    };
    let mods = if !cli.mod_paths.is_empty() {
        WindowMods::Paths(cli.mod_paths)
    } else if let Some(dir) = cli.mods_dir {
        WindowMods::Folder(dir)
    } else {
        WindowMods::None
    };
    let initial_overlay = if cli.open_pause_drawer {
        ShellInitialOverlay::Pause
    } else if cli.open_options {
        ShellInitialOverlay::Options
    } else if cli.open_mods {
        ShellInitialOverlay::Mods
    } else {
        ShellInitialOverlay::None
    };
    let config = WindowedConfig {
        start,
        scratch_dir: cli.scratch,
        seed_slot_0: cli.seed_slot_0,
        window_scale: cli.scale,
        settings_file: cli.settings,
        mods,
        adapter,
        max_frames: cli.max_frames,
        max_steps: cli.max_steps,
        initial_overlay,
    };

    match run_windowed(config) {
        Ok(outcome) => {
            let reason = outcome.exit_reason.unwrap_or(WindowedExitReason::Closed);
            let mods_part = if outcome.active_mods.is_empty() {
                String::new()
            } else {
                format!(" mods={}", outcome.active_mods.join(","))
            };
            let drawer_part = if outcome.shell_drawer_frames > 0 {
                format!(" shell_drawer_frames={}", outcome.shell_drawer_frames)
            } else {
                String::new()
            };
            let options_part = if outcome.shell_options_frames > 0 {
                format!(" shell_options_frames={}", outcome.shell_options_frames)
            } else {
                String::new()
            };
            let mods_shell_part = if outcome.shell_mods_frames > 0 {
                format!(" shell_mods_frames={}", outcome.shell_mods_frames)
            } else {
                String::new()
            };
            match &outcome.adapter {
                Some(adapter) => println!(
                    "windowed-exit reason={reason} frames={} steps={} adapter={} backend={} device_type={}{mods_part}{drawer_part}{options_part}{mods_shell_part} scratch={scratch_display}",
                    outcome.presented_frames,
                    outcome.sim_steps,
                    adapter.name,
                    adapter.backend,
                    adapter.device_type,
                ),
                None => println!(
                    "windowed-exit reason={reason} frames={} steps={}{mods_part}{drawer_part}{options_part}{mods_shell_part} scratch={scratch_display}",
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
