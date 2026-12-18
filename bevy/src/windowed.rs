//! Opt-in Bevy window for the sandbox or an explicit local runtime pack.
//!
//! The sandbox stays the default. Only an explicit runtime start accepts
//! the US extractor metadata. Both modes use fresh, private saves.
//!
//! - **Shared simulation and display**: reuses [`PsivSessionResource`],
//!   [`LivePlanesResource`], [`build_display_app`],
//!   [`install_session_schedules`], [`HostUpdateSet`], `step_session_system`,
//!   `keymap::pad_from_keys`, and [`IsolatedPaths`] without forking the
//!   simulation loop or duplicating rendering.
//! - **60 Hz fixed simulation independent from render**: configures
//!   `Time::<Fixed>::from_hz(DEFAULT_FIXED_HZ)` while render frames present the
//!   last good observed step whenever zero fixed ticks elapsed.
//! - **Nearest integer-scaled default**: computes the centered physical camera
//!   [`Viewport`] with `kit_viewport::fit_scale(..., Scaling::Integer)` over
//!   PSIV's native `320x224` surface and clears outer bars to pure black.
//! - **Fail-closed clear on error & explicit clean exit**: any step, live-plane
//!   sync, or adapter-policy error invalidates caches, clears all plane images,
//!   hides all sprites, and exits with `AppExit::error()`; window close,
//!   `Ctrl+Q`, `Alt+F4`, or finite `--max-frames`/`--max-steps` bounds emit
//!   `AppExit::Success` and verify pack/save isolation on exit.

mod mod_reload;
#[cfg(test)]
mod mod_tests;
pub(crate) mod mods;
pub mod presentation;
pub(crate) mod settings;
#[cfg(test)]
mod tests;

use mod_reload::WindowedModReloadContext;

pub use mods::WindowMods;
use mods::{PinnedModDir, PreparedWindowMods};
pub use presentation::{
    DisplayPresentationCamera, DisplayPresentationSettings, DisplayPresentationState,
    DisplayPresentationUniform, PRESENTATION_CAMERA_ORDER, PRESENTATION_RENDER_LAYER,
    SceneRenderTarget, install_windowed_presentation,
};
pub use settings::{
    SettingsState, WindowStepControl, WindowViewportPolicy, compute_window_viewport,
    preview_default_settings,
};

use std::fmt;
use std::num::NonZeroU64;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use bevy::camera::Viewport;
use bevy::gilrs::GilrsPlugin;
use bevy::log::LogPlugin;
use bevy::prelude::*;
use bevy::render::RenderPlugin;
use bevy::render::pipelined_rendering::PipelinedRenderingPlugin;
use bevy::render::renderer::RenderAdapterInfo;
use bevy::window::{ExitCondition, PrimaryWindow};
use bevy::winit::WinitSettings;
use kit_bevy_host::{AdapterPolicy, AdapterReceipt, DEFAULT_FIXED_HZ};
use psiv_data::{AspectMode, PlayerSettings, ScalingMode};
use psiv_frame::display::PresentationStyle;
use psiv_frame::{HEIGHT, WIDTH};

use crate::isolation::{IsolatedPaths, read_regular_non_symlink_bytes};
use crate::keymap::InputBindings;
use crate::live_planes::{LivePlanesCamera, LivePlanesResource, clear_live_planes_on_error};
use crate::session_host::{
    BootConfig, DisplayPath, HostUpdateSet, PsivSessionResource, build_display_app,
    install_session_schedules,
};

/// Required `manifest.json` `"generator"` value for the zero-ROM MIT sandbox.
pub const SANDBOX_GENERATOR: &str = "psiv_pack.sandbox";

/// Required `manifest.json` `"rom.sha256"` value for zero-ROM synthetic packs.
pub const ZERO_ROM_SHA256: &str =
    "0000000000000000000000000000000000000000000000000000000000000000";

/// Minimum supported initial integer window scale (`320x224`).
pub const MIN_WINDOW_SCALE: u8 = 1;

/// Default initial integer window scale (`3x` -> `960x672`).
pub const DEFAULT_WINDOW_SCALE: u8 = 3;

/// Maximum supported initial integer window scale (`2560x1792`).
pub const MAX_WINDOW_SCALE: u8 = 8;

/// How the window starts. A local runtime pack always goes through the title
/// sequence, including the ordinary slot selection for CONTINUE.
#[derive(Debug, Clone)]
pub enum WindowStart {
    /// Zero-ROM preview. The sandbox alone permits direct field boot.
    Sandbox {
        /// Directory containing the synthetic pack.
        pack_dir: PathBuf,
        /// Skip the title and enter SandboxTown.
        field: bool,
    },
    /// A locally extracted, unmodified US pack.
    Runtime(PathBuf),
}

