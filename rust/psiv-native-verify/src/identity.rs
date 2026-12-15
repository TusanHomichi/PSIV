//! Embedded build inputs let a fresh verifier reject stale local binaries.
use serde_json::{Value, json};

/// Maps each workspace input that defines `psiv-native-verify` to its source
/// text at compile time.
pub fn build_inputs() -> Value {
    json!({
        "rust/psiv-native-verify/src/alarm.rs": include_str!("alarm.rs"),
        "rust/psiv-native-verify/src/certification/flags.rs": include_str!("certification/flags.rs"),
        "rust/psiv-native-verify/src/certification/mod.rs": include_str!("certification/mod.rs"),
        "rust/psiv-native-verify/src/certification/plan.rs": include_str!("certification/plan.rs"),
        "rust/psiv-native-verify/src/certification/recipes.rs": include_str!("certification/recipes.rs"),
        "rust/psiv-native-verify/src/certification/schedule.rs": include_str!("certification/schedule.rs"),
        "rust/psiv-native-verify/src/certification/types.rs": include_str!("certification/types.rs"),
        "rust/psiv-native-verify/src/certification/verify.rs": include_str!("certification/verify.rs"),
        "rust/psiv-native-verify/src/ending_credits.rs": include_str!("ending_credits.rs"),
        "rust/psiv-native-verify/src/ending_staff.rs": include_str!("ending_staff.rs"),
        "rust/psiv-native-verify/src/godot.rs": include_str!("godot.rs"),
        "rust/psiv-native-verify/src/godot/command.rs": include_str!("godot/command.rs"),
        "rust/psiv-native-verify/src/godot/pins.rs": include_str!("godot/pins.rs"),
        "rust/psiv-native-verify/src/godot/probe.rs": include_str!("godot/probe.rs"),
        "rust/psiv-native-verify/src/godot/resolve.rs": include_str!("godot/resolve.rs"),
        "rust/psiv-native-verify/src/godot/version.rs": include_str!("godot/version.rs"),
        "rust/psiv-native-verify/src/identity.rs": include_str!("identity.rs"),
        "rust/psiv-native-verify/src/lib.rs": include_str!("lib.rs"),
        "rust/psiv-native-verify/src/main.rs": include_str!("main.rs"),
        "rust/psiv-native-verify/src/memory_verdict.rs": include_str!("memory_verdict.rs"),
        "rust/psiv-native-verify/src/native_rss.rs": include_str!("native_rss.rs"),
        "rust/psiv-native-verify/src/native_rss/bracket.rs": include_str!("native_rss/bracket.rs"),
        "rust/psiv-native-verify/src/order.rs": include_str!("order.rs"),
        "rust/psiv-native-verify/src/run_root.rs": include_str!("run_root.rs"),
        "rust/psiv-native-verify/src/run_root/cleanup.rs": include_str!("run_root/cleanup.rs"),
        "rust/psiv-native-verify/src/run_root/create.rs": include_str!("run_root/create.rs"),
        "rust/psiv-native-verify/src/run_root/git_files.rs": include_str!("run_root/git_files.rs"),
        "rust/psiv-native-verify/src/run_root/prepare.rs": include_str!("run_root/prepare.rs"),
        "rust/psiv-native-verify/src/run_root/snapshot.rs": include_str!("run_root/snapshot.rs"),
        "rust/psiv-native-verify/src/zema.rs": include_str!("zema.rs"),
        "rust/psiv-native-verify/Cargo.toml": include_str!("../Cargo.toml"),
        "rust/Cargo.toml": include_str!("../../Cargo.toml"),
        "rust/Cargo.lock": include_str!("../../Cargo.lock"),
        "rust-toolchain.toml": include_str!("../../../rust-toolchain.toml"),
        "tools/certify_flags.json": include_str!("../../../tools/certify_flags.json")
    })
}
