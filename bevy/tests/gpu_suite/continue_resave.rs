//! Hermetic synthetic integration tests for seeded save and recovery commands
//! over the committed zero-ROM MIT `packs/sandbox` pack.
//!
//! Non-GPU tests verify pre-flight refusals before creating `--scratch` or
//! initializing Vulkan. Run the ignored Lavapipe tests with one
//! test thread to avoid concurrent software-Vulkan load.

#[path = "continue_resave/camp.rs"]
mod camp;
#[path = "continue_resave/field_status.rs"]
mod field_status;
#[path = "continue_resave/flash_attack.rs"]
mod flash_attack;

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use kit_bevy_host::{AdapterPolicy, AdapterReceipt};
use psiv_bevy_preview::controls::{
    SaveWriterReceipt, WRITER_RECEIPT_FILE, default_sandbox_pack, read_json_receipt,
};
use psiv_bevy_preview::isolation::{hash_directory_tree, sha256_hex};
use psiv_core::{
    GameState, INVENTORY_SLOTS, RETAIL_HEADER_PHYSICAL_BYTES, RETAIL_SLOT_COUNT,
    RETAIL_SLOT_FILE_BYTES, RetailLocation, RetailSave, RetailSlot,
};
use psiv_frame::{HEIGHT, WIDTH};
use serde_json::{Value, json};

const SANDBOX_TOWN_MAP: u16 = 0x010;
const EXPECTED_LABELS: [&str; 4] = ["continued", "moved", "save-slot-selected", "resaved"];
const UNCHANGED_KEYS: [&str; 8] = [
    "map",
    "world",
    "flags",
    "money",
    "leader",
    "inventory",
    "party_status",
    "party_resources",
];

struct WrittenSource {
    path: PathBuf,
    bytes: Vec<u8>,
    sha: String,
    slot: usize,
    pid: u32,
}

fn sandbox_pack() -> PathBuf {
    fs::canonicalize(default_sandbox_pack()).expect("canonical packs/sandbox path")
}

fn create_temp_root(label: &str) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let raw = std::env::temp_dir().join(format!(
        "psiv-bevy-continue-resave-{label}-{}-{nanos}-{seq}",
        std::process::id()
    ));
    fs::create_dir_all(&raw).unwrap();
    fs::canonicalize(&raw).unwrap()
}

fn base_cmd(pack: &Path, scratch: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_psiv-bevy-preview"));
    cmd.env_remove("PSIV_SETTINGS")
        .arg("--pack")
        .arg(pack)
        .arg("--scratch")
        .arg(scratch);
    cmd
}

fn resave_cmd(pack: &Path, scratch: &Path, source: &Path) -> Command {
    let mut cmd = base_cmd(pack, scratch);
    cmd.args(["continue-resave", "--source"]).arg(source);
    cmd
}

fn synthetic_slot_bytes(slot: usize) -> Vec<u8> {
    let save = RetailSave {
        snapshot: GameState::new().snapshot(),
        location: RetailLocation {
            map_index: SANDBOX_TOWN_MAP,
            char_x: 11 * 16,
            char_y: 7 * 16,
            ..RetailLocation::default()
        },
    };
    let bytes = RetailSlot::encode(&save, slot).unwrap().as_bytes().to_vec();
    RetailSlot::from_bytes(&bytes, slot).unwrap();
    bytes
}

fn header_slot_word(slot: &RetailSlot) -> u16 {
    let h = slot.logical_header();
    u16::from_be_bytes([h[0x12], h[0x13]])
}

fn slot_file(slot: usize) -> String {
    format!("slot_{}.sram", slot + 1)
}

fn write_route_receipt(path: &Path, state: &Value) -> Vec<u8> {
    let bytes = serde_json::to_vec_pretty(&json!({"checkpoints": [{"state": state}]})).unwrap();
    fs::write(path, &bytes).unwrap();
    bytes
}

