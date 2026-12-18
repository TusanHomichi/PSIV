//! Engine-free desktop shell models, settings persistence, mod boot,
//! install/ROM discovery, and save-directory policy for PSIV.
//!
//! Holds no Godot or Bevy dependencies so host bridges (`psiv-godot` and the
//! Bevy desktop shell) can share view models and path/profile contracts
//! without coupling UI state to an engine.

pub mod backdrop;
pub mod hot_reload;
pub mod install;
pub mod mod_boot;
pub mod mod_ui;
pub mod options_model;
pub mod options_nav;
pub mod options_rebind;
pub mod pack_setup;
pub mod pack_setup_scan;
pub mod pause_model;
pub mod presentation;
pub mod save_dir;
pub mod self_check;
pub mod settings_store;
pub mod sfx;
pub mod shell_hud;
#[cfg(any(test, feature = "test-support"))]
pub mod test_support;
pub mod toast;
