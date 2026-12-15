//! CLI integration and Lavapipe GPU tests for the standalone
//! `psiv-bevy-capture` binary (`CARGO_BIN_EXE_psiv-bevy-capture`).

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use kit_bevy_host::AdapterPolicy;
use psiv_bevy_preview::capture::{CAPTURE_BACKEND, CAPTURE_PATH, CaptureReceipt};
use psiv_bevy_preview::controls::default_sandbox_pack;
use psiv_bevy_preview::isolation::{hash_directory_tree, set_dir_private_mode, sha256_hex};
use psiv_frame::{HEIGHT, WIDTH};
use serde_json::{Value, json};

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_psiv-bevy-capture")
}

fn unique_temp(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "psiv-bevy-capture-cli-{label}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock")
            .as_nanos()
    ))
}

fn make_private_dir(path: &Path) {
    fs::create_dir_all(path).unwrap();
    set_dir_private_mode(path).unwrap();
}

fn base_cmd(pack: &Path, saves: &Path, schedule: &Path, receipt: &Path) -> Command {
    let mut cmd = Command::new(bin());
    cmd.env_remove("PSIV_SETTINGS")
        .env("PSIV_RUNTIME_PACK", pack)
        .env("PSIV_SAVE_DIR", saves)
        .env("PSIV_DEBUG_SHOT_SCHEDULE", schedule)
        .arg("--receipt")
        .arg(receipt);
    cmd
}