impl WindowStart {
    fn pack_dir(&self) -> &Path {
        match self {
            Self::Sandbox { pack_dir, .. } | Self::Runtime(pack_dir) => pack_dir,
        }
    }

    fn validate_header(&self, header: &PackHeader) -> Result<(), String> {
        match self {
            Self::Sandbox { .. } => header.require_sandbox(),
            Self::Runtime(_) => header.require_runtime(),
        }
    }

    pub(crate) fn validate_loaded_pack_header(
        &self,
        resource: &PsivSessionResource,
        paths: &IsolatedPaths,
    ) -> Result<(), String> {
        if resource.pack().has_total_conversion() {
            self.validate_header(&PackHeader::read(paths.pack_dir())?)
        } else {
            let mounted = resource.session().runtime().data().manifest();
            self.validate_header(&PackHeader::from(mounted))
        }
    }

    fn at_title(&self) -> bool {
        !matches!(self, Self::Sandbox { field: true, .. })
    }

    /// Boot with an already-resolved overlay (used by [`build_windowed_session`]).
    fn boot_config(&self, paths: &IsolatedPaths, seed: Option<&Path>) -> BootConfig {
        BootConfig {
            pack_dir: paths.pack_dir().to_path_buf(),
            scratch_dir: paths.scratch_dir().to_path_buf(),
            start_at_title: self.at_title(),
            enable_battles: true,
            mount_battle_stage: true,
            attach_save_store: true,
            seed_slot_0: seed.map(Path::to_owned),
            display_path: DisplayPath::LivePlanes,
        }
    }

    #[cfg(test)]
    fn load(
        &self,
        paths: &IsolatedPaths,
        seed: Option<&Path>,
    ) -> Result<PsivSessionResource, String> {
        let resource = PsivSessionResource::load(&self.boot_config(paths, seed), paths)?;
        let mounted = resource.session().runtime().data().manifest();
        self.validate_header(&PackHeader::from(mounted))?;
        Ok(resource)
    }

    fn window_title(&self) -> &'static str {
        match self {
            Self::Sandbox { .. } => "PSIV Sandbox (Bevy Windowed Preview)",
            Self::Runtime(_) => "PSIV (Bevy Windowed Preview)",
        }
    }
}

/// Read the identity fields before claiming scratch space. After loading,
/// apply the same check to the manifest the session actually received.
#[derive(serde::Deserialize)]
struct PackHeader {
    generator: Option<String>,
    format_version: Option<u32>,
    rom: psiv_data::RomInfo,
}

impl From<&psiv_data::Manifest> for PackHeader {
    fn from(manifest: &psiv_data::Manifest) -> Self {
        Self {
            generator: manifest.generator.clone(),
            format_version: Some(manifest.format_version),
            rom: manifest.rom.clone(),
        }
    }
}

impl PackHeader {
    fn read(pack: &Path) -> Result<Self, String> {
        if pack.as_os_str().is_empty() {
            return Err("an explicit pack directory is required".into());
        }
        let path = pack.join(psiv_pack::MANIFEST_NAME);
        let bytes = read_regular_non_symlink_bytes(&path, "pack manifest")?;
        serde_json::from_slice(&bytes)
            .map_err(|e| format!("cannot parse pack manifest {}: {e}", path.display()))
    }

    fn require_sandbox(&self) -> Result<(), String> {
        if self.generator.as_deref() != Some(SANDBOX_GENERATOR) {
            return Err(format!(
                "--pack requires sandbox generator {SANDBOX_GENERATOR:?}"
            ));
        }
        if self.rom.size_bytes != 0 || self.rom.sha256.as_str() != ZERO_ROM_SHA256 {
            return Err("--pack requires zero-ROM sandbox metadata".into());
        }
        Ok(())
    }

    fn require_runtime(&self) -> Result<(), String> {
        use psiv_pack::rom::{EXPECTED_SHA256, RETAIL_ROM_BYTES};

        if self.generator.as_deref() != Some(psiv_pack::RETAIL_GENERATOR) {
            return Err("--runtime-pack requires the psiv-pack generator".into());
        }
        if self.format_version != Some(psiv_data::PACK_FORMAT_VERSION) {
            return Err("--runtime-pack has an unsupported format_version".into());
        }
        if self.rom.sha256.as_str() != EXPECTED_SHA256 {
            return Err("--runtime-pack rom.sha256 does not match the US cartridge".into());
        }
        if self.rom.size_bytes != RETAIL_ROM_BYTES {
            return Err("--runtime-pack rom.size_bytes does not match the US cartridge".into());
        }
        Ok(())
    }
}

