//! Integration tests for the Rust Godot resolver, pin generator, runtime-env
//! lookup, safe run-root command builder, and `psiv-native-verify godot` CLI
//! (`psiv_native_verify::godot`).

mod cli;
mod command;
mod helpers;
#[cfg(target_os = "linux")]
mod live;
mod pins;
mod resolution;
#[cfg(unix)]
mod run_cli;
#[expect(dead_code, reason = "shared run-root test fixture")]
#[path = "../run_root_common/mod.rs"]
mod run_root_common;
#[cfg(target_os = "linux")]
#[expect(dead_code, reason = "shared signal and orphan supervision helpers")]
#[path = "../certification/signals/helpers.rs"]
mod signal_helpers;
#[cfg(target_os = "linux")]
mod signals;
mod version;

#[cfg(target_os = "linux")]
#[test]
fn psiv_gate_lock_helper() {
    signal_helpers::run_gate_lock_helper_if_requested();
}

#[cfg(target_os = "linux")]
#[test]
fn detached_orphan_helper() {
    signal_helpers::run_detached_orphan_helper_if_requested();
}
