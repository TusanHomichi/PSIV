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

    // --open-pause-drawer with --max-steps (without --max-frames) must fail closed before writes.
    let root = unique_temp("shell-drawer-guard");
    fs::create_dir_all(&root).unwrap();
    let scratch = root.join("unused-scratch");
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
