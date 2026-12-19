//! Zero-ROM Linux CLI integration tests for
//! `psiv-native-verify order --source <FILE> --prepare <DIR>` and
//! `psiv-native-verify order --backend bevy --source <FILE> --replay <DIR>
//!   --oracle-ram <FILE> --oracle-frames <DIR> --out <FILE>`.

mod fixture;

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;

use psiv_native_verify::order::{
    MENU_REGION_SPECS, ORACLE_RAM_PARTY_OFFSET, ORIGINAL_PARTY, WANTED_PARTY,
};
use psiv_native_verify::sha256;
use psiv_pack::png::decode as decode_png;
use serde_json::{Map, Value, json};

use crate::{assert_failed_evidence_receipt, assert_lock_released, read_receipt};

use super::presentation_helpers::{run_cli, solid_rgb_png};
use super::{RETAIL_H, RETAIL_W, insert_text_chunk, read_json};

use self::fixture::{
    BIOPLANT_MAP, OrderBevyHarness, build_oracle_ram, build_synthetic_sram,
    build_synthetic_sram_seeded, menu_capture_pngs, order_state_extras, write_oracle_frames,
};

#[test]
fn order_bevy_prepare_replay_and_verify_passes_with_exact_verdict_schema() {
    let harness = OrderBevyHarness::new("bevy-order-pass");
    let replay = harness.run_passing_tape("pass", &harness.default_behavior());

    let receipt = read_receipt(&replay);
    assert_eq!(
        receipt["evidence"]["graphics"]["captures"]
            .as_array()
            .unwrap()
            .len(),
        7
    );
    assert_eq!(receipt["evidence"]["graphics"]["readbacks"], json!(7));
    assert!(
        !replay
            .join("native/observations/order-cancelled.png")
            .exists(),
        "order-cancelled must not produce a screenshot capture"
    );

    let out = harness.fresh_verdict_path("pass");
    let pass = harness.run_order_verify(&replay, &out);
    let stdout = String::from_utf8_lossy(&pass.stdout);
    let stderr = String::from_utf8_lossy(&pass.stderr);
    assert_eq!(
        pass.status.code(),
        Some(0),
        "stdout:\n{stdout}\nstderr:\n{stderr}"
    );

    let stdout_json: Value = serde_json::from_slice(&pass.stdout).expect("parse order stdout JSON");
    let file_json = read_json(&out);
    assert_eq!(stdout_json, file_json);
    assert_eq!(file_json["complete"], json!(true));
    assert_eq!(file_json["source_sha256"], json!(sha256(&harness.source)));
    assert_eq!(file_json["ordered_sha256"], json!(sha256(&harness.ordered)));
    assert_eq!(
        file_json["oracle_ram_sha256"],
        json!(sha256(&harness.oracle_ram))
    );
    assert_eq!(file_json["party_before"], json!(ORIGINAL_PARTY));
    assert_eq!(file_json["party_after"], json!(WANTED_PARTY));
    assert_eq!(
        file_json["changed_payload_offsets"],
        json!(["0x30a", "0x30b", "0x30c", "0x30d"])
    );

    let regions = file_json["menu_regions"]
        .as_array()
        .expect("menu_regions array");
    assert_eq!(regions.len(), MENU_REGION_SPECS.len());
    // order-open matches both 1832 and 1845 -> earliest match 1832 must be recorded.
    let expected_frames = [1832_u64, 1880, 1915, 1985];
    for ((entry, spec), expected_frame) in regions
        .iter()
        .zip(MENU_REGION_SPECS.iter())
        .zip(expected_frames)
    {
        assert_eq!(entry["label"], json!(spec.label));
        assert_eq!(entry["region"], json!(spec.rect));
        assert_eq!(entry["oracle_frame"], json!(expected_frame));
        assert_eq!(entry["different_pixels"], json!(0));
        assert_eq!(entry["rmse"], json!(0.0));
        let native_png = replay.join(format!("native/observations/{}.png", spec.label));
        let oracle_png = harness
            .oracle_frames
            .join(format!("frame_{expected_frame}.png"));
        assert_eq!(
            entry["native_sha256"],
            json!(sha256(&fs::read(&native_png).expect("read native PNG")))
        );
        assert_eq!(
            entry["oracle_sha256"],
            json!(sha256(&fs::read(&oracle_png).expect("read oracle PNG")))
        );
    }

    // Inline `--backend=bevy` produces the exact same verdict JSON.
    let inline_out = harness.fresh_verdict_path("pass-inline");
    let inline = run_cli(&[
        "order",
        "--backend=bevy",
        "--source",
        harness.source_path.to_str().unwrap(),
        "--replay",
        replay.to_str().unwrap(),
        "--oracle-ram",
        harness.oracle_ram_path.to_str().unwrap(),
        "--oracle-frames",
        harness.oracle_frames.to_str().unwrap(),
        "--out",
        inline_out.to_str().unwrap(),
    ]);
    assert_eq!(
        inline.status.code(),
        Some(0),
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&inline.stdout),
        String::from_utf8_lossy(&inline.stderr),
    );
    assert_eq!(read_json(&inline_out), file_json);
}

