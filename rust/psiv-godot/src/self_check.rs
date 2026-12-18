//! Godot `--self-check` CLI entry adapter delegating to [`psiv_shell::self_check`].
//!
//! Runs before any Godot scene nodes are allocated so exiting produces zero
//! leaked nodes and a deterministic `0` (PASS) or `1` (FAIL) process status.

use std::ffi::OsString;
use std::path::PathBuf;

use godot::classes::{AudioServer, Os};
use godot::obj::Singleton;
use godot::prelude::*;
use psiv_shell::install::{self, DATA_DIR_ENV};
use psiv_shell::save_dir;
use psiv_shell::self_check::{
    SelfCheckReport, is_self_check_requested, run_audio_check, run_pack_and_sim_checks,
    run_save_dir_check, run_settings_check,
};

/// Checks Godot's `OS` command-line arguments for `--self-check`.
pub(crate) fn is_requested_from_os() -> bool {
    let os = Os::singleton();
    let collect = |arr: PackedStringArray| -> Vec<String> {
        arr.as_slice().iter().map(GString::to_string).collect()
    };
    is_self_check_requested(
        &collect(os.get_cmdline_args()),
        &collect(os.get_cmdline_user_args()),
    )
}

/// Runs the full `--self-check` suite, prints the 1-page verdict, and returns
/// process exit code `0` (PASS) or `1` (FAIL).
pub(crate) fn run_and_report() -> i32 {
    let install = crate::install::current_install();
    let (selected_pack, _) = install::pack_directory(&install);
    let os = Os::singleton();
    let executable = PathBuf::from(os.get_executable_path().to_string());
    let cwd = std::env::current_dir().ok();

    // 1 & 2. Pack load (active pack or sandbox fallback) and deterministic simulation digest.
    let (pack_item, sim_item, loaded_data) =
        run_pack_and_sim_checks(&install, &selected_pack, Some(&executable), cwd.as_deref());

    // 3. Settings load and JSON round-trip.
    let folder = psiv_shell::mod_boot::folder_catalog(&install, &selected_pack);
    let store =
        crate::settings_store::load(&install, &psiv_shell::mod_boot::migration_scan(&folder));
    let settings_item = run_settings_check(&store);

    // 4. Save directory writability probe (isolated, never touches `.sram`).
    let user_data = PathBuf::from(os.get_user_data_dir().to_string());
    let data_dir_env = std::env::var_os(DATA_DIR_ENV);
    let portable_root =
        install::resolve_portable_data_root(data_dir_env.as_deref(), Some(&executable));
    let default_saves = save_dir::resolve_default_saves_dir(&user_data, portable_root.as_deref());
    let save_override = std::env::var_os(save_dir::SAVE_DIR_ENV);
    let raw_args: Vec<OsString> = std::env::args_os().collect();
    let save_item = run_save_dir_check(&raw_args, save_override.as_deref(), &default_saves);

    // 5. Audio server init + synth check (compatible with `--audio-driver Dummy`).
    let audio_server = AudioServer::singleton();
    let driver = audio_server.get_driver_name().to_string();
    let mix_rate = audio_server.get_mix_rate();
    let buses = audio_server.get_bus_count();
    let audio_item = run_audio_check(
        mix_rate.is_finite() && mix_rate > 0.0 && buses >= 1,
        &format!("driver={driver} mix_rate={mix_rate:.0}Hz buses={buses}"),
        &format!("driver={driver}"),
        loaded_data.as_ref(),
    );

    let report = SelfCheckReport {
        items: vec![pack_item, sim_item, settings_item, save_item, audio_item],
    };
    let text = report.format();
    godot_print!("{text}");
    report.exit_code()
}
