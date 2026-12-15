//! Integration tests for the Rust Godot resolver, pin generator, runtime-env
//! lookup, and safe run-root command builder (`psiv_native_verify::godot`).

mod command;
mod helpers;
mod pins;
mod resolution;
#[expect(dead_code, reason = "shared run-root test fixture")]
#[path = "../run_root_common/mod.rs"]
mod run_root_common;
mod version;