#[test]
fn order_cli_usage_errors_exit_2_without_writing_outputs() {
    let root = psiv_testkit::scratch_dir("bevy-order-cli-usage");
    let source = root.join("source.sram");
    let replay = root.join("replay");
    let ram = root.join("ram.bin");
    let frames = root.join("frames");
    let out = root.join("verdict.json");
    let prep = root.join("prepared");
    fs::write(&source, b"dummy").expect("write dummy source");
    fs::write(&ram, b"dummy").expect("write dummy ram");
    fs::create_dir_all(&replay).expect("create dummy replay dir");
    fs::create_dir_all(&frames).expect("create dummy frames dir");

    let src_s = source.to_str().unwrap();
    let rep_s = replay.to_str().unwrap();
    let ram_s = ram.to_str().unwrap();
    let frm_s = frames.to_str().unwrap();
    let out_s = out.to_str().unwrap();
    let prep_s = prep.to_str().unwrap();

    for help_args in [&["order", "--help"][..], &["order", "-h"][..]] {
        let help = run_cli(help_args);
        assert_eq!(
            help.status.code(),
            Some(0),
            "args={help_args:?} stderr={}",
            String::from_utf8_lossy(&help.stderr)
        );
        assert!(
            !String::from_utf8_lossy(&help.stdout).trim().is_empty(),
            "args={help_args:?} expected usage on stdout"
        );
    }

    let invalid_cases: Vec<(&str, Vec<&str>)> = vec![
        ("order-no-args", vec!["order"]),
        ("order-missing-backend-value", vec!["order", "--backend"]),
        (
            "order-godot-backend-refused",
            vec![
                "order",
                "--backend",
                "godot",
                "--source",
                src_s,
                "--replay",
                rep_s,
                "--oracle-ram",
                ram_s,
                "--oracle-frames",
                frm_s,
                "--out",
                out_s,
            ],
        ),
        (
            "order-godot-backend-inline-refused",
            vec![
                "order",
                "--backend=godot",
                "--source",
                src_s,
                "--replay",
                rep_s,
                "--oracle-ram",
                ram_s,
                "--oracle-frames",
                frm_s,
                "--out",
                out_s,
            ],
        ),
        (
            "order-unknown-backend",
            vec![
                "order",
                "--backend",
                "invalid",
                "--source",
                src_s,
                "--replay",
                rep_s,
                "--oracle-ram",
                ram_s,
                "--oracle-frames",
                frm_s,
                "--out",
                out_s,
            ],
        ),
        (
            "order-unknown-backend-inline",
            vec![
                "order",
                "--backend=invalid",
                "--source",
                src_s,
                "--replay",
                rep_s,
                "--oracle-ram",
                ram_s,
                "--oracle-frames",
                frm_s,
                "--out",
                out_s,
            ],
        ),
        ("order-bevy-missing-all", vec!["order", "--backend", "bevy"]),
        (
            "order-bevy-missing-out",
            vec![
                "order",
                "--backend",
                "bevy",
                "--source",
                src_s,
                "--replay",
                rep_s,
                "--oracle-ram",
                ram_s,
                "--oracle-frames",
                frm_s,
            ],
        ),
        (
            "order-bevy-missing-oracle-frames",
            vec![
                "order",
                "--backend",
                "bevy",
                "--source",
                src_s,
                "--replay",
                rep_s,
                "--oracle-ram",
                ram_s,
                "--out",
                out_s,
            ],
        ),
        (
            "order-bevy-missing-oracle-ram",
            vec![
                "order",
                "--backend",
                "bevy",
                "--source",
                src_s,
                "--replay",
                rep_s,
                "--oracle-frames",
                frm_s,
                "--out",
                out_s,
            ],
        ),
        (
            "order-bevy-missing-replay",
            vec![
                "order",
                "--backend",
                "bevy",
                "--source",
                src_s,
                "--oracle-ram",
                ram_s,
                "--oracle-frames",
                frm_s,
                "--out",
                out_s,
            ],
        ),
        (
            "order-bevy-missing-source",
            vec![
                "order",
                "--backend",
                "bevy",
                "--replay",
                rep_s,
                "--oracle-ram",
                ram_s,
                "--oracle-frames",
                frm_s,
                "--out",
                out_s,
            ],
        ),
        (
            "order-bevy-rejects-godot-flags",
            vec![
                "order",
                "--backend",
                "bevy",
                "--source",
                src_s,
                "--ordered",
                src_s,
                "--route",
                rep_s,
                "--oracle-ram",
                ram_s,
                "--oracle-frames",
                frm_s,
                "--out",
                out_s,
            ],
        ),
        (
            "order-rejects-route-flag",
            vec![
                "order",
                "--source",
                src_s,
                "--route",
                src_s,
                "--replay",
                rep_s,
                "--oracle-ram",
                ram_s,
                "--oracle-frames",
                frm_s,
                "--out",
                out_s,
            ],
        ),
        (
            "order-prepare-missing-source",
            vec!["order", "--prepare", prep_s],
        ),
        (
            "order-prepare-with-out",
            vec![
                "order",
                "--source",
                src_s,
                "--prepare",
                prep_s,
                "--out",
                out_s,
            ],
        ),
        (
            "order-prepare-with-replay",
            vec![
                "order",
                "--source",
                src_s,
                "--prepare",
                prep_s,
                "--replay",
                rep_s,
            ],
        ),
        (
            "order-prepare-with-ordered",
            vec![
                "order",
                "--source",
                src_s,
                "--prepare",
                prep_s,
                "--ordered",
                src_s,
            ],
        ),
        (
            "order-duplicate-backend",
            vec![
                "order",
                "--backend",
                "bevy",
                "--backend",
                "bevy",
                "--source",
                src_s,
                "--replay",
                rep_s,
                "--oracle-ram",
                ram_s,
                "--oracle-frames",
                frm_s,
                "--out",
                out_s,
            ],
        ),
        ("order-unknown-option", vec!["order", "--bogus"]),
        ("order-unexpected-positional", vec!["order", "extra"]),
    ];

    for (name, args) in invalid_cases {
        let output = run_cli(&args);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(
            output.status.code(),
            Some(2),
            "case={name} args={args:?}\nstdout:\n{stdout}\nstderr:\n{stderr}"
        );
        assert!(
            !stderr.trim().is_empty(),
            "case={name}: expected usage diagnostic on stderr"
        );
        assert!(
            !out.exists(),
            "case={name}: usage error must not write {}",
            out.display()
        );
        assert!(
            !prep.exists(),
            "case={name}: usage error must not create {}",
            prep.display()
        );
    }
}

