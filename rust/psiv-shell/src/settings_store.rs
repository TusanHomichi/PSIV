//! Persisted `settings.json` load/save with automatic harness/verification isolation.
//!
//! When an automated verifier or screenshot harness runs (`--script`,
//! `PSIV_DEBUG_SHOT`, `PSIV_DEBUG_SHOT_SCHEDULE`, `PSIV_DEBUG_ROUTE`,
//! `PSIV_NATIVE_TAPE`, `PSIV_DEBUG_STATE`, `PSIV_DEBUG_TITLE_SHOT`,
//! `PSIV_DEBUG_OPENING_INPUT`, `PSIV_DEBUG_HOUSE_ANSWER`, `PSIV_DEBUG_BATTLE_RECEIPT`, `PSIV_DEBUG_TAPE`)
//! and `PSIV_SETTINGS` is
//! unset, settings stay ephemeral in memory with `verification_neutral = true`
//! so existing 3x oracle captures and deterministic verification runs never
//! read or mutate the player's `settings.json`.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

pub use kit_settings::{SaveOutcome, Store};
use psiv_data::mods::MigrationScan;
use psiv_data::{ModSettings, PlayerSettings, PsivSettings, SETTINGS_FILE};
use psiv_frame::harness::{DebugVar, LaunchSelectors};

use crate::install::Install;

pub const SETTINGS_ENV: &str = "PSIV_SETTINGS";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettingsLocation {
    pub path: Option<PathBuf>,
    pub verification_neutral: bool,
}