#[test]
fn cli_refuses_missing_receipt_extra_flags_psiv_settings_and_isolation_violations_before_writes() {
    let root = unique_temp("neg-cli");
    let pack = root.join("synthetic-pack");
    let receipt_dir = root.join("receipts");
    let saves = receipt_dir.join("group-saves");
    let outside = root.join("outside");
    make_private_dir(&pack);
    fs::write(pack.join("manifest.json"), b"{\"synthetic\":true}").unwrap();
    let initial_pack_hash = hash_directory_tree(&pack).unwrap();
    make_private_dir(&receipt_dir);
    make_private_dir(&saves);
    make_private_dir(&outside);

    let canonical_dir = fs::canonicalize(&receipt_dir).unwrap();
    let canonical_outside = fs::canonicalize(&outside).unwrap();
    let schedule = canonical_dir.join("group-schedule.json");
    let shot = canonical_dir.join("pair-t1.png");
    let receipt = canonical_dir.join("group-receipt.json");
    fs::write(
        &schedule,
        serde_json::to_vec_pretty(&json!([{"tick": 1, "shot": shot.to_str().unwrap()}])).unwrap(),
    )
    .unwrap();

    // 1. Missing --receipt refused.
    let no_args = Command::new(bin()).output().expect("spawn capture bin");
    assert!(!no_args.status.success());

    // 2. Extra CLI flag refused (CLI accepts ONLY --receipt PATH).
    let extra_flag = base_cmd(&pack, &saves, &schedule, &receipt)
        .arg("--pack")
        .arg(&pack)
        .output()
        .expect("spawn capture bin");
    assert!(!extra_flag.status.success());

    // 3. PSIV_SETTINGS present (even empty) refused before any write.
    let with_settings = base_cmd(&pack, &saves, &schedule, &receipt)
        .env("PSIV_SETTINGS", "")
        .output()
        .expect("spawn capture bin");
    assert!(!with_settings.status.success());

    // 4. Non-empty save dir refused without disturbing sentinel.
    let nonempty_saves = canonical_dir.join("nonempty-saves");
    make_private_dir(&nonempty_saves);
    let sentinel = nonempty_saves.join("slot_1.sram");
    fs::write(&sentinel, b"sentinel-bytes").unwrap();
    let out_nonempty = base_cmd(&pack, &nonempty_saves, &schedule, &receipt)
        .output()
        .expect("spawn capture bin");
    assert!(!out_nonempty.status.success());
    assert_eq!(fs::read(&sentinel).unwrap(), b"sentinel-bytes");

    // 5. External shot write refused before any write.
    let ext_schedule = canonical_dir.join("ext-schedule.json");
    let ext_shot = canonical_outside.join("escape.png");
    fs::write(
        &ext_schedule,
        serde_json::to_vec_pretty(&json!([{"tick": 1, "shot": ext_shot.to_str().unwrap()}]))
            .unwrap(),
    )
    .unwrap();
    let out_ext = base_cmd(&pack, &saves, &ext_schedule, &receipt)
        .output()
        .expect("spawn capture bin");
    assert!(!out_ext.status.success());
    assert!(!ext_shot.exists());

    // 6. Receipt overlapping pack refused.
    let out_overlap = base_cmd(&pack, &saves, &schedule, &pack.join("receipt.json"))
        .output()
        .expect("spawn capture bin");
    assert!(!out_overlap.status.success());

    // 7. Non-private save dir (0755) and symlink output refused on Unix.
    #[cfg(unix)]
    {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let public_saves = canonical_dir.join("public-saves");
        fs::create_dir(&public_saves).unwrap();
        fs::set_permissions(&public_saves, fs::Permissions::from_mode(0o755)).unwrap();
        let out_pub = base_cmd(&pack, &public_saves, &schedule, &receipt)
            .output()
            .expect("spawn capture bin");
        assert!(!out_pub.status.success());

        let link_receipt = canonical_dir.join("link-receipt.json");
        symlink(canonical_outside.join("target.json"), &link_receipt).unwrap();
        let out_link = base_cmd(&pack, &saves, &schedule, &link_receipt)
            .output()
            .expect("spawn capture bin");
        assert!(!out_link.status.success());
        assert!(!canonical_outside.join("target.json").exists());
    }

    assert!(!receipt.exists());
    assert!(!shot.exists());
    assert_eq!(hash_directory_tree(&pack).unwrap(), initial_pack_hash);
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn cli_refuses_unsorted_schedule_symlink_ancestors_root_and_pack_aliasing_before_writes() {
    let root = unique_temp("neg-cli-safety");
    let pack = root.join("synthetic-pack");
    let real_outer = root.join("real-outer");
    let receipt_dir = real_outer.join("receipts");
    let saves = receipt_dir.join("group-saves");
    make_private_dir(&pack);
    fs::write(pack.join("manifest.json"), b"{\"synthetic\":true}").unwrap();
    let initial_pack_hash = hash_directory_tree(&pack).unwrap();
    make_private_dir(&real_outer);
    make_private_dir(&receipt_dir);
    make_private_dir(&saves);

    let canonical_dir = fs::canonicalize(&receipt_dir).unwrap();
    let canonical_saves = fs::canonicalize(&saves).unwrap();
    let schedule = canonical_dir.join("group-schedule.json");
    let shot_a = canonical_dir.join("a-t10.png");
    let shot_b = canonical_dir.join("b-t25.png");
    let receipt = canonical_dir.join("group-receipt.json");

    // 1. Unsorted schedule refused before any write.
    fs::write(
        &schedule,
        serde_json::to_vec_pretty(&json!([
            {"tick": 25, "shot": shot_b.to_str().unwrap()},
            {"tick": 10, "shot": shot_a.to_str().unwrap()},
        ]))
        .unwrap(),
    )
    .unwrap();
    let out_unsorted = base_cmd(&pack, &canonical_saves, &schedule, &receipt)
        .output()
        .expect("spawn capture bin");
    assert!(!out_unsorted.status.success());

    // 2. Interior `.` in scheduled shot refused before any write.
    let dot_shot = format!("{}/./dot-shot.png", canonical_dir.display());
    fs::write(
        &schedule,
        serde_json::to_vec_pretty(&json!([{"tick": 1, "shot": dot_shot}])).unwrap(),
    )
    .unwrap();
    let out_dot = base_cmd(&pack, &canonical_saves, &schedule, &receipt)
        .output()
        .expect("spawn capture bin");
    assert!(!out_dot.status.success());

    // Restore valid monotonic schedule for remaining isolation checks.
    fs::write(
        &schedule,
        serde_json::to_vec_pretty(&json!([
            {"tick": 10, "shot": shot_a.to_str().unwrap()},
            {"tick": 25, "shot": shot_b.to_str().unwrap()},
        ]))
        .unwrap(),
    )
    .unwrap();

    // 3. Schedule file inside PSIV_RUNTIME_PACK refused.
    let pack_schedule = pack.join("schedule.json");
    fs::write(
        &pack_schedule,
        serde_json::to_vec_pretty(&json!([{"tick": 1, "shot": shot_a.to_str().unwrap()}])).unwrap(),
    )
    .unwrap();
    let out_pack_sched = base_cmd(&pack, &canonical_saves, &pack_schedule, &receipt)
        .output()
        .expect("spawn capture bin");
    assert!(!out_pack_sched.status.success());
    fs::remove_file(&pack_schedule).unwrap();

    // 4. Filesystem root as receipt parent or PSIV_RUNTIME_PACK refused.
    let out_root_receipt = base_cmd(
        &pack,
        &canonical_saves,
        &schedule,
        Path::new("/psiv-cli-root-receipt.json"),
    )
    .output()
    .expect("spawn capture bin");
    assert!(!out_root_receipt.status.success());

    let out_root_pack = base_cmd(Path::new("/"), &canonical_saves, &schedule, &receipt)
        .output()
        .expect("spawn capture bin");
    assert!(!out_root_pack.status.success());

    // 5. Existing receipt sentinel refused without overwriting or leaving temp files.
    let existing_receipt = canonical_dir.join("existing-receipt.json");
    fs::write(&existing_receipt, b"cli-receipt-sentinel").unwrap();
    let out_existing = base_cmd(&pack, &canonical_saves, &schedule, &existing_receipt)
        .output()
        .expect("spawn capture bin");
    assert!(!out_existing.status.success());
    assert_eq!(
        fs::read(&existing_receipt).unwrap(),
        b"cli-receipt-sentinel"
    );

    // 6. Unix symlink-ancestor isolation and pack symlink aliasing refused.
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;

        let link_outer = root.join("link-outer");
        symlink(&real_outer, &link_outer).unwrap();
        let aliased_dir = link_outer.join("receipts");

        let out_link_receipt = base_cmd(
            &pack,
            &canonical_saves,
            &schedule,
            &aliased_dir.join("group-receipt.json"),
        )
        .output()
        .expect("spawn capture bin");
        assert!(!out_link_receipt.status.success());

        let out_link_saves = base_cmd(&pack, &aliased_dir.join("group-saves"), &schedule, &receipt)
            .output()
            .expect("spawn capture bin");
        assert!(!out_link_saves.status.success());

        let out_link_sched = base_cmd(
            &pack,
            &canonical_saves,
            &aliased_dir.join("group-schedule.json"),
            &receipt,
        )
        .output()
        .expect("spawn capture bin");
        assert!(!out_link_sched.status.success());

        let aliased_shot_sched = canonical_dir.join("aliased-shot-schedule.json");
        fs::write(
            &aliased_shot_sched,
            serde_json::to_vec_pretty(&json!([
                {"tick": 1, "shot": aliased_dir.join("via-link-t1.png").to_str().unwrap()}
            ]))
            .unwrap(),
        )
        .unwrap();
        let out_link_shot = base_cmd(&pack, &canonical_saves, &aliased_shot_sched, &receipt)
            .output()
            .expect("spawn capture bin");
        assert!(!out_link_shot.status.success());

        let pack_link = canonical_dir.join("pack-link");
        symlink(&pack, &pack_link).unwrap();
        let out_pack_alias = base_cmd(&pack_link, &canonical_saves, &schedule, &receipt)
            .output()
            .expect("spawn capture bin");
        assert!(!out_pack_alias.status.success());
        fs::remove_file(&pack_link).unwrap();
    }

    assert!(!receipt.exists());
    assert!(!shot_a.exists());
    assert!(!shot_b.exists());
    let temp_files: Vec<_> = fs::read_dir(&canonical_dir)
        .unwrap()
        .filter_map(|entry| {
            let name = entry.ok()?.file_name().to_string_lossy().into_owned();
            name.starts_with(".psiv-tmp-").then_some(name)
        })
        .collect();
    assert!(
        temp_files.is_empty(),
        "unexpected leftover temp files: {temp_files:?}"
    );
    assert_eq!(hash_directory_tree(&pack).unwrap(), initial_pack_hash);
    fs::remove_dir_all(&root).unwrap();
}