#[test]
fn order_bevy_rejects_malformed_picks_undo_cancel_and_party_state() {
    let harness = OrderBevyHarness::new("bevy-order-state-neg");

    type StateMutation = fn(&mut BTreeMap<String, Map<String, Value>>);
    let cases: [(&str, StateMutation); 14] = [
        ("picked-empty", |extras| {
            let camp = &mut extras.get_mut("order-picked").unwrap()["camp"];
            camp["order_chosen"] = json!([]);
            camp["order_remaining"] = json!([1, 0, 2, 4]);
        }),
        ("picked-wrong-member", |extras| {
            let camp = &mut extras.get_mut("order-picked").unwrap()["camp"];
            camp["order_chosen"] = json!([0]);
            camp["order_remaining"] = json!([1, 2, 4]);
        }),
        ("picked-wrong-mode", |extras| {
            extras.get_mut("order-picked").unwrap()["camp"]["mode"] = json!("State");
        }),
        ("undone-not-cleared", |extras| {
            let camp = &mut extras.get_mut("order-undone").unwrap()["camp"];
            camp["order_chosen"] = json!([4]);
            camp["order_remaining"] = json!([1, 0, 2]);
        }),
        ("undone-wrong-order", |extras| {
            extras.get_mut("order-undone").unwrap()["camp"]["order_remaining"] =
                json!([4, 1, 0, 2]);
        }),
        ("cancelled-wrong-mode", |extras| {
            extras.get_mut("order-cancelled").unwrap()["camp"]["mode"] = json!("Order");
        }),
        ("cancelled-nonempty-chosen", |extras| {
            let camp = &mut extras.get_mut("order-cancelled").unwrap()["camp"];
            camp["order_chosen"] = json!([4]);
            camp["order_remaining"] = json!([1, 0, 2]);
        }),
        ("committed-wrong-mode", |extras| {
            extras.get_mut("order-committed").unwrap()["camp"]["mode"] = json!("Order");
        }),
        ("committed-wrong-chosen", |extras| {
            extras.get_mut("order-committed").unwrap()["camp"]["order_chosen"] =
                json!([4, 0, 1, 2]);
        }),
        ("committed-wrong-leader", |extras| {
            extras.get_mut("order-committed").unwrap()["leader_sheet"] = json!(1);
        }),
        ("committed-altered-hp", |extras| {
            extras.get_mut("order-committed").unwrap()["party_status"][0]["hp"] = json!(139);
        }),
        ("field-camp-open", |extras| {
            extras.get_mut("BioPlant-Gryz-leading").unwrap()["camp"] = json!({
                "mode": "Root",
                "root": 4,
                "state": 1,
                "save": 0,
                "order_cursor": 0,
                "order_remaining": [],
                "order_chosen": [],
                "message": "",
            });
        }),
        ("saved-wrong-message", |extras| {
            extras.get_mut("Saved").unwrap()["camp"]["message"] = json!("SAVE ERROR");
        }),
        ("precommit-money-drift", |extras| {
            extras.get_mut("order-open").unwrap()["money"] = json!(9999);
        }),
    ];

    for (name, mutate) in cases {
        let mut behavior = harness.default_behavior();
        let mut extras = order_state_extras();
        mutate(&mut extras);
        behavior.observation_state_extras = extras;

        let replay = harness.run_passing_tape(name, &behavior);
        harness.assert_order_rejected(&replay, name);
    }
}

