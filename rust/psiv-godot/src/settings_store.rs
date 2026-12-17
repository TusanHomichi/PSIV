//! Thin Godot adapter feeding OS command-line arguments and launch selectors
//! into [`psiv_shell::settings_store`].

use std::ffi::OsString;

use godot::classes::Os;
use godot::obj::Singleton;
use psiv_data::mods::MigrationScan;
use psiv_shell::install::Install;
use psiv_shell::settings_store::{
    SETTINGS_ENV, SettingsLocation, SettingsStore, resolve_settings_location,
    verification_env_active,
};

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
        verification_env_active(crate::debug_config::selectors()),
        install,
    )
}

/// Loads the run's settings store for `install` using `scan`, or stays
/// ephemeral when scripted / capture verification is active.
pub(crate) fn load(install: &Install, scan: &MigrationScan) -> SettingsStore {
    SettingsStore::open(current_location(install), scan)
}