fn assert_refused(label: &str, mut cmd: Command) -> String {
    let out = cmd.output().expect("spawn psiv-bevy-preview");
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(
        !out.status.success(),
        "{label}: expected refusal:\nstdout:\n{}\nstderr:\n{stderr}",
        String::from_utf8_lossy(&out.stdout)
    );
    assert!(
        !stderr.contains("unrecognized subcommand"),
        "{label}: subcommand missing:\n{stderr}"
    );
    stderr
}

fn assert_refused_before_scratch(label: &str, cmd: Command, scratch: &Path) -> String {
    let stderr = assert_refused(label, cmd);
    assert!(
        fs::symlink_metadata(scratch).is_err(),
        "{label}: scratch {} created on refusal",
        scratch.display()
    );
    stderr
}

fn run_save_writer_cli(pack: &Path, scratch: &Path, slot: usize) -> WrittenSource {
    let out = base_cmd(pack, scratch)
        .args(["save-writer", "--slot", &slot.to_string()])
        .output()
        .expect("spawn save-writer");
    assert!(
        out.status.success(),
        "save-writer slot {slot} failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let receipt: SaveWriterReceipt = read_json_receipt(&scratch.join(WRITER_RECEIPT_FILE)).unwrap();
    let adapter = receipt.adapter;
    adapter.verify(AdapterPolicy::SoftwareVulkan).unwrap();
    assert_eq!((receipt.slot, receipt.saved_state.cell), (slot, [11, 7]));
    let path = PathBuf::from(&receipt.slot_file);
    let bytes = fs::read(&path).unwrap();
    let sha = sha256_hex(&bytes);
    assert_eq!(sha, receipt.disk_sha256);
    let parsed = RetailSlot::from_bytes(&bytes, slot).unwrap();
    assert_eq!(header_slot_word(&parsed), slot as u16);
    WrittenSource {
        path,
        bytes,
        sha,
        slot,
        pid: receipt.pid,
    }
}

fn run_resave_ok<S: AsRef<OsStr>>(
    label: &str,
    pack: &Path,
    scratch: &Path,
    src: &WrittenSource,
    dest_slot: usize,
    extra: &[S],
) -> (u64, Value) {
    let out = resave_cmd(pack, scratch, &src.path)
        .args(extra)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{label}: failed ({}):\nstdout:\n{}\nstderr:\n{}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(sha256_hex(&fs::read(&src.path).unwrap()), src.sha);

    let saves = scratch.join("saves");
    let copied = fs::read(saves.join(slot_file(src.slot))).unwrap();
    assert_eq!(copied, src.bytes);
    let resaved_bytes = fs::read(saves.join(slot_file(dest_slot))).unwrap();
    assert_eq!(resaved_bytes.len(), RETAIL_SLOT_FILE_BYTES);
    let resaved_sha = sha256_hex(&resaved_bytes);
    assert_ne!(resaved_sha, src.sha);
    for slot in (0..RETAIL_SLOT_COUNT).filter(|&s| s != src.slot && s != dest_slot) {
        assert!(!saves.join(slot_file(slot)).exists());
    }

    let src_slot = RetailSlot::from_bytes(&src.bytes, src.slot).unwrap();
    let dst_slot = RetailSlot::from_bytes(&resaved_bytes, dest_slot).unwrap();
    assert!(RetailSlot::from_bytes(&resaved_bytes, src.slot).is_err());
    let (s_slot, d_slot) = (header_slot_word(&src_slot), header_slot_word(&dst_slot));
    assert_eq!((s_slot, d_slot), (src.slot as u16, dest_slot as u16));
    assert!(dst_slot.has_standing_y_marker());
    let (a, b) = (src.bytes.iter().step_by(2), resaved_bytes.iter().step_by(2));
    assert!(a.eq(b), "{label}: unused interleaved SRAM bytes changed");

    let (dec_src, dec_dst) = (src_slot.decode().unwrap(), dst_slot.decode().unwrap());
    let (l0, l1) = (dec_src.location, dec_dst.location);
    assert_eq!(l0.map_index, SANDBOX_TOWN_MAP);
    assert_eq!(l1.map_index, l0.map_index);
    assert_eq!((l1.char_x, l1.char_y), (l0.char_x, l0.char_y + 16));
    assert_eq!(dec_dst.snapshot, dec_src.snapshot);

    let receipt_bytes = fs::read(scratch.join("receipt.json")).unwrap();
    let receipt: Value = serde_json::from_slice(&receipt_bytes).unwrap();
    assert!(receipt.is_object());
    assert_eq!(receipt["complete"], json!(true));
    let pid = receipt["pid"].as_u64().expect("receipt pid");
    assert_ne!(pid, u64::from(std::process::id()));
    assert_ne!(pid, u64::from(src.pid));
    let adapter: AdapterReceipt = serde_json::from_value(receipt["adapter"].clone()).unwrap();
    adapter.verify(AdapterPolicy::SoftwareVulkan).unwrap();
    assert_eq!(receipt["path"], psiv_data::capture::BEVY_LIVE_PLANES_PATH);
    assert_eq!(receipt["pack_sha256"], hash_directory_tree(pack).unwrap());
    assert_eq!(receipt["source_slot"].as_u64(), Some(src.slot as u64));
    assert_eq!(receipt["destination_slot"].as_u64(), Some(dest_slot as u64));
    assert_eq!(receipt["source_sha256"].as_str(), Some(src.sha.as_str()));
    let resaved_str = resaved_sha.as_str();
    assert_eq!(receipt["resaved_sha256"].as_str(), Some(resaved_str));

    let obs = receipt["observations"].as_array().expect("observations");
    let labels: Vec<&str> = obs.iter().map(|e| e["label"].as_str().unwrap()).collect();
    let requested_item = extra
        .windows(2)
        .find(|pair| pair[0].as_ref() == OsStr::new("--item-slot"))
        .map(|pair| pair[1].as_ref().to_str().unwrap().parse::<usize>().unwrap());
    let mut expected = EXPECTED_LABELS.to_vec();
    if requested_item.is_some() {
        expected.insert(1, "last-inventory-slot");
    }
    assert_eq!(labels, expected, "{label}: observation labels");

    let mut by_label: BTreeMap<&str, &Value> = BTreeMap::new();
    for entry in obs {
        let name = entry["label"].as_str().unwrap();
        let expected_rgb = entry["rgb_sha256"].as_str().expect("rgb_sha256");
        assert_eq!(expected_rgb.len(), 64);
        let raw_png = fs::read(scratch.join(format!("{name}.png"))).unwrap();
        assert_eq!(entry["capture_file_sha256"], sha256_hex(&raw_png));
        let dec = psiv_pack::png::decode(&raw_png).unwrap();
        assert_eq!((dec.width, dec.height, dec.colour), (WIDTH, HEIGHT, 2));
        assert_eq!(dec.pixels.len(), WIDTH * HEIGHT * 3);
        assert_eq!(sha256_hex(&dec.pixels), expected_rgb);
        assert!(entry["state"].is_object());
        by_label.insert(name, entry);
    }

    let continued = &by_label["continued"]["state"];
    let moved = &by_label["moved"]["state"];
    let selected = &by_label["save-slot-selected"]["state"];
    let resaved = &by_label["resaved"]["state"];
    assert_eq!(continued["map"].as_u64(), Some(u64::from(SANDBOX_TOWN_MAP)));
    assert_eq!(continued["cell"], json!([11, 7]));
    for s in [moved, selected, resaved] {
        assert_eq!(s["cell"], json!([11, 8]));
    }
    if let Some(index) = requested_item {
        let state = &by_label["last-inventory-slot"]["state"];
        assert_eq!(state["cell"], continued["cell"]);
        assert_eq!(state["camp"]["mode"], "ItemList");
        assert_eq!(state["camp"]["item"], index);
        assert_eq!(state["inventory"], continued["inventory"]);
    }
    assert!(continued["camp"].is_null() && moved["camp"].is_null());
    assert_eq!(selected["camp"]["mode"].as_str(), Some("SaveSlots"));
    assert_eq!(selected["camp"]["save"].as_u64(), Some(dest_slot as u64));
    assert_eq!(resaved["camp"]["mode"].as_str(), Some("SaveResult"));
    assert_eq!(resaved["camp"]["save"].as_u64(), Some(dest_slot as u64));
    assert_eq!(resaved["camp"]["message"].as_str(), Some("FILE SAVED"));

    for key in UNCHANGED_KEYS {
        let base = continued.get(key).expect("continued state key");
        assert!(!base.is_null(), "{label}: continued {key} is null");
        for s in [moved, selected, resaved] {
            assert_eq!(s.get(key), Some(base), "{label}: changed {key}");
        }
    }
    let rgb = |k: &str| &by_label[k]["rgb_sha256"];
    assert_ne!(rgb("continued"), rgb("moved"));
    assert_ne!(rgb("moved"), rgb("save-slot-selected"));
    (pid, continued.clone())
}

#[test]
fn continue_resave_refuses_invalid_inputs_and_psiv_settings_before_creating_scratch() {
    let pack = sandbox_pack();
    let initial_pack_hash = hash_directory_tree(&pack).unwrap();
    let root = create_temp_root("neg-inputs");

    let (s0_bytes, s2_bytes) = (synthetic_slot_bytes(0), synthetic_slot_bytes(2));
    let s0 = root.join("s0.sram");
    let s1 = root.join("s1.sram");
    let s2 = root.join("s2.sram");
    fs::write(&s0, &s0_bytes).unwrap();
    fs::write(&s1, synthetic_slot_bytes(1)).unwrap();
    fs::write(&s2, &s2_bytes).unwrap();

    for (label, val) in [
        ("empty-psiv-settings", ""),
        ("path-psiv-settings", "/tmp/psiv-disallowed-settings.json"),
    ] {
        let scratch = root.join(label);
        let mut cmd = resave_cmd(&pack, &scratch, &s0);
        cmd.env("PSIV_SETTINGS", val);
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

    let refuse = |label: &str, src: &Path, extra: &[&str]| {
        let scratch = root.join(label);
        let mut cmd = resave_cmd(&pack, &scratch, src);
        cmd.args(extra);
        assert_refused_before_scratch(label, cmd, &scratch);
    };
    let item_oob = INVENTORY_SLOTS.to_string();
    refuse("same-0-0", &s0, &["--destination-slot", "0"]);
    refuse("same-1-1", &s1, &["--source-slot", "1"]);
    for (label, src, src_slot, dst_slot) in [
        ("same-2-2", &s2, "2", "2"),
        ("src-oob", &s0, "3", "1"),
        ("dst-oob", &s0, "0", "3"),
        ("s0-as-s2", &s0, "2", "1"),
    ] {
        let label_args = ["--source-slot", src_slot, "--destination-slot", dst_slot];
        refuse(label, src, &label_args);
    }
    refuse("item-oob", &s0, &["--item-slot", &item_oob]);
    for (label, src) in [
        ("missing-src", &missing),
        ("dir-src", &source_dir),
        ("garbage-src", &garbage),
        ("corrupt-src", &corrupt),
        ("s2-as-s0", &s2),
    ] {
        refuse(label, src, &[]);
    }

    let dir_receipt = root.join("dir-receipt");
    fs::create_dir(&dir_receipt).unwrap();
    let mut receipts = vec![
        ("missing-receipt", root.join("missing-receipt.json")),
        ("dir-receipt", dir_receipt),
    ];
    for (label, body) in [
        ("invalid-json", "{not-json"),
        ("missing-checkpoints", "{}"),
        ("empty-checkpoints", r#"{"checkpoints": []}"#),
        ("missing-state", r#"{"checkpoints": [{}]}"#),
        ("non-object-state", r#"{"checkpoints": [{"state": "bad"}]}"#),
    ] {
        let path = root.join(format!("{label}.json"));
        fs::write(&path, body).unwrap();
        receipts.push((label, path));
    }
    for (label, receipt_path) in receipts {
        let scratch = root.join(format!("run-{label}"));
        let mut cmd = resave_cmd(&pack, &scratch, &s0);
        cmd.arg("--route-receipt").arg(&receipt_path);
        assert_refused_before_scratch(label, cmd, &scratch);
    }

    assert_eq!(fs::read(&s0).unwrap(), s0_bytes);
    assert_eq!(fs::read(&s2).unwrap(), s2_bytes);
    assert_eq!(hash_directory_tree(&pack).unwrap(), initial_pack_hash);
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn continue_resave_refuses_symlinks_existing_scratch_and_pack_overlap_before_writes() {
    let pack = sandbox_pack();
    let initial_pack_hash = hash_directory_tree(&pack).unwrap();
    let root = create_temp_root("neg-isolation");

    let s0_bytes = synthetic_slot_bytes(0);
    let s0 = root.join("slot0.sram");
    fs::write(&s0, &s0_bytes).unwrap();
    let route_ok = root.join("route-ok.json");
    write_route_receipt(
        &route_ok,
        &json!({"map": SANDBOX_TOWN_MAP, "cell": [11, 7], "money": 0, "flags": [], "leader": 0}),
    );

    let existing = root.join("existing-scratch");
    fs::create_dir(&existing).unwrap();
    let sentinel = existing.join("sentinel.sram");
    fs::write(&sentinel, b"must-not-change").unwrap();
    assert_refused("existing-scratch", resave_cmd(&pack, &existing, &s0));
    assert_eq!(fs::read(&sentinel).unwrap(), b"must-not-change");

    let inside_pack = pack.join("illegal-continue-resave-scratch");
    let cmd_in_pack = resave_cmd(&pack, &inside_pack, &s0);
    assert_refused_before_scratch("in-pack", cmd_in_pack, &inside_pack);
    assert_refused("equals-pack", resave_cmd(&pack, &pack, &s0));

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
            assert_refused_before_scratch(label, resave_cmd(&pack, &scratch, &link), &scratch);
        }

        let receipt_link = root.join("route-link.json");
        symlink(&route_ok, &receipt_link).unwrap();
        let scratch = root.join("run-route-link");
        let mut cmd = resave_cmd(&pack, &scratch, &s0);
        cmd.arg("--route-receipt").arg(&receipt_link);
        assert_refused_before_scratch("route-receipt-link", cmd, &scratch);

        let outside = root.join("outside");
        fs::create_dir(&outside).unwrap();
        let live_link = root.join("live-scratch-link");
        symlink(&outside, &live_link).unwrap();
        assert_refused("live-scratch-link", resave_cmd(&pack, &live_link, &s0));
        assert!(fs::read_dir(&outside).unwrap().next().is_none());

        let dangling_target = root.join("dangling-scratch-target");
        let dangling_link = root.join("dangling-scratch-link");
        symlink(&dangling_target, &dangling_link).unwrap();
        assert_refused("dangling-link", resave_cmd(&pack, &dangling_link, &s0));
        assert!(!dangling_target.exists());
    }

    assert_eq!(fs::read(&s0).unwrap(), s0_bytes);
    assert_eq!(hash_directory_tree(&pack).unwrap(), initial_pack_hash);
    fs::remove_dir_all(&root).unwrap();
}

#[test]
#[ignore = "requires software Vulkan (lavapipe) ICD on warm host"]
fn continue_resave_controls_under_lavapipe() {
    let pack = sandbox_pack();
    let initial_pack_hash = hash_directory_tree(&pack).unwrap();
    let root = create_temp_root("gpu-controls");

    // 1. Default slot 0 -> slot 1 via save-writer then fresh continue-resave.
    let src0 = run_save_writer_cli(&pack, &root.join("writer-slot0"), 0);
    let r0 = root.join("resave-slot0");
    let (pid0, continued0) = run_resave_ok::<&str>("slot0-to-slot1", &pack, &r0, &src0, 1, &[]);

    // 2. Explicit slot 2 -> slot 1 via save-writer --slot 2 then fresh continue-resave.
    let src2 = run_save_writer_cli(&pack, &root.join("writer-slot2"), 2);
    let r2 = root.join("resave-slot2");
    let slot2_args = ["--source-slot", "2", "--destination-slot", "1"];
    let (pid2, _) = run_resave_ok("slot2-to-slot1", &pack, &r2, &src2, 1, &slot2_args);
    assert_ne!(pid2, pid0);

    // Populate all 40 rows of a separate synthetic save before boot. Confirm
    // the last item is visible, then leave the menu and save into slot 3.
    let source = RetailSlot::from_bytes(&src0.bytes, 0).unwrap();
    let mut save = source.decode().unwrap();
    let with_inventory = |save: &RetailSave| {
        RetailSlot::encode(save, 0)
            .unwrap()
            .with_dungeon_exit(
                source
                    .dungeon_exit()
                    .expect("native writer records an exit"),
            )
            .with_saved_party_slots(source.saved_party_slots())
            .as_bytes()
            .to_vec()
    };
    assert_eq!(
        with_inventory(&save),
        src0.bytes,
        "preserve writer metadata"
    );
    save.snapshot.inventory.fill(1);
    let bytes = with_inventory(&save);
    let path = root.join("full.sram");
    fs::write(&path, &bytes).unwrap();
    let full = WrittenSource {
        path,
        sha: sha256_hex(&bytes),
        bytes,
        slot: 0,
        pid: src0.pid,
    };
    run_resave_ok(
        "full inventory",
        &pack,
        &root.join("full-inventory"),
        &full,
        2,
        &[
            "--destination-slot",
            "2",
            "--item-slot",
            &(INVENTORY_SLOTS - 1).to_string(),
        ],
    );
    // A one-item list wraps before reaching index 1. No save is allowed.
    save.snapshot.inventory[1..].fill(0);
    let single = root.join("one.sram");
    fs::write(&single, with_inventory(&save)).unwrap();
    let bad_dir = root.join("missing-item");
    let mut missing = resave_cmd(&pack, &bad_dir, &single);
    missing.args(["--item-slot", "1"]);
    let bad = missing.output().unwrap();
    assert!(!bad.status.success());
    assert!(
        String::from_utf8_lossy(&bad.stderr).contains("could not select row 1 on ItemList"),
        "{}",
        String::from_utf8_lossy(&bad.stderr)
    );
    assert!(!bad_dir.join("receipt.json").exists());
    assert!(!bad_dir.join("saves").join(slot_file(1)).exists());

    // Optional --route-receipt matching observed continued state succeeds.
    let route_ok = root.join("route-ok.json");
    let route_ok_bytes = write_route_receipt(&route_ok, &continued0);
    let ok_args = [OsStr::new("--route-receipt"), route_ok.as_os_str()];
    let r_ok = root.join("resave-route-ok");
    let (pid_ok, _) = run_resave_ok("route-receipt-ok", &pack, &r_ok, &src0, 1, &ok_args);
    assert_ne!(pid_ok, pid0);
    assert_eq!(fs::read(&route_ok).unwrap(), route_ok_bytes);

    // The same checkpoint with a wrong cell must fail on a fresh run.
    let mut wrong_state = continued0;
    wrong_state["cell"] = json!([11, 6]);
    let route_wrong = root.join("route-wrong-cell.json");
    let route_wrong_bytes = write_route_receipt(&route_wrong, &wrong_state);
    let wrong_dir = root.join("resave-route-wrong");
    let mut cmd = resave_cmd(&pack, &wrong_dir, &src0.path);
    cmd.arg("--route-receipt").arg(&route_wrong);
    assert_refused("route-receipt-wrong-cell", cmd);
    assert!(!wrong_dir.join("receipt.json").exists());
    assert!(!wrong_dir.join("saves").join(slot_file(1)).exists());
    assert_eq!(sha256_hex(&fs::read(&src0.path).unwrap()), src0.sha);
    assert_eq!(fs::read(&route_wrong).unwrap(), route_wrong_bytes);

    assert_eq!(hash_directory_tree(&pack).unwrap(), initial_pack_hash);
    fs::remove_dir_all(&root).unwrap();
}