#[test]
#[ignore = "requires software Vulkan (lavapipe) ICD on warm host"]
fn lavapipe_scheduled_capture_writes_lossless_pngs_states_and_exact_receipt() {
    let pack = default_sandbox_pack();
    let initial_pack_hash = hash_directory_tree(&pack).unwrap();

    let root = unique_temp("gpu-field");
    let receipt_dir = root.join("receipts");
    let saves = receipt_dir.join("sandbox-saves");
    make_private_dir(&receipt_dir);
    make_private_dir(&saves);

    let canonical_dir = fs::canonicalize(&receipt_dir).unwrap();
    let schedule = canonical_dir.join("sandbox-schedule.json");
    let shot_1 = canonical_dir.join("p1-t1.png");
    let state_1 = canonical_dir.join("p1-state.json");
    let shot_25a = canonical_dir.join("p2a-t25.png");
    let state_25a = canonical_dir.join("p2a-state.json");
    let shot_25b = canonical_dir.join("p2b-t25.png");
    let state_25b = canonical_dir.join("p2b-state.json");
    let shot_35 = canonical_dir.join("p3-t35.png");
    let state_35 = canonical_dir.join("p3-state.json");
    let receipt_path = canonical_dir.join("sandbox-receipt.json");

    fs::write(
        &schedule,
        serde_json::to_vec_pretty(&json!([
            {"tick": 1, "shot": shot_1.to_str().unwrap(), "state": state_1.to_str().unwrap()},
            {"tick": 25, "shot": shot_25a.to_str().unwrap(), "state": state_25a.to_str().unwrap()},
            {"tick": 25, "shot": shot_25b.to_str().unwrap(), "state": state_25b.to_str().unwrap()},
            {"tick": 35, "shot": shot_35.to_str().unwrap(), "state": state_35.to_str().unwrap()},
        ]))
        .unwrap(),
    )
    .unwrap();

    let output = base_cmd(&pack, &saves, &schedule, &receipt_path)
        .output()
        .expect("spawn psiv-bevy-capture");
    assert!(
        output.status.success(),
        "psiv-bevy-capture failed (status={}):\nstdout:\n{}\nstderr:\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    let raw: Value = serde_json::from_slice(&fs::read(&receipt_path).unwrap()).unwrap();
    let top_keys: BTreeSet<&str> = raw
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(
        top_keys,
        BTreeSet::from(["adapter", "backend", "captures", "path", "readbacks"])
    );
    let receipt: CaptureReceipt = serde_json::from_value(raw).unwrap();
    assert_eq!(receipt.backend, CAPTURE_BACKEND);
    assert_eq!(receipt.path, CAPTURE_PATH);
    receipt
        .adapter
        .verify(AdapterPolicy::SoftwareVulkan)
        .expect("software Vulkan adapter");
    assert_eq!(receipt.readbacks, 3);
    assert_eq!(receipt.captures.len(), 4);
    assert_eq!(
        receipt.captures[1].rgb_sha256,
        receipt.captures[2].rgb_sha256
    );
    assert_eq!(fs::read(&shot_25a).unwrap(), fs::read(&shot_25b).unwrap());
    assert_eq!(fs::read(&state_25a).unwrap(), fs::read(&state_25b).unwrap());

    for entry in &receipt.captures {
        let encoded = fs::read(&entry.shot).unwrap();
        let decoded = psiv_pack::png::decode(&encoded).unwrap();
        assert_eq!(
            (decoded.width, decoded.height, decoded.colour),
            (WIDTH, HEIGHT, 2)
        );
        assert_eq!(sha256_hex(&decoded.pixels), entry.rgb_sha256);
        let state_val: Value =
            serde_json::from_slice(&fs::read(entry.state.as_deref().unwrap()).unwrap()).unwrap();
        assert_eq!(state_val["tick"].as_u64(), Some(entry.tick));
    }

    assert_eq!(hash_directory_tree(&pack).unwrap(), initial_pack_hash);
    fs::remove_dir_all(&root).unwrap();
}

#[test]
#[ignore = "requires software Vulkan (lavapipe) ICD on warm host"]
fn lavapipe_title_capture_runs_with_title_shot_selector() {
    let pack = default_sandbox_pack();
    let initial_pack_hash = hash_directory_tree(&pack).unwrap();

    let root = unique_temp("gpu-title");
    let receipt_dir = root.join("receipts");
    let saves = receipt_dir.join("title-saves");
    make_private_dir(&receipt_dir);
    make_private_dir(&saves);

    let canonical_dir = fs::canonicalize(&receipt_dir).unwrap();
    let schedule = canonical_dir.join("title-schedule.json");
    let shot = canonical_dir.join("title-t50.png");
    let state = canonical_dir.join("title-state.json");
    let receipt_path = canonical_dir.join("title-receipt.json");

    fs::write(
        &schedule,
        serde_json::to_vec_pretty(&json!([
            {"tick": 50, "shot": shot.to_str().unwrap(), "state": state.to_str().unwrap()}
        ]))
        .unwrap(),
    )
    .unwrap();

    let output = base_cmd(&pack, &saves, &schedule, &receipt_path)
        .env("PSIV_DEBUG_TITLE_SHOT", "1")
        .output()
        .expect("spawn psiv-bevy-capture");
    assert!(
        output.status.success(),
        "title capture failed (status={}):\nstdout:\n{}\nstderr:\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    let receipt: CaptureReceipt =
        serde_json::from_slice(&fs::read(&receipt_path).unwrap()).unwrap();
    receipt
        .adapter
        .verify(AdapterPolicy::SoftwareVulkan)
        .expect("software Vulkan adapter");
    assert_eq!(receipt.readbacks, 1);
    assert_eq!(receipt.captures.len(), 1);
    assert_eq!(receipt.captures[0].tick, 50);
    assert_eq!(receipt.captures[0].state, None);
    assert!(!state.exists());

    let encoded = fs::read(&shot).unwrap();
    let decoded = psiv_pack::png::decode(&encoded).unwrap();
    assert_eq!(
        (decoded.width, decoded.height, decoded.colour),
        (WIDTH, HEIGHT, 2)
    );
    assert_eq!(sha256_hex(&decoded.pixels), receipt.captures[0].rgb_sha256);

    assert_eq!(hash_directory_tree(&pack).unwrap(), initial_pack_hash);
    fs::remove_dir_all(&root).unwrap();
}