/// Explicit configuration for launching one isolated windowed session.
#[derive(Debug, Clone)]
pub struct WindowedConfig {
    /// Pack selection and entry point.
    pub start: WindowStart,
    /// Fresh non-existent scratch directory outside the pack (saves live under
    /// `<scratch>/saves`).
    pub scratch_dir: PathBuf,
    /// Optional read-only source `.sram` file copied into `<scratch>/saves/slot_1.sram`.
    pub seed_slot_0: Option<PathBuf>,
    /// Optional initial integer window scale (`1..=8` multiple of `320x224`),
    /// overriding `settings.graphics.window_scale` (defaults to `3`).
    pub window_scale: Option<u8>,
    /// Optional explicit `settings.json` path (ambient settings are never read).
    pub settings_file: Option<PathBuf>,
    /// Optional explicit read-only mod overlays (`--mod` or `--mods-dir`; ambient mods are never read).
    pub mods: WindowMods,
    /// GPU adapter selection and verification policy (`Auto` for desktop,
    /// `SoftwareVulkan` for deterministic Xvfb/lavapipe verification,
    /// or `PlatformFallback` for the platform software adapter).
    pub adapter: AdapterPolicy,
    /// Optional finite cap on presented `Update` frames before clean exit.
    pub max_frames: Option<NonZeroU64>,
    /// Optional finite cap on 60 Hz simulation steps before clean exit.
    pub max_steps: Option<NonZeroU64>,
    /// Start directly with an initial shell overlay opened for preview/verification.
    pub initial_overlay: crate::shell::ShellInitialOverlay,
}

impl WindowedConfig {
    /// Validates static configuration bounds before touching the filesystem or GPU.
    ///
    /// # Errors
    ///
    /// Returns an error if `window_scale` is outside `1..=8` or explicit mod paths are empty.
    pub fn validate(&self) -> Result<(), String> {
        if let Some(scale) = self.window_scale
            && !(MIN_WINDOW_SCALE..=MAX_WINDOW_SCALE).contains(&scale)
        {
            return Err(format!(
                "window scale {scale} out of range ({MIN_WINDOW_SCALE}..={MAX_WINDOW_SCALE})"
            ));
        }
        match &self.mods {
            WindowMods::None => {}
            WindowMods::Paths(paths) => {
                if paths.is_empty() || paths.iter().any(|p| p.as_os_str().is_empty()) {
                    return Err("--mod requires a non-empty directory path".to_owned());
                }
            }
            WindowMods::Folder(dir) => {
                if dir.as_os_str().is_empty() {
                    return Err("--mods-dir requires a non-empty directory path".to_owned());
                }
            }
        }
        if self.initial_overlay != crate::shell::ShellInitialOverlay::None
            && self.max_steps.is_some()
            && self.max_frames.is_none()
        {
            let flag = match self.initial_overlay {
                crate::shell::ShellInitialOverlay::None => unreachable!(),
                crate::shell::ShellInitialOverlay::Pause => "--open-pause-drawer",
                crate::shell::ShellInitialOverlay::Options => "--open-options",
                crate::shell::ShellInitialOverlay::Mods => "--open-mods",
            };
            return Err(format!(
                "{flag} pauses simulation steps; use --max-frames for bounded verification"
            ));
        }
        Ok(())
    }

    /// Finite verification bounds disable host audio and gamepad hardware
    /// plugins; interactive runs enable both normally.
    pub(crate) fn is_interactive(&self) -> bool {
        self.max_frames.is_none() && self.max_steps.is_none()
    }

    /// Finite verification bounds disable audio output so they never open a
    /// host audio device. Interactive runs install audio normally.
    #[cfg(test)]
    fn installs_audio(&self) -> bool {
        self.is_interactive()
    }
}

/// Reason why a windowed session exited.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowedExitReason {
    /// Primary window was closed (or interrupted via Ctrl+C).
    Closed,
    /// Explicit quit keyboard shortcut (`Ctrl+Q` or `Alt+F4`).
    QuitShortcut,
    /// User confirmed Quit to Desktop from the shell Pause drawer.
    ShellQuit,
    /// Reached configured `--max-frames` limit.
    MaxFramesReached,
    /// Reached configured `--max-steps` limit.
    MaxStepsReached,
    /// Failed closed on a session, live-planes, or adapter-policy error.
    Error,
}

