//! Persisted `settings.json` management via `psiv_shell::settings_store::SettingsStore`,
//! pre-open boundary overlap checks, live runtime settings sync, viewport policy,
//! primary window configuration, and desktop stepping policy for `psiv-bevy-window`.

#[cfg(test)]
mod tests;

use std::fs;
use std::io::ErrorKind;
use std::num::NonZeroU64;
use std::path::{Component, Path, PathBuf};

use bevy::camera::Viewport;
use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use bevy::window::{
    MonitorSelection, PresentMode, PrimaryWindow, Window, WindowMode as BevyWindowMode,
    WindowPosition, WindowResizeConstraints, WindowResolution,
};
use kit_io::MountedDir;
use psiv_data::mods::MigrationScan;
use psiv_data::{
    AspectMode, GameplaySettings, GraphicsSettings, ModSettings, PlayerSettings, PsivSettings,
    ScalingMode, WindowMode,
};
use psiv_frame::viewport::{BASE_HEIGHT, BASE_WIDTH, ViewportInput, compute_viewport};
use psiv_frame::{HEIGHT, WIDTH};
use psiv_shell::settings_store::{SaveOutcome, SettingsLocation, SettingsStore};

use super::mods::PreparedWindowMods;
use super::{DEFAULT_WINDOW_SCALE, apply_window_settings_to_session, window_pixel_size};
use crate::isolation::paths_overlap;
use crate::keymap::InputBindings;
use crate::session_host::PsivSessionResource;

const MAX_SYMLINK_HOPS: usize = 32;

/// Preview defaults used when `--settings` is omitted: `PlayerSettings::default()`
/// with the historical `3x` `SquarePixels` + `Integer` windowed preview geometry.
#[must_use]
pub fn preview_default_settings() -> PlayerSettings {
    let mut settings = PlayerSettings::default();
    settings.graphics.aspect_mode = AspectMode::SquarePixels;
    settings.graphics.scaling_mode = ScalingMode::Integer;
    settings.graphics.window_scale = DEFAULT_WINDOW_SCALE;
    settings
}

/// How enabled `mods.entries` in `--settings` interact with CLI mod flags.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SettingsModPolicy {
    /// Reject enabled `mods.entries` unless `--mods-dir` was provided.
    RefuseEnabled,
    /// Reject enabled `mods.entries` when explicit `--mod` paths were supplied.
    RefuseEnabledConflictWithExplicitPaths,
    /// Permit `mods.entries` when `--mods-dir` drives overlay selection and order.
    AllowEntries,
}

fn resolve_ancestor_path(path: &Path) -> Result<PathBuf, String> {
    let mut probe = if path.is_absolute() {
        PathBuf::new()
    } else {
        let cwd = std::env::current_dir()
            .map_err(|e| format!("cannot resolve working directory: {e}"))?;
        fs::canonicalize(&cwd).map_err(|e| {
            format!(
                "cannot canonicalize working directory {}: {e}",
                cwd.display()
            )
        })?
    };
    let mut missing = false;
    for comp in path.components() {
        match comp {
            Component::Prefix(_) | Component::RootDir => {
                probe.push(comp.as_os_str());
                missing = false;
            }
            Component::CurDir => {}
            Component::ParentDir => {
                probe.pop();
                if missing && let Ok(canonical) = fs::canonicalize(&probe) {
                    probe = canonical;
                    missing = false;
                }
            }
            Component::Normal(part) => {
                probe.push(part);
                if !missing {
                    match fs::canonicalize(&probe) {
                        Ok(canonical) => probe = canonical,
                        Err(e) if e.kind() == ErrorKind::NotFound => missing = true,
                        Err(e) => return Err(format!("cannot inspect {}: {e}", path.display())),
                    }
                }
            }
        }
    }
    Ok(probe)
}

