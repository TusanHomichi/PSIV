//! Explicit read-only `settings.json` loading, viewport policy, primary window
//! configuration, and desktop stepping policy for `psiv-bevy-window`.

use std::fs;
use std::num::NonZeroU64;
use std::path::{Path, PathBuf};

use bevy::camera::Viewport;
use bevy::prelude::{Resource, UVec2, default};
use bevy::window::{
    MonitorSelection, PresentMode, Window, WindowMode as BevyWindowMode, WindowPosition,
    WindowResizeConstraints, WindowResolution,
};
use kit_diag::{FileId, JsonKind, JsonNode, strip_bom};
use kit_settings::{GameSettings, MigrationError, RunError, VERSION_KEY};
use psiv_data::mods::MigrationScan;
use psiv_data::{
    AspectMode, GameplaySettings, GraphicsSettings, ModSettings, PlayerSettings, ScalingMode,
    WindowMode,
};
use psiv_frame::viewport::{BASE_HEIGHT, BASE_WIDTH, ViewportInput, compute_viewport};
use psiv_frame::{HEIGHT, WIDTH};

use super::{DEFAULT_WINDOW_SCALE, window_pixel_size};
use crate::isolation::{read_regular_non_symlink_bytes, sha256_hex};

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

/// Canonical path and SHA-256 of the explicit `--settings` file pinned at launch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinnedSettingsFile {
    path: PathBuf,
    sha256: String,
}

impl PinnedSettingsFile {
    /// Canonical filesystem path of the read-only settings file.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Lowercase hex SHA-256 captured when the file was read at startup.
    #[must_use]
    pub fn sha256(&self) -> &str {
        &self.sha256
    }

    /// Verifies that the pinned `--settings` file still exists as a regular
    /// non-symlink file with bit-identical contents after exit.
    ///
    /// # Errors
    ///
    /// Returns an error if the file vanished, became a symlink, cannot be read,
    /// or changed bytes during the run.
    pub fn verify_untouched(&self) -> Result<(), String> {
        let bytes = read_regular_non_symlink_bytes(&self.path, "settings file")?;
        let actual = sha256_hex(&bytes);
        if actual != self.sha256 {
            return Err(format!(
                "settings file {} was modified during run: expected sha256 {}, got {actual}",
                self.path.display(),
                self.sha256
            ));
        }
        Ok(())
    }
}