impl WindowedExitReason {
    /// Canonical lowercase label for CLI output and diagnostics.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Closed => "closed",
            Self::QuitShortcut => "quit-shortcut",
            Self::ShellQuit => "shell-quit",
            Self::MaxFramesReached => "max-frames",
            Self::MaxStepsReached => "max-steps",
            Self::Error => "error",
        }
    }
}

impl fmt::Display for WindowedExitReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Observable summary recorded across a windowed run.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WindowedOutcome {
    pub exit_reason: Option<WindowedExitReason>,
    pub presented_frames: u64,
    pub shell_drawer_frames: u64,
    pub shell_options_frames: u64,
    pub shell_mods_frames: u64,
    pub sim_steps: u64,
    pub adapter: Option<AdapterReceipt>,
    pub active_mods: Vec<String>,
    pub save_dir: Option<PathBuf>,
    pub settings_load_notice: Option<String>,
    pub fatal_error: Option<String>,
}

/// ECS resource tracking windowed adapter verification, finite exit bounds,
/// and shared outcome reporting.
#[derive(Resource)]
pub(crate) struct WindowedRuntimeState {
    adapter_policy: AdapterPolicy,
    adapter_checked: bool,
    max_frames: Option<NonZeroU64>,
    max_steps: Option<NonZeroU64>,
    presented_frames: u64,
    exit_sent: bool,
    outcome: Arc<Mutex<WindowedOutcome>>,
}

impl WindowedRuntimeState {
    pub(crate) fn new(
        adapter_policy: AdapterPolicy,
        max_frames: Option<NonZeroU64>,
        max_steps: Option<NonZeroU64>,
        outcome: Arc<Mutex<WindowedOutcome>>,
    ) -> Self {
        Self {
            adapter_policy,
            adapter_checked: false,
            max_frames,
            max_steps,
            presented_frames: 0,
            exit_sent: false,
            outcome,
        }
    }

    fn record_adapter(&self, receipt: AdapterReceipt) {
        if let Ok(mut guard) = self.outcome.lock() {
            guard.adapter = Some(receipt);
        }
    }

    fn sync_progress(&self, sim_steps: u64) {
        if let Ok(mut guard) = self.outcome.lock() {
            guard.presented_frames = self.presented_frames;
            guard.sim_steps = sim_steps;
        }
    }

    fn record_shell_drawer_frame(&self) {
        if let Ok(mut guard) = self.outcome.lock() {
            guard.shell_drawer_frames = guard.shell_drawer_frames.saturating_add(1);
        }
    }

    fn record_shell_options_frame(&self) {
        if let Ok(mut guard) = self.outcome.lock() {
            guard.shell_options_frames = guard.shell_options_frames.saturating_add(1);
        }
    }

    fn record_shell_mods_frame(&self) {
        if let Ok(mut guard) = self.outcome.lock() {
            guard.shell_mods_frames = guard.shell_mods_frames.saturating_add(1);
        }
    }

    fn record_clean_exit(&self, reason: WindowedExitReason, sim_steps: u64) {
        if let Ok(mut guard) = self.outcome.lock() {
            guard.presented_frames = self.presented_frames;
            guard.sim_steps = sim_steps;
            guard.exit_reason = Some(reason);
        }
    }

    fn record_error(&self, sim_steps: u64, err: String) {
        if let Ok(mut guard) = self.outcome.lock() {
            guard.presented_frames = self.presented_frames;
            guard.sim_steps = sim_steps;
            guard.exit_reason = Some(WindowedExitReason::Error);
            if guard.fatal_error.is_none() {
                guard.fatal_error = Some(err);
            }
        }
    }
}

/// Verifies that `pack_dir` is a zero-ROM MIT synthetic sandbox pack
/// (`manifest.json` with `generator == "psiv_pack.sandbox"`, `rom.size_bytes == 0`,
/// and `rom.sha256 == ZERO_ROM_SHA256`), refusing retail packs or private assets
/// before any scratch directory, GPU device, or window is created.
///
/// # Errors
///
/// Returns an error if `pack_dir` cannot be opened, `manifest.json` is missing,
/// a symlink, unreadable, or invalid JSON, or any synthetic-sandbox marker fails.
pub fn validate_sandbox_pack(pack_dir: &Path) -> Result<(), String> {
    PackHeader::read(pack_dir)?.require_sandbox()
}