fn collect_settings_path_candidates(path: &Path) -> Result<Vec<PathBuf>, String> {
    let raw = path.as_os_str();
    if raw.is_empty() {
        return Err("an explicit settings file path is required".to_owned());
    }
    if raw.as_encoded_bytes().contains(&0) {
        return Err("settings file path must not contain NUL bytes".to_owned());
    }
    if path.file_name().is_none() {
        return Err(format!("settings file {} must name a file", path.display()));
    }
    if let Ok(meta) = fs::metadata(path)
        && meta.is_dir()
    {
        return Err(format!("settings file {} is a directory", path.display()));
    }

    let mut candidates = vec![resolve_ancestor_path(path)?];
    let mut current = path.to_path_buf();
    for hop in 0..MAX_SYMLINK_HOPS {
        match fs::symlink_metadata(&current) {
            Ok(meta) if meta.file_type().is_symlink() => {
                let link_target = fs::read_link(&current)
                    .map_err(|e| format!("cannot read symlink {}: {e}", current.display()))?;
                let next = if link_target.is_absolute() {
                    link_target
                } else {
                    let parent = current
                        .parent()
                        .filter(|p| !p.as_os_str().is_empty())
                        .unwrap_or_else(|| Path::new("."));
                    resolve_ancestor_path(parent)?.join(link_target)
                };
                candidates.push(resolve_ancestor_path(&next)?);
                current = next;
                if hop + 1 == MAX_SYMLINK_HOPS {
                    return Err(format!(
                        "too many symlink levels inspecting settings file {}",
                        path.display()
                    ));
                }
            }
            Ok(meta) if meta.is_dir() => {
                return Err(format!("settings file {} is a directory", path.display()));
            }
            Ok(_) => break,
            Err(e) if e.kind() == ErrorKind::NotFound => break,
            Err(e) => {
                return Err(format!(
                    "cannot inspect settings file {}: {e}",
                    path.display()
                ));
            }
        }
    }
    Ok(candidates)
}

/// Verifies that `path` (and every symlink target it follows) is a valid file
/// location outside `pack_dir`, every prepared mod root, and `scratch_dir`
/// before [`SettingsStore`] opens or creates `.damaged`/`.vN.bak` backups.
pub(crate) fn validate_settings_path_boundaries(
    path: &Path,
    pack_dir: &Path,
    prepared_mods: &PreparedWindowMods,
    scratch_dir: &Path,
) -> Result<(), String> {
    let candidates = collect_settings_path_candidates(path)?;
    let pack_mount = MountedDir::open(pack_dir)
        .map_err(|e| format!("cannot open pack directory {}: {e}", pack_dir.display()))?;
    let resolved_scratch = resolve_ancestor_path(scratch_dir)?;

    for candidate in &candidates {
        if let Some(root) = pack_mount.overlap(candidate) {
            return Err(format!(
                "settings file {} overlaps mounted pack {}",
                candidate.display(),
                root.display()
            ));
        }
        prepared_mods.reject_file_overlap(candidate, "settings file")?;
        if paths_overlap(candidate, &resolved_scratch) {
            return Err(format!(
                "settings file {} must not overlap scratch directory {}",
                candidate.display(),
                resolved_scratch.display()
            ));
        }
    }
    Ok(())
}

/// Authoritative Bevy `settings.json` store wrapper backed by
/// [`psiv_shell::settings_store::SettingsStore`].
#[derive(Resource, Debug)]
pub struct SettingsState {
    store: SettingsStore,
}

impl SettingsState {
    /// Opens `SettingsStore` from a resolved [`SettingsLocation`] and `scan`.
    #[must_use]
    pub fn open(loc: SettingsLocation, scan: &MigrationScan) -> Self {
        Self {
            store: SettingsStore::open(loc, scan),
        }
    }

    /// Creates an ephemeral verification-neutral [`SettingsState`] from in-memory `settings`.
    #[must_use]
    pub fn neutral(settings: PlayerSettings) -> Self {
        Self {
            store: SettingsStore::neutral(PsivSettings::new(
                ModSettings::default(),
                settings.sanitized(),
            )),
        }
    }

    pub(crate) fn open_for_window(
        path: Option<&Path>,
        scan: &MigrationScan,
        mod_policy: SettingsModPolicy,
    ) -> Result<Self, String> {
        let Some(path) = path else {
            return Ok(Self::neutral(preview_default_settings()));
        };
        if path.as_os_str().is_empty() {
            return Err("an explicit settings file path is required".to_owned());
        }
        if let Ok(meta) = fs::metadata(path)
            && meta.is_dir()
        {
            return Err(format!("settings file {} is a directory", path.display()));
        }

        let loc = SettingsLocation {
            path: Some(path.to_path_buf()),
            verification_neutral: false,
        };
        let state = Self::open(loc, scan);
        let mods = state.mods();
        if mods.root.is_some() {
            return Err(
                "settings file sets mods.root, which psiv-bevy-window does not support yet (enable total conversions via mods.entries)"
                    .to_owned(),
            );
        }
        if mods.entries.iter().any(|entry| entry.enabled) {
            match mod_policy {
                SettingsModPolicy::RefuseEnabled => {
                    return Err(
                        "--settings enables mod overlays; pass --mods-dir <DIR> to mount them"
                            .to_owned(),
                    );
                }
                SettingsModPolicy::RefuseEnabledConflictWithExplicitPaths => {
                    return Err(
                        "--settings enables mod overlays, which conflicts with explicit --mod paths"
                            .to_owned(),
                    );
                }
                SettingsModPolicy::AllowEntries => {}
            }
        }
        Ok(state)
    }

