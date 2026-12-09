//! Persisted `settings.json` load/save with automatic harness/verification isolation.
//!
//! When an automated verifier or screenshot harness runs (`--script`,
//! `PSIV_DEBUG_SHOT`, `PSIV_DEBUG_SHOT_SCHEDULE`, `PSIV_DEBUG_ROUTE`,
//! `PSIV_NATIVE_TAPE`, `PSIV_DEBUG_STATE`, `PSIV_DEBUG_TITLE_SHOT`,
//! `PSIV_DEBUG_BATTLE_RECEIPT`, `PSIV_DEBUG_TAPE`) and `PSIV_SETTINGS` is
//! unset, settings stay ephemeral in memory with `verification_neutral = true`
//! so existing 3x oracle captures and deterministic verification runs never
//! read or mutate the player's `settings.json`.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

use godot::classes::Os;
use godot::obj::Singleton;
use godot::prelude::godot_warn;
use psiv_data::{ModUserSettings, PlayerSettings, SETTINGS_FILE};

use crate::debug_config::{self, DebugVar};
use crate::install::Install;

const SETTINGS_ENV: &str = "PSIV_SETTINGS";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SettingsLocation {
    pub(crate) path: Option<PathBuf>,
    pub(crate) verification_neutral: bool,
}

/// Pure path resolver for `settings.json`.
pub(crate) fn resolve_settings_location<A: AsRef<OsStr>>(
    arguments: &[A],
    env_override: Option<&OsStr>,
    verification_env: bool,
    install: &Install,
) -> SettingsLocation {
    if let Some(explicit) = env_override.filter(|value| !value.is_empty()) {
        return SettingsLocation {
            path: Some(PathBuf::from(explicit)),
            verification_neutral: false,
        };
    }
    let scripted = arguments
        .iter()
        .any(|arg| arg.as_ref() == OsStr::new("--script"));
    if scripted || verification_env {
        return SettingsLocation {
            path: None,
            verification_neutral: true,
        };
    }
    let path = install.data_root().join(SETTINGS_FILE);
    SettingsLocation {
        path: Some(path),
        verification_neutral: false,
    }
}

fn verification_env_active() -> bool {
    let vars = [
        DebugVar::Shot,
        DebugVar::ShotSchedule,
        DebugVar::Route,
        DebugVar::NativeTape,
        DebugVar::State,
        DebugVar::TitleShot,
    ];
    if vars.into_iter().any(debug_config::present) {
        return true;
    }
    std::env::var_os("PSIV_DEBUG_BATTLE_RECEIPT").is_some_and(|v| !v.is_empty())
        || std::env::var_os("PSIV_DEBUG_TAPE").is_some_and(|v| !v.is_empty())
}

fn current_location(install: &Install) -> SettingsLocation {
    let args: Vec<OsString> = Os::singleton()
        .get_cmdline_args()
        .as_slice()
        .iter()
        .map(|s| OsString::from(s.to_string()))
        .collect();
    let env_override = std::env::var_os(SETTINGS_ENV);
    resolve_settings_location(
        &args,
        env_override.as_deref(),
        verification_env_active(),
        install,
    )
}

#[derive(Clone, Debug)]
pub(crate) struct SettingsStore {
    path: Option<PathBuf>,
    settings: PlayerSettings,
    verification_neutral: bool,
}

impl Default for SettingsStore {
    fn default() -> Self {
        Self {
            path: None,
            settings: PlayerSettings::default(),
            verification_neutral: true,
        }
    }
}

impl SettingsStore {
    /// Load user settings for the active install (or neutral ephemeral
    /// defaults under scripted / capture verification).
    pub(crate) fn load(install: &Install) -> Self {
        let loc = current_location(install);
        Self::load_from_location(loc)
    }

    pub(crate) fn load_from_location(loc: SettingsLocation) -> Self {
        if loc.verification_neutral {
            return Self {
                path: None,
                settings: PlayerSettings::default(),
                verification_neutral: true,
            };
        }
        let settings = match &loc.path {
            Some(path) => match PlayerSettings::load_or_default(path) {
                Ok(parsed) => parsed,
                Err(error) => {
                    godot_warn!(
                        "settings: failed to read {}; using defaults ({error})",
                        path.display()
                    );
                    PlayerSettings::default()
                }
            },
            None => PlayerSettings::default(),
        };
        Self {
            path: loc.path,
            settings,
            verification_neutral: false,
        }
    }

    pub(crate) fn settings(&self) -> &PlayerSettings {
        &self.settings
    }

    pub(crate) fn settings_mut(&mut self) -> &mut PlayerSettings {
        &mut self.settings
    }

    pub(crate) fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    pub(crate) fn is_verification_neutral(&self) -> bool {
        self.verification_neutral
    }