#[test]
fn order_bevy_rejects_wrong_map_flag_and_cell_drift() {
    let harness = OrderBevyHarness::new("bevy-order-world-neg");

    // 1. Wrong map across observations and endpoint (166 instead of BioPlant 167).
    let mut wrong_map = harness.default_behavior();
    wrong_map.endpoint_map = BIOPLANT_MAP - 1;
    let replay = harness.run_passing_tape("wrong-map", &wrong_map);
    harness.assert_order_rejected(&replay, "wrong-map");

    // 2. Missing BioPlant flag 55 across all observations.
    let mut wrong_flag = harness.default_behavior();
    for state in wrong_flag.observation_state_extras.values_mut() {
        state.insert("flags".to_owned(), json!([54]));
    }
    let replay = harness.run_passing_tape("missing-bioplant-flag", &wrong_flag);
    harness.assert_order_rejected(&replay, "missing-bioplant-flag");

    // 3. Flag bank mutated after commit.
    let mut flag_drift = harness.default_behavior();
    for label in ["order-committed", "BioPlant-Gryz-leading", "Saved"] {
        flag_drift
            .observation_state_extras
            .get_mut(label)
            .unwrap()
            .insert("flags".to_owned(), json!([55, 56]));
    }
    let replay = harness.run_passing_tape("flag-drift", &flag_drift);
    harness.assert_order_rejected(&replay, "flag-drift");

    // 4. Cell drift mid-run on a pre-commit observation.
    let mut cell_drift = harness.default_behavior();
    cell_drift
        .observation_state_extras
        .get_mut("order-picked")
        .unwrap()
        .insert("cell".to_owned(), json!([69, 66]));
    let replay = harness.run_passing_tape("cell-drift", &cell_drift);
    harness.assert_order_rejected(&replay, "cell-drift");
}

