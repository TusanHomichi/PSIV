use std::fs;
use std::process::Command;

use bevy::prelude::Vec2;
use psiv_bevy_preview::controls::default_sandbox_pack;
use psiv_bevy_preview::isolation::hash_directory_tree;
use psiv_bevy_preview::shell::{
    OverlayBounds, ShellNavStack, ShellOverlay, build_shell_pixel_ttf, ui_scale_factor,
};

use super::{bin, unique_temp};

#[test]
fn shell_primitives_and_pause_drawer_cli_contracts() {
    let help = Command::new(bin())
        .arg("--help")
        .output()
        .expect("spawn psiv-bevy-window --help");
    assert!(help.status.success());
    let stdout = String::from_utf8_lossy(&help.stdout);
    assert!(
        stdout.contains("--open-pause-drawer"),
        "expected --open-pause-drawer in --help:\n{stdout}"
    );
    assert!(
        stdout.contains("--open-options"),
        "expected --open-options in --help:\n{stdout}"
    );
    assert!(
        stdout.contains("--open-mods"),
        "expected --open-mods in --help:\n{stdout}"
    );

    // --open-pause-drawer, --open-options, and --open-mods conflict cleanly.
    let root = unique_temp("shell-drawer-guard");
    fs::create_dir_all(&root).unwrap();
    let scratch = root.join("unused-scratch");
    let conflict = Command::new(bin())
        .arg("--pack")
        .arg(default_sandbox_pack())
        .arg("--scratch")
        .arg(&scratch)
        .args(["--open-pause-drawer", "--open-options"])
        .output()
        .expect("spawn psiv-bevy-window conflict");
    assert!(!conflict.status.success());
    assert!(!scratch.exists());

    let conflict_mods = Command::new(bin())
        .arg("--pack")
        .arg(default_sandbox_pack())
        .arg("--scratch")
        .arg(&scratch)
        .args(["--open-options", "--open-mods"])
        .output()
        .expect("spawn psiv-bevy-window --open-options --open-mods");
    assert!(!conflict_mods.status.success());
    assert!(!scratch.exists());

    // --open-pause-drawer with --max-steps (without --max-frames) must fail closed before writes.
    let refused = Command::new(bin())
        .arg("--pack")
        .arg(default_sandbox_pack())
        .arg("--scratch")
        .arg(&scratch)
        .args(["--open-pause-drawer", "--max-steps", "4"])
        .output()
        .expect("spawn psiv-bevy-window");
    assert!(!refused.status.success());
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(
        stderr.contains("--open-pause-drawer pauses simulation steps"),
        "unexpected stderr:\n{stderr}"
    );
    assert!(!scratch.exists());

    // --open-options with --max-steps (without --max-frames) must fail closed before writes.
    let refused_opt = Command::new(bin())
        .arg("--pack")
        .arg(default_sandbox_pack())
        .arg("--scratch")
        .arg(&scratch)
        .args(["--open-options", "--max-steps", "5"])
        .output()
        .expect("spawn psiv-bevy-window --open-options --max-steps");
    assert!(!refused_opt.status.success());
    let stderr_opt = String::from_utf8_lossy(&refused_opt.stderr);
    assert!(
        stderr_opt.contains("--open-options pauses simulation steps"),
        "unexpected stderr:\n{stderr_opt}"
    );
    assert!(!scratch.exists());

    // --open-mods with --max-steps (without --max-frames) must fail closed before writes.
    let refused_mods = Command::new(bin())
        .arg("--pack")
        .arg(default_sandbox_pack())
        .arg("--scratch")
        .arg(&scratch)
        .args(["--open-mods", "--max-steps", "5"])
        .output()
        .expect("spawn psiv-bevy-window --open-mods --max-steps");
    assert!(!refused_mods.status.success());
    let stderr_mods = String::from_utf8_lossy(&refused_mods.stderr);
    assert!(
        stderr_mods.contains("--open-mods pauses simulation steps"),
        "unexpected stderr:\n{stderr_mods}"
    );
    assert!(!scratch.exists());

    // Shell primitive invariants remain valid across theme scaling, layout, nav stack, and TTF.
    assert!(!build_shell_pixel_ttf().is_empty());
    assert!((ui_scale_factor(800.0, 100) - 1.0).abs() < 1e-4);
    let drawer = OverlayBounds::for_viewport(Vec2::new(1280.0, 800.0), true);
    assert!(drawer.panel_rect.width >= 460.0);

    let mut stack = ShellNavStack::new();
    stack.push(ShellOverlay::Pause);
    assert!(stack.blocks_gameplay());
    assert_eq!(stack.pop(), Some(ShellOverlay::Pause));
    assert!(!stack.blocks_gameplay());

    fs::remove_dir_all(&root).unwrap();
}

