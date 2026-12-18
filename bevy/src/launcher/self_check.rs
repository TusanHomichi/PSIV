//! Bevy `--self-check` verification runner backed by [`psiv_shell::self_check`].

use psiv_shell::install::{prepare_sandbox_pack, resolve_portable_data_root};
use psiv_shell::mod_boot::{folder_catalog, migration_scan};
use psiv_shell::save_dir::resolve_default_saves_dir;
use psiv_shell::self_check::{
    SelfCheckReport, run_audio_check, run_pack_and_sim_checks, run_save_dir_check,
    run_settings_check,
};
use psiv_shell::settings_store::SettingsStore;

use super::{LauncherConfig, non_empty_override, resolve_launcher_paths};

/// Executes all five headless `--self-check` checks (`pack`, `simulation`,
/// `settings`, `save_dir`, `audio`) without creating a window or touching saves.
#[must_use]
pub fn run_self_check(config: &LauncherConfig) -> SelfCheckReport {
    let paths = resolve_launcher_paths(config, None, false);
    let mut selected_pack = paths.pack_paths.read.clone();
    if config.sandbox
        && config.pack_override.is_none()
        && let Ok(sandbox_pack) = prepare_sandbox_pack(&paths.install)
    {
        selected_pack = sandbox_pack;
    }

    let (pack_item, sim_item, loaded_data) = run_pack_and_sim_checks(
        &paths.install,
        &selected_pack,
        config.env.exe_path.as_deref(),
        config.env.fallback_user_data_root.as_deref(),
    );

    let folder = folder_catalog(&paths.install, &selected_pack);
    let scan = migration_scan(&folder);
    let store = SettingsStore::open(paths.settings_location.clone(), &scan);
    let settings_item = run_settings_check(&store);

    let data_dir_env = non_empty_override(
        config.data_dir_override.as_ref(),
        config.env.data_dir_env.as_ref(),
    );
    let save_override = non_empty_override(
        config.save_dir_override.as_ref(),
        config.env.save_dir_env.as_ref(),
    );
    let portable_root = resolve_portable_data_root(data_dir_env, config.env.exe_path.as_deref());
    let default_saves = resolve_default_saves_dir(
        paths
            .install
            .user_data()
            .unwrap_or_else(|| paths.install.data_root()),
        portable_root.as_deref(),
    );
    let save_item = run_save_dir_check(&config.env.argv, save_override, &default_saves);

    let (host_audio_ok, host_audio_detail) =
        crate::audio::probe_host_audio(&store.all().game.audio);
    let audio_item = run_audio_check(
        host_audio_ok,
        &host_audio_detail,
        "engine=bevy_audio",
        loaded_data.as_ref(),
    );

    SelfCheckReport {
        items: vec![pack_item, sim_item, settings_item, save_item, audio_item],
    }
}

/// Runs [`run_self_check`], prints the formatted report to stdout, and returns exit code `0`/`1`.
#[must_use]
pub fn run_self_check_cli(config: &LauncherConfig) -> i32 {
    let report = run_self_check(config);
    println!("{}", report.format());
    report.exit_code()
}
