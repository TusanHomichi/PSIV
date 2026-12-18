//! Persisted `settings.json` management via `psiv_shell::settings_store::SettingsStore`,
//! pre-open boundary overlap checks, live runtime settings sync, viewport policy,
//! primary window configuration, and desktop stepping policy for `psiv-bevy-window`.

#[cfg(test)]
mod tests;

use std::ffi::{OsStr, OsString};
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

fn validate_settings_leaf_syntax(path: &Path) -> Result<(), String> {
    let raw = path.as_os_str();
    if raw.is_empty() {
        return Err("an explicit settings file path is required".to_owned());
    }
    let bytes = raw.as_encoded_bytes();
    if bytes.contains(&0) {
        return Err("settings file path must not contain NUL bytes".to_owned());
    }
    if matches!(bytes.last(), Some(b'/' | b'\\')) {
        return Err(format!(
            "settings file {} must not end with a path separator",
            path.display()
        ));
    }
    if matches!(
        bytes.rsplit(|&b| b == b'/' || b == b'\\').next(),
        Some(b"" | b"." | b"..")
    ) {
        return Err(format!("settings file {} must name a file", path.display()));
    }
    if !matches!(
        path.components().next_back(),
        Some(Component::Normal(name)) if !name.is_empty()
    ) {
        return Err(format!("settings file {} must name a file", path.display()));
    }
    Ok(())
}

#[derive(Clone)]
enum OwnedComponent {
    Prefix(OsString),
    RootDir(OsString),
    CurDir,
    ParentDir,
    Normal(OsString),
}

fn owned_components(path: &Path) -> Vec<OwnedComponent> {
    path.components()
        .map(|comp| match comp {
            Component::Prefix(prefix) => OwnedComponent::Prefix(prefix.as_os_str().to_os_string()),
            Component::RootDir => OwnedComponent::RootDir(comp.as_os_str().to_os_string()),
            Component::CurDir => OwnedComponent::CurDir,
            Component::ParentDir => OwnedComponent::ParentDir,
            // Rust treats '.' / '..' inside Windows verbatim (`\\?\`) paths as Normal;
            // normalize them here so traversal checks apply identically.
            Component::Normal(part) if part == OsStr::new("..") => OwnedComponent::ParentDir,
            Component::Normal(part) if part == OsStr::new(".") => OwnedComponent::CurDir,
            Component::Normal(part) => OwnedComponent::Normal(part.to_os_string()),
        })
        .collect()
}

struct PathWalkState<'a> {
    display_path: &'a Path,
    label: &'a str,
    enforce_file_leaf: bool,
    candidates: Vec<PathBuf>,
    intermediate_symlinks: Vec<PathBuf>,
    hops_left: usize,
}

impl PathWalkState<'_> {
    fn walk(&mut self, mut probe: PathBuf, comps: &[OwnedComponent]) -> Result<PathBuf, String> {
        let mut missing = false;

        for (idx, comp) in comps.iter().enumerate() {
            match comp {
                OwnedComponent::Prefix(part) | OwnedComponent::RootDir(part) => {
                    probe.push(part);
                    missing = false;
                }
                OwnedComponent::CurDir => {}
                OwnedComponent::ParentDir => {
                    if missing {
                        return Err(format!(
                            "{} {} must not traverse '..' across non-existent directories",
                            self.label,
                            self.display_path.display()
                        ));
                    }
                    probe.pop();
                    if let Ok(canonical) = fs::canonicalize(&probe) {
                        probe = canonical;
                    }
                }
                OwnedComponent::Normal(part) => {
                    probe.push(part);
                    let is_leaf = idx + 1 == comps.len();
                    if missing {
                        continue;
                    }
                    match fs::symlink_metadata(&probe) {
                        Ok(meta) if meta.file_type().is_symlink() => {
                            if is_leaf {
                                self.candidates.push(probe.clone());
                            } else {
                                self.intermediate_symlinks.push(probe.clone());
                            }

                            if self.hops_left == 0 {
                                return Err(format!(
                                    "too many symlink levels inspecting {} {}",
                                    self.label,
                                    self.display_path.display()
                                ));
                            }
                            self.hops_left -= 1;

                            let link_target = fs::read_link(&probe).map_err(|e| {
                                format!("cannot read symlink {}: {e}", probe.display())
                            })?;
                            if link_target.as_os_str().is_empty() {
                                return Err(format!(
                                    "symlink {} has an empty target",
                                    probe.display()
                                ));
                            }
                            if self.enforce_file_leaf && is_leaf {
                                validate_settings_leaf_syntax(&link_target)?;
                            }
                            let next_probe = if link_target.is_absolute() {
                                PathBuf::new()
                            } else {
                                probe
                                    .parent()
                                    .filter(|p| !p.as_os_str().is_empty())
                                    .map_or_else(|| PathBuf::from("."), Path::to_path_buf)
                            };
                            let mut next_comps = owned_components(&link_target);
                            next_comps.extend(comps[idx + 1..].iter().cloned());
                            return self.walk(next_probe, &next_comps);
                        }
                        Ok(meta) => {
                            if self.enforce_file_leaf && is_leaf && meta.is_dir() {
                                return Err(format!(
                                    "{} {} is a directory",
                                    self.label,
                                    self.display_path.display()
                                ));
                            }
                            if !is_leaf && !meta.is_dir() {
                                return Err(format!(
                                    "{} {} traverses non-directory {}",
                                    self.label,
                                    self.display_path.display(),
                                    probe.display()
                                ));
                            }
                            probe = fs::canonicalize(&probe).map_err(|e| {
                                format!(
                                    "cannot inspect {} {}: {e}",
                                    self.label,
                                    self.display_path.display()
                                )
                            })?;
                        }
                        Err(e) if e.kind() == ErrorKind::NotFound => missing = true,
                        Err(e) => {
                            return Err(format!(
                                "cannot inspect {} {}: {e}",
                                self.label,
                                self.display_path.display()
                            ));
                        }
                    }
                }
            }
        }

        self.candidates.push(probe.clone());
        Ok(probe)
    }
}