/// Computes initial windowed physical pixel dimensions `(width, height)` as an
/// exact integer multiple (`1..=8`) of PSIV's native `320x224` raster.
#[must_use]
pub const fn window_pixel_size(scale: u8) -> (u32, u32) {
    let clamped = if scale < MIN_WINDOW_SCALE {
        MIN_WINDOW_SCALE
    } else if scale > MAX_WINDOW_SCALE {
        MAX_WINDOW_SCALE
    } else {
        scale
    };
    let factor = clamped as u32;
    (WIDTH as u32 * factor, HEIGHT as u32 * factor)
}

/// Computes the centered nearest integer-scaled physical [`Viewport`] inside
/// `physical_size` for PSIV's native `320x224` surface using `kit_viewport`.
///
/// - Returns `None` when the window has zero extent (e.g. minimized).
/// - Uses [`ScalingMode::Integer`] whenever the window is at least `320x224` so
///   every native pixel maps to an exact `k x k` physical pixel block, centered
///   inside pure black letterbox/pillarbox bars.
/// - Falls back to aspect-preserving [`ScalingMode::Fit`] clamped inside
///   `physical_size` if a window manager shrinks the window below `320x224` so
///   wgpu viewport bounds are never exceeded.
#[must_use]
pub fn compute_integer_viewport(physical_size: UVec2) -> Option<Viewport> {
    compute_window_viewport(
        physical_size,
        AspectMode::SquarePixels,
        ScalingMode::Integer,
    )
}

/// Returns `true` when an explicit clean-exit keyboard shortcut (`Ctrl+Q` or
/// `Alt+F4`) was just pressed. Bare `Escape` is intentionally reserved for
/// PSIV's `Button::Cancel` binding in [`crate::keymap::BINDINGS`].
#[must_use]
pub fn quit_shortcut_pressed(keys: &ButtonInput<KeyCode>) -> bool {
    let ctrl = keys.pressed(KeyCode::ControlLeft) || keys.pressed(KeyCode::ControlRight);
    let alt = keys.pressed(KeyCode::AltLeft) || keys.pressed(KeyCode::AltRight);
    (ctrl && keys.just_pressed(KeyCode::KeyQ)) || (alt && keys.just_pressed(KeyCode::F4))
}

fn viewport_matches(current: Option<&Viewport>, next: Option<&Viewport>) -> bool {
    match (current, next) {
        (None, None) => true,
        (Some(a), Some(b)) => {
            a.physical_position == b.physical_position
                && a.physical_size == b.physical_size
                && a.depth == b.depth
        }
        _ => false,
    }
}

fn sync_window_viewport_system(
    presentation: Option<Res<DisplayPresentationState>>,
    windows: Query<&Window, With<PrimaryWindow>>,
    mut cameras: Query<&mut Camera, With<LivePlanesCamera>>,
    policy: Option<Res<WindowViewportPolicy>>,
) {
    if presentation.is_some() {
        return;
    }
    let Ok(window) = windows.single() else {
        return;
    };
    let Ok(mut camera) = cameras.single_mut() else {
        return;
    };
    let policy = policy.as_deref().copied().unwrap_or_default();
    let next = compute_window_viewport(
        window.resolution.physical_size(),
        policy.aspect,
        policy.scaling,
    );
    if !viewport_matches(camera.viewport.as_ref(), next.as_ref()) {
        camera.viewport = next;
    }
}

pub(crate) fn check_adapter_receipt(world: &mut World, receipt: AdapterReceipt) {
    let policy = {
        let mut runtime = world.resource_mut::<WindowedRuntimeState>();
        if runtime.adapter_checked {
            return;
        }
        runtime.adapter_checked = true;
        runtime.record_adapter(receipt.clone());
        runtime.adapter_policy
    };
    if let Err(err) = receipt.verify(policy) {
        clear_live_planes_on_error(world, err.to_string());
    }
}

fn verify_windowed_adapter_system(world: &mut World) {
    if world.resource::<WindowedRuntimeState>().adapter_checked {
        return;
    }
    let Some(adapter_info) = world.get_resource::<RenderAdapterInfo>() else {
        return;
    };
    let receipt = AdapterReceipt::from_adapter_info(adapter_info);
    check_adapter_receipt(world, receipt);
}

pub(crate) fn flush_settings_on_exit(host: &str, settings: &mut SettingsState) {
    if let psiv_shell::settings_store::SaveOutcome::Failed(err) = settings.save_if_dirty() {
        eprintln!("{host}: failed to flush settings on exit: {err}");
    }
}

fn finish_windowed_exit(
    settings_state: Option<&mut SettingsState>,
    runtime: &mut WindowedRuntimeState,
    reason: WindowedExitReason,
    sim_steps: u64,
    app_exit: &mut MessageWriter<AppExit>,
) {
    if let Some(settings) = settings_state {
        flush_settings_on_exit("psiv-bevy-window", settings);
    }
    runtime.record_clean_exit(reason, sim_steps);
    runtime.exit_sent = true;
    app_exit.write(AppExit::Success);
}