#[test]
fn order_bevy_rejects_swapped_altered_saves_and_bad_camp_acks() {
    let harness = OrderBevyHarness::new("bevy-order-saves-neg");
    let wrong_perm = build_synthetic_sram([4, 0, 1, 2, 255], 0);
    let mut extra_byte_ordered = harness.ordered.clone();
    extra_byte_ordered[0x201] ^= 0x01;

    // 1. Missing camp SAVE ack ([0, 0, 0]); live slot stays equal to source so tape replay passes.
    let mut missing_ack = harness.default_behavior();
    missing_ack.camp_save_acks = Some([0, 0, 0]);
    missing_ack.write_live_slot = None;
    let replay = harness.run_passing_tape("missing-ack", &missing_ack);
    harness.assert_order_rejected(&replay, "missing-ack");

    // 2. Extra camp SAVE ack ([2, 0, 0] != exact [1, 0, 0]).
    let mut extra_ack = harness.default_behavior();
    extra_ack.camp_save_acks = Some([2, 0, 0]);
    let replay = harness.run_passing_tape("extra-ack", &extra_ack);
    harness.assert_order_rejected(&replay, "extra-ack");

    // 3. Final snapshot disagrees with ordered save / live slot.
    let mut bad_snapshot = harness.default_behavior();
    bad_snapshot.snapshot_bytes = Some(wrong_perm.clone());
    let replay = harness.run_passing_tape("bad-snapshot", &bad_snapshot);
    harness.assert_order_rejected(&replay, "bad-snapshot");

    // 4. Live slot disagrees with ordered save / final snapshot.
    let mut bad_live = harness.default_behavior();
    bad_live.write_live_slot = Some(wrong_perm);
    let replay = harness.run_passing_tape("bad-live-slot", &bad_live);
    harness.assert_order_rejected(&replay, "bad-live-slot");

    // 5. Extra payload byte changed outside party slots 0x30a..0x30e in both snapshot and live slot.
    let mut extra_byte = harness.default_behavior();
    extra_byte.snapshot_bytes = Some(extra_byte_ordered.clone());
    extra_byte.write_live_slot = Some(extra_byte_ordered);
    let replay = harness.run_passing_tape("extra-byte", &extra_byte);
    harness.assert_order_rejected(&replay, "extra-byte");

    // 6. Both snapshot and live slot remain equal to source (party never committed in save).
    let mut unchanged = harness.default_behavior();
    unchanged.snapshot_bytes = Some(harness.source.clone());
    unchanged.write_live_slot = Some(harness.source.clone());
    let replay = harness.run_passing_tape("unchanged-save", &unchanged);
    harness.assert_order_rejected(&replay, "unchanged-save");

    // 7. Valid replay verified against a swapped `--source` file with different payload bytes.
    let valid_replay = harness.run_passing_tape("valid-for-swap", &harness.default_behavior());
    let swapped_source = harness.bevy.checkout.dir.join("swapped-source.sram");
    fs::write(
        &swapped_source,
        build_synthetic_sram_seeded(ORIGINAL_PARTY, 0, 17, 3),
    )
    .expect("write swapped source save");
    let out = harness.fresh_verdict_path("swapped-source");
    harness.assert_order_rejected_with(
        &swapped_source,
        &valid_replay,
        &harness.oracle_ram_path,
        &harness.oracle_frames,
        &out,
        "swapped-source",
    );
}