    /// Full settings block (mod entries plus `PlayerSettings`).
    #[must_use]
    pub fn all(&self) -> &PsivSettings {
        self.store.all()
    }

    /// Active game options block.
    #[must_use]
    pub fn settings(&self) -> &PlayerSettings {
        self.store.settings()
    }

    /// Active saved mod list.
    #[must_use]
    pub fn mods(&self) -> &ModSettings {
        self.store.mods()
    }

    /// Filesystem path when file-backed (`None` when verification-neutral).
    #[must_use]
    pub fn path(&self) -> Option<&Path> {
        self.store.path()
    }

    /// Whether settings are kept ephemerally in memory (`--script` or no `--settings`).
    #[must_use]
    pub fn is_verification_neutral(&self) -> bool {
        self.store.is_verification_neutral()
    }

    /// Whether the loaded settings came from an existing file rather than defaults.
    #[must_use]
    pub fn from_file(&self) -> bool {
        self.store.from_file()
    }

    /// Whether edits can be persisted back to disk.
    #[must_use]
    pub fn can_save(&self) -> bool {
        self.store.can_save()
    }

    /// Whether un-persisted edits are pending in memory.
    #[must_use]
    pub fn is_dirty(&self) -> bool {
        self.store.is_dirty()
    }

    /// One-time load notice (legacy migration, damaged backup, or locked version).
    #[must_use]
    pub fn load_notice(&self) -> Option<String> {
        self.store.load_notice()
    }

    /// Standing persistence error/lock note if saving is unavailable or failed.
    #[must_use]
    pub fn status_note(&self) -> Option<String> {
        self.store.status_note()
    }

    /// Active lock/failure status note, or else the startup load notice.
    #[must_use]
    pub fn persistence_notice(&self) -> Option<String> {
        self.status_note().or_else(|| self.load_notice())
    }

    /// Updates `PlayerSettings` (sanitized) in memory without immediately writing disk.
    pub fn edit_game(&mut self, updated: PlayerSettings) {
        self.store.edit_game(updated);
    }

    /// Updates `ModSettings` in memory without immediately writing disk.
    pub fn edit_mods(&mut self, mods: ModSettings) {
        self.store.edit_mods(mods);
    }

    /// Writes pending changes to disk when writable and dirty (no-op when clean).
    pub fn save_if_dirty(&mut self) -> SaveOutcome {
        self.store.save_if_dirty()
    }

    /// Replaces `PlayerSettings` (sanitized) and saves immediately if dirty.
    ///
    /// # Errors
    ///
    /// Returns an error if saving is locked or writing failed; changes remain in memory.
    pub fn replace_game(&mut self, updated: PlayerSettings) -> Result<(), String> {
        self.store.replace_game(updated)
    }

    /// Replaces `ModSettings` and saves immediately if dirty.
    ///
    /// # Errors
    ///
    /// Returns an error if saving is locked or writing failed; changes remain in memory.
    pub fn replace_mods(&mut self, mods: ModSettings) -> Result<(), String> {
        self.store.replace_mods(mods)
    }
}

/// Tracks the last [`PlayerSettings`] snapshot applied to live Bevy subsystems so
/// unmodified ticks stay zero-cost.
#[derive(Resource, Debug, Clone)]
pub(crate) struct LiveSettingsSync {
    last_applied: PlayerSettings,
}

impl LiveSettingsSync {
    pub(crate) fn new(initial: PlayerSettings) -> Self {
        Self {
            last_applied: initial,
        }
    }
}

#[derive(SystemParam)]
pub(crate) struct LiveSettingsTargets<'w, 's> {
    session: Option<ResMut<'w, PsivSessionResource>>,
    viewport_policy: Option<ResMut<'w, WindowViewportPolicy>>,
    step_control: Option<ResMut<'w, WindowStepControl>>,
    bindings: Option<ResMut<'w, InputBindings>>,
    shell: Option<ResMut<'w, crate::shell::ShellState>>,
    audio: Option<ResMut<'w, crate::audio::Output>>,
    windows: Query<'w, 's, &'static mut Window, With<PrimaryWindow>>,
}