#[derive(bevy::ecs::system::SystemParam)]
struct LifecycleShellTargets<'w> {
    shell: Option<ResMut<'w, crate::shell::ShellState>>,
    options: Option<ResMut<'w, crate::shell::OptionsState>>,
    mods: Option<ResMut<'w, crate::shell::ModsState>>,
    settings_state: Option<ResMut<'w, SettingsState>>,
}

fn windowed_lifecycle_system(
    keys: Res<ButtonInput<KeyCode>>,
    state: Res<PsivSessionResource>,
    live: Res<LivePlanesResource>,
    mut shell_targets: LifecycleShellTargets<'_>,
    mut runtime: ResMut<WindowedRuntimeState>,
    mut app_exit: MessageWriter<AppExit>,
) {
    if runtime.exit_sent {
        return;
    }

    let sim_steps = state.clock().steps;
    if let Some(err) = state
        .latched_step_error()
        .or_else(|| state.last_render_error())
        .or_else(|| live.last_error())
    {
        runtime.record_error(sim_steps, err.to_owned());
        runtime.exit_sent = true;
        app_exit.write(AppExit::error());
        return;
    }

    runtime.presented_frames = runtime.presented_frames.saturating_add(1);
    runtime.sync_progress(sim_steps);

    if let Some(options) = shell_targets.options.as_deref_mut()
        && options.is_visible()
    {
        options.record_options_frame();
        runtime.record_shell_options_frame();
    }

    if let Some(mods) = shell_targets.mods.as_deref_mut()
        && mods.is_visible()
    {
        mods.record_mods_frame();
        runtime.record_shell_mods_frame();
    }

    if let Some(shell) = shell_targets.shell.as_deref_mut() {
        if shell.pause_drawer_visible() {
            shell.record_drawer_frame();
            runtime.record_shell_drawer_frame();
        }
        if shell.take_pending_quit() {
            finish_windowed_exit(
                shell_targets.settings_state.as_deref_mut(),
                &mut runtime,
                WindowedExitReason::ShellQuit,
                sim_steps,
                &mut app_exit,
            );
            return;
        }
    }

    if quit_shortcut_pressed(&keys) {
        finish_windowed_exit(
            shell_targets.settings_state.as_deref_mut(),
            &mut runtime,
            WindowedExitReason::QuitShortcut,
            sim_steps,
            &mut app_exit,
        );
        return;
    }

    if runtime
        .max_frames
        .is_some_and(|limit| runtime.presented_frames >= limit.get())
    {
        finish_windowed_exit(
            shell_targets.settings_state.as_deref_mut(),
            &mut runtime,
            WindowedExitReason::MaxFramesReached,
            sim_steps,
            &mut app_exit,
        );
        return;
    }

    if runtime
        .max_steps
        .is_some_and(|limit| sim_steps >= limit.get())
    {
        finish_windowed_exit(
            shell_targets.settings_state.as_deref_mut(),
            &mut runtime,
            WindowedExitReason::MaxStepsReached,
            sim_steps,
            &mut app_exit,
        );
    }
}

/// Ordering stages inside [`HostUpdateSet::Present`] so adapter verification
/// finishes before presentation uniform sync (which applies `neutral` on fatal
/// error) and before lifecycle shutdown.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum WindowedPresentSet {
    Verify,
    SyncPresentation,
    Lifecycle,
}

/// Installs the windowed viewport, adapter-verification, error-exit, shortcut,
/// and finite-run systems into [`HostUpdateSet::Present`].
pub(crate) fn install_windowed_present_systems(app: &mut App, runtime: WindowedRuntimeState) {
    app.insert_resource(runtime);
    app.configure_sets(
        Update,
        (
            WindowedPresentSet::Verify,
            WindowedPresentSet::SyncPresentation,
            WindowedPresentSet::Lifecycle,
        )
            .chain()
            .in_set(HostUpdateSet::Present),
    );
    app.add_systems(
        Update,
        (
            (sync_window_viewport_system, verify_windowed_adapter_system)
                .chain()
                .in_set(WindowedPresentSet::Verify),
            windowed_lifecycle_system.in_set(WindowedPresentSet::Lifecycle),
        ),
    );
}