#[test]
fn order_bevy_rejects_tampered_screenshots_saves_receipts_and_links() {
    let harness = OrderBevyHarness::new("bevy-order-tamper-neg");
    let replay = harness.run_passing_tape("tamper", &harness.default_behavior());

    // Baseline passes before tampering.
    let baseline_out = harness.fresh_verdict_path("baseline");
    let baseline = harness.run_order_verify(&replay, &baseline_out);
    assert_eq!(baseline.status.code(), Some(0));

    // 1. Switched screenshot PNG with identical RGB24 pixels but distinct file hash.
    let shot_path = replay.join("native/observations/order-open.png");
    let orig_png = fs::read(&shot_path).expect("read original order-open.png");
    let orig_decoded = decode_png(&orig_png).expect("decode original order-open.png");
    let same_pixels_png = insert_text_chunk(&orig_png, b"tamper\0order-post-verify");
    assert_ne!(sha256(&orig_png), sha256(&same_pixels_png));
    assert_eq!(
        decode_png(&same_pixels_png)
            .expect("decode tEXt PNG")
            .pixels,
        orig_decoded.pixels
    );
    fs::write(&shot_path, &same_pixels_png).expect("write same-pixel switched PNG");
    harness.assert_order_rejected(&replay, "switched-png-same-pixels-different-hash");

    // 2. Switched screenshot PNG with different pixels and file hash.
    fs::write(&shot_path, solid_rgb_png(RETAIL_W, RETAIL_H, [1, 2, 3]))
        .expect("write different-pixel switched PNG");
    harness.assert_order_rejected(&replay, "switched-png-different-pixels");
    fs::write(&shot_path, &orig_png).expect("restore original order-open.png");

    // 3. Tampered live slot and tampered snapshot after verification.
    for (case, rel_path) in [
        ("tampered-live-slot", "saves/slot_1.sram"),
        ("tampered-snapshot", "native/slot_1.snapshot.sram"),
    ] {
        let path = replay.join(rel_path);
        let orig = fs::read(&path).expect("read original save artifact");
        let mut mutated = orig.clone();
        mutated[0x201] ^= 0x01;
        fs::write(&path, &mutated).expect("write tampered save artifact");
        harness.assert_order_rejected(&replay, case);
        fs::write(&path, &orig).expect("restore original save artifact");
    }

    // 4. Modified native/native.json and request.json file hashes after verification.
    for (case, rel_path) in [
        ("modified-native-json", "native/native.json"),
        ("modified-request-json", "request.json"),
    ] {
        let path = replay.join(rel_path);
        let orig = fs::read(&path).expect("read original json artifact");
        let mut mutated = orig.clone();
        mutated.push(b'\n');
        fs::write(&path, &mutated).expect("write mutated json artifact");
        harness.assert_order_rejected(&replay, case);
        fs::write(&path, &orig).expect("restore original json artifact");
    }

    // 5. Missing receipt.json, wrong verifier digest, and forged non-bevy receipt.
    let receipt_path = replay.join("receipt.json");
    let orig_receipt = fs::read(&receipt_path).expect("read original receipt.json");
    fs::remove_file(&receipt_path).expect("remove receipt.json");
    harness.assert_order_rejected(&replay, "missing-receipt");

    let mut wrong_digest: Value = serde_json::from_slice(&orig_receipt).unwrap();
    let digest =
        &mut wrong_digest["evidence"]["files"]["native/observations/order-open.png"]["sha256"];
    assert_eq!(digest.as_str().unwrap().len(), 64);
    *digest = json!("f".repeat(64));
    fs::write(&receipt_path, serde_json::to_vec(&wrong_digest).unwrap()).unwrap();
    harness.assert_order_rejected(&replay, "wrong-verifier-digest");

    let mut wrong_backend: Value = serde_json::from_slice(&orig_receipt).unwrap();
    wrong_backend["backend"] = json!("godot");
    fs::write(
        &receipt_path,
        serde_json::to_string_pretty(&wrong_backend).unwrap(),
    )
    .expect("write non-bevy receipt");
    harness.assert_order_rejected(&replay, "non-bevy-receipt");
    fs::write(&receipt_path, &orig_receipt).expect("restore original receipt.json");

    // Restored directory passes again.
    let restored_out = harness.fresh_verdict_path("restored");
    let restored = harness.run_order_verify(&replay, &restored_out);
    assert_eq!(restored.status.code(), Some(0));

    // 6. Genuine failing Bevy tape receipt (host exits 1 despite valid captures/state/saves).
    let mut failing = harness.default_behavior();
    failing.exit_code = 1;
    let (fail_run, fail_out) = harness.run_tape("host-fail", &failing);
    assert_failed_evidence_receipt(&fail_run, &fail_out, "order-host-exit-1");
    assert_lock_released(&harness.bevy.lock_file);
    harness.assert_order_rejected(&fail_out, "failing-tape-receipt");

    // 7. Symlinked --replay directory with or without trailing separators.
    let alias = replay.with_file_name("linked-order-replay");
    symlink(&replay, &alias).expect("symlink replay directory");
    for (idx, suffix) in ["", "/", "/.", "/./"].into_iter().enumerate() {
        let linked = format!("{}{suffix}", alias.display());
        let out = harness.fresh_verdict_path(&format!("symlink-{idx}"));
        harness.assert_order_rejected_with(
            &harness.source_path,
            Path::new(&linked),
            &harness.oracle_ram_path,
            &harness.oracle_frames,
            &out,
            &format!("symlink-{idx}"),
        );
    }
}

