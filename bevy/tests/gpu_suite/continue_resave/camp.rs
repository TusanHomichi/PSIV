//! Hermetic pre-flight CLI tests for `psiv-bevy-preview camp-fixture` over the
//! committed zero-ROM MIT `packs/sandbox` pack.
//!
//! All tests verify refusals before creating `--scratch` or initializing GPU.

use super::*;

const MODES: [&str; 12] = [
    "progression",
    "status",
    "battle-recovery",
    "death-abilities",
    "rimit",
    "travel",
    "pipes",
    "camp-abilities",
    "chest",
    "chest-white",
    "chest-meseta",
    "chest-full",
];

fn camp_cmd(pack: &Path, scratch: &Path, mode: &str, source: &Path) -> Command {
    let mut cmd = base_cmd(pack, scratch);
    cmd.args(["camp-fixture", "--mode", mode, "--source"])
        .arg(source);
    cmd
}

fn assert_runtime_refusal_stderr(label: &str, stderr: &str) {
    assert!(
        !stderr.contains("Usage:"),
        "{label}: expected runtime refusal after CLI parsing:\n{stderr}"
    );
}

fn assert_runtime_refusal(label: &str, cmd: Command) {
    let stderr = assert_refused(label, cmd);
    assert_runtime_refusal_stderr(label, &stderr);
}

fn assert_runtime_refusal_before_scratch(label: &str, cmd: Command, scratch: &Path) {
    let stderr = assert_refused_before_scratch(label, cmd, scratch);
    assert_runtime_refusal_stderr(label, &stderr);
}

#[test]
fn camp_fixture_help_lists_modes_and_required_flags() {
    let out = Command::new(env!("CARGO_BIN_EXE_psiv-bevy-preview"))
        .env_remove("PSIV_SETTINGS")
        .args(["camp-fixture", "--help"])
        .output()
        .expect("spawn psiv-bevy-preview");
    assert!(
        out.status.success(),
        "camp-fixture --help failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    for expected in [
        "--mode",
        "--source",
        "progression",
        "status",
        "rimit",
        "battle-recovery",
        "death-abilities",
        "travel",
        "pipes",
        "camp-abilities",
        "chest",
        "chest-white",
        "chest-meseta",
        "chest-full",
    ] {
        assert!(
            stdout.contains(expected),
            "camp-fixture --help missing {expected}:\n{stdout}"
        );
    }
}

