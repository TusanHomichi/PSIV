//! Hermetic synthetic integration tests for `psiv-bevy-preview field-status`
//! over temporary copies of the committed zero-ROM MIT `packs/sandbox` pack.
//!
//! Non-GPU tests verify pre-flight refusals before creating `--scratch` or
//! initializing Vulkan. The single `#[ignore]` test runs poison and battle
//! defeat fixtures sequentially to avoid concurrent software-Vulkan load.

use psiv_core::battle::status;

use super::*;

const POISON_LABELS: [&str; 6] = [
    "fixture-start",
    "poison-flash",
    "notice-2",
    "notice-3",
    "game-over-title",
    "continued-after-defeat",
];
const BATTLE_LABELS: [&str; 4] = [
    "fixture-start",
    "defeat-message",
    "game-over-title",
    "continued-after-defeat",
];

struct StatusExpectation<'a> {
    label: &'a str,
    mode: &'a str,
    formation: Option<u16>,
    steps: u64,
    initial_hp: u16,
    initial_status: u8,
    labels: &'a [&'a str],
}

fn status_cmd(pack: &Path, scratch: &Path, mode: &str, source: &Path) -> Command {
    let mut cmd = base_cmd(pack, scratch);
    cmd.args(["field-status", "--mode", mode, "--source"])
        .arg(source);
    cmd
}

pub(super) fn copy_dir_all(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).unwrap();
    for entry in fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        let target = dst.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir_all(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).unwrap();
        }
    }
}

fn poison_sandbox_pack(dst: &Path) {
    copy_dir_all(&sandbox_pack(), dst);
    let path = dst.join("maps/010_SandboxTown.json");
    let mut map: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    map["flags"]["poison"] = json!(1);
    fs::write(&path, serde_json::to_vec_pretty(&map).unwrap()).unwrap();
}

fn lethal_sandbox_pack(dst: &Path) {
    copy_dir_all(&sandbox_pack(), dst);
    let path = dst.join("battle/enemies.json");
    let mut enemies: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let slime = &mut enemies["enemies"][0];
    slime["hp"] = json!(999);
    let stats = &mut slime["stats"];
    stats["strength"] = json!(200);
    stats["agility"] = json!(255);
    stats["dexterity"] = json!(255);
    stats["attack"] = json!(500);
    stats["defense"] = json!(500);
    fs::write(&path, serde_json::to_vec_pretty(&enemies).unwrap()).unwrap();
}

fn derive_status_source(
    src: &WrittenSource,
    dest: &Path,
    slot: usize,
    hp: u16,
    status_bits: u8,
) -> WrittenSource {
    let parsed = RetailSlot::from_bytes(&src.bytes, src.slot).unwrap();
    let mut save = parsed.decode().unwrap();
    let leader_id = usize::from(save.snapshot.party[0]);
    let leader = save.snapshot.characters[leader_id]
        .as_mut()
        .expect("sandbox save contains leader stats");
    leader.curr_hp = hp;
    leader.status = status_bits;
    let mut encoded = RetailSlot::encode(&save, slot)
        .unwrap()
        .with_saved_party_slots(parsed.saved_party_slots());
    if let Some(exit) = parsed.dungeon_exit() {
        encoded = encoded.with_dungeon_exit(exit);
    }
    let bytes = encoded.as_bytes().to_vec();
    let verified = RetailSlot::from_bytes(&bytes, slot).unwrap();
    assert_eq!(header_slot_word(&verified), slot as u16);
    fs::write(dest, &bytes).unwrap();
    WrittenSource {
        path: dest.to_path_buf(),
        sha: sha256_hex(&bytes),
        bytes,
        slot,
        pid: src.pid,
    }
}