/// Synchronizes changed [`SettingsState`] values into the live session, window,
/// viewport policy, step cadence, input bindings, shell overlay, and audio output.
pub(crate) fn sync_live_settings_system(
    settings_state: Option<Res<SettingsState>>,
    sync: Option<ResMut<LiveSettingsSync>>,
    mut targets: LiveSettingsTargets<'_, '_>,
) {
    let (Some(settings_state), Some(mut sync)) = (settings_state, sync) else {
        return;
    };
    if !settings_state.is_changed() {
        return;
    }
    let next = settings_state.settings();
    let prev = &sync.last_applied;
    if next == prev {
        return;
    }

    if (next.graphics.reduce_flashes != prev.graphics.reduce_flashes
        || next.gameplay != prev.gameplay)
        && let Some(session) = targets.session.as_deref_mut()
    {
        apply_window_settings_to_session(session, next);
    }

    if next.gameplay != prev.gameplay
        && let Some(control) = targets.step_control.as_deref_mut()
    {
        *control = WindowStepControl::from_settings(&next.gameplay, control.max_steps);
    }

    if (next.graphics.aspect_mode != prev.graphics.aspect_mode
        || next.graphics.scaling_mode != prev.graphics.scaling_mode)
        && let Some(policy) = targets.viewport_policy.as_deref_mut()
    {
        *policy = WindowViewportPolicy {
            aspect: next.graphics.aspect_mode,
            scaling: next.graphics.scaling_mode,
        };
    }

    let window_mode_changed = next.graphics.window_mode != prev.graphics.window_mode
        || next.graphics.monitor_index != prev.graphics.monitor_index;
    let pacing_changed = next.graphics.frame_pacing != prev.graphics.frame_pacing;
    let scale_changed = next.graphics.window_scale != prev.graphics.window_scale;
    let mut window_focused = true;
    if let Ok(mut window) = targets.windows.single_mut() {
        window_focused = window.focused;
        if window_mode_changed || pacing_changed || scale_changed {
            let desired = primary_window_from_settings(window.title.clone(), &next.graphics, None);
            if window_mode_changed {
                window.mode = desired.mode;
                window.position = desired.position;
            }
            if pacing_changed {
                window.present_mode = desired.present_mode;
            }
            if scale_changed && next.graphics.window_mode == WindowMode::Windowed {
                let (w, h) = window_pixel_size(next.graphics.window_scale);
                window.resolution.set_physical_resolution(w, h);
            }
        }
    }

    if next.input != prev.input
        && let Some(bindings) = targets.bindings.as_deref_mut()
    {
        *bindings = InputBindings::from_settings(&next.input);
    }

    if let Some(shell) = targets.shell.as_deref_mut() {
        shell.set_settings(next.clone());
    }

    if next.audio != prev.audio
        && let Some(audio) = targets.audio.as_deref_mut()
    {
        audio.apply_settings(next.audio.clone(), window_focused);
    }

    sync.last_applied = next.clone();
}

/// Active viewport aspect and scaling mode synced to [`crate::live_planes::LivePlanesCamera`].
#[derive(Resource, Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowViewportPolicy {
    pub aspect: AspectMode,
    pub scaling: ScalingMode,
}

impl Default for WindowViewportPolicy {
    fn default() -> Self {
        Self {
            aspect: AspectMode::SquarePixels,
            scaling: ScalingMode::Integer,
        }
    }
}