    /// Persist `self.settings` when backed by a writable path (no-op in
    /// verification-neutral mode).
    pub(crate) fn save(&self) -> Result<(), String> {
        if self.verification_neutral {
            return Ok(());
        }
        let Some(path) = &self.path else {
            return Ok(());
        };
        self.settings
            .save_to_path(path)
            .map_err(|error| error.to_string())
    }

    /// Update just the `mods` section in persisted `settings.json`, if writable.
    /// Returns `Ok(true)` if persisted to `settings.json`, `Ok(false)` when
    /// running in verification-neutral mode (caller may fall back to `mod.json`).
    pub(crate) fn update_mods<F>(install: &Install, mutate: F) -> Result<bool, String>
    where
        F: FnOnce(&mut ModUserSettings),
    {
        let mut store = Self::load(install);
        if store.is_verification_neutral() || store.path().is_none() {
            return Ok(false);
        }
        mutate(&mut store.settings.mods);
        store.save()?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn checkout(root: &Path) -> Install {
        Install::Checkout {
            root: root.to_path_buf(),
        }
    }

    fn installed(user_data: &Path) -> Install {
        Install::Installed {
            user_data: user_data.to_path_buf(),
            executable: user_data.join("psiv"),
        }
    }

    #[test]
    fn explicit_psiv_settings_overrides_isolation() {
        let scratch = psiv_testkit::scratch_dir("settings-explicit");
        let custom = scratch.join("custom.json");
        let loc = resolve_settings_location(
            &["--script", "/repo/tools/native/native_continue.gd"],
            Some(custom.as_os_str()),
            true,
            &checkout(&scratch),
        );
        assert_eq!(loc.path.as_deref(), Some(custom.as_path()));
        assert!(!loc.verification_neutral);
    }

    #[test]
    fn scripted_and_verification_runs_stay_neutral_and_never_touch_disk() {
        let scratch = psiv_testkit::scratch_dir("settings-neutral");
        let disk_path = scratch.join(SETTINGS_FILE);
        let mut custom = PlayerSettings::default();
        custom.audio.muted = true;
        custom.save_to_path(&disk_path).expect("seed disk settings");

        let scripted = resolve_settings_location(
            &["--script", "/repo/tools/native/native_continue.gd"],
            None,
            false,
            &checkout(&scratch),
        );
        assert_eq!(scripted.path, None);
        assert!(scripted.verification_neutral);
        let store = SettingsStore::load_from_location(scripted);
        assert!(store.is_verification_neutral());
        assert!(!store.settings().audio.muted);

        let shot = resolve_settings_location::<&str>(&[], None, true, &installed(&scratch));
        assert!(shot.verification_neutral);
    }

    #[test]
    fn normal_runs_resolve_to_checkout_or_user_data_and_persist() {
        let scratch = psiv_testkit::scratch_dir("settings-persist");
        let loc = resolve_settings_location::<&str>(&[], None, false, &checkout(&scratch));
        assert_eq!(
            loc.path.as_deref(),
            Some(scratch.join(SETTINGS_FILE).as_path())
        );
        assert!(!loc.verification_neutral);

        let mut store = SettingsStore::load_from_location(loc.clone());
        store.settings_mut().gameplay.turbo_multiplier = 4;
        store.save().expect("save");

        let reloaded = SettingsStore::load_from_location(loc);
        assert_eq!(reloaded.settings().gameplay.turbo_multiplier, 4);

        let inst_loc = resolve_settings_location::<&str>(
            &[],
            Some(OsStr::new("")),
            false,
            &installed(&scratch),
        );
        assert_eq!(
            inst_loc.path.as_deref(),
            Some(scratch.join(SETTINGS_FILE).as_path())
        );
    }

    #[test]
    fn portable_mode_resolves_settings_and_honours_psiv_settings_override() {
        let scratch = psiv_testkit::scratch_dir("settings-portable");
        let portable = scratch.join("portable");
        let user_data = scratch.join("os-user");
        let exe = portable.join("psiv.x86_64");
        let install = Install::resolve(
            true,
            user_data,
            exe,
            PathBuf::new(),
            Some(portable.as_os_str()),
        );

        let loc = resolve_settings_location::<&str>(&[], None, false, &install);
        assert_eq!(
            loc.path.as_deref(),
            Some(portable.join(SETTINGS_FILE).as_path())
        );
        assert!(!loc.verification_neutral);

        // Explicit `PSIV_SETTINGS` overrides portable mode.
        let explicit = scratch.join("override.json");
        let overridden =
            resolve_settings_location::<&str>(&[], Some(explicit.as_os_str()), false, &install);
        assert_eq!(overridden.path.as_deref(), Some(explicit.as_path()));
        assert!(!overridden.verification_neutral);

        // Scripted / verification isolation still wins over portable mode when `PSIV_SETTINGS` is unset.
        let scripted = resolve_settings_location(
            &["--script", "tools/native/native_continue.gd"],
            None,
            false,
            &install,
        );
        assert_eq!(scripted.path, None);
        assert!(scripted.verification_neutral);
    }
}
