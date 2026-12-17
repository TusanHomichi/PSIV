//! Thin Godot logging and path bridge over [`psiv_shell::save_dir`].

use std::ffi::OsString;
use std::path::PathBuf;

use godot::classes::Os;
use godot::obj::Singleton;
use godot::prelude::{godot_error, godot_print, godot_warn};
use psiv_data::PackOverlay;
use psiv_shell::install::DATA_DIR_ENV;
use psiv_shell::save_dir::{
    ResolvedSaveStore, SAVE_DIR_ENV, SaveProfileNotice, resolve_session_save,
};

fn log_notice(notice: &SaveProfileNotice) {
    match notice {
        SaveProfileNotice::Diff(diff) => {
            if !diff.added.is_empty() {
                godot_warn!("mod save profile notice: added mods {:?}", diff.added);
            }
            if !diff.removed.is_empty() {
                godot_warn!("mod save profile notice: removed mods {:?}", diff.removed);
            }
            if diff.order_changed {
                godot_warn!("mod save profile notice: mod load order changed");
            }
            for (id, prev, curr) in &diff.version_changes {
                godot_print!(
                    "mod save profile notice: mod `{id}` version changed ({prev} -> {curr})"
                );
            }
        }
        SaveProfileNotice::Unreadable(error) => {
            godot_warn!("could not read existing mod save profile: {error}");
        }
        SaveProfileNotice::Moved(legacy) => {
            godot_warn!(
                "saves for these mods moved; an older release kept them in {}",
                legacy.dir.display()
            );
        }
    }
}

/// Resolves the run's save store through [`psiv_shell::save_dir::resolve_session_save`]
/// and logs notices, modded isolation paths, or refusals via Godot.
pub(crate) fn session_store(overlay: &PackOverlay) -> ResolvedSaveStore {
    let override_dir = std::env::var_os(SAVE_DIR_ENV);
    let os = Os::singleton();
    let user_data = PathBuf::from(os.get_user_data_dir().to_string());
    let executable = PathBuf::from(os.get_executable_path().to_string());
    let data_dir_env = std::env::var_os(DATA_DIR_ENV);
    let arguments: Vec<OsString> = std::env::args_os().collect();
    match resolve_session_save(
        overlay,
        &user_data,
        &executable,
        data_dir_env.as_deref(),
        override_dir.as_deref(),
        &arguments,
    ) {
        Ok(plan) => {
            if let Some(notice) = &plan.notice {
                log_notice(notice);
            }
            if plan.modded {
                godot_print!("modded save directory: {}", plan.directory.display());
            }
            ResolvedSaveStore {
                store: Some(plan.store),
                notice: plan.notice,
            }
        }
        Err(error) => {
            godot_error!("save slot scan refused: {error}");
            ResolvedSaveStore {
                store: None,
                notice: None,
            }
        }
    }
}
