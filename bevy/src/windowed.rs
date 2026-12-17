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

#[cfg(test)]
mod tests;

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
use bevy::window::{ExitCondition, PresentMode, PrimaryWindow, WindowResolution};
use bevy::winit::WinitSettings;
use kit_bevy_host::{AdapterPolicy, AdapterReceipt, DEFAULT_FIXED_HZ};
use kit_viewport::{Scaling, Size, fit_scale};
use psiv_frame::{HEIGHT, WIDTH};

use crate::isolation::{IsolatedPaths, read_regular_non_symlink_bytes};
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

    fn at_title(&self) -> bool {
        !matches!(self, Self::Sandbox { field: true, .. })
    }

    fn load(
        &self,
        paths: &IsolatedPaths,
        seed: Option<&Path>,
    ) -> Result<PsivSessionResource, String> {
        let boot = BootConfig {
            pack_dir: paths.pack_dir().to_path_buf(),
            scratch_dir: paths.scratch_dir().to_path_buf(),
            start_at_title: self.at_title(),
            enable_battles: true,
            mount_battle_stage: true,
            attach_save_store: true,
            seed_slot_0: seed.map(Path::to_owned),
            display_path: DisplayPath::LivePlanes,
        };
        let resource = PsivSessionResource::load(&boot, paths)?;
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
    /// Initial integer window scale (`1..=8` multiple of `320x224`).
    pub window_scale: u8,
    /// GPU adapter selection and verification policy (`Auto` for desktop,
    /// `SoftwareVulkan` for deterministic Xvfb/lavapipe verification,
    /// or `PlatformFallback` for the platform software adapter).
    pub adapter: AdapterPolicy,
    /// Optional finite cap on presented `Update` frames before clean exit.
    pub max_frames: Option<NonZeroU64>,
    /// Optional finite cap on 60 Hz simulation steps before clean exit.
    pub max_steps: Option<NonZeroU64>,
}

impl WindowedConfig {
    /// Validates static configuration bounds before touching the filesystem or GPU.
    ///
    /// # Errors
    ///
    /// Returns an error if `window_scale` is outside `1..=8`.
    pub fn validate(&self) -> Result<(), String> {
        if !(MIN_WINDOW_SCALE..=MAX_WINDOW_SCALE).contains(&self.window_scale) {
            return Err(format!(
                "window scale {} out of range ({MIN_WINDOW_SCALE}..={MAX_WINDOW_SCALE})",
                self.window_scale
            ));
        }
        Ok(())
    }

    /// Finite verification bounds disable audio output so they never open a
    /// host audio device. Interactive runs install audio normally.
    fn installs_audio(&self) -> bool {
        self.max_frames.is_none() && self.max_steps.is_none()
    }
}