pub(crate) fn apply_window_settings_to_session(
    resource: &mut PsivSessionResource,
    settings: &PlayerSettings,
) {
    let mut render_options = resource.render_options();
    render_options.style = PresentationStyle::for_host(settings.graphics.reduce_flashes, false);
    resource.set_render_options(render_options);
    resource.apply_gameplay_settings(&settings.gameplay);
}

pub(crate) fn install_window_policies(
    app: &mut App,
    settings_state: SettingsState,
    max_steps: Option<NonZeroU64>,
) {
    let settings = settings_state.settings().clone();
    app.insert_resource(InputBindings::from_settings(&settings.input));
    app.insert_resource(WindowStepControl::from_settings(
        &settings.gameplay,
        max_steps,
    ));
    app.insert_resource(WindowViewportPolicy {
        aspect: settings.graphics.aspect_mode,
        scaling: settings.graphics.scaling_mode,
    });
    app.insert_resource(settings::LiveSettingsSync::new(settings));
    app.insert_resource(settings_state);
    app.add_systems(
        Update,
        settings::sync_live_settings_system.in_set(HostUpdateSet::SyncSettings),
    );
}

struct BuiltWindowedSession {
    app: App,
    paths: IsolatedPaths,
    pinned_mods: Vec<PinnedModDir>,
    outcome: Arc<Mutex<WindowedOutcome>>,
}

fn build_windowed_session(config: &WindowedConfig) -> Result<BuiltWindowedSession, String> {
    config.validate()?;
    let pack_dir = config.start.pack_dir();
    config.start.validate_header(&PackHeader::read(pack_dir)?)?;
    let prepared_mods = PreparedWindowMods::prepare(pack_dir, &config.mods, &config.scratch_dir)?;

    if let Some(settings_path) = config.settings_file.as_deref() {
        settings::validate_settings_path_boundaries(
            settings_path,
            pack_dir,
            &prepared_mods,
            &config.scratch_dir,
        )?;
    }

    // Verify scratch freshness and optional seed input before SettingsState::open_for_window
    // can quarantine a damaged explicit settings file to `.damaged`.
    let pack_mount = kit_io::MountedDir::open(pack_dir)
        .map_err(|e| format!("cannot open pack directory {}: {e}", pack_dir.display()))?;
    kit_io::fresh_dir_path(&config.scratch_dir, std::slice::from_ref(&pack_mount)).map_err(
        |e| {
            format!(
                "cannot use scratch directory {} with mounted pack: {e}",
                config.scratch_dir.display()
            )
        },
    )?;
    if let Some(seed_path) = config.seed_slot_0.as_deref() {
        let _ = crate::isolation::read_regular_non_symlink_bytes(seed_path, "seed slot")?;
    }

    let settings_state = settings::SettingsState::open_for_window(
        config.settings_file.as_deref(),
        prepared_mods.migration_scan(),
        prepared_mods.settings_mod_policy(),
    )?;
    let effective = settings_state.settings().clone();
    let effective_mods = settings_state.mods().clone();
    let settings_load_notice = settings_state.load_notice();
    let resolved_mods = prepared_mods.resolve(pack_dir, &effective_mods)?;

    let paths = IsolatedPaths::create_seeded_for_overlay(
        pack_dir,
        &config.scratch_dir,
        config.seed_slot_0.as_deref(),
        &resolved_mods.overlay,
    )?;
    for pin in &resolved_mods.pinned_dirs {
        pin.reject_scratch_overlap(paths.scratch_dir())?;
    }

    let mut resource = PsivSessionResource::load_overlay(
        &config
            .start
            .boot_config(&paths, config.seed_slot_0.as_deref()),
        &paths,
        resolved_mods.overlay,
        resolved_mods.validated,
    )?;
    config
        .start
        .validate_loaded_pack_header(&resource, &paths)?;
    apply_window_settings_to_session(&mut resource, &effective);

    let primary_window = settings::primary_window_from_settings(
        config.start.window_title().to_owned(),
        &effective.graphics,
        config.window_scale,
    );

    let interactive = config.is_interactive();
    let mut app = build_display_app(resource, DisplayPath::LivePlanes, |app, _, _| {
        let mut plugins = DefaultPlugins
            .build()
            .disable::<LogPlugin>()
            .disable::<PipelinedRenderingPlugin>()
            .set(WindowPlugin {
                primary_window: Some(primary_window),
                exit_condition: ExitCondition::OnPrimaryClosed,
                close_when_requested: true,
                ..default()
            })
            .set(RenderPlugin {
                render_creation: config.adapter.wgpu_settings().into(),
                synchronous_pipeline_compilation: true,
                ..default()
            });
        if !interactive {
            plugins = plugins.disable::<GilrsPlugin>();
            plugins = plugins.disable::<bevy::audio::AudioPlugin>();
        }
        app.add_plugins(plugins);
        app.insert_resource(ClearColor(Color::BLACK));
        app.insert_resource(Time::<Fixed>::from_hz(DEFAULT_FIXED_HZ));
        app.insert_resource(WinitSettings::continuous());
        Ok(())
    })?;
    install_session_schedules(&mut app, DisplayPath::LivePlanes);
    let mod_title_state = psiv_shell::mod_ui::ModTitleState::from_store(
        resolved_mods.source.clone(),
        paths.pack_dir(),
        app.world().resource::<PsivSessionResource>().pack(),
        settings_state.store(),
    )
    .with_saves(Some(paths.save_dir().to_path_buf()), None);
    install_window_policies(&mut app, settings_state, config.max_steps);
    presentation::install_windowed_presentation(&mut app, &effective.graphics, false)?;
    crate::shell::install_shell(
        &mut app,
        effective.clone(),
        config.initial_overlay,
        Some(mod_title_state),
    );
    crate::shell::install_screenshot_capture(
        &mut app,
        paths.scratch_dir().join("screenshots"),
        false,
    );
    if interactive {
        crate::audio::install(&mut app, effective.audio.clone())?;
    } else {
        crate::audio::validate(&app)?;
    }

    let outcome = Arc::new(Mutex::new(WindowedOutcome {
        active_mods: resolved_mods.active_mod_ids,
        save_dir: Some(paths.save_dir().to_path_buf()),
        settings_load_notice,
        ..WindowedOutcome::default()
    }));
    app.insert_resource(WindowedModReloadContext::new(
        config.start.clone(),
        paths.clone(),
        resolved_mods.source,
        Arc::clone(&outcome),
    ));
    app.add_systems(
        Update,
        mod_reload::apply_mod_reload_system
            .after(settings::sync_live_settings_system)
            .in_set(HostUpdateSet::SyncSettings),
    );
    let runtime = WindowedRuntimeState::new(
        config.adapter,
        config.max_frames,
        config.max_steps,
        Arc::clone(&outcome),
    );
    install_windowed_present_systems(&mut app, runtime);

    Ok(BuiltWindowedSession {
        app,
        paths,
        pinned_mods: resolved_mods.pinned_dirs,
        outcome,
    })
}

