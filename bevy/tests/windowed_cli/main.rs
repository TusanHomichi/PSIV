//! Non-GPU CLI guard tests (plus an ignored Xvfb/lavapipe finite smoke test)
//! for the opt-in `psiv-bevy-window` window and its two pack modes.

mod settings;
mod shell;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use psiv_bevy_preview::controls::default_sandbox_pack;
use psiv_bevy_preview::isolation::hash_directory_tree;
use psiv_bevy_preview::windowed::{SANDBOX_GENERATOR, ZERO_ROM_SHA256};
use psiv_pack::rom::{EXPECTED_SHA256, RETAIL_ROM_BYTES};
use psiv_pack::{PACK_FORMAT_VERSION, RETAIL_GENERATOR};
use serde_json::json;

pub(crate) fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_psiv-bevy-window")
}

pub(crate) fn unique_temp(label: &str) -> PathBuf {
    fs::canonicalize(std::env::temp_dir())
        .unwrap()
        .join(format!(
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
fn platform_fallback_is_supported_only_on_linux_and_windows_and_conflicts_before_boot() {
    let help = Command::new(bin()).arg("--help").output().unwrap();
    assert!(help.status.success());
    assert_eq!(
        String::from_utf8_lossy(&help.stdout).contains("--platform-fallback"),
        cfg!(any(target_os = "linux", windows))
    );
    let scratch = unique_temp("conflicting-adapters");
    let output = Command::new(bin())
        .arg("--scratch")
        .arg(&scratch)
        .args([
            "--software-vulkan",
            "--platform-fallback",
            "--max-steps",
            "1",
        ])
        .output()
        .unwrap();
    let error = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(2), "{error}");
    assert!(error.contains("--platform-fallback"), "{error}");
    if cfg!(any(target_os = "linux", windows)) {
        assert!(
            error.contains("cannot be used with") && error.contains("--software-vulkan"),
            "{error}"
        );
    } else {
        assert!(error.contains("unexpected argument"), "{error}");
    }
    assert!(!scratch.exists());
}

#[test]
#[ignore = "requires Xvfb/display server and software Vulkan (lavapipe) ICD"]
fn xvfb_lavapipe_finite_windowed_run_exits_cleanly_without_touching_pack() {
    check_finite_window(Some("--software-vulkan"), "Vulkan", true);
}

#[test]
#[ignore = "requires a desktop session and a native graphics adapter"]
fn finite_window_on_platform_adapter_exits_with_an_identified_backend() {
    if cfg!(target_os = "macos") {
        check_finite_window(None, "Metal", false);
    } else {
        check_finite_window(
            Some("--platform-fallback"),
            if cfg!(windows) { "Dx12" } else { "Vulkan" },
            true,
        );
    }
}

fn check_finite_window(flag: Option<&str>, backend: &str, cpu: bool) {
    let pack = default_sandbox_pack();
    let initial_pack_hash = hash_directory_tree(&pack).unwrap();
    let scratch = unique_temp("platform smoke");

    let output = Command::new(bin())
        .arg("--pack")
        .arg(&pack)
        .arg("--scratch")
        .arg(&scratch)
        .arg("--scale")
        .arg("2")
        .args(flag)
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
    let receipt = stdout
        .lines()
        .find(|line| line.starts_with("windowed-exit "))
        .expect("window receipt");
    assert!(receipt.contains("reason=max-steps"), "{receipt}");
    assert!(
        receipt.contains(&format!(" backend={backend} ")),
        "{receipt}"
    );
    if cpu {
        assert!(receipt.contains(" device_type=Cpu "), "{receipt}");
    }
    for (name, minimum) in [("frames=", 1), ("steps=", 6)] {
        let count = receipt
            .split_whitespace()
            .find_map(|part| part.strip_prefix(name))
            .unwrap();
        assert!(count.parse::<u64>().unwrap() >= minimum, "{receipt}");
    }
    println!("{receipt}");
    assert!(scratch.join("saves").is_dir());
    assert_eq!(hash_directory_tree(&pack).unwrap(), initial_pack_hash);
    fs::remove_dir_all(&scratch).unwrap();
}

fn write_manifest(pack: &Path, manifest: &serde_json::Value) {
    fs::create_dir_all(pack).unwrap();
    fs::write(
        pack.join("manifest.json"),
        serde_json::to_vec(manifest).unwrap(),
    )
    .unwrap();
}

fn runtime_manifest() -> serde_json::Value {
    json!({
        "format_version": PACK_FORMAT_VERSION,
        "generator": RETAIL_GENERATOR,
        "rom": {"size_bytes": RETAIL_ROM_BYTES, "sha256": EXPECTED_SHA256}
    })
}

pub(crate) fn refuse_before_window(command: &mut Command, root: &Path, expected: &[&str]) {
    let scratch = root.join("unused");
    let out = command
        .arg("--scratch")
        .arg(&scratch)
        .args(["--max-frames", "1"])
        .output()
        .expect("spawn psiv-bevy-window");
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    for marker in expected {
        assert!(stderr.contains(marker), "missing {marker:?} in {stderr:?}");
    }
    assert!(!scratch.exists(), "refusal wrote scratch for {command:?}");
}

#[test]
fn cli_runtime_pack_conflicts_with_pack_and_field_but_accepts_seed_slot_0() {
    let root = unique_temp("runtime-args");
    let pack = root.join("runtime");
    let mut invalid = runtime_manifest();
    invalid["generator"] = json!("unexpected");
    write_manifest(&pack, &invalid);

    for conflict in ["--pack", "--field"] {
        let mut command = Command::new(bin());
        command.arg("--runtime-pack").arg(&pack).arg(conflict);
        if conflict == "--pack" {
            command.arg(default_sandbox_pack());
        }
        refuse_before_window(
            &mut command,
            &root,
            &["--runtime-pack", conflict, "cannot be used with"],
        );
    }
    let seed = root.join("seed.sram");
    fs::write(&seed, b"unused").unwrap();
    // A seed flag is accepted at parse time. Identity fails before the seed is read.
    refuse_before_window(
        Command::new(bin())
            .arg("--runtime-pack")
            .arg(&pack)
            .arg("--seed-slot-0")
            .arg(seed),
        &root,
        &["generator"],
    );
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn cli_refuses_sandbox_runtime_pack_and_runtime_like_sandbox_pack() {
    let root = unique_temp("mode-checks");
    let pack = root.join("runtime");
    write_manifest(&pack, &runtime_manifest());
    refuse_before_window(
        Command::new(bin())
            .arg("--runtime-pack")
            .arg(default_sandbox_pack()),
        &root,
        &["generator"],
    );
    refuse_before_window(
        Command::new(bin()).arg("--pack").arg(&pack),
        &root,
        &["generator"],
    );
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn cli_rejects_invalid_runtime_metadata_before_scratch_or_gpu() {
    let root = unique_temp("runtime-metadata");
    let pack = root.join("runtime");
    for (field, bad) in [
        ("generator", json!("unexpected")),
        ("format_version", json!(PACK_FORMAT_VERSION + 1)),
        ("rom.sha256", json!("1".repeat(64))),
        ("rom.size_bytes", json!(RETAIL_ROM_BYTES + 1)),
    ] {
        let mut manifest = runtime_manifest();
        let pointer = format!("/{}", field.replace('.', "/"));
        *manifest.pointer_mut(&pointer).unwrap() = bad;
        write_manifest(&pack, &manifest);
        refuse_before_window(
            Command::new(bin()).arg("--runtime-pack").arg(&pack),
            &root,
            &[field],
        );
    }
    fs::remove_dir_all(&root).unwrap();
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

#[test]
fn cli_refuses_invalid_or_modded_explicit_settings_before_creating_scratch() {
    let root = unique_temp("bad-settings");
    fs::create_dir_all(&root).unwrap();
    let pack = root.join("pack");
    write_sandbox_manifest(&pack);
    fs::copy(
        default_sandbox_pack().join("mod.json"),
        pack.join("mod.json"),
    )
    .unwrap();
    let pack_hash = hash_directory_tree(&pack).unwrap();

    // Empty path and existing directory fail before scratch.
    refuse_before_window(
        Command::new(bin()).args(["--settings", ""]),
        &root,
        &["a value is required for '--settings <SETTINGS>'"],
    );
    let as_dir = root.join("settings-dir");
    fs::create_dir_all(&as_dir).unwrap();
    refuse_before_window(
        Command::new(bin()).arg("--settings").arg(&as_dir),
        &root,
        &["is a directory"],
    );

    // Paths inside --pack or overlapping --scratch fail before scratch creation.
    refuse_before_window(
        Command::new(bin())
            .arg("--pack")
            .arg(&pack)
            .arg("--settings")
            .arg(pack.join("inside-settings.json")),
        &root,
        &["overlaps mounted pack"],
    );
    let unused_scratch = root.join("unused");
    refuse_before_window(
        Command::new(bin())
            .arg("--settings")
            .arg(unused_scratch.join("nested-settings.json")),
        &root,
        &["scratch directory"],
    );
    refuse_before_window(
        Command::new(bin()).arg("--settings").arg(&unused_scratch),
        &root,
        &["scratch directory"],
    );

    for (name, body, marker) in [
        (
            "enabled_mod",
            r#"{"format_version":3,"mods":{"entries":[{"id":"demo","enabled":true}]},"game":{}}"#,
            "mod overlays",
        ),
        (
            "custom_root",
            r#"{"format_version":3,"mods":{"root":"custom","entries":[]},"game":{}}"#,
            "mods.root",
        ),
    ] {
        let path = root.join(format!("{name}.json"));
        fs::write(&path, body).unwrap();
        refuse_before_window(
            Command::new(bin()).arg("--settings").arg(&path),
            &root,
            &[marker],
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), body);
        assert!(!root.join(format!("{name}.json.damaged")).exists());
    }

    #[cfg(unix)]
    {
        let into_pack = root.join("link-to-pack.json");
        std::os::unix::fs::symlink(pack.join("target.json"), &into_pack).unwrap();
        refuse_before_window(
            Command::new(bin())
                .arg("--pack")
                .arg(&pack)
                .arg("--settings")
                .arg(&into_pack),
            &root,
            &["overlaps mounted pack"],
        );
    }

    assert_eq!(hash_directory_tree(&pack).unwrap(), pack_hash);
    fs::remove_dir_all(&root).unwrap();
}

#[test]
#[ignore = "requires Xvfb/display server and software Vulkan (lavapipe) ICD"]
fn xvfb_lavapipe_explicit_settings_run_exits_cleanly_without_touching_settings() {
    let pack = default_sandbox_pack();
    let initial_pack_hash = hash_directory_tree(&pack).unwrap();
    let root = unique_temp("xvfb-settings");
    fs::create_dir_all(&root).unwrap();
    let settings_path = root.join("player.json");
    let scratch = root.join("scratch");
    let settings_bytes = serde_json::to_vec_pretty(&json!({
        "format_version": 3,
        "mods": { "root": null, "entries": [] },
        "game": {
            "graphics": {
                "aspect_mode": "retail4x3",
                "scaling_mode": "fit",
                "window_scale": 2,
                "frame_pacing": "uncapped",
                "reduce_flashes": true
            },
            "audio": { "muted": true },
            "gameplay": {
                "battle_rng_mode": "seeded",
                "battle_rng_seed": 42,
                "text_speed": "instant",
                "always_turbo": true,
                "turbo_multiplier": 3
            },
            "input": {
                "layout_preset": "genesis_abc",
                "deadzone_pct": 30
            }
        }
    }))
    .unwrap();
    fs::write(&settings_path, &settings_bytes).unwrap();

    let output = Command::new(bin())
        .arg("--pack")
        .arg(&pack)
        .arg("--scratch")
        .arg(&scratch)
        .arg("--settings")
        .arg(&settings_path)
        .args(["--software-vulkan", "--max-steps", "6"])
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
    assert!(receipt.contains("reason=max-steps"), "{receipt}");
    assert!(receipt.contains(" backend=Vulkan "), "{receipt}");
    assert!(receipt.contains(" device_type=Cpu "), "{receipt}");
    assert!(receipt.contains(" steps=6 "), "{receipt}");
    assert_eq!(fs::read(&settings_path).unwrap(), settings_bytes);
    assert_eq!(hash_directory_tree(&pack).unwrap(), initial_pack_hash);
    fs::remove_dir_all(&root).unwrap();
}

fn write_test_overlay(dir: &Path, id: &str, extra: &serde_json::Value) {
    let mut manifest = json!({
        "schema_version": 1,
        "id": id,
        "name": id,
        "version": "1.0.0",
        "kind": "overlay"
    });
    if let (Some(out), Some(more)) = (manifest.as_object_mut(), extra.as_object()) {
        out.extend(more.clone());
    }
    fs::create_dir_all(dir).unwrap();
    fs::write(
        dir.join("mod.json"),
        serde_json::to_vec_pretty(&manifest).unwrap(),
    )
    .unwrap();
}

#[test]
fn cli_refuses_bad_mod_dirs_conflicts_and_mod_setting_mismatches_before_scratch() {
    let root = unique_temp("bad-mods");
    fs::create_dir_all(&root).unwrap();
    let pack = default_sandbox_pack();

    let valid_mod = root.join("mods/valid");
    write_test_overlay(&valid_mod, "valid-mod", &json!({}));

    // Mutual exclusion between --mod and --mods-dir fails at clap parsing before scratch.
    let conflict_scratch = root.join("conflict-scratch");
    let conflict = Command::new(bin())
        .arg("--mod")
        .arg(&valid_mod)
        .arg("--mods-dir")
        .arg(root.join("mods"))
        .arg("--scratch")
        .arg(&conflict_scratch)
        .output()
        .unwrap();
    assert_eq!(conflict.status.code(), Some(2));
    assert!(!conflict_scratch.exists());

    // Empty paths, missing dir, file-not-dir, duplicate --mod, pack overlap, scratch inside mod.
    refuse_before_window(
        Command::new(bin()).args(["--mod", ""]),
        &root,
        &["a value is required for '--mod <DIR>'"],
    );
    refuse_before_window(
        Command::new(bin()).args(["--mods-dir", ""]),
        &root,
        &["a value is required for '--mods-dir <DIR>'"],
    );
    refuse_before_window(
        Command::new(bin()).arg("--mod").arg(root.join("missing")),
        &root,
        &["cannot inspect"],
    );

    let file_mod = root.join("not-a-dir");
    fs::write(&file_mod, b"file").unwrap();
    refuse_before_window(
        Command::new(bin()).arg("--mod").arg(&file_mod),
        &root,
        &["must be a directory"],
    );

    refuse_before_window(
        Command::new(bin())
            .arg("--mod")
            .arg(&valid_mod)
            .arg("--mod")
            .arg(&valid_mod),
        &root,
        &["duplicate --mod"],
    );

    refuse_before_window(
        Command::new(bin())
            .arg("--pack")
            .arg(&pack)
            .arg("--mod")
            .arg(&pack),
        &root,
        &["overlaps"],
    );

    let inside_scratch = valid_mod.join("inside-scratch");
    let inside_out = Command::new(bin())
        .arg("--mod")
        .arg(&valid_mod)
        .arg("--scratch")
        .arg(&inside_scratch)
        .args(["--max-frames", "1"])
        .output()
        .unwrap();
    assert!(!inside_out.status.success());
    assert!(
        String::from_utf8_lossy(&inside_out.stderr).contains("overlaps"),
        "{}",
        String::from_utf8_lossy(&inside_out.stderr)
    );
    assert!(!inside_scratch.exists());

    #[cfg(unix)]
    {
        let link_mod = root.join("mods/link-mod");
        std::os::unix::fs::symlink(&valid_mod, &link_mod).unwrap();
        refuse_before_window(
            Command::new(bin()).arg("--mod").arg(&link_mod),
            &root,
            &["must not be a symlink"],
        );
    }

    // Broken mod.json, missing dependency, and bad scene under --mod fail before scratch.
    let broken_mod = root.join("mods/broken");
    fs::create_dir_all(&broken_mod).unwrap();
    fs::write(broken_mod.join("mod.json"), b"{not json").unwrap();
    refuse_before_window(
        Command::new(bin()).arg("--mod").arg(&broken_mod),
        &root,
        &["mod.json"],
    );

    let missing_dep = root.join("mods/missing-dep");
    write_test_overlay(
        &missing_dep,
        "missing-dep",
        &json!({"requires": {"absent-base": "^1"}}),
    );
    refuse_before_window(
        Command::new(bin()).arg("--mod").arg(&missing_dep),
        &root,
        &["absent-base"],
    );

    let bad_scene = root.join("mods/bad-scene");
    write_test_overlay(&bad_scene, "bad-scene", &json!({}));
    fs::create_dir_all(bad_scene.join("scenes")).unwrap();
    fs::write(
        bad_scene.join("scenes/bad.script"),
        b"scene 0x0001\nname \"bad_npc\"\ntarget_map 0x010\nset_npc_dialogue 99 0\nend\n",
    )
    .unwrap();
    refuse_before_window(
        Command::new(bin()).arg("--mod").arg(&bad_scene),
        &root,
        &["bad-scene"],
    );

    // Settings enabling mods conflicts with --mod, and mods.root is rejected with --mods-dir.
    let enabled_settings = root.join("enabled.json");
    fs::write(
        &enabled_settings,
        br#"{"format_version":3,"mods":{"entries":[{"id":"valid-mod","enabled":true}]},"game":{}}"#,
    )
    .unwrap();
    refuse_before_window(
        Command::new(bin())
            .arg("--mod")
            .arg(&valid_mod)
            .arg("--settings")
            .arg(&enabled_settings),
        &root,
        &["conflicts with explicit --mod"],
    );

    let clean_mods_dir = root.join("clean-mods");
    write_test_overlay(&clean_mods_dir.join("valid"), "valid-mod", &json!({}));
    let custom_root_settings = root.join("custom-root.json");
    fs::write(
        &custom_root_settings,
        br#"{"format_version":3,"mods":{"root":"custom","entries":[]},"game":{}}"#,
    )
    .unwrap();
    refuse_before_window(
        Command::new(bin())
            .arg("--mods-dir")
            .arg(&clean_mods_dir)
            .arg("--settings")
            .arg(&custom_root_settings),
        &root,
        &["mods.root"],
    );

    // Settings file inside a --mod directory fails overlap check before creating scratch.
    let mod_with_settings = root.join("mod-with-settings");
    write_test_overlay(&mod_with_settings, "mod-with-settings", &json!({}));
    let inside_settings = mod_with_settings.join("inside-settings.json");
    fs::write(&inside_settings, br#"{"format_version":3,"game":{}}"#).unwrap();
    refuse_before_window(
        Command::new(bin())
            .arg("--mod")
            .arg(&mod_with_settings)
            .arg("--settings")
            .arg(&inside_settings),
        &root,
        &["overlaps"],
    );

    fs::remove_dir_all(&root).unwrap();
}

#[cfg(unix)]
#[test]
fn cli_allows_sibling_pack_and_mods_under_shared_ancestor_symlink() {
    let root = unique_temp("shared-ancestor-mods");
    let real = root.join("real");
    let base_pack = real.join("base-pack");
    fs::create_dir_all(&base_pack).unwrap();
    let sandbox = default_sandbox_pack();
    fs::copy(
        sandbox.join("manifest.json"),
        base_pack.join("manifest.json"),
    )
    .unwrap();
    fs::copy(sandbox.join("mod.json"), base_pack.join("mod.json")).unwrap();

    let mod_a = real.join("mod-a");
    let mod_b = real.join("mod-b");
    let mods_folder = real.join("mods-folder");
    let mod_c = mods_folder.join("mod-c");
    write_test_overlay(&mod_a, "mod-a", &json!({}));
    write_test_overlay(
        &mod_b,
        "mod-b",
        &json!({ "requires": { "missing-dep": "^1" } }),
    );
    write_test_overlay(&mod_c, "mod-c", &json!({}));

    let alias = root.join("alias");
    std::os::unix::fs::symlink(&real, &alias).unwrap();
    let alias_pack = alias.join("base-pack");

    // Sibling --mod directories sharing the ancestor symlink reach dependency resolution cleanly.
    refuse_before_window(
        Command::new(bin())
            .arg("--pack")
            .arg(&alias_pack)
            .arg("--mod")
            .arg(alias.join("mod-a"))
            .arg("--mod")
            .arg(alias.join("mod-b")),
        &alias,
        &["missing-dep"],
    );

    // Explicit --mods-dir under the shared ancestor symlink reaches settings validation cleanly.
    let custom_root = real.join("custom-root.json");
    fs::write(
        &custom_root,
        br#"{"format_version":3,"mods":{"root":"custom","entries":[]},"game":{}}"#,
    )
    .unwrap();
    refuse_before_window(
        Command::new(bin())
            .arg("--pack")
            .arg(&alias_pack)
            .arg("--mods-dir")
            .arg(alias.join("mods-folder"))
            .arg("--settings")
            .arg(&custom_root),
        &alias,
        &["mods.root"],
    );

    // A nested overlay inside the base pack under the shared ancestor symlink is still refused.
    write_test_overlay(&base_pack.join("nested"), "nested-mod", &json!({}));
    refuse_before_window(
        Command::new(bin())
            .arg("--pack")
            .arg(&alias_pack)
            .arg("--mod")
            .arg(alias_pack.join("nested")),
        &alias,
        &["overlaps"],
    );

    fs::remove_dir_all(&root).unwrap();
}

#[test]
#[ignore = "requires Xvfb/display server and software Vulkan (lavapipe) ICD"]
fn xvfb_lavapipe_explicit_mod_overlay_run_isolates_saves_and_keeps_mods_untouched() {
    use psiv_data::mods::{MOD_PROFILE_FILE, ModProfile};

    let pack = default_sandbox_pack();
    let initial_pack_hash = hash_directory_tree(&pack).unwrap();
    let root = unique_temp("xvfb-mods");
    fs::create_dir_all(&root).unwrap();

    let mods_dir = root.join("mods");
    let overlay = mods_dir.join("patch-hp");
    write_test_overlay(&overlay, "patch-hp", &json!({}));
    fs::create_dir_all(overlay.join("patches/battle")).unwrap();
    fs::write(
        overlay.join("patches/battle/enemies.json"),
        serde_json::to_vec(&json!({"enemies": {"10": {"hp": 77}}})).unwrap(),
    )
    .unwrap();
    fs::create_dir_all(overlay.join("scenes")).unwrap();
    fs::write(
        overlay.join("scenes/0001_hello.script"),
        b"scene 0x0001\nname \"patch_hp_scene\"\nend\n",
    )
    .unwrap();
    let initial_mods_hash = hash_directory_tree(&mods_dir).unwrap();

    let settings_path = root.join("settings.json");
    let settings_bytes = serde_json::to_vec_pretty(&json!({
        "format_version": 3,
        "mods": {
            "root": null,
            "entries": [{ "id": "patch-hp", "enabled": true }]
        },
        "game": {
            "graphics": { "window_scale": 2 }
        }
    }))
    .unwrap();
    fs::write(&settings_path, &settings_bytes).unwrap();

    let seed_path = root.join("seed.sram");
    let seed_bytes = vec![0xA5_u8; 64];
    fs::write(&seed_path, &seed_bytes).unwrap();

    let scratch = root.join("scratch");
    let output = Command::new(bin())
        .arg("--pack")
        .arg(&pack)
        .arg("--mods-dir")
        .arg(&mods_dir)
        .arg("--settings")
        .arg(&settings_path)
        .arg("--seed-slot-0")
        .arg(&seed_path)
        .arg("--scratch")
        .arg(&scratch)
        .args(["--software-vulkan", "--max-frames", "3", "--max-steps", "6"])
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
    assert!(receipt.contains("reason=max-steps"), "{receipt}");
    assert!(receipt.contains(" backend=Vulkan "), "{receipt}");
    assert!(receipt.contains(" device_type=Cpu "), "{receipt}");
    assert!(receipt.contains(" mods=patch-hp "), "{receipt}");

    assert!(!scratch.join("saves/slot_1.sram").exists());
    let profiles_dir = scratch.join("saves/mods");
    let profile_subdirs: Vec<PathBuf> = fs::read_dir(&profiles_dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    assert_eq!(profile_subdirs.len(), 1, "{profile_subdirs:?}");
    let active_save_dir = &profile_subdirs[0];
    assert!(active_save_dir.join(MOD_PROFILE_FILE).is_file());
    let profile = ModProfile::read_from_dir(active_save_dir)
        .unwrap()
        .expect("profile sidecar");
    let recorded_ids: Vec<&str> = profile.mods.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(recorded_ids, vec!["sandbox", "patch-hp"]);
    assert_eq!(
        fs::read(active_save_dir.join("slot_1.sram")).unwrap(),
        seed_bytes
    );

    assert_eq!(hash_directory_tree(&mods_dir).unwrap(), initial_mods_hash);
    assert_eq!(hash_directory_tree(&pack).unwrap(), initial_pack_hash);
    assert_eq!(fs::read(&settings_path).unwrap(), settings_bytes);
    assert_eq!(fs::read(&seed_path).unwrap(), seed_bytes);
    fs::remove_dir_all(&root).unwrap();
}