fn run_status_ok(
    pack: &Path,
    scratch: &Path,
    src: &WrittenSource,
    expect: &StatusExpectation<'_>,
    extra: &[&str],
) -> (u64, BTreeMap<String, Value>) {
    let label = expect.label;
    let pack_hash = hash_directory_tree(pack).unwrap();
    let out = status_cmd(pack, scratch, expect.mode, &src.path)
        .args(extra)
        .output()
        .expect("spawn psiv-bevy-preview field-status");
    assert!(
        out.status.success(),
        "{label}: failed ({}):\nstdout:\n{}\nstderr:\n{}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(sha256_hex(&fs::read(&src.path).unwrap()), src.sha);
    assert_eq!(hash_directory_tree(pack).unwrap(), pack_hash);

    let saves = scratch.join("saves");
    let staged = fs::read(saves.join(slot_file(src.slot))).unwrap();
    assert_eq!(staged, src.bytes, "{label}: defeat altered staged slot");
    for slot in (0..RETAIL_SLOT_COUNT).filter(|&s| s != src.slot) {
        assert!(
            !saves.join(slot_file(slot)).exists(),
            "{label}: unexpected save slot {slot}"
        );
    }

    let receipt_bytes = fs::read(scratch.join("receipt.json")).unwrap();
    let receipt: Value = serde_json::from_slice(&receipt_bytes).unwrap();
    assert!(receipt.is_object());
    assert_eq!(receipt["complete"], json!(true));
    assert_eq!(receipt["fixture"], json!(true));
    assert_eq!(receipt["mode"], json!(expect.mode));
    assert_eq!(receipt["formation"], json!(expect.formation));
    assert_eq!(receipt["source_slot"].as_u64(), Some(src.slot as u64));
    assert_eq!(receipt["source_sha256"].as_str(), Some(src.sha.as_str()));
    assert_eq!(receipt["pack_sha256"].as_str(), Some(pack_hash.as_str()));
    assert_eq!(receipt["path"], psiv_data::capture::BEVY_LIVE_PLANES_PATH);
    assert_eq!(receipt["steps"].as_u64(), Some(expect.steps));

    let pid = receipt["pid"].as_u64().expect("receipt pid");
    assert_ne!(pid, u64::from(std::process::id()));
    assert_ne!(pid, u64::from(src.pid));
    let adapter: AdapterReceipt = serde_json::from_value(receipt["adapter"].clone()).unwrap();
    adapter.verify(AdapterPolicy::SoftwareVulkan).unwrap();

    let obs = receipt["observations"].as_array().expect("observations");
    let labels: Vec<&str> = obs.iter().map(|e| e["label"].as_str().unwrap()).collect();
    assert_eq!(labels, expect.labels, "{label}: observation labels");

    let mut by_label = BTreeMap::new();
    let mut prev_tick = 0_u64;
    for entry in obs {
        let name = entry["label"].as_str().unwrap();
        let tick = entry["tick"].as_u64().expect("observation tick");
        assert!(tick >= prev_tick, "{label}: tick regressed on {name}");
        prev_tick = tick;
        assert_eq!(
            entry["tick"], entry["state"]["tick"],
            "{label}: {name} tick"
        );
        let draw_tick = entry["draw_tick"].as_u64().expect("observation draw_tick");
        assert_eq!(
            draw_tick,
            tick + u64::from(name != "poison-flash"),
            "{label}: {name} draw tick"
        );

        let expected_rgb = entry["rgb_sha256"].as_str().expect("rgb_sha256");
        assert_eq!(expected_rgb.len(), 64);
        let raw_png = fs::read(scratch.join(format!("{name}.png"))).unwrap();
        assert_eq!(entry["capture_file_sha256"], sha256_hex(&raw_png));
        let dec = psiv_pack::png::decode(&raw_png).unwrap();
        assert_eq!((dec.width, dec.height, dec.colour), (WIDTH, HEIGHT, 2));
        assert_eq!(dec.pixels.len(), WIDTH * HEIGHT * 3);
        assert_eq!(sha256_hex(&dec.pixels), expected_rgb);
        assert!(entry["state"].is_object());
        assert!(
            by_label.insert(name.to_owned(), entry.clone()).is_none(),
            "{label}: duplicate observation label {name}"
        );
    }

    let start = &by_label["fixture-start"]["state"];
    let title = &by_label["game-over-title"]["state"];
    let continued = &by_label["continued-after-defeat"]["state"];
    assert_eq!(start["map"].as_u64(), Some(u64::from(SANDBOX_TOWN_MAP)));
    assert_eq!(start["cell"], json!([11, 7]));
    assert_eq!(start["title"], json!(false));
    assert_eq!(start["game_over"], json!(false));
    assert_eq!(start["party_status"][0]["hp"], json!(expect.initial_hp));
    assert_eq!(
        start["party_status"][0]["status"],
        json!(expect.initial_status)
    );

    assert_eq!(title["title"], json!(true));
    assert_eq!(title["game_over"], json!(true));
    assert!(title["field_notice"].is_null());

    assert_eq!(continued["cell"], start["cell"]);
    assert_eq!(continued["title"], json!(false));
    assert_eq!(continued["game_over"], json!(false));
    assert!(continued["field_notice"].is_null());
    for key in UNCHANGED_KEYS {
        let base = start.get(key).expect("fixture-start state key");
        assert!(!base.is_null(), "{label}: fixture-start {key} is null");
        assert_eq!(
            continued.get(key),
            Some(base),
            "{label}: CONTINUE changed {key}"
        );
    }
    assert_ne!(
        by_label["game-over-title"]["rgb_sha256"],
        by_label["fixture-start"]["rgb_sha256"]
    );
    assert_ne!(
        by_label["continued-after-defeat"]["rgb_sha256"],
        by_label["game-over-title"]["rgb_sha256"]
    );

    (pid, by_label)
}

#[test]
fn field_status_refuses_invalid_inputs_and_psiv_settings_before_creating_scratch() {
    let pack = sandbox_pack();
    let initial_pack_hash = hash_directory_tree(&pack).unwrap();
    let root = create_temp_root("field-status-neg-inputs");

    let (s0_bytes, s2_bytes) = (synthetic_slot_bytes(0), synthetic_slot_bytes(2));
    let s0 = root.join("s0.sram");
    let s2 = root.join("s2.sram");
    fs::write(&s0, &s0_bytes).unwrap();
    fs::write(&s2, &s2_bytes).unwrap();

    for (label, mode, extra, val) in [
        ("poison-empty-settings", "poison", &[][..], ""),
        (
            "poison-path-settings",
            "poison",
            &[][..],
            "/tmp/psiv-disallowed-settings.json",
        ),
        (
            "battle-path-settings",
            "battle",
            &["--formation", "0"][..],
            "/tmp/psiv-disallowed-settings.json",
        ),
    ] {
        let scratch = root.join(label);
        let mut cmd = status_cmd(&pack, &scratch, mode, &s0);
        cmd.args(extra).env("PSIV_SETTINGS", val);
        assert_refused_before_scratch(label, cmd, &scratch);
    }

    let mut corrupt_bytes = s0_bytes.clone();
    corrupt_bytes[RETAIL_HEADER_PHYSICAL_BYTES + 1] ^= 0x01;
    assert!(RetailSlot::from_bytes(&corrupt_bytes, 0).is_err());
    let (corrupt, garbage) = (root.join("corrupt.sram"), root.join("garbage.sram"));
    let (source_dir, missing) = (root.join("source-dir"), root.join("missing.sram"));
    fs::write(&corrupt, &corrupt_bytes).unwrap();
    fs::write(&garbage, b"not-a-valid-sram").unwrap();
    fs::create_dir(&source_dir).unwrap();

    let missing_mode_scratch = root.join("missing-mode");
    let mut missing_mode = base_cmd(&pack, &missing_mode_scratch);
    missing_mode.args(["field-status", "--source"]).arg(&s0);
    assert_refused_before_scratch("missing-mode", missing_mode, &missing_mode_scratch);

    let missing_pack_scratch = root.join("missing-pack");
    let missing_pack_cmd = status_cmd(
        &root.join("no-such-pack"),
        &missing_pack_scratch,
        "poison",
        &s0,
    );
    assert_refused_before_scratch("missing-pack", missing_pack_cmd, &missing_pack_scratch);

    let refuse = |label: &str, mode: &str, src: &Path, extra: &[&str]| {
        let scratch = root.join(label);
        let mut cmd = status_cmd(&pack, &scratch, mode, src);
        cmd.args(extra);
        assert_refused_before_scratch(label, cmd, &scratch);
    };

    refuse("invalid-mode", "sleep", &s0, &[]);
    refuse(
        "poison-with-formation",
        "poison",
        &s0,
        &["--formation", "0"],
    );
    refuse("battle-missing-formation", "battle", &s0, &[]);
    for (label, value) in [
        ("formation-empty", ""),
        ("formation-prefix-only", "0x"),
        ("formation-non-hex", "zz"),
        ("formation-overflow", "10000"),
        ("formation-static-88", "88"),
        ("formation-static-89", "89"),
        ("formation-static-0x88", "0x88"),
    ] {
        refuse(label, "battle", &s0, &["--formation", value]);
    }

    for (label, mode, src, extra) in [
        ("slot-oob", "poison", &s0, &["--source-slot", "3"][..]),
        ("slot-non-num", "poison", &s0, &["--source-slot", "bad"][..]),
        ("s0-as-s2", "poison", &s0, &["--source-slot", "2"][..]),
        ("s2-as-default-s0", "poison", &s2, &[][..]),
        (
            "battle-s2-as-s1",
            "battle",
            &s2,
            &["--source-slot", "1", "--formation", "0"][..],
        ),
    ] {
        refuse(label, mode, src, extra);
    }

    for (label, src) in [
        ("missing-src", &missing),
        ("dir-src", &source_dir),
        ("garbage-src", &garbage),
        ("corrupt-src", &corrupt),
    ] {
        refuse(label, "poison", src, &[]);
    }

    assert_eq!(fs::read(&s0).unwrap(), s0_bytes);
    assert_eq!(fs::read(&s2).unwrap(), s2_bytes);
    assert_eq!(hash_directory_tree(&pack).unwrap(), initial_pack_hash);
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn field_status_refuses_symlinks_existing_scratch_and_pack_overlap_before_writes() {
    let pack = sandbox_pack();
    let initial_pack_hash = hash_directory_tree(&pack).unwrap();
    let root = create_temp_root("field-status-neg-isolation");

    let s0_bytes = synthetic_slot_bytes(0);
    let s0 = root.join("slot0.sram");
    fs::write(&s0, &s0_bytes).unwrap();

    let existing = root.join("existing-scratch");
    fs::create_dir(&existing).unwrap();
    let sentinel = existing.join("sentinel.sram");
    fs::write(&sentinel, b"must-not-change").unwrap();
    assert_refused(
        "existing-scratch-poison",
        status_cmd(&pack, &existing, "poison", &s0),
    );
    let mut existing_battle = status_cmd(&pack, &existing, "battle", &s0);
    existing_battle.args(["--formation", "0"]);
    assert_refused("existing-scratch-battle", existing_battle);
    assert_eq!(fs::read(&sentinel).unwrap(), b"must-not-change");

    let inside_pack = pack.join("illegal-field-status-scratch");
    assert_refused_before_scratch(
        "in-pack",
        status_cmd(&pack, &inside_pack, "poison", &s0),
        &inside_pack,
    );
    assert_refused("equals-pack", status_cmd(&pack, &pack, "poison", &s0));

    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;

        for (label, target) in [
            ("source-link", s0.clone()),
            ("dangling-source-link", root.join("never-existed.sram")),
        ] {
            let link = root.join(format!("{label}.sram"));
            symlink(&target, &link).unwrap();
            let scratch = root.join(format!("run-{label}"));
            assert_refused_before_scratch(
                label,
                status_cmd(&pack, &scratch, "poison", &link),
                &scratch,
            );
        }

        let outside = root.join("outside");
        fs::create_dir(&outside).unwrap();
        let live_link = root.join("live-scratch-link");
        symlink(&outside, &live_link).unwrap();
        assert_refused(
            "live-scratch-link",
            status_cmd(&pack, &live_link, "poison", &s0),
        );
        assert!(fs::read_dir(&outside).unwrap().next().is_none());

        let dangling_target = root.join("dangling-scratch-target");
        let dangling_link = root.join("dangling-scratch-link");
        symlink(&dangling_target, &dangling_link).unwrap();
        assert_refused(
            "dangling-scratch-link",
            status_cmd(&pack, &dangling_link, "poison", &s0),
        );
        assert!(!dangling_target.exists());
    }

    assert_eq!(fs::read(&s0).unwrap(), s0_bytes);
    assert_eq!(hash_directory_tree(&pack).unwrap(), initial_pack_hash);
    fs::remove_dir_all(&root).unwrap();
}

#[test]
#[ignore = "requires software Vulkan (lavapipe) ICD on warm host"]
fn field_status_controls_under_lavapipe() {
    let base_pack = sandbox_pack();
    let initial_base_pack_hash = hash_directory_tree(&base_pack).unwrap();
    let root = create_temp_root("field-status-gpu");

    let src0 = run_save_writer_cli(&base_pack, &root.join("writer-slot0"), 0);

    // 1. Field poison fixture: default slot 0, hp=2 + poisoned on a temp poison copy.
    let poison_pack = root.join("poison-pack");
    poison_sandbox_pack(&poison_pack);
    let poison_src = derive_status_source(
        &src0,
        &root.join("poison-slot0.sram"),
        0,
        2,
        status::POISONED,
    );
    let healthy = derive_status_source(&src0, &root.join("healthy.sram"), 0, 2, 0);
    let rejected = root.join("run-healthy");
    let output = status_cmd(&poison_pack, &rejected, "poison", &healthy.path)
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("loaded leader"));
    assert!(!rejected.join("receipt.json").exists());
    assert_eq!(fs::read(&healthy.path).unwrap(), healthy.bytes);
    assert_eq!(
        fs::read(rejected.join("saves/slot_1.sram")).unwrap(),
        healthy.bytes
    );

    let (poison_pid, poison_obs) = run_status_ok(
        &poison_pack,
        &root.join("run-poison"),
        &poison_src,
        &StatusExpectation {
            label: "sandbox-poison",
            mode: "poison",
            formation: None,
            steps: 8,
            initial_hp: 2,
            initial_status: status::POISONED,
            labels: &POISON_LABELS,
        },
        &[],
    );

    let flash = &poison_obs["poison-flash"]["state"];
    assert_eq!(flash["poison_flash"], json!(true));
    assert_eq!(flash["party_status"][0]["hp"], json!(1));
    assert_eq!(flash["party_status"][0]["status"], json!(status::POISONED));
    assert_eq!(flash["game_over"], json!(false));
    assert_ne!(
        poison_obs["poison-flash"]["rgb_sha256"],
        poison_obs["fixture-start"]["rgb_sha256"]
    );

    let fallen = &poison_obs["notice-2"]["state"];
    let perished = &poison_obs["notice-3"]["state"];
    assert_eq!(fallen["field_notice"], json!("Fallen(CharId(0))"));
    assert_eq!(perished["field_notice"], json!("Perished"));
    for notice in [fallen, perished] {
        assert_eq!(notice["dialogue"], json!(true));
        assert_eq!(notice["game_over"], json!(false));
        assert_eq!(notice["party_status"][0]["hp"], json!(0));
        assert_eq!(notice["party_status"][0]["status"], json!(status::DEAD));
    }
    assert_ne!(
        poison_obs["notice-2"]["rgb_sha256"],
        poison_obs["fixture-start"]["rgb_sha256"]
    );
    assert_ne!(
        poison_obs["notice-2"]["rgb_sha256"],
        poison_obs["notice-3"]["rgb_sha256"]
    );

    // 2. Battle defeat fixture: explicit slot 2, hp=1 + lethal formation 0.
    let battle_pack = root.join("battle-pack");
    lethal_sandbox_pack(&battle_pack);
    let battle_src = derive_status_source(&src0, &root.join("battle-slot2.sram"), 2, 1, 0);
    let (battle_pid, battle_obs) = run_status_ok(
        &battle_pack,
        &root.join("run-battle"),
        &battle_src,
        &StatusExpectation {
            label: "sandbox-battle-defeat",
            mode: "battle",
            formation: Some(0),
            steps: 0,
            initial_hp: 1,
            initial_status: 0,
            labels: &BATTLE_LABELS,
        },
        &["--source-slot", "2", "--formation", "0"],
    );
    assert_ne!(battle_pid, poison_pid);

    let defeat = &battle_obs["defeat-message"]["state"];
    assert_eq!(defeat["title"], json!(false));
    assert_eq!(defeat["game_over"], json!(false));
    assert_eq!(defeat["battle"]["finishing"], json!(true));
    assert!(
        defeat["battle"]["message"]
            .as_str()
            .is_some_and(|msg| msg.ends_with("defeated...!"))
    );
    assert_ne!(
        battle_obs["defeat-message"]["rgb_sha256"],
        battle_obs["fixture-start"]["rgb_sha256"]
    );
    assert_ne!(
        battle_obs["game-over-title"]["rgb_sha256"],
        battle_obs["defeat-message"]["rgb_sha256"]
    );

    assert_eq!(
        hash_directory_tree(&base_pack).unwrap(),
        initial_base_pack_hash
    );
    fs::remove_dir_all(&root).unwrap();
}