/// Validates pack identity, optional explicit `--settings`, and isolation
/// constraints and builds the windowed Bevy 0.20.1 [`App`] sharing
/// `PsivSessionResource`, `LivePlanes`, `HostUpdateSet`, `step_session_system`,
/// and `InputBindings`.
///
/// # Errors
///
/// Returns an error before any filesystem write or window creation if `config`,
/// explicit `--settings`, or the manifest is invalid. Subsequent isolation,
/// session and display failures can leave a private scratch tree.
pub fn build_windowed_app(
    config: &WindowedConfig,
) -> Result<(App, IsolatedPaths, Arc<Mutex<WindowedOutcome>>), String> {
    let built = build_windowed_session(config)?;
    Ok((built.app, built.paths, built.outcome))
}

/// Runs one opt-in windowed session until window
/// close, `Ctrl+Q`/`Alt+F4`, finite `--max-frames`/`--max-steps` completion, or
/// a fail-closed error, flushes any dirty explicit settings on clean exit, and
/// verifies pack, mod, and seeded-save integrity on exit.
///
/// # Errors
///
/// Returns an error if validation, isolation, session/display boot, adapter
/// verification, runtime stepping/rendering, or post-run integrity checks fail.
pub fn run_windowed(config: WindowedConfig) -> Result<WindowedOutcome, String> {
    let mut built = build_windowed_session(&config)?;
    let exit = built.app.run();
    built.paths.verify_all_untouched()?;
    for pin in built.pinned_mods {
        pin.verify_untouched()?;
    }

    let mut final_outcome = built
        .outcome
        .lock()
        .map(|guard| guard.clone())
        .unwrap_or_default();
    if let Some(err) = final_outcome.fatal_error.as_deref() {
        return Err(err.to_owned());
    }
    if exit.is_error() {
        return Err("windowed host exited with non-zero Bevy AppExit".to_owned());
    }
    if let Some(mut settings) = built.app.world_mut().get_resource_mut::<SettingsState>() {
        flush_settings_on_exit("psiv-bevy-window", &mut settings);
    }
    if final_outcome.exit_reason.is_none() {
        final_outcome.exit_reason = Some(WindowedExitReason::Closed);
    }
    Ok(final_outcome)
}
