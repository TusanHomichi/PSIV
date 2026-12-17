//! Native flash-only enemy attack verifier (`psiv-native-verify flash-attack`, `#887`).
//!
//! `tools/verify_native_flash_attack.py` launches this verifier. It reuses
//! [`crate::run_root`], [`crate::godot`], [`crate::certification`], and
//! [`crate::tape`].

pub mod bevy;
pub mod cli;
pub mod orchestrate;
pub mod runner;
pub mod verdict;

/// Relative path to the flash-attack Godot SceneTree driver script.
pub const DRIVER_RELATIVE_PATH: &str = "tools/native/native_flash_attack.gd";

/// Relative path to the battle-animation remainder oracle receipts JSON.
pub const RECEIPTS_RELATIVE_PATH: &str = "oracle/fixtures/battle_animation_remainder.json";

/// Default `(name, formation)` cases: one formation per shared routine body
/// (Locusta `$012` / `0x010C7C` and Sand Newt `$013` / `0x00FCCA`).
pub const DEFAULT_CASES: [(&str, u16); 2] = [("locusta", 0x012), ("sand-newt", 0x013)];

/// Flash attacks each case plays before its cleanup is measured.
pub const DEFAULT_ATTACKS: usize = 3;

/// An untinted body: Godot's identity `self_modulate`, as 8-bit RGBA.
pub const WHITE: [i64; 4] = [255, 255, 255, 255];

/// Default wall-clock budget per case in seconds.
pub const DEFAULT_CASE_TIMEOUT_SECS: u64 = 300;

pub use bevy::{BevyFlashConfig, run_bevy_flash_attack_cases};
pub use cli::{
    FLASH_ATTACK_USAGE, FlashAttackAction, FlashAttackArgs, parse_case, parse_flash_attack_args,
    validate_case_name,
};
pub use orchestrate::run_flash_attack;
pub use runner::{
    FlashAttackError, FlashAttackOutcome, FlashAttackRunConfig, build_flash_godot_command,
    run_flash_attack_cases,
};
pub use verdict::{
    CaseVerdict, FlashAttackCase, FlashAttackReceipt, bevy_verdict, build_case_env,
    default_receipt_dir, flash_attack_count, format_case_line, format_interrupted_line,
    format_summary_line, load_receipt_enemy_ids, verdict, write_receipt,
};