#[test]
fn order_bevy_rejects_mismatched_oracle_ram_and_pixels() {
    let harness = OrderBevyHarness::new("bevy-order-oracle-neg");
    let replay = harness.run_passing_tape("baseline", &harness.default_behavior());

    // 1. Mismatched oracle RAM party slot byte at $F40A.
    let bad_ram_path = harness.bevy.checkout.dir.join("bad-oracle-ram.bin");
    fs::write(&bad_ram_path, build_oracle_ram(ORIGINAL_PARTY)).expect("write mismatched RAM");
    let out = harness.fresh_verdict_path("bad-oracle-ram");
    harness.assert_order_rejected_with(
        &harness.source_path,
        &replay,
        &bad_ram_path,
        &harness.oracle_frames,
        &out,
        "bad-oracle-ram",
    );

    // 2. Truncated oracle RAM buffer.
    let short_ram_path = harness.bevy.checkout.dir.join("short-oracle-ram.bin");
    fs::write(
        &short_ram_path,
        &harness.oracle_ram[..ORACLE_RAM_PARTY_OFFSET + 4],
    )
    .expect("write truncated RAM");
    let out = harness.fresh_verdict_path("short-oracle-ram");
    harness.assert_order_rejected_with(
        &harness.source_path,
        &replay,
        &short_ram_path,
        &harness.oracle_frames,
        &out,
        "short-oracle-ram",
    );

    // 3. Single-pixel edit inside order-committed corner (88, 104) through a passing tape receipt.
    let mut bad_pixel = harness.default_behavior();
    bad_pixel.replace_observation_pngs =
        menu_capture_pngs(&harness.requests, Some(("order-committed", 88, 104)));
    let bad_pixel_replay = harness.run_passing_tape("bad-pixel", &bad_pixel);
    harness.assert_order_rejected(&bad_pixel_replay, "single-pixel-mismatch");

    // 4. Missing oracle frame inside a candidate range even though an earlier frame matched.
    let missing_frames = harness.bevy.checkout.dir.join("oracle-frames-missing");
    write_oracle_frames(&missing_frames);
    fs::remove_file(missing_frames.join("frame_1858.png")).expect("remove candidate oracle frame");
    let out = harness.fresh_verdict_path("missing-oracle-frame");
    harness.assert_order_rejected_with(
        &harness.source_path,
        &replay,
        &harness.oracle_ram_path,
        &missing_frames,
        &out,
        "missing-oracle-frame",
    );

    // 5. No matching oracle frame in the order-picked range.
    let mismatch_frames = harness.bevy.checkout.dir.join("oracle-frames-mismatch");
    write_oracle_frames(&mismatch_frames);
    fs::write(
        mismatch_frames.join("frame_1880.png"),
        solid_rgb_png(RETAIL_W, RETAIL_H, [9, 9, 9]),
    )
    .expect("overwrite matching order-picked oracle frame");
    let out = harness.fresh_verdict_path("mismatch-oracle-frame");
    harness.assert_order_rejected_with(
        &harness.source_path,
        &replay,
        &harness.oracle_ram_path,
        &mismatch_frames,
        &out,
        "mismatch-oracle-frame",
    );
}