#[test]
fn camp_fixture_refuses_invalid_inputs_selectors_and_psiv_settings_before_creating_scratch() {
    let pack = sandbox_pack();
    let initial_pack_hash = hash_directory_tree(&pack).unwrap();
    let root = create_temp_root("camp-neg-inputs");

    let (s0_bytes, s1_bytes, s2_bytes) = (
        synthetic_slot_bytes(0),
        synthetic_slot_bytes(1),
        synthetic_slot_bytes(2),
    );
    let (s0, s1, s2) = (
        root.join("s0.sram"),
        root.join("s1.sram"),
        root.join("s2.sram"),
    );
    fs::write(&s0, &s0_bytes).unwrap();
    fs::write(&s1, &s1_bytes).unwrap();
    fs::write(&s2, &s2_bytes).unwrap();

    for (label, mode, val) in [
        ("healing-empty-settings", "camp-abilities", ""),
        ("normal-empty-settings", "chest", ""),
        ("white-empty-settings", "chest-white", ""),
        ("meseta-empty-settings", "chest-meseta", ""),
        ("full-empty-settings", "chest-full", ""),
        ("travel-empty-settings", "travel", ""),
        ("pipes-empty-settings", "pipes", ""),
        ("rimit-empty-settings", "rimit", ""),
        (
            "rimit-path-settings",
            "rimit",
            "/tmp/psiv-disallowed-settings.json",
        ),
        ("battle-recovery-empty-settings", "battle-recovery", ""),
        (
            "battle-recovery-path-settings",
            "battle-recovery",
            "/tmp/psiv-disallowed-settings.json",
        ),
        ("death-abilities-empty-settings", "death-abilities", ""),
        (
            "death-abilities-path-settings",
            "death-abilities",
            "/tmp/psiv-disallowed-settings.json",
        ),
        ("progression-empty-settings", "progression", ""),
        (
            "progression-path-settings",
            "progression",
            "/tmp/psiv-disallowed-settings.json",
        ),
        ("status-empty-settings", "status", ""),
        (
            "status-path-settings",
            "status",
            "/tmp/psiv-disallowed-settings.json",
        ),
    ] {
        let scratch = root.join(label);
        let mut cmd = camp_cmd(&pack, &scratch, mode, &s0);
        cmd.env("PSIV_SETTINGS", val);
        let stderr = assert_refused_before_scratch(label, cmd, &scratch);
        assert!(
            stderr.contains("unset PSIV_SETTINGS for the camp fixture"),
            "{label}: expected PSIV_SETTINGS refusal:\n{stderr}"
        );
    }

    let missing_mode_scratch = root.join("missing-mode");
    let mut missing_mode = base_cmd(&pack, &missing_mode_scratch);
    missing_mode.args(["camp-fixture", "--source"]).arg(&s0);
    assert_refused_before_scratch("missing-mode", missing_mode, &missing_mode_scratch);

    let missing_source_scratch = root.join("missing-source");
    let mut missing_source = base_cmd(&pack, &missing_source_scratch);
    missing_source.args(["camp-fixture", "--mode", "progression"]);
    assert_refused_before_scratch("missing-source", missing_source, &missing_source_scratch);

    let mut missing_scratch = Command::new(env!("CARGO_BIN_EXE_psiv-bevy-preview"));
    missing_scratch
        .env_remove("PSIV_SETTINGS")
        .arg("--pack")
        .arg(&pack)
        .args(["camp-fixture", "--mode", "progression", "--source"])
        .arg(&s0);
    assert_refused("missing-scratch", missing_scratch);

    let dup_source_scratch = root.join("duplicate-source");
    let mut dup_source = camp_cmd(&pack, &dup_source_scratch, "progression", &s0);
    dup_source.arg("--source").arg(&s1);
    assert_refused_before_scratch("duplicate-source", dup_source, &dup_source_scratch);

    let missing_pack_scratch = root.join("missing-pack");
    assert_runtime_refusal_before_scratch(
        "missing-pack",
        camp_cmd(
            &root.join("no-such-pack"),
            &missing_pack_scratch,
            "progression",
            &s0,
        ),
        &missing_pack_scratch,
    );

    let file_pack_scratch = root.join("file-pack");
    assert_runtime_refusal_before_scratch(
        "file-pack",
        camp_cmd(&s0, &file_pack_scratch, "status", &s0),
        &file_pack_scratch,
    );

    let mut bad_slot_bytes = s0_bytes.clone();
    bad_slot_bytes[0x25] = 0;
    bad_slot_bytes[0x27] = u8::try_from(RETAIL_SLOT_COUNT).unwrap();
    let parsed_bad_slot = RetailSlot::from_bytes(&bad_slot_bytes, 0).unwrap();
    assert_eq!(header_slot_word(&parsed_bad_slot), RETAIL_SLOT_COUNT as u16);

    let mut bad_sig_bytes = s0_bytes.clone();
    bad_sig_bytes[0x05] ^= 0x01;
    assert!(RetailSlot::from_bytes(&bad_sig_bytes, 0).is_err());

    let mut corrupt_bytes = s0_bytes.clone();
    corrupt_bytes[RETAIL_HEADER_PHYSICAL_BYTES + 1] ^= 0x01;
    assert!(RetailSlot::from_bytes(&corrupt_bytes, 0).is_err());

    let mut oversized_bytes = s0_bytes.clone();
    oversized_bytes.push(0);
    assert_eq!(oversized_bytes.len(), RETAIL_SLOT_FILE_BYTES + 1);

    let (bad_slot, bad_sig, corrupt) = (
        root.join("bad-slot-word.sram"),
        root.join("bad-sig.sram"),
        root.join("corrupt.sram"),
    );
    let (empty, garbage, oversized) = (
        root.join("empty.sram"),
        root.join("garbage.sram"),
        root.join("oversized.sram"),
    );
    let (source_dir, missing) = (root.join("source-dir"), root.join("missing.sram"));
    fs::write(&bad_slot, bad_slot_bytes).unwrap();
    fs::write(&bad_sig, bad_sig_bytes).unwrap();
    fs::write(&corrupt, corrupt_bytes).unwrap();
    fs::write(&empty, b"").unwrap();
    fs::write(&garbage, b"not-a-valid-sram").unwrap();
    fs::write(&oversized, oversized_bytes).unwrap();
    fs::create_dir(&source_dir).unwrap();

    let refuse = |label: &str, mode: &str, src: &Path, extra: &[&str]| {
        let scratch = root.join(label);
        let mut cmd = camp_cmd(&pack, &scratch, mode, src);
        cmd.args(extra);
        assert_refused_before_scratch(label, cmd, &scratch);
    };

    for (label, mode, extra) in [
        ("unknown-mode-poison", "poison", &[][..]),
        ("unknown-mode-battle", "battle", &[][..]),
        ("unknown-mode-empty", "", &[][..]),
        (
            "conflict-mode-prog-status",
            "progression",
            &["--mode", "status"][..],
        ),
        (
            "conflict-mode-status-prog",
            "status",
            &["--mode", "progression"][..],
        ),
        (
            "unknown-source-slot",
            "progression",
            &["--source-slot", "0"][..],
        ),
        (
            "unknown-dest-slot",
            "status",
            &["--destination-slot", "1"][..],
        ),
        (
            "unknown-formation",
            "progression",
            &["--formation", "8a"][..],
        ),
        ("unknown-item-slot", "status", &["--item-slot", "0"][..]),
        (
            "unknown-flag",
            "progression",
            &["--unknown-selector", "1"][..],
        ),
        ("extra-positional", "status", &["field-status"][..]),
    ] {
        refuse(label, mode, &s0, extra);
    }

    let refuse_runtime = |label: &str, mode: &str, src: &Path| {
        let scratch = root.join(label);
        assert_runtime_refusal_before_scratch(
            label,
            camp_cmd(&pack, &scratch, mode, src),
            &scratch,
        );
    };

    for mode in MODES {
        for (label, src) in [
            ("slot1-as-slot0", &s1),
            ("slot2-as-slot0", &s2),
            ("bad-slot-word", &bad_slot),
            ("corrupt-src", &corrupt),
        ] {
            refuse_runtime(&format!("{mode}-{label}"), mode, src);
        }
    }

    for (label, src) in [
        ("missing-src", &missing),
        ("dir-src", &source_dir),
        ("empty-src", &empty),
        ("garbage-src", &garbage),
        ("oversized-src", &oversized),
        ("bad-sig-src", &bad_sig),
    ] {
        refuse_runtime(label, "progression", src);
    }

    assert_eq!(fs::read(s0).unwrap(), s0_bytes);
    assert_eq!(fs::read(s1).unwrap(), s1_bytes);
    assert_eq!(fs::read(s2).unwrap(), s2_bytes);
    assert_eq!(hash_directory_tree(&pack).unwrap(), initial_pack_hash);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn camp_fixture_refuses_symlinks_existing_scratch_and_pack_overlap_before_writes() {
    let pack = sandbox_pack();
    let initial_pack_hash = hash_directory_tree(&pack).unwrap();
    let root = create_temp_root("camp-neg-isolation");

    let s0_bytes = synthetic_slot_bytes(0);
    let s0 = root.join("slot0.sram");
    fs::write(&s0, &s0_bytes).unwrap();

    let existing = root.join("existing-scratch");
    fs::create_dir(&existing).unwrap();
    let sentinel = existing.join("sentinel.sram");
    fs::write(&sentinel, b"must-not-change").unwrap();
    for mode in MODES {
        assert_runtime_refusal(
            &format!("existing-scratch-{mode}"),
            camp_cmd(&pack, &existing, mode, &s0),
        );
    }
    assert_eq!(fs::read(sentinel).unwrap(), b"must-not-change");
    assert!(!existing.join("saves").exists());

    let existing_file = root.join("existing-scratch-file");
    fs::write(&existing_file, b"keep-file").unwrap();
    assert_runtime_refusal(
        "existing-file-scratch",
        camp_cmd(&pack, &existing_file, "progression", &s0),
    );
    assert_eq!(fs::read(existing_file).unwrap(), b"keep-file");

    let inside_pack = pack.join("illegal-camp-fixture-scratch");
    for mode in MODES {
        assert_runtime_refusal_before_scratch(
            &format!("in-pack-{mode}"),
            camp_cmd(&pack, &inside_pack, mode, &s0),
            &inside_pack,
        );
        assert_runtime_refusal(
            &format!("equals-pack-{mode}"),
            camp_cmd(&pack, &pack, mode, &s0),
        );
    }
    let pack_parent = pack.parent().expect("sandbox pack parent");
    assert_runtime_refusal(
        "parent-of-pack",
        camp_cmd(&pack, pack_parent, "progression", &s0),
    );

    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;

        for (label, target) in [
            ("source-link", s0.clone()),
            ("dangling-source-link", root.join("never-existed.sram")),
        ] {
            let link = root.join(format!("{label}.sram"));
            symlink(target, &link).unwrap();
            let scratch = root.join(format!("run-{label}"));
            assert_runtime_refusal_before_scratch(
                label,
                camp_cmd(&pack, &scratch, "progression", &link),
                &scratch,
            );
        }

        let outside = root.join("outside");
        fs::create_dir(&outside).unwrap();
        let live_link = root.join("live-scratch-link");
        symlink(&outside, &live_link).unwrap();
        assert_runtime_refusal(
            "live-scratch-link",
            camp_cmd(&pack, &live_link, "status", &s0),
        );
        assert!(fs::read_dir(outside).unwrap().next().is_none());

        let dangling_target = root.join("dangling-scratch-target");
        let dangling_link = root.join("dangling-scratch-link");
        symlink(&dangling_target, &dangling_link).unwrap();
        assert_runtime_refusal(
            "dangling-scratch-link",
            camp_cmd(&pack, &dangling_link, "progression", &s0),
        );
        assert!(!dangling_target.exists());

        let pack_link = root.join("pack-link");
        symlink(&pack, &pack_link).unwrap();
        let via_pack_link = pack_link.join("illegal-camp-sub");
        assert_runtime_refusal_before_scratch(
            "via-pack-link",
            camp_cmd(&pack, &via_pack_link, "status", &s0),
            &via_pack_link,
        );
        assert!(!pack.join("illegal-camp-sub").exists());
    }

    assert_eq!(fs::read(s0).unwrap(), s0_bytes);
    assert_eq!(hash_directory_tree(&pack).unwrap(), initial_pack_hash);
    fs::remove_dir_all(root).unwrap();
}