/// Pure path resolver for `settings.json`.
pub fn resolve_settings_location<A: AsRef<OsStr>>(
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

pub fn verification_env_active(selectors: &LaunchSelectors) -> bool {
    let vars = [
        DebugVar::Shot,
        DebugVar::ShotSchedule,
        DebugVar::Route,
        DebugVar::NativeTape,
        DebugVar::OpeningInput,
        DebugVar::HouseAnswer,
        DebugVar::State,
        DebugVar::TitleShot,
    ];
    if vars.into_iter().any(|var| selectors.present(var)) {
        return true;
    }
    std::env::var_os("PSIV_DEBUG_BATTLE_RECEIPT").is_some_and(|v| !v.is_empty())
        || std::env::var_os("PSIV_DEBUG_TAPE").is_some_and(|v| !v.is_empty())
}

/// Where a run's settings live.
#[derive(Debug)]
enum Backing {
    /// Scripted or capture runs: defaults in memory, and the player's file
    /// is never opened.
    Neutral(PsivSettings),
    /// The player's `settings.json`, as the kit loaded it (migrated, or
    /// locked when a newer or too-old release wrote it).
    File(Store<PlayerSettings>),
}

/// The run's one settings store, owned by the host frame (or, after a failed
/// mod boot, by the error screen it hands it to): every read and every save
/// goes through it, so no screen re-reads or overwrites the file behind it.
#[derive(Debug)]
pub struct SettingsStore {
    backing: Backing,
}

impl Default for SettingsStore {
    fn default() -> Self {
        Self {
            backing: Backing::Neutral(PsivSettings::default()),
        }
    }
}

impl SettingsStore {
    pub fn open(loc: SettingsLocation, scan: &MigrationScan) -> Self {
        let backing = match loc.path {
            Some(path) if !loc.verification_neutral => {
                Backing::File(Store::open(&path, scan.input()))
            }
            _ => Backing::Neutral(PsivSettings::default()),
        };
        Self { backing }
    }

    /// Ephemeral verification-neutral settings held purely in memory.
    #[must_use]
    pub fn neutral(settings: PsivSettings) -> Self {
        Self {
            backing: Backing::Neutral(settings),
        }
    }

    /// Whether the loaded settings originated from an existing file (not defaults).
    #[must_use]
    pub fn from_file(&self) -> bool {
        match &self.backing {
            Backing::Neutral(_) => false,
            Backing::File(Store::Writable(store)) => store.from_file(),
            Backing::File(Store::Locked(store)) => store.from_file(),
        }
    }

    /// Whether pending in-memory edits have not been written to disk yet.
    #[must_use]
    pub fn is_dirty(&self) -> bool {
        match &self.backing {
            Backing::Neutral(_) => false,
            Backing::File(Store::Writable(store)) => store.is_dirty(),
            Backing::File(Store::Locked(store)) => store.is_dirty(),
        }
    }

    /// The whole file: the mod list and the game's block.
    pub fn all(&self) -> &PsivSettings {
        match &self.backing {
            Backing::Neutral(settings) => settings,
            Backing::File(store) => store.settings(),
        }
    }

    /// PSIV's own block.
    pub fn settings(&self) -> &PlayerSettings {
        &self.all().game
    }

    /// The saved mod list.
    pub fn mods(&self) -> &ModSettings {
        &self.all().mods
    }

    pub fn path(&self) -> Option<&Path> {
        match &self.backing {
            Backing::Neutral(_) => None,
            Backing::File(Store::Writable(store)) => Some(store.path()),
            Backing::File(Store::Locked(store)) => Some(store.path()),
        }
    }

    pub fn is_verification_neutral(&self) -> bool {
        matches!(self.backing, Backing::Neutral(_))
    }

    /// Only offer mod actions that persist a new list when the store can save.
    pub fn can_save(&self) -> bool {
        matches!(self.backing, Backing::File(Store::Writable(_)))
    }

    /// What loading told the player once (a migration, a damaged file set
    /// aside, a newer file left untouched), if anything.
    pub fn load_notice(&self) -> Option<String> {
        match &self.backing {
            Backing::Neutral(_) => None,
            Backing::File(store) => store.load_notice(),
        }
    }

    /// The standing note for the settings screen: why saving is locked, or
    /// why the last save failed.
    pub fn status_note(&self) -> Option<String> {
        match &self.backing {
            Backing::Neutral(_) => None,
            Backing::File(store) => store.status_note(),
        }
    }

    /// Updates PSIV's block (sanitized) in memory without writing to disk yet.
    pub fn edit_game(&mut self, updated: PlayerSettings) {
        let updated = updated.sanitized();
        self.edit(|settings| settings.game = updated);
    }

    /// Updates the mod list in memory without writing to disk yet.
    pub fn edit_mods(&mut self, mods: ModSettings) {
        self.edit(|settings| settings.mods = mods);
    }

    /// Writes pending changes to disk when writable and dirty, leaving
    /// verification-neutral or unmodified stores untouched.
    pub fn save_if_dirty(&mut self) -> SaveOutcome {
        match &mut self.backing {
            Backing::Neutral(_) => SaveOutcome::Clean,
            Backing::File(store) => store.save_if_dirty(),
        }
    }

    /// Replaces PSIV's block (sanitized) and saves it.
    ///
    /// # Errors
    ///
    /// Saving is locked this session, or the write failed; the change stays
    /// in memory either way.
    pub fn replace_game(&mut self, updated: PlayerSettings) -> Result<(), String> {
        self.edit_game(updated);
        saved(self.save_if_dirty())
    }

    /// Replaces the saved mod list and saves it. Callers pass what
    /// `psiv_data::mods::entries_to_save` allowed, never a plan's entries
    /// unasked.
    ///
    /// # Errors
    ///
    /// As [`Self::replace_game`].
    pub fn replace_mods(&mut self, mods: ModSettings) -> Result<(), String> {
        self.edit_mods(mods);
        saved(self.save_if_dirty())
    }

    fn edit(&mut self, f: impl FnOnce(&mut PsivSettings)) {
        match &mut self.backing {
            Backing::Neutral(settings) => f(settings),
            Backing::File(store) => store.edit(f),
        }
    }
}

fn saved(outcome: SaveOutcome) -> Result<(), String> {
    match outcome {
        SaveOutcome::Locked(reason) => {
            Err(format!("{reason}; changes this session will not be saved"))
        }
        SaveOutcome::Failed(error) => Err(error.to_string()),
        // Written (a directory that would not sync still counts as saved).
        _ => Ok(()),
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

    fn no_packs() -> MigrationScan {
        MigrationScan::default()
    }

    #[test]
    fn scripted_and_verification_runs_stay_neutral_and_never_touch_disk() {
        let scratch = psiv_testkit::scratch_dir("settings-neutral");
        let disk_path = scratch.join(SETTINGS_FILE);
        let mut seeded = SettingsStore::open(
            SettingsLocation {
                path: Some(disk_path.clone()),
                verification_neutral: false,
            },
            &no_packs(),
        );
        let mut muted = seeded.settings().clone();
        muted.audio.muted = true;
        seeded.replace_game(muted).expect("seed disk settings");
        let on_disk = std::fs::read(&disk_path).unwrap();

        let scripted = resolve_settings_location(
            &["--script", "/repo/tools/native/native_continue.gd"],
            None,
            false,
            &checkout(&scratch),
        );
        assert_eq!(scripted.path, None);
        assert!(scripted.verification_neutral);
        let mut store = SettingsStore::open(scripted, &no_packs());
        assert!(store.is_verification_neutral());
        assert!(!store.settings().audio.muted);
        let mut turbo = store.settings().clone();
        turbo.gameplay.turbo_multiplier = 4;
        store.replace_game(turbo).unwrap();
        assert_eq!(
            std::fs::read(&disk_path).unwrap(),
            on_disk,
            "a neutral run never writes"
        );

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

        let mut store = SettingsStore::open(loc.clone(), &no_packs());
        assert!(store.can_save());
        let mut updated = store.settings().clone();
        updated.gameplay.turbo_multiplier = 4;
        store.replace_game(updated).expect("save");

        let reloaded = SettingsStore::open(loc, &no_packs());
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
    fn a_file_from_a_newer_release_is_never_written_and_says_why() {
        let scratch = psiv_testkit::scratch_dir("settings-newer");
        let path = scratch.join(SETTINGS_FILE);
        let newer = br#"{"format_version": 99, "mods": {}, "game": {}}"#;
        std::fs::write(&path, newer).unwrap();
        let loc = SettingsLocation {
            path: Some(path.clone()),
            verification_neutral: false,
        };
        let mut store = SettingsStore::open(loc, &no_packs());
        assert!(!store.can_save());
        let mut updated = store.settings().clone();
        updated.audio.muted = true;
        let err = store
            .replace_game(updated)
            .expect_err("a locked file refuses the save");
        assert!(err.contains("will not be saved"), "{err}");
        assert!(store.settings().audio.muted, "the change stays in memory");
        assert!(store.status_note().is_some());
        assert_eq!(std::fs::read(&path).unwrap(), newer);
    }

    /// The game's pack could not be read, so there was no scan for an older
    /// file to migrate against: it is kept as it is, and the settings screen
    /// says why changes are not saved.
    #[test]
    fn an_older_file_met_without_a_pack_scan_is_kept_and_says_why() {
        let scratch = psiv_testkit::scratch_dir("settings-unscanned");
        let path = scratch.join(SETTINGS_FILE);
        let legacy = br#"{"format_version": 2, "mods": {"enabled": ["zeta"]}}"#;
        std::fs::write(&path, legacy).unwrap();
        let loc = SettingsLocation {
            path: Some(path.clone()),
            verification_neutral: false,
        };
        let unscanned = MigrationScan::unscanned("the game's pack could not be read");
        let mut store = SettingsStore::open(loc, &unscanned);
        assert!(!store.can_save());
        let mut updated = store.settings().clone();
        updated.audio.muted = true;
        store
            .replace_game(updated)
            .expect_err("a locked file refuses the save");
        let note = store.status_note().expect("the screen says why");
        assert!(note.contains("could not be read"), "{note}");
        assert_eq!(std::fs::read(&path).unwrap(), legacy);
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

    #[test]
    fn neutral_deferred_edits_and_noop_save_if_dirty_match_store_contract() {
        let scratch = psiv_testkit::scratch_dir("settings-deferred");
        let missing = scratch.join(SETTINGS_FILE);

        // Missing file: can_save, not from_file, not dirty, no-op save leaves disk untouched.
        let mut store = SettingsStore::open(
            SettingsLocation {
                path: Some(missing.clone()),
                verification_neutral: false,
            },
            &no_packs(),
        );
        assert!(!store.from_file());
        assert!(store.can_save());
        assert!(!store.is_dirty());
        assert!(matches!(store.save_if_dirty(), SaveOutcome::Clean));
        assert!(!missing.exists());

        // Deferred edit sets dirty without writing yet; save_if_dirty persists and clears dirty.
        let mut updated = store.settings().clone();
        updated.graphics.window_scale = 2;
        store.edit_game(updated);
        assert!(store.is_dirty());
        assert!(!missing.exists());
        assert!(matches!(store.save_if_dirty(), SaveOutcome::Saved));
        assert!(!store.is_dirty());
        assert!(missing.is_file());

        // Reopening existing file reports from_file and leaves bytes identical when clean.
        let initial_bytes = std::fs::read(&missing).unwrap();
        let mut reopened = SettingsStore::open(
            SettingsLocation {
                path: Some(missing.clone()),
                verification_neutral: false,
            },
            &no_packs(),
        );
        assert!(reopened.from_file());
        assert!(!reopened.is_dirty());
        assert!(matches!(reopened.save_if_dirty(), SaveOutcome::Clean));
        assert_eq!(std::fs::read(&missing).unwrap(), initial_bytes);

        // Neutral constructor stays ephemeral and never saves.
        let mut custom = PsivSettings::default();
        custom.game.audio.muted = true;
        let mut neutral = SettingsStore::neutral(custom);
        assert!(neutral.is_verification_neutral());
        assert!(!neutral.from_file());
        assert!(!neutral.can_save());
        assert!(!neutral.is_dirty());
        assert!(neutral.settings().audio.muted);
        let mut unmuted = neutral.settings().clone();
        unmuted.audio.muted = false;
        neutral.edit_game(unmuted);
        assert!(!neutral.settings().audio.muted);
        assert!(matches!(neutral.save_if_dirty(), SaveOutcome::Clean));
    }
}
