//! Non-GPU CLI guard tests (plus an ignored Xvfb/lavapipe finite smoke test)
//! for the opt-in `psiv-bevy-window` synthetic-sandbox-only binary.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use psiv_bevy_preview::controls::default_sandbox_pack;
use psiv_bevy_preview::isolation::hash_directory_tree;
use psiv_bevy_preview::windowed::{SANDBOX_GENERATOR, ZERO_ROM_SHA256};
use serde_json::json;

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_psiv-bevy-window")
}

fn unique_temp(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "psiv-bevy-window-cli-{label}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock")
            .as_nanos()
    ))
}

fn write_sandbox_manifest(pack: &Path) {
    fs::create_dir_all(pack).unwrap();
    fs::write(
        pack.join("manifest.json"),
        serde_json::to_vec(&json!({
            "generator": SANDBOX_GENERATOR,
            "rom": {
                "size_bytes": 0,
                "sha256": ZERO_ROM_SHA256
            }
        }))
        .unwrap(),
    )
    .unwrap();
}

#[test]
fn cli_refuses_retail_like_packs_and_bad_flags_before_creating_scratch() {
    let root = unique_temp("pack-flags");
    fs::create_dir_all(&root).unwrap();

    // 1. Missing --scratch refused.
    let no_args = Command::new(bin())
        .output()
        .expect("spawn psiv-bevy-window");
    assert!(!no_args.status.success());

    // 2. Retail-like pack (non-sandbox generator) refused without creating scratch.
    let retail_pack = root.join("retail-like");
    fs::create_dir_all(&retail_pack).unwrap();
    fs::write(
        retail_pack.join("manifest.json"),
        serde_json::to_vec(&json!({
            "generator": "psiv_pack.extract",
            "rom": {
                "size_bytes": 3_145_728,
                "sha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
            }
        }))
        .unwrap(),
    )
    .unwrap();
    let scratch_retail = root.join("scratch-retail");
    let out_retail = Command::new(bin())
        .arg("--pack")
        .arg(&retail_pack)
        .arg("--scratch")
        .arg(&scratch_retail)
        .output()
        .expect("spawn psiv-bevy-window");
    assert!(!out_retail.status.success());
    assert!(!scratch_retail.exists());

    // 3. Invalid --scale, --max-frames 0, and --max-steps 0 refused before creating scratch.
    let sandbox_stub = root.join("sandbox-stub");
    write_sandbox_manifest(&sandbox_stub);
    for bad_args in [
        &["--scale", "0"][..],
        &["--scale", "9"][..],
        &["--max-frames", "0"][..],
        &["--max-steps", "0"][..],
    ] {
        let scratch_bad = root.join("scratch-bad");
        let out = Command::new(bin())
            .arg("--pack")
            .arg(&sandbox_stub)
            .arg("--scratch")
            .arg(&scratch_bad)
            .args(bad_args)
            .output()
            .expect("spawn psiv-bevy-window");
        assert!(
            !out.status.success(),
            "psiv-bevy-window unexpectedly accepted {bad_args:?}"
        );
        assert!(!scratch_bad.exists());
    }

    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn cli_refuses_pack_overlap_existing_scratch_and_symlinks_before_writes() {
    let root = unique_temp("isolation");
    let pack = root.join("synthetic-sandbox");
    write_sandbox_manifest(&pack);
    let initial_pack_hash = hash_directory_tree(&pack).unwrap();

    let existing = root.join("existing-scratch");
    fs::create_dir(&existing).unwrap();
    let sentinel = existing.join("sentinel.sram");
    fs::write(&sentinel, b"must-not-change").unwrap();

    let inside_pack = pack.join("illegal-sub");
    for (label, target) in [
        ("inside-pack", inside_pack.as_path()),
        ("exact-pack", pack.as_path()),
        ("pack-parent", root.as_path()),
        ("existing", existing.as_path()),
    ] {
        let out = Command::new(bin())
            .arg("--pack")
            .arg(&pack)
            .arg("--scratch")
            .arg(target)
            .output()
            .expect("spawn psiv-bevy-window");
        assert!(
            !out.status.success(),
            "psiv-bevy-window unexpectedly accepted {label} scratch"
        );
    }
    assert!(!inside_pack.exists());
    assert_eq!(fs::read(&sentinel).unwrap(), b"must-not-change");

    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;

        let outside = root.join("outside");
        fs::create_dir(&outside).unwrap();

        let dangling = root.join("dangling-link");
        symlink(root.join("never-existed"), &dangling).unwrap();

        let live = root.join("live-link");
        symlink(&outside, &live).unwrap();

        let pack_link = root.join("pack-link");
        symlink(&pack, &pack_link).unwrap();
        let via_pack_link = pack_link.join("escape-sub");

        for (label, target) in [
            ("dangling", dangling.as_path()),
            ("live", live.as_path()),
            ("via-pack-link", via_pack_link.as_path()),
        ] {
            let out = Command::new(bin())
                .arg("--pack")
                .arg(&pack)
                .arg("--scratch")
                .arg(target)
                .output()
                .expect("spawn psiv-bevy-window");
            assert!(
                !out.status.success(),
                "psiv-bevy-window unexpectedly accepted {label} symlink scratch"
            );
        }
        assert!(!pack.join("escape-sub").exists());
    }

    assert_eq!(hash_directory_tree(&pack).unwrap(), initial_pack_hash);
    fs::remove_dir_all(&root).unwrap();
}

#[test]
#[ignore = "requires Xvfb/display server and software Vulkan (lavapipe) ICD"]
fn xvfb_lavapipe_finite_windowed_run_exits_cleanly_without_touching_pack() {
    let pack = default_sandbox_pack();
    let initial_pack_hash = hash_directory_tree(&pack).unwrap();
    let scratch = unique_temp("xvfb-smoke");

    let output = Command::new(bin())
        .arg("--pack")
        .arg(&pack)
        .arg("--scratch")
        .arg(&scratch)
        .arg("--scale")
        .arg("2")
        .arg("--software-vulkan")
        .arg("--max-steps")
        .arg("6")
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
    assert!(
        stdout.contains("reason=max-steps") && stdout.contains("backend=Vulkan"),
        "unexpected stdout: {stdout}"
    );
    assert!(scratch.join("saves").is_dir());
    assert_eq!(hash_directory_tree(&pack).unwrap(), initial_pack_hash);
    fs::remove_dir_all(&scratch).unwrap();
}

#[test]
fn seed_errors_leave_the_requested_scratch_path_available_for_retry() {
    let root = unique_temp("bad-seed");
    fs::create_dir_all(&root).unwrap();
    let scratch = root.join("scratch");
    let seed = root.join("seed");
    let run = || {
        let output = Command::new(bin())
            .arg("--scratch")
            .arg(&scratch)
            .arg("--seed-slot-0")
            .arg(&seed)
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("seed"),
            "{output:?}"
        );
        assert!(!scratch.exists());
    };
    run();
    #[cfg(unix)]
    {
        let real = root.join("real");
        fs::write(&real, b"do not touch").unwrap();
        std::os::unix::fs::symlink(&real, &seed).unwrap();
        run();
        assert_eq!(fs::read(&real).unwrap(), b"do not touch");
    }
    fs::remove_dir_all(root).unwrap();
}
