use std::fs;
use std::path::Path;
use std::process::Command;

use psiv_bevy_preview::controls::default_sandbox_pack;
use psiv_bevy_preview::isolation::hash_directory_tree;
use psiv_bevy_preview::windowed::{SettingsState, preview_default_settings};
use psiv_data::mods::MigrationScan;
use psiv_shell::settings_store::{SaveOutcome, SettingsLocation};

use crate::{bin, refuse_before_window, unique_temp};

#[test]
fn settings_store_cli_help_and_state_roundtrip_contracts() {
    let help = Command::new(bin()).arg("--help").output().expect("help");
    assert!(help.status.success());
    let help_text = String::from_utf8_lossy(&help.stdout);
    assert!(help_text.contains("--settings"));
    assert!(help_text.contains("kit-settings::Store"));

    let root = unique_temp("store-contract");
    fs::create_dir_all(&root).unwrap();

    let path = root.join("player.json");
    let mut state = SettingsState::open(
        SettingsLocation {
            path: Some(path.clone()),
            verification_neutral: false,
        },
        &MigrationScan::default(),
    );
    assert!(state.can_save());
    assert!(!state.from_file());
    assert!(matches!(state.save_if_dirty(), SaveOutcome::Clean));
    assert!(!path.exists());

    let mut updated = preview_default_settings();
    updated.audio.master_pct = 62;
    state.replace_game(updated).expect("persist settings");
    assert!(path.is_file());

    let reopened = SettingsState::open(
        SettingsLocation {
            path: Some(path.clone()),
            verification_neutral: false,
        },
        &MigrationScan::default(),
    );
    assert!(reopened.from_file());
    assert_eq!(reopened.settings().audio.master_pct, 62);

    let neutral = SettingsState::neutral(preview_default_settings());
    assert!(neutral.is_verification_neutral());
    assert!(!neutral.can_save());

    // Sibling path overlapping an explicit --mod dir fails before scratch.
    let overlay = root.join("mod-overlay");
    fs::create_dir_all(&overlay).unwrap();
    fs::write(
        overlay.join("mod.json"),
        br#"{"schema_version":1,"id":"test-mod","name":"Test","version":"1.0.0","kind":"overlay"}"#,
    )
    .unwrap();
    refuse_before_window(
        Command::new(bin())
            .arg("--mod")
            .arg(&overlay)
            .arg("--settings")
            .arg(overlay.join("inside.json")),
        &root,
        &["overlaps"],
    );

    fs::remove_dir_all(&root).unwrap();
}

fn run_finite_with_settings(pack: &Path, settings_path: &Path, scratch: &Path) {
    let output = Command::new(bin())
        .arg("--pack")
        .arg(pack)
        .arg("--scratch")
        .arg(scratch)
        .arg("--settings")
        .arg(settings_path)
        .args(["--software-vulkan", "--max-frames", "2"])
        .output()
        .expect("spawn psiv-bevy-window");
    assert!(
        output.status.success(),
        "psiv-bevy-window failed (status={}):\nstdout:\n{}\nstderr:\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let receipt = stdout
        .lines()
        .find(|line| line.starts_with("windowed-exit "))
        .expect("window receipt");
    assert!(receipt.contains("reason=max-frames"), "{receipt}");
    assert!(receipt.contains(" backend=Vulkan "), "{receipt}");
    assert!(receipt.contains(" device_type=Cpu "), "{receipt}");
}

#[test]
#[ignore = "requires Xvfb/display server and software Vulkan (lavapipe) ICD"]
fn xvfb_lavapipe_v2_newer_missing_and_damaged_settings_preserve_invariants() {
    let pack = default_sandbox_pack();
    let initial_pack_hash = hash_directory_tree(&pack).unwrap();
    let root = unique_temp("xvfb-settings-store");
    fs::create_dir_all(&root).unwrap();

    // 1. Legacy v2 settings stay untouched on disk on a no-op run.
    let v2_path = root.join("v2.json");
    let v2_bytes = br#"{"graphics":{"aspect_mode":"retail4x3","window_scale":2}}"#;
    fs::write(&v2_path, v2_bytes).unwrap();
    run_finite_with_settings(&pack, &v2_path, &root.join("scratch-v2"));
    assert_eq!(fs::read(&v2_path).unwrap(), v2_bytes);
    assert!(!root.join("v2.json.v2.bak").exists());

    // 2. Newer format_version stays untouched on disk (locked).
    let newer_path = root.join("newer.json");
    let newer_bytes = br#"{"format_version":999,"mods":{},"game":{"audio":{"muted":true}}}"#;
    fs::write(&newer_path, newer_bytes).unwrap();
    run_finite_with_settings(&pack, &newer_path, &root.join("scratch-newer"));
    assert_eq!(fs::read(&newer_path).unwrap(), newer_bytes);

    // 3. Missing file stays absent on disk on a no-op run.
    let missing_path = root.join("missing.json");
    run_finite_with_settings(&pack, &missing_path, &root.join("scratch-missing"));
    assert!(!missing_path.exists());

    // 4. Damaged file is quarantined aside as .damaged and defaults boot cleanly.
    let damaged_path = root.join("damaged.json");
    let damaged_bytes = b"{not-json";
    fs::write(&damaged_path, damaged_bytes).unwrap();
    run_finite_with_settings(&pack, &damaged_path, &root.join("scratch-damaged"));
    assert!(!damaged_path.exists());
    assert_eq!(
        fs::read(root.join("damaged.json.damaged")).unwrap(),
        damaged_bytes
    );

    assert_eq!(hash_directory_tree(&pack).unwrap(), initial_pack_hash);
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn cli_fails_existing_scratch_or_bad_seed_before_quarantining_damaged_settings() {
    let root = unique_temp("pre-open-guards");
    fs::create_dir_all(&root).unwrap();

    let damaged_path = root.join("damaged.json");
    let damaged_bytes = b"{not-json";
    fs::write(&damaged_path, damaged_bytes).unwrap();

    // 1. Existing --scratch fails before Store::open quarantines damaged settings.
    let existing_scratch = root.join("existing-scratch");
    fs::create_dir_all(&existing_scratch).unwrap();
    let scratch_out = Command::new(bin())
        .arg("--scratch")
        .arg(&existing_scratch)
        .arg("--settings")
        .arg(&damaged_path)
        .output()
        .expect("spawn psiv-bevy-window");
    assert!(!scratch_out.status.success());
    assert_eq!(fs::read(&damaged_path).unwrap(), damaged_bytes);
    assert!(!root.join("damaged.json.damaged").exists());

    // 2. Missing --seed-slot-0 fails before creating scratch or quarantining damaged settings.
    let fresh_scratch = root.join("fresh-scratch");
    let seed_out = Command::new(bin())
        .arg("--scratch")
        .arg(&fresh_scratch)
        .arg("--seed-slot-0")
        .arg(root.join("missing.sram"))
        .arg("--settings")
        .arg(&damaged_path)
        .output()
        .expect("spawn psiv-bevy-window");
    assert!(!seed_out.status.success());
    assert!(!fresh_scratch.exists());
    assert_eq!(fs::read(&damaged_path).unwrap(), damaged_bytes);
    assert!(!root.join("damaged.json.damaged").exists());

    fs::remove_dir_all(&root).unwrap();
}