#[test]
#[ignore = "requires Xvfb/display server and software Vulkan (lavapipe) ICD"]
fn xvfb_lavapipe_pause_drawer_renders_and_exits_cleanly_without_touching_pack() {
    let pack = default_sandbox_pack();
    let initial_pack_hash = hash_directory_tree(&pack).unwrap();
    let root = unique_temp("xvfb-pause-drawer");
    fs::create_dir_all(&root).unwrap();
    let scratch = root.join("scratch");

    let output = Command::new(bin())
        .arg("--pack")
        .arg(&pack)
        .arg("--scratch")
        .arg(&scratch)
        .args([
            "--open-pause-drawer",
            "--software-vulkan",
            "--max-frames",
            "3",
        ])
        .output()
        .expect("spawn psiv-bevy-window --open-pause-drawer");
    assert!(
        output.status.success(),
        "psiv-bevy-window --open-pause-drawer failed (status={}):\nstdout:\n{}\nstderr:\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    let stdout = String::from_utf8_lossy(&output.stdout);
    let receipt = stdout
        .lines()
        .find(|line| line.starts_with("windowed-exit "))
        .expect("window exit receipt");
    assert!(receipt.contains("reason=max-frames"), "{receipt}");
    assert!(receipt.contains(" frames=3 "), "{receipt}");
    assert!(receipt.contains(" steps=0 "), "{receipt}");
    assert!(receipt.contains(" backend=Vulkan "), "{receipt}");
    assert!(receipt.contains(" device_type=Cpu "), "{receipt}");
    assert!(receipt.contains(" shell_drawer_frames=3 "), "{receipt}");

    assert_eq!(hash_directory_tree(&pack).unwrap(), initial_pack_hash);
    fs::remove_dir_all(&root).unwrap();
}

#[test]
#[ignore = "requires Xvfb/display server and software Vulkan (lavapipe) ICD"]
fn open_options_runs_bounded_frames_under_lavapipe() {
    let pack = default_sandbox_pack();
    let initial_pack_hash = hash_directory_tree(&pack).unwrap();
    let root = unique_temp("xvfb-open-options");
    fs::create_dir_all(&root).unwrap();
    let scratch = root.join("scratch");

    let output = Command::new(bin())
        .arg("--pack")
        .arg(&pack)
        .arg("--scratch")
        .arg(&scratch)
        .args(["--open-options", "--software-vulkan", "--max-frames", "3"])
        .output()
        .expect("spawn psiv-bevy-window --open-options");
    assert!(
        output.status.success(),
        "psiv-bevy-window --open-options failed (status={}):\nstdout:\n{}\nstderr:\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    let stdout = String::from_utf8_lossy(&output.stdout);
    let receipt = stdout
        .lines()
        .find(|line| line.starts_with("windowed-exit "))
        .expect("window exit receipt");
    assert!(receipt.contains("reason=max-frames"), "{receipt}");
    assert!(receipt.contains(" frames=3 "), "{receipt}");
    assert!(receipt.contains(" steps=0 "), "{receipt}");
    assert!(receipt.contains(" backend=Vulkan "), "{receipt}");
    assert!(receipt.contains(" device_type=Cpu "), "{receipt}");
    assert!(receipt.contains(" shell_options_frames=3 "), "{receipt}");

    assert_eq!(hash_directory_tree(&pack).unwrap(), initial_pack_hash);
    fs::remove_dir_all(&root).unwrap();
}

#[test]
#[ignore = "requires Xvfb/display server and software Vulkan (lavapipe) ICD"]
fn open_mods_runs_bounded_frames_under_lavapipe() {
    let pack = default_sandbox_pack();
    let initial_pack_hash = hash_directory_tree(&pack).unwrap();
    let root = unique_temp("xvfb-open-mods");
    fs::create_dir_all(&root).unwrap();
    let mods_dir = root.join("mods");
    let alpha = mods_dir.join("alpha");
    fs::create_dir_all(&alpha).unwrap();
    fs::write(
        alpha.join("mod.json"),
        serde_json::to_vec_pretty(&serde_json::json!({
            "schema_version": 1,
            "id": "alpha",
            "name": "Alpha",
            "version": "1.0.0",
            "kind": "overlay"
        }))
        .unwrap(),
    )
    .unwrap();
    let settings_path = root.join("settings.json");
    let settings_bytes = serde_json::to_vec_pretty(&serde_json::json!({
        "format_version": 3,
        "mods": {
            "root": null,
            "entries": [{ "id": "alpha", "enabled": true }]
        },
        "game": {}
    }))
    .unwrap();
    fs::write(&settings_path, &settings_bytes).unwrap();
    let initial_mods_hash = hash_directory_tree(&mods_dir).unwrap();
    let scratch = root.join("scratch");

    let output = Command::new(bin())
        .arg("--pack")
        .arg(&pack)
        .arg("--mods-dir")
        .arg(&mods_dir)
        .arg("--settings")
        .arg(&settings_path)
        .arg("--scratch")
        .arg(&scratch)
        .args(["--open-mods", "--software-vulkan", "--max-frames", "3"])
        .output()
        .expect("spawn psiv-bevy-window --open-mods");
    assert!(
        output.status.success(),
        "psiv-bevy-window --open-mods failed (status={}):\nstdout:\n{}\nstderr:\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    let stdout = String::from_utf8_lossy(&output.stdout);
    let receipt = stdout
        .lines()
        .find(|line| line.starts_with("windowed-exit "))
        .expect("window exit receipt");
    assert!(receipt.contains("reason=max-frames"), "{receipt}");
    assert!(receipt.contains(" frames=3 "), "{receipt}");
    assert!(receipt.contains(" steps=0 "), "{receipt}");
    assert!(receipt.contains(" backend=Vulkan "), "{receipt}");
    assert!(receipt.contains(" device_type=Cpu "), "{receipt}");
    assert!(receipt.contains(" mods=alpha "), "{receipt}");
    assert!(receipt.contains(" shell_mods_frames=3 "), "{receipt}");

    assert_eq!(hash_directory_tree(&pack).unwrap(), initial_pack_hash);
    assert_eq!(hash_directory_tree(&mods_dir).unwrap(), initial_mods_hash);
    assert_eq!(fs::read(&settings_path).unwrap(), settings_bytes);
    fs::remove_dir_all(&root).unwrap();
}

#[test]
#[ignore = "requires Xvfb/display server and software Vulkan (lavapipe) ICD"]
fn crt_pillarbox_and_ui_scale_run_cleanly_under_lavapipe() {
    let pack = default_sandbox_pack();
    let initial_pack_hash = hash_directory_tree(&pack).unwrap();
    let root = unique_temp("xvfb-crt-pillarbox");
    fs::create_dir_all(&root).unwrap();
    let settings_path = root.join("settings.json");
    let settings_bytes = serde_json::to_vec_pretty(&serde_json::json!({
        "format_version": 3,
        "mods": { "root": null, "entries": [] },
        "game": {
            "graphics": {
                "aspect_mode": "retail4x3",
                "scaling_mode": "fit",
                "shader": "crt_classic",
                "pillarbox_style": "algo_starfield",
                "scanline_strength_pct": 40,
                "curvature_pct": 18,
                "vignette_pct": 20,
                "ui_scale_pct": 125
            }
        }
    }))
    .unwrap();
    fs::write(&settings_path, &settings_bytes).unwrap();
    let scratch = root.join("scratch");

    let output = Command::new(bin())
        .arg("--pack")
        .arg(&pack)
        .arg("--settings")
        .arg(&settings_path)
        .arg("--scratch")
        .arg(&scratch)
        .args(["--open-options", "--software-vulkan", "--max-frames", "6"])
        .output()
        .expect("spawn psiv-bevy-window with crt_classic and algo_starfield");
    assert!(
        output.status.success(),
        "psiv-bevy-window crt/pillarbox run failed (status={}):\nstdout:\n{}\nstderr:\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    let stdout = String::from_utf8_lossy(&output.stdout);
    let receipt = stdout
        .lines()
        .find(|line| line.starts_with("windowed-exit "))
        .expect("window exit receipt");
    assert!(receipt.contains("reason=max-frames"), "{receipt}");
    assert!(receipt.contains(" frames=6 "), "{receipt}");
    assert!(receipt.contains(" backend=Vulkan "), "{receipt}");
    assert!(receipt.contains(" device_type=Cpu "), "{receipt}");
    assert!(receipt.contains(" shell_options_frames=6 "), "{receipt}");

    assert_eq!(hash_directory_tree(&pack).unwrap(), initial_pack_hash);
    assert_eq!(fs::read(&settings_path).unwrap(), settings_bytes);
    fs::remove_dir_all(&root).unwrap();
}