/// Verified [`PlayerSettings`], [`ModSettings`], and read-only pin loaded from `--settings`.
#[derive(Debug, Clone)]
pub struct LoadedWindowSettings {
    pub settings: PlayerSettings,
    pub mods: ModSettings,
    pub pinned: PinnedSettingsFile,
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

fn probe_settings_version(root: &JsonNode) -> Result<u32, String> {
    let members = root
        .as_object()
        .ok_or_else(|| "settings file root must be a JSON object".to_owned())?;
    let key = [Some(VERSION_KEY), PlayerSettings::LEGACY_VERSION_KEY]
        .into_iter()
        .flatten()
        .find(|k| members.iter().any(|m| m.key == *k));
    let Some(key) = key else {
        return PlayerSettings::MISSING_VERSION
            .ok_or_else(|| format!("settings file is missing required `{VERSION_KEY}`"));
    };
    let Some(node) = root.get(key) else {
        return Err(format!("settings file `{key}` is missing"));
    };
    match &node.kind {
        JsonKind::Number(n) => n
            .as_u64()
            .and_then(|v| u32::try_from(v).ok())
            .ok_or_else(|| format!("settings file `{key}` must be a non-negative u32 integer")),
        _ => Err(format!("settings file `{key}` must be a JSON integer")),
    }
}

/// Reads and strictly validates one explicit `settings.json` without creating
/// backups, migrating on disk, or falling back to defaults on error.
///
/// # Errors
///
/// Returns an error if `path` is empty, missing, a symlink, invalid UTF-8,
/// invalid JSON (including duplicate keys), has an unsupported/out-of-range
/// version or field, drops unrecognized fields during migration, or enables mod
/// overlays / custom mod roots without `--mods-dir`.
pub fn load_explicit_settings(path: &Path) -> Result<LoadedWindowSettings, String> {
    load_explicit_settings_with_scan(
        path,
        &MigrationScan::default(),
        SettingsModPolicy::RefuseEnabled,
    )
}

pub(crate) fn load_explicit_settings_with_scan(
    path: &Path,
    scan: &MigrationScan,
    mod_policy: SettingsModPolicy,
) -> Result<LoadedWindowSettings, String> {
    if path.as_os_str().is_empty() {
        return Err("an explicit settings file path is required".to_owned());
    }
    let bytes = read_regular_non_symlink_bytes(path, "settings file")?;
    let canonical = fs::canonicalize(path)
        .map_err(|e| format!("cannot canonicalize settings file {}: {e}", path.display()))?;
    let pinned = PinnedSettingsFile {
        path: canonical,
        sha256: sha256_hex(&bytes),
    };

    let text = std::str::from_utf8(strip_bom(&bytes))
        .map_err(|_| format!("settings file {} is not valid UTF-8", path.display()))?;
    let root = kit_diag::parse(FileId::SYNTHETIC, text)
        .map_err(|e| format!("cannot parse settings file {}: {e}", path.display()))?;
    let version = probe_settings_version(&root)?;
    let chain = PlayerSettings::migrations();
    if version < chain.current()
        && let Some(gap) = scan.gap()
    {
        return Err(format!(
            "cannot migrate settings file version {version} with incomplete mod scan: {gap}"
        ));
    }
    let (decoded, dropped) = chain.run(version, &root, scan.context()).map_err(
        |err| match err {
            RunError::TooOld { found, oldest } => format!(
                "settings file version {found} is older than earliest supported version {oldest}"
            ),
            RunError::TooNew { found, newest } => {
                format!("settings file version {found} is newer than supported version {newest}")
            }
            RunError::Decode(e) => {
                format!(
                    "settings file failed validation at {}: {}",
                    e.pointer, e.kind
                )
            }
            RunError::Migration(e) => match e {
                MigrationError::UnresolvedPack { pointer } => {
                    format!("settings file migration failed at {pointer}: unresolved pack")
                }
                MigrationError::Invalid { pointer, reason } => {
                    format!("settings file migration failed at {pointer}: {reason}")
                }
                _ => format!("settings file migration failed: {e:?}"),
            },
            other => format!("settings file validation failed: {other:?}"),
        },
    )?;
    if !dropped.is_empty() {
        let pointers: Vec<String> = dropped.iter().map(ToString::to_string).collect();
        return Err(format!(
            "settings file contains unsupported fields: {}",
            pointers.join(", ")
        ));
    }
    if decoded.mods.root.is_some() {
        return Err(
            "settings file sets mods.root, which psiv-bevy-window does not support yet (enable total conversions via mods.entries)"
                .to_owned(),
        );
    }
    if decoded.mods.entries.iter().any(|entry| entry.enabled) {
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

    Ok(LoadedWindowSettings {
        settings: decoded.game,
        mods: decoded.mods,
        pinned,
    })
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

#[cfg(test)]
mod tests {
    use super::*;
    use psiv_data::settings::{BattleRngMode, TextSpeed};

    fn unique_temp(label: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "psiv-window-settings-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("system clock")
                .as_nanos()
        ))
    }

    #[test]
    fn loads_v3_and_migrates_v2_read_only_while_refusing_invalid_or_modded_files() {
        let root = unique_temp("loader");
        fs::create_dir_all(&root).unwrap();

        // Missing file fails cleanly.
        assert!(load_explicit_settings(&root.join("missing.json")).is_err());

        // Valid v3 file with UTF-8 BOM and disabled mod entry loads and stays pinned.
        let v3_path = root.join("v3.json");
        let v3_json = r#"{
            "format_version": 3,
            "mods": { "root": null, "entries": [{ "id": "unused-mod", "enabled": false }] },
            "game": {
                "graphics": { "aspect_mode": "retail4x3", "window_scale": 2, "reduce_flashes": true },
                "audio": { "muted": true, "master_pct": 55 },
                "gameplay": { "battle_rng_mode": "seeded", "battle_rng_seed": 123, "turbo_multiplier": 4, "always_turbo": true, "pause_on_unfocus": true, "text_speed": "instant" },
                "input": { "layout_preset": "genesis_abc", "deadzone_pct": 35 }
            }
        }"#;
        let mut with_bom = vec![0xEF, 0xBB, 0xBF];
        with_bom.extend_from_slice(v3_json.as_bytes());
        fs::write(&v3_path, &with_bom).unwrap();

        let loaded = load_explicit_settings(&v3_path).expect("load v3");
        assert_eq!(loaded.settings.graphics.aspect_mode, AspectMode::Retail4x3);
        assert_eq!(loaded.settings.graphics.window_scale, 2);
        assert!(loaded.settings.graphics.reduce_flashes);
        assert!(loaded.settings.audio.muted);
        assert_eq!(loaded.settings.audio.master_pct, 55);
        assert_eq!(
            loaded.settings.gameplay.battle_rng_mode,
            BattleRngMode::Seeded
        );
        assert_eq!(loaded.settings.gameplay.text_speed, TextSpeed::Instant);
        assert_eq!(loaded.settings.input.deadzone_pct, 35);
        assert!(loaded.pinned.verify_untouched().is_ok());

        // Mutating the pinned file after load triggers verify_untouched error.
        let mutated_path = root.join("mutated.json");
        fs::write(&mutated_path, v3_json).unwrap();
        let mutated_loaded = load_explicit_settings(&mutated_path).unwrap();
        fs::write(&mutated_path, "{}\n").unwrap();
        assert!(mutated_loaded.pinned.verify_untouched().is_err());

        // Valid v2 file without format_version migrates in memory without touching disk.
        let v2_path = root.join("v2.json");
        let v2_bytes =
            br#"{"graphics": {"frame_pacing": "uncapped"}, "mods": {"disabled": ["demo"]}}"#;
        fs::write(&v2_path, v2_bytes).unwrap();
        let v2_loaded = load_explicit_settings(&v2_path).expect("migrate v2");
        assert_eq!(
            v2_loaded.settings.graphics.frame_pacing,
            psiv_data::FramePacing::Uncapped
        );
        assert_eq!(fs::read(&v2_path).unwrap(), v2_bytes);
        assert!(!root.join("v2.json.damaged").exists());

        // Rejection cases: bad JSON, duplicate keys, unknown field, out of range, too new, enabled mod, custom root, symlink.
        for (name, content) in [
            ("empty", ""),
            ("bad_json", "{"),
            (
                "dup_key",
                r#"{"format_version":3,"format_version":3,"game":{}}"#,
            ),
            (
                "unknown_field",
                r#"{"format_version":3,"game":{"extra":1}}"#,
            ),
            (
                "out_of_range",
                r#"{"format_version":3,"game":{"graphics":{"window_scale":99}}}"#,
            ),
            ("too_new", r#"{"format_version":999,"game":{}}"#),
            ("bad_ver", r#"{"format_version":"three","game":{}}"#),
            (
                "enabled_mod",
                r#"{"format_version":3,"mods":{"entries":[{"id":"demo","enabled":true}]},"game":{}}"#,
            ),
            (
                "custom_root",
                r#"{"format_version":3,"mods":{"root":"custom-root","entries":[]},"game":{}}"#,
            ),
        ] {
            let path = root.join(format!("{name}.json"));
            fs::write(&path, content).unwrap();
            assert!(
                load_explicit_settings(&path).is_err(),
                "{name} should be refused"
            );
            assert!(
                !root.join(format!("{name}.json.damaged")).exists(),
                "{name} must not create backup files"
            );
        }

        #[cfg(unix)]
        {
            let link_path = root.join("link.json");
            std::os::unix::fs::symlink(&v3_path, &link_path).unwrap();
            assert!(load_explicit_settings(&link_path).is_err());
        }

        // SettingsModPolicy variants: AllowEntries permits entries and migrates v2 with scan context,
        // while RefuseEnabledConflictWithExplicitPaths rejects enabled entries alongside --mod.
        let enabled_path = root.join("enabled_mod.json");
        let empty_scan = MigrationScan::default();
        let conflict_err = load_explicit_settings_with_scan(
            &enabled_path,
            &empty_scan,
            SettingsModPolicy::RefuseEnabledConflictWithExplicitPaths,
        )
        .unwrap_err();
        assert!(conflict_err.contains("--mod"), "{conflict_err}");

        let allowed = load_explicit_settings_with_scan(
            &enabled_path,
            &empty_scan,
            SettingsModPolicy::AllowEntries,
        )
        .unwrap();
        assert_eq!(allowed.mods.entries.len(), 1);
        assert!(allowed.mods.entries[0].enabled);

        let custom_root_err = load_explicit_settings_with_scan(
            &root.join("custom_root.json"),
            &empty_scan,
            SettingsModPolicy::AllowEntries,
        )
        .unwrap_err();
        assert!(custom_root_err.contains("mods.root"), "{custom_root_err}");

        let gap_scan = MigrationScan::unscanned("broken base pack");
        let gap_err =
            load_explicit_settings_with_scan(&v2_path, &gap_scan, SettingsModPolicy::AllowEntries)
                .unwrap_err();
        assert!(gap_err.contains("incomplete mod scan"), "{gap_err}");

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn viewport_modes_and_window_config_match_graphics_settings() {
        let retail_fit = compute_window_viewport(
            UVec2::new(960, 672),
            AspectMode::Retail4x3,
            ScalingMode::Fit,
        )
        .unwrap();
        assert_eq!(retail_fit.physical_size, UVec2::new(896, 672));
        assert_eq!(retail_fit.physical_position, UVec2::new(32, 0));

        let retail_sub = compute_window_viewport(
            UVec2::new(290, 224),
            AspectMode::Retail4x3,
            ScalingMode::Integer,
        )
        .unwrap();
        assert_eq!(retail_sub.physical_size, UVec2::new(290, 218));
        assert_eq!(retail_sub.physical_position, UVec2::new(0, 3));

        let widescreen = compute_window_viewport(
            UVec2::new(1280, 720),
            AspectMode::WidescreenField,
            ScalingMode::Fit,
        )
        .unwrap();
        assert_eq!(widescreen.physical_size, UVec2::new(1029, 720));

        let stretch = compute_window_viewport(
            UVec2::new(1234, 777),
            AspectMode::Stretch,
            ScalingMode::Integer,
        )
        .unwrap();
        assert_eq!(stretch.physical_position, UVec2::ZERO);
        assert_eq!(stretch.physical_size, UVec2::new(1234, 777));

        let mut gfx = GraphicsSettings {
            window_scale: 2,
            window_mode: WindowMode::BorderlessFullscreen,
            monitor_index: Some(1),
            frame_pacing: psiv_data::FramePacing::Uncapped,
            ..GraphicsSettings::default()
        };
        let fs_win = primary_window_from_settings("Title".to_owned(), &gfx, None);
        assert_eq!(
            fs_win.mode,
            BevyWindowMode::BorderlessFullscreen(MonitorSelection::Index(1))
        );
        assert_eq!(fs_win.present_mode, PresentMode::AutoNoVsync);
        assert_eq!(fs_win.resolution.physical_width(), 640);

        gfx.window_mode = WindowMode::Windowed;
        let scaled_win = primary_window_from_settings("Title".to_owned(), &gfx, Some(4));
        assert_eq!(scaled_win.mode, BevyWindowMode::Windowed);
        assert_eq!(
            scaled_win.position,
            WindowPosition::Centered(MonitorSelection::Index(1))
        );
        assert_eq!(scaled_win.resolution.physical_width(), 1280);
    }

    #[test]
    fn window_step_control_respects_title_turbo_and_max_steps_cap() {
        let gp = GameplaySettings {
            turbo_multiplier: 3,
            always_turbo: false,
            pause_on_unfocus: true,
            ..GameplaySettings::default()
        };
        let unbounded = WindowStepControl::from_settings(&gp, None);
        assert_eq!(unbounded.steps_for_tick(true, true, 0), 1);
        assert_eq!(unbounded.steps_for_tick(false, false, 0), 1);
        assert_eq!(unbounded.steps_for_tick(false, true, 0), 3);

        let bounded = WindowStepControl::from_settings(&gp, NonZeroU64::new(5));
        assert_eq!(bounded.steps_for_tick(false, true, 0), 3);
        assert_eq!(bounded.steps_for_tick(false, true, 3), 2);
        assert_eq!(bounded.steps_for_tick(false, true, 5), 0);
    }
}