/// Reason why a windowed session exited.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowedExitReason {
    /// Primary window was closed (or interrupted via Ctrl+C).
    Closed,
    /// Explicit quit keyboard shortcut (`Ctrl+Q` or `Alt+F4`).
    QuitShortcut,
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
    pub sim_steps: u64,
    pub adapter: Option<AdapterReceipt>,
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
/// - Uses [`Scaling::Integer`] whenever the window is at least `320x224` so
///   every native pixel maps to an exact `k x k` physical pixel block, centered
///   inside pure black letterbox/pillarbox bars.
/// - Falls back to aspect-preserving [`Scaling::Fit`] clamped inside
///   `physical_size` if a window manager shrinks the window below `320x224` so
///   wgpu viewport bounds are never exceeded.
#[must_use]
pub fn compute_integer_viewport(physical_size: UVec2) -> Option<Viewport> {
    if physical_size.x == 0 || physical_size.y == 0 {
        return None;
    }
    let native_w = WIDTH as u32;
    let native_h = HEIGHT as u32;
    let window = Size::new(physical_size.x as f32, physical_size.y as f32);
    let reference = Size::new(native_w as f32, native_h as f32);

    let (vp_w, vp_h) = if physical_size.x >= native_w && physical_size.y >= native_h {
        let scale = (fit_scale(window, reference, Scaling::Integer) as u32).max(1);
        (
            (native_w * scale).min(physical_size.x),
            (native_h * scale).min(physical_size.y),
        )
    } else {
        let scale = fit_scale(window, reference, Scaling::Fit { min_scale: 1e-4 });
        let w = ((reference.width * scale).floor() as u32).clamp(1, physical_size.x);
        let h = ((reference.height * scale).floor() as u32).clamp(1, physical_size.y);
        (w, h)
    };

    let pos_x = (physical_size.x - vp_w) / 2;
    let pos_y = (physical_size.y - vp_h) / 2;
    Some(Viewport {
        physical_position: UVec2::new(pos_x, pos_y),
        physical_size: UVec2::new(vp_w, vp_h),
        depth: 0.0..1.0,
    })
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
    windows: Query<&Window, With<PrimaryWindow>>,
    mut cameras: Query<&mut Camera, With<LivePlanesCamera>>,
) {
    let Ok(window) = windows.single() else {
        return;
    };
    let Ok(mut camera) = cameras.single_mut() else {
        return;
    };
    let next = compute_integer_viewport(window.resolution.physical_size());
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

fn windowed_lifecycle_system(
    keys: Res<ButtonInput<KeyCode>>,
    state: Res<PsivSessionResource>,
    live: Res<LivePlanesResource>,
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

    if quit_shortcut_pressed(&keys) {
        runtime.record_clean_exit(WindowedExitReason::QuitShortcut, sim_steps);
        runtime.exit_sent = true;
        app_exit.write(AppExit::Success);
        return;
    }

    if runtime
        .max_frames
        .is_some_and(|limit| runtime.presented_frames >= limit.get())
    {
        runtime.record_clean_exit(WindowedExitReason::MaxFramesReached, sim_steps);
        runtime.exit_sent = true;
        app_exit.write(AppExit::Success);
        return;
    }

    if runtime
        .max_steps
        .is_some_and(|limit| sim_steps >= limit.get())
    {
        runtime.record_clean_exit(WindowedExitReason::MaxStepsReached, sim_steps);
        runtime.exit_sent = true;
        app_exit.write(AppExit::Success);
    }
}

/// Installs the windowed viewport, adapter-verification, error-exit, shortcut,
/// and finite-run systems into [`HostUpdateSet::Present`].
pub(crate) fn install_windowed_present_systems(app: &mut App, runtime: WindowedRuntimeState) {
    app.insert_resource(runtime);
    app.add_systems(
        Update,
        (
            sync_window_viewport_system,
            verify_windowed_adapter_system,
            windowed_lifecycle_system,
        )
            .chain()
            .in_set(HostUpdateSet::Present),
    );
}

/// Validates pack identity and isolation constraints and builds the windowed
/// Bevy 0.20.1 [`App`] sharing `PsivSessionResource`, `LivePlanes`,
/// `HostUpdateSet`, `step_session_system`, and `keymap::pad_from_keys`.
///
/// # Errors
///
/// Returns an error before any filesystem write or window creation if `config`
/// is invalid or the manifest does not match the requested start. Subsequent
/// isolation, session and display failures can leave a private scratch tree.
pub fn build_windowed_app(
    config: &WindowedConfig,
) -> Result<(App, IsolatedPaths, Arc<Mutex<WindowedOutcome>>), String> {
    config.validate()?;
    let pack_dir = config.start.pack_dir();
    config.start.validate_header(&PackHeader::read(pack_dir)?)?;

    let paths =
        IsolatedPaths::create_seeded(pack_dir, &config.scratch_dir, config.seed_slot_0.as_deref())?;

    let resource = config.start.load(&paths, config.seed_slot_0.as_deref())?;

    let (win_w, win_h) = window_pixel_size(config.window_scale);
    let primary_window = Window {
        title: config.start.window_title().to_owned(),
        resolution: WindowResolution::new(win_w, win_h),
        present_mode: PresentMode::AutoVsync,
        resizable: true,
        resize_constraints: WindowResizeConstraints {
            min_width: WIDTH as f32,
            min_height: HEIGHT as f32,
            ..default()
        },
        ..default()
    };

    let installs_audio = config.installs_audio();
    let mut app = build_display_app(resource, DisplayPath::LivePlanes, |app, _, _| {
        let mut plugins = DefaultPlugins
            .build()
            .disable::<LogPlugin>()
            .disable::<GilrsPlugin>()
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
        if !installs_audio {
            plugins = plugins.disable::<bevy::audio::AudioPlugin>();
        }
        app.add_plugins(plugins);
        app.insert_resource(ClearColor(Color::BLACK));
        app.insert_resource(Time::<Fixed>::from_hz(DEFAULT_FIXED_HZ));
        app.insert_resource(WinitSettings::continuous());
        Ok(())
    })?;
    install_session_schedules(&mut app, DisplayPath::LivePlanes);
    if installs_audio {
        crate::audio::install(&mut app)?;
    } else {
        crate::audio::validate(&app)?;
    }

    let outcome = Arc::new(Mutex::new(WindowedOutcome::default()));
    let runtime = WindowedRuntimeState::new(
        config.adapter,
        config.max_frames,
        config.max_steps,
        Arc::clone(&outcome),
    );
    install_windowed_present_systems(&mut app, runtime);

    Ok((app, paths, outcome))
}

/// Runs one opt-in windowed session until window
/// close, `Ctrl+Q`/`Alt+F4`, finite `--max-frames`/`--max-steps` completion, or
/// a fail-closed error, then verifies pack and seeded-save integrity on exit.
///
/// # Errors
///
/// Returns an error if validation, isolation, session/display boot, adapter
/// verification, runtime stepping/rendering, or post-run integrity checks fail.
pub fn run_windowed(config: WindowedConfig) -> Result<WindowedOutcome, String> {
    let (mut app, paths, outcome) = build_windowed_app(&config)?;
    let exit = app.run();
    paths.verify_all_untouched()?;

    let mut final_outcome = outcome
        .lock()
        .map(|guard| guard.clone())
        .unwrap_or_default();
    if let Some(err) = final_outcome.fatal_error.as_deref() {
        return Err(err.to_owned());
    }
    if exit.is_error() {
        return Err("windowed host exited with non-zero Bevy AppExit".to_owned());
    }
    if final_outcome.exit_reason.is_none() {
        final_outcome.exit_reason = Some(WindowedExitReason::Closed);
    }
    Ok(final_outcome)
}
