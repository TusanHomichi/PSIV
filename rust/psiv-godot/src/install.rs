//! Thin Godot host adapter over [`psiv_shell::install`].

use std::path::PathBuf;

use godot::classes::{Os, ProjectSettings};
use godot::obj::Singleton;
use psiv_shell::install::{DATA_DIR_ENV, Install};

/// Resolves this run's install layout from Godot's runtime environment.
pub(crate) fn current_install() -> Install {
    let os = Os::singleton();
    let is_template = os.has_feature("template");
    let user_data = PathBuf::from(os.get_user_data_dir().to_string());
    let executable = PathBuf::from(os.get_executable_path().to_string());
    let checkout_root = if is_template {
        PathBuf::new()
    } else {
        PathBuf::from(
            ProjectSettings::singleton()
                .globalize_path("res://..")
                .to_string(),
        )
    };
    let data_dir_env = std::env::var_os(DATA_DIR_ENV);
    Install::resolve(
        is_template,
        user_data,
        executable,
        checkout_root,
        data_dir_env.as_deref(),
    )
}