/// Computes the centered physical [`Viewport`] inside `physical_size` using
/// shared [`psiv_frame::viewport::compute_viewport`] arithmetic.
///
/// - Returns `None` when the window has zero extent (e.g. minimized).
/// - Uses the full window for [`AspectMode::Stretch`].
/// - Falls back from [`ScalingMode::Integer`] to [`ScalingMode::Fit`] whenever
///   a window shrinks below a whole `1x` integer multiple so `wgpu` viewport
///   limits are never exceeded.
#[must_use]
pub fn compute_window_viewport(
    physical_size: UVec2,
    aspect: AspectMode,
    scaling: ScalingMode,
) -> Option<Viewport> {
    if physical_size.x == 0 || physical_size.y == 0 {
        return None;
    }
    if aspect == AspectMode::Stretch {
        return Some(Viewport {
            physical_position: UVec2::ZERO,
            physical_size,
            depth: 0.0..1.0,
        });
    }

    let measure = |mode| {
        let plan = compute_viewport(ViewportInput {
            window_w: physical_size.x as f32,
            window_h: physical_size.y as f32,
            aspect,
            scaling: mode,
            smart_room_pillarbox: true,
            is_full_field: false,
            map_pixel_size: None,
        });
        (
            (BASE_WIDTH * plan.zoom_x).round(),
            (BASE_HEIGHT * plan.zoom_y).round(),
            plan.zoom_x,
            plan.zoom_y,
        )
    };

    let (mut desired_w, mut desired_h, zoom_x, zoom_y) = measure(scaling);
    if scaling == ScalingMode::Integer
        && (desired_w > physical_size.x as f32
            || desired_h > physical_size.y as f32
            || zoom_x <= 0.0
            || zoom_y <= 0.0)
    {
        (desired_w, desired_h, _, _) = measure(ScalingMode::Fit);
    }

    let vp_w = (desired_w as u32).clamp(1, physical_size.x);
    let vp_h = (desired_h as u32).clamp(1, physical_size.y);
    let pos_x = (physical_size.x - vp_w) / 2;
    let pos_y = (physical_size.y - vp_h) / 2;
    Some(Viewport {
        physical_position: UVec2::new(pos_x, pos_y),
        physical_size: UVec2::new(vp_w, vp_h),
        depth: 0.0..1.0,
    })
}

pub(crate) fn primary_window_from_settings(
    title: String,
    graphics: &GraphicsSettings,
    scale_override: Option<u8>,
) -> Window {
    let effective_scale = scale_override.unwrap_or(graphics.window_scale);
    let (win_w, win_h) = window_pixel_size(effective_scale);
    let monitor = graphics
        .monitor_index
        .map_or(MonitorSelection::Current, |idx| {
            MonitorSelection::Index(usize::from(idx))
        });
    let mode = match graphics.window_mode {
        WindowMode::Windowed => BevyWindowMode::Windowed,
        WindowMode::BorderlessFullscreen => BevyWindowMode::BorderlessFullscreen(monitor),
    };
    let position = if graphics.window_mode == WindowMode::Windowed {
        graphics
            .monitor_index
            .map_or(WindowPosition::Automatic, |idx| {
                WindowPosition::Centered(MonitorSelection::Index(usize::from(idx)))
            })
    } else {
        WindowPosition::Automatic
    };
    let present_mode = match graphics.frame_pacing {
        psiv_data::FramePacing::Vsync => PresentMode::AutoVsync,
        psiv_data::FramePacing::Uncapped => PresentMode::AutoNoVsync,
    };

    Window {
        title,
        mode,
        position,
        resolution: WindowResolution::new(win_w, win_h),
        present_mode,
        resizable: true,
        resize_constraints: WindowResizeConstraints {
            min_width: WIDTH as f32,
            min_height: HEIGHT as f32,
            ..default()
        },
        ..default()
    }
}

/// Fixed-tick stepping policy derived from [`GameplaySettings`] and optional
/// `--max-steps`.
#[derive(Resource, Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowStepControl {
    pub turbo_multiplier: u8,
    pub always_turbo: bool,
    pub pause_on_unfocus: bool,
    pub max_steps: Option<NonZeroU64>,
}

impl WindowStepControl {
    /// Builds [`WindowStepControl`] from `gameplay` settings and an optional
    /// `--max-steps` ceiling.
    #[must_use]
    pub fn from_settings(gameplay: &GameplaySettings, max_steps: Option<NonZeroU64>) -> Self {
        Self {
            turbo_multiplier: gameplay.sanitized().turbo_multiplier,
            always_turbo: gameplay.always_turbo,
            pause_on_unfocus: gameplay.pause_on_unfocus,
            max_steps,
        }
    }

    /// Number of simulation steps to run on this `FixedUpdate` tick.
    ///
    /// Title remains 1x-paced, inactive turbo runs 1 step, active turbo runs
    /// `turbo_multiplier` (`2..=4`) steps, and any `--max-steps` bound caps the
    /// final tick without overshooting.
    #[must_use]
    pub fn steps_for_tick(&self, at_title: bool, turbo_held: bool, current_steps: u64) -> usize {
        if let Some(limit) = self.max_steps
            && current_steps >= limit.get()
        {
            return 0;
        }
        let desired = if at_title || (!self.always_turbo && !turbo_held) {
            1
        } else {
            usize::from(self.turbo_multiplier.clamp(2, 4))
        };
        match self.max_steps {
            Some(limit) => usize::try_from(limit.get() - current_steps)
                .map_or(desired, |remaining| desired.min(remaining)),
            None => desired,
        }
    }
}