fn walk_path_and_collect(
    path: &Path,
    label: &str,
    enforce_file_leaf: bool,
) -> Result<(Vec<PathBuf>, Vec<PathBuf>), String> {
    let raw = path.as_os_str();
    if raw.is_empty() {
        return Err(format!("{label} must not be empty"));
    }
    if raw.as_encoded_bytes().contains(&0) {
        return Err(format!("{label} must not contain NUL bytes"));
    }

    let probe = if path.is_absolute() {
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

    let comps = owned_components(path);
    let mut state = PathWalkState {
        display_path: path,
        label,
        enforce_file_leaf,
        candidates: Vec::new(),
        intermediate_symlinks: Vec::new(),
        hops_left: MAX_SYMLINK_HOPS,
    };
    state.walk(probe, &comps)?;
    Ok((state.candidates, state.intermediate_symlinks))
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
    validate_settings_leaf_syntax(path)?;

    let (candidates, intermediate_symlinks) = walk_path_and_collect(path, "settings file", true)?;

    let pack_mount = MountedDir::open(pack_dir)
        .map_err(|e| format!("cannot open pack directory {}: {e}", pack_dir.display()))?;

    let (scratch_candidates, _) = walk_path_and_collect(scratch_dir, "scratch directory", false)?;

    for candidate in &candidates {
        if let Some(root) = pack_mount.overlap(candidate) {
            return Err(format!(
                "settings file {} overlaps mounted pack {}",
                candidate.display(),
                root.display()
            ));
        }
        prepared_mods.reject_file_overlap(candidate, "settings file")?;
        for scratch_candidate in &scratch_candidates {
            if paths_overlap(candidate, scratch_candidate) {
                return Err(format!(
                    "settings file {} must not overlap scratch directory {}",
                    candidate.display(),
                    scratch_candidate.display()
                ));
            }
        }
    }

    for link in &intermediate_symlinks {
        if link.starts_with(pack_mount.canonical()) {
            return Err(format!(
                "settings file traverses symlink {} inside mounted pack {}",
                link.display(),
                pack_mount.canonical().display()
            ));
        }
        prepared_mods.reject_symlink_inside(link, "settings file")?;
        for scratch_candidate in &scratch_candidates {
            if link.starts_with(scratch_candidate) {
                return Err(format!(
                    "settings file traverses symlink {} inside scratch directory {}",
                    link.display(),
                    scratch_candidate.display()
                ));
            }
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
        validate_settings_leaf_syntax(path)?;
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

    pub(crate) fn store(&self) -> &SettingsStore {
        &self.store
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
    pending_window_scale: Option<u8>,
}

impl LiveSettingsSync {
    pub(crate) fn new(initial: PlayerSettings) -> Self {
        Self {
            last_applied: initial,
            pending_window_scale: None,
        }
    }
}

#[derive(SystemParam)]
pub(crate) struct LiveSettingsTargets<'w, 's> {
    session: Option<ResMut<'w, PsivSessionResource>>,
    viewport_policy: Option<ResMut<'w, WindowViewportPolicy>>,
    presentation: Option<ResMut<'w, super::presentation::DisplayPresentationSettings>>,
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
    let LiveSettingsSync {
        last_applied: prev,
        pending_window_scale,
    } = &mut *sync;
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

    if next.graphics != prev.graphics
        && let Some(pres) = targets.presentation.as_deref_mut()
    {
        *pres = super::presentation::DisplayPresentationSettings::from_graphics(
            &next.graphics,
            pres.neutral,
        );
    }

    let window_mode_changed = next.graphics.window_mode != prev.graphics.window_mode
        || next.graphics.monitor_index != prev.graphics.monitor_index;
    let pacing_changed = next.graphics.frame_pacing != prev.graphics.frame_pacing;
    if next.graphics.window_scale != prev.graphics.window_scale {
        *pending_window_scale = Some(next.graphics.window_scale);
    }
    let scale_to_apply = if next.graphics.window_mode == WindowMode::Windowed {
        *pending_window_scale
    } else {
        None
    };
    let mut window_focused = true;
    if let Ok(mut window) = targets.windows.single_mut() {
        window_focused = window.focused;
        if window_mode_changed || pacing_changed || scale_to_apply.is_some() {
            let desired = primary_window_from_settings(window.title.clone(), &next.graphics, None);
            if window_mode_changed {
                window.mode = desired.mode;
                window.position = desired.position;
            }
            if pacing_changed {
                window.present_mode = desired.present_mode;
            }
            if let Some(scale) = scale_to_apply {
                let (w, h) = window_pixel_size(scale);
                window.resolution.set_physical_resolution(w, h);
                *pending_window_scale = None;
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

    *prev = next.clone();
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
