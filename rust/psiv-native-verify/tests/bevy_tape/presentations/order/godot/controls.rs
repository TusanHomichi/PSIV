//! Negative-control tests for default Godot ORDER `--replay` verification:
//! tampered receipts, report mismatches, unstable identities, dropped pads,
//! frame/workflow/timing defects, forged phases, screenshot substitution,
//! save/permission tampering, and oracle mismatches.

use std::fs::{self, Permissions};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;

use psiv_native_verify::order::{ORACLE_RAM_PARTY_OFFSET, ORIGINAL_PARTY};
use psiv_native_verify::sha256;
use psiv_native_verify::tape::evidence::write_receipt;
use psiv_pack::png::decode as decode_png;
use serde_json::json;

use crate::HANDOFF_TICK;

use super::super::super::presentation_helpers::solid_rgb_png;
use super::super::super::{RETAIL_H, RETAIL_W, insert_text_chunk};
use super::super::fixture::{
    BIOPLANT_MAP, build_oracle_ram, build_synthetic_sram, build_synthetic_sram_seeded,
    menu_capture_pngs, write_oracle_frames,
};

use super::fixture::{
    GodotReplay, ORDER_FRAMES, OrderGodotHarness, VIEWPORT_H, VIEWPORT_W,
    upscale_retail_png_to_godot, write_pretty_json,
};

#[test]
fn order_godot_rejects_tampered_receipt_report_mismatch_and_unstable_identities() {
    let harness = OrderGodotHarness::new("godot-order-receipt-neg");
    let baseline = harness.build_replay("baseline");
    let baseline_out = harness.fresh_verdict_path("baseline");
    assert_eq!(
        harness
            .run_order_default(&baseline.dir, &baseline_out)
            .status
            .code(),
        Some(0)
    );

    // 1. Missing receipt.json or native.json, or symlinked native.json.
    {
        let r = harness.build_replay("missing-receipt");
        fs::remove_file(r.dir.join("receipt.json")).unwrap();
        harness.assert_order_rejected(&r.dir, "missing-receipt");
    }
    {
        let r = harness.build_replay("missing-native");
        fs::remove_file(r.dir.join("native.json")).unwrap();
        harness.assert_order_rejected(&r.dir, "missing-native");
    }
    {
        let r = harness.build_replay("symlink-native");
        let real = r.dir.join("native-target.json");
        fs::rename(r.dir.join("native.json"), &real).unwrap();
        symlink(&real, r.dir.join("native.json")).unwrap();
        harness.assert_order_rejected(&r.dir, "symlink-native");
    }

    // 2. Raw native.json disagrees with receipt.native_report (both directions).
    {
        let mut r = harness.build_replay("raw-report-drift");
        r.native_report["endpoint_line"] = json!("map 167 cell [69, 66]");
        write_pretty_json(&r.dir.join("native.json"), &r.native_report);
        harness.assert_order_rejected(&r.dir, "raw-report-drift");
    }
    {
        let mut r = harness.build_replay("embedded-report-drift");
        r.receipt.native_report.as_mut().unwrap()["endpoint_line"] = json!("map 167 cell [69, 66]");
        write_receipt(&r.dir, &r.receipt).unwrap();
        harness.assert_order_rejected(&r.dir, "embedded-report-drift");
    }

    // 3. Receipt tampering, unstable identities, and tape/source pre/post hash drift.
    type ReceiptMut = fn(&mut GodotReplay);
    let cases: [(&str, ReceiptMut); 21] = [
        ("pass-false", |r| r.receipt.pass = false),
        ("exit-code-1-stale-pass", |r| r.receipt.exit_code = 1),
        ("interrupted-stale-pass", |r| {
            r.receipt.interrupted = Some("interrupted by SIGTERM".to_owned());
        }),
        ("exit-leaks-stale-pass", |r| {
            r.receipt.exit_leaks = vec!["WARNING: ObjectDB instances leaked at exit".to_owned()];
        }),
        ("evidence-errors-stale-pass", |r| {
            r.receipt.evidence_errors = vec!["snapshot mismatch".to_owned()];
        }),
        ("native-report-null", |r| r.receipt.native_report = None),
        ("identity-stable-false", |r| {
            r.receipt.identity_stable = false;
        }),
        ("code-identity-drift", |r| {
            r.receipt
                .code_identity_after
                .get_mut("driver")
                .unwrap()
                .sha256 = "a".repeat(64);
        }),
        ("source-identity-after-none", |r| {
            r.receipt.source_identity_after = None;
        }),
        ("source-identity-drift", |r| {
            r.receipt.source_identity_after.as_mut().unwrap().head = "0".repeat(40);
        }),
        ("pack-manifest-drift", |r| {
            r.receipt.pack_manifest_sha256 = Some("b".repeat(64));
        }),
        ("launch-pack-unverified", |r| {
            r.receipt.launch_pack_unverified = true;
        }),
        ("foreign-launch-library", |r| {
            r.receipt.run_root.library_sha256 = "c".repeat(64);
        }),
        ("mapped-extension-missing", |r| {
            r.receipt.mapped_extension = None;
        }),
        ("mapped-extension-wrong-inode", |r| {
            r.receipt.mapped_extension.as_mut().unwrap().inode += 1;
        }),
        ("mapped-library-flag-false", |r| {
            r.receipt.mapped_library_matches_preflight = false;
        }),
        ("tape-sha-wrong-both", |r| {
            let other = sha256(b"different-tape");
            r.receipt.tape_sha256_before = other.clone();
            r.receipt.tape_sha256 = Some(other);
        }),
        ("tape-sha-post-drift", |r| {
            r.receipt.tape_sha256 = Some(sha256(b"drifted-tape"));
        }),
        ("tape-sha-post-none", |r| {
            r.receipt.tape_sha256 = None;
        }),
        ("source-sha-wrong-both", |r| {
            let other = sha256(b"different-source");
            r.receipt.source_sha256_before = Some(other.clone());
            r.receipt.source_sha256_after = Some(other);
        }),
        ("source-sha-post-drift", |r| {
            r.receipt.source_sha256_after = Some(sha256(b"drifted-source"));
        }),
    ];

    for (name, mutate) in cases {
        let mut r = harness.build_replay(name);
        mutate(&mut r);
        write_receipt(&r.dir, &r.receipt).unwrap();
        harness.assert_order_rejected(&r.dir, name);
    }

    // 4. Swapped `--source` file with different payload bytes.
    let swapped_source = harness.order.bevy.checkout.dir.join("swapped-source.sram");
    fs::write(
        &swapped_source,
        build_synthetic_sram_seeded(ORIGINAL_PARTY, 0, 17, 3),
    )
    .expect("write swapped source");
    let swap_out = harness.fresh_verdict_path("swapped-source");
    harness.assert_order_rejected_with(
        &[],
        &swapped_source,
        &baseline.dir,
        &harness.order.oracle_ram_path,
        &harness.order.oracle_frames,
        &swap_out,
        "swapped-source",
    );

    // 5. Genuine passing Bevy replay directory must be rejected by Godot `--replay`.
    let bevy_replay = harness
        .order
        .run_passing_tape("bevy-for-godot-neg", &harness.order.default_behavior());
    harness.assert_order_rejected(&bevy_replay, "bevy-replay-given-to-godot");
}

#[test]
fn order_godot_rejects_dropped_pad_bad_frame_counts_workflow_flags_and_timing() {
    let harness = OrderGodotHarness::new("godot-order-workflow-neg");

    type SyncMut = fn(&mut GodotReplay);
    let cases: [(&str, SyncMut); 28] = [
        // Dropped pad negative control (even with pass: true / result: "pass").
        ("dropped-pad-at", |r| {
            r.native_report["dropped_pad_at"] = json!(10);
        }),
        // Frame counts and stop boundaries.
        ("frames-declared-short", |r| {
            r.native_report["frames_declared"] = json!((ORDER_FRAMES - 1).to_string());
        }),
        ("frames-consumed-short", |r| {
            r.native_report["frames_consumed"] = json!(ORDER_FRAMES - 1);
        }),
        ("frames-limit-present", |r| {
            r.native_report["frames_limit"] = json!(ORDER_FRAMES);
        }),
        ("post-stop-session-frames-drift", |r| {
            r.native_report["post_stop_session_frames"] = json!(ORDER_FRAMES + 1);
        }),
        ("post-stop-callbacks-too-few", |r| {
            r.native_report["post_stop_callbacks_checked"] = json!(1);
        }),
        // Timing and pad boundaries.
        ("first-gameplay-session-frame-wrong", |r| {
            r.native_report["first_gameplay_session_frame"] = json!(2);
        }),
        ("first-gameplay-shell-tick-gap", |r| {
            r.native_report["first_gameplay_shell_tick"] = json!(HANDOFF_TICK + 2);
        }),
        ("stop-shell-tick-drift", |r| {
            r.native_report["stop_shell_tick"] = json!(HANDOFF_TICK + ORDER_FRAMES + 1);
        }),
        ("first-pad-wrong", |r| {
            r.native_report["first_pad"] = json!(1);
        }),
        ("last-pad-wrong", |r| {
            r.native_report["last_pad"] = json!(1);
        }),
        ("title-input-edges-zero", |r| {
            r.native_report["title_input_edges"] = json!(0);
        }),
        ("observation-frame-wrong", |r| {
            let row = r.observation_mut("order-open");
            let frame = row["frame"].as_u64().unwrap();
            row.insert("frame".to_owned(), json!(frame + 1));
        }),
        ("observation-frame-float", |r| {
            let row = r.observation_mut("order-open");
            let frame = row["frame"].as_u64().unwrap();
            row.insert("frame".to_owned(), json!(frame as f64));
        }),
        ("observation-tick-drift", |r| {
            let row = r.observation_mut("order-open");
            let frame = row["frame"].as_u64().unwrap();
            row["state"]["tick"] = json!((HANDOFF_TICK + frame + 1) as f64);
        }),
        ("observations-reordered", |r| {
            r.native_report["observations"]
                .as_array_mut()
                .unwrap()
                .swap(2, 3);
        }),
        // Workflow flags and save acknowledgements.
        ("start-kind-new-game", |r| {
            r.native_report["start_kind"] = json!("new-game");
        }),
        ("source-fnv-wrong", |r| {
            r.native_report["source_fnv_hex"] = json!("0000000000000000");
        }),
        ("source-hash-not-verified", |r| {
            r.native_report["source_hash_verified_before_copy"] = json!(false);
        }),
        ("source-not-copied", |r| {
            r.native_report["source_copied"] = json!(false);
        }),
        ("source-bytes-wrong", |r| {
            r.native_report["source_bytes"] = json!(0x15ff);
        }),
        ("camp-save-acks-zero", |r| {
            r.native_report["camp_save_acks"] = json!([0, 0, 0]);
        }),
        ("camp-save-acks-two", |r| {
            r.native_report["camp_save_acks"] = json!([2, 0, 0]);
        }),
        ("camp-save-acks-other-slot", |r| {
            r.native_report["camp_save_acks"] = json!([1, 1, 0]);
        }),
        ("ordinary-save-ack-flag-false", |r| {
            r.receipt.ordinary_save_acknowledged = false;
        }),
        ("unexpected-checkpoints-file", |r| {
            r.receipt.checkpoints_file = Some("checkpoints.json".to_owned());
        }),
        ("receipt-observations-truncated", |r| {
            r.receipt.observations.pop();
        }),
        ("observations-passed-false", |r| {
            r.receipt.observations_passed = false;
        }),
    ];

    for (name, mutate) in cases {
        let mut r = harness.build_replay(name);
        mutate(&mut r);
        r.sync_and_write();
        harness.assert_order_rejected(&r.dir, name);
    }
}

#[test]
fn order_godot_rejects_forged_phase_and_malformed_party_or_world_state() {
    let harness = OrderGodotHarness::new("godot-order-phase-neg");

    type PhaseMut = fn(&mut GodotReplay);
    let cases: [(&str, PhaseMut); 28] = [
        // Forged non-field / presentation phases.
        ("forged-title-true", |r| {
            r.observation_state_mut("order-open")
                .insert("title".to_owned(), json!(true));
        }),
        ("forged-battle-active", |r| {
            r.observation_state_mut("order-open")
                .insert("battle".to_owned(), json!({"active": true}));
        }),
        ("forged-stepping-true", |r| {
            r.observation_state_mut("order-open")
                .insert("stepping".to_owned(), json!(true));
        }),
        ("forged-dialogue-true", |r| {
            r.observation_state_mut("order-open")
                .insert("dialogue".to_owned(), json!(true));
        }),
        ("forged-transition-true", |r| {
            r.observation_state_mut("order-open")
                .insert("transition".to_owned(), json!(true));
        }),
        ("forged-scene-true", |r| {
            r.observation_state_mut("order-open")
                .insert("scene".to_owned(), json!(true));
        }),
        ("endpoint-title-true", |r| {
            r.native_report["endpoint"]["title"] = json!(true);
        }),
        ("endpoint-scene-true", |r| {
            r.native_report["endpoint"]["scene"] = json!(true);
        }),
        // Bevy keys instead of Godot keys (`leader_sheet` / `scene_active`).
        ("wrong-key-leader-sheet", |r| {
            let st = r.observation_state_mut("order-committed");
            let leader = st.remove("leader").unwrap();
            st.insert("leader_sheet".to_owned(), leader);
        }),
        ("wrong-key-scene-active", |r| {
            let st = r.observation_state_mut("order-open");
            let scene = st.remove("scene").unwrap();
            st.insert("scene_active".to_owned(), scene);
        }),
        // Malformed ORDER menu transitions and party/resource records.
        ("picked-empty", |r| {
            let camp = &mut r.observation_state_mut("order-picked")["camp"];
            camp["order_chosen"] = json!([]);
            camp["order_remaining"] = json!([1.0, 0.0, 2.0, 4.0]);
        }),
        ("picked-wrong-member", |r| {
            let camp = &mut r.observation_state_mut("order-picked")["camp"];
            camp["order_chosen"] = json!([0.0]);
            camp["order_remaining"] = json!([1.0, 2.0, 4.0]);
        }),
        ("picked-wrong-mode", |r| {
            r.observation_state_mut("order-picked")["camp"]["mode"] = json!("State");
        }),
        ("undone-not-cleared", |r| {
            let camp = &mut r.observation_state_mut("order-undone")["camp"];
            camp["order_chosen"] = json!([4.0]);
            camp["order_remaining"] = json!([1.0, 0.0, 2.0]);
        }),
        ("undone-wrong-order", |r| {
            r.observation_state_mut("order-undone")["camp"]["order_remaining"] =
                json!([4.0, 1.0, 0.0, 2.0]);
        }),
        ("cancelled-wrong-mode", |r| {
            r.observation_state_mut("order-cancelled")["camp"]["mode"] = json!("Order");
        }),
        ("cancelled-nonempty-chosen", |r| {
            let camp = &mut r.observation_state_mut("order-cancelled")["camp"];
            camp["order_chosen"] = json!([4.0]);
            camp["order_remaining"] = json!([1.0, 0.0, 2.0]);
        }),
        ("committed-wrong-mode", |r| {
            r.observation_state_mut("order-committed")["camp"]["mode"] = json!("Order");
        }),
        ("committed-wrong-chosen", |r| {
            r.observation_state_mut("order-committed")["camp"]["order_chosen"] =
                json!([4.0, 0.0, 1.0, 2.0]);
        }),
        ("committed-wrong-leader", |r| {
            r.observation_state_mut("order-committed")
                .insert("leader".to_owned(), json!(1.0));
        }),
        ("committed-altered-hp", |r| {
            r.observation_state_mut("order-committed")["party_status"][0]["hp"] = json!(139.0);
        }),
        ("field-camp-open", |r| {
            r.observation_state_mut("BioPlant-Gryz-leading").insert(
                "camp".to_owned(),
                json!({
                    "mode": "Root",
                    "root": 4.0,
                    "state": 1.0,
                    "save": 0.0,
                    "order_cursor": 0.0,
                    "order_remaining": [],
                    "order_chosen": [],
                    "message": "",
                }),
            );
        }),
        ("saved-wrong-message", |r| {
            r.observation_state_mut("Saved")["camp"]["message"] = json!("SAVE ERROR");
        }),
        ("precommit-money-drift", |r| {
            r.observation_state_mut("order-open")
                .insert("money".to_owned(), json!(9999.0));
        }),
        // World map / flag / cell drift.
        ("wrong-map", |r| {
            let wrong = f64::from(BIOPLANT_MAP - 1);
            r.native_report["endpoint"]["map"] = json!(wrong);
            for row in r.native_report["observations"].as_array_mut().unwrap() {
                row["state"]["map"] = json!(wrong);
            }
        }),
        ("missing-bioplant-flag", |r| {
            for row in r.native_report["observations"].as_array_mut().unwrap() {
                row["state"]["flags"] = json!([54.0]);
            }
        }),
        ("flag-drift", |r| {
            for label in ["order-committed", "BioPlant-Gryz-leading", "Saved"] {
                r.observation_state_mut(label)
                    .insert("flags".to_owned(), json!([55.0, 56.0]));
            }
        }),
        ("cell-drift", |r| {
            r.observation_state_mut("order-picked")
                .insert("cell".to_owned(), json!([69.0, 66.0]));
        }),
    ];

    for (name, mutate) in cases {
        let mut r = harness.build_replay(name);
        mutate(&mut r);
        r.sync_and_write();
        harness.assert_order_rejected(&r.dir, name);
    }
}

#[test]
fn order_godot_rejects_screenshot_substitution_bad_saves_permissions_and_oracle_mismatch() {
    let harness = OrderGodotHarness::new("godot-order-artifacts-neg");
    let replay = harness.build_replay("artifacts");

    // 1. Screenshot substitution: same pixels different hash, different pixels, non-menu capture, symlink.
    let open_shot = replay.dir.join("observations/order-open.png");
    let orig_open = fs::read(&open_shot).expect("read original order-open.png");
    let orig_decoded = decode_png(&orig_open).expect("decode original order-open.png");
    let same_pixels_png = insert_text_chunk(&orig_open, b"tamper\0godot-order-post-verify");
    assert_ne!(sha256(&orig_open), sha256(&same_pixels_png));
    assert_eq!(
        decode_png(&same_pixels_png)
            .expect("decode tEXt PNG")
            .pixels,
        orig_decoded.pixels
    );
    fs::write(&open_shot, &same_pixels_png).unwrap();
    harness.assert_order_rejected(&replay.dir, "substituted-png-same-pixels-different-sha");

    fs::write(&open_shot, solid_rgb_png(VIEWPORT_W, VIEWPORT_H, [1, 2, 3])).unwrap();
    harness.assert_order_rejected(&replay.dir, "substituted-png-different-pixels");

    let sym_target = replay.dir.join("observations/real-open.png");
    fs::write(&sym_target, &orig_open).unwrap();
    fs::remove_file(&open_shot).unwrap();
    symlink(&sym_target, &open_shot).unwrap();
    harness.assert_order_rejected(&replay.dir, "symlinked-observation-png");
    fs::remove_file(&open_shot).unwrap();
    fs::remove_file(&sym_target).unwrap();
    fs::write(&open_shot, &orig_open).unwrap();

    // Non-menu capture (`CONTINUE-BioPlant-order.png`) substituted after verification.
    let cont_shot = replay.dir.join("observations/CONTINUE-BioPlant-order.png");
    let orig_cont = fs::read(&cont_shot).expect("read CONTINUE-BioPlant-order.png");
    fs::write(&cont_shot, solid_rgb_png(VIEWPORT_W, VIEWPORT_H, [9, 8, 7])).unwrap();
    harness.assert_order_rejected(&replay.dir, "substituted-non-menu-capture");
    fs::write(&cont_shot, &orig_cont).unwrap();

    // 2. Wrong capture dimensions (320x224 != 1280x800) even with updated capture_file_sha256.
    {
        let mut r = harness.build_replay("wrong-dimensions");
        let small = solid_rgb_png(RETAIL_W, RETAIL_H, [20, 40, 60]);
        fs::write(r.dir.join("observations/order-open.png"), &small).unwrap();
        r.observation_mut("order-open")
            .insert("capture_file_sha256".to_owned(), json!(sha256(&small)));
        r.sync_and_write();
        harness.assert_order_rejected(&r.dir, "wrong-dimensions");
    }

    // 3. Redirected capture path in native.json/receipt.json.
    {
        let mut r = harness.build_replay("redirected-capture-path");
        let decoy = r.dir.join("observations/decoy.png");
        fs::write(&decoy, &orig_open).unwrap();
        r.observation_mut("order-open")
            .insert("capture".to_owned(), json!(decoy.to_string_lossy()));
        r.sync_and_write();
        harness.assert_order_rejected(&r.dir, "redirected-capture-path");
    }

    // 4. Single-pixel edit inside order-committed corner (88, 104) with valid matching SHA-256.
    {
        let mut r = harness.build_replay("single-pixel-mismatch");
        let (_, bad_retail_png, _) =
            menu_capture_pngs(&harness.order.requests, Some(("order-committed", 88, 104)))
                .into_iter()
                .last()
                .expect("order-committed PNG");
        let bad_godot_png = upscale_retail_png_to_godot(&bad_retail_png);
        fs::write(
            r.dir.join("observations/order-committed.png"),
            &bad_godot_png,
        )
        .unwrap();
        r.observation_mut("order-committed").insert(
            "capture_file_sha256".to_owned(),
            json!(sha256(&bad_godot_png)),
        );
        r.sync_and_write();
        harness.assert_order_rejected(&r.dir, "single-pixel-mismatch");
    }

    // 5. Tampered saves after verification, snapshot/live mismatch, extra byte, unchanged save.
    for (case, rel_path) in [
        ("tampered-live-slot", "saves/slot_1.sram"),
        ("tampered-snapshot", "slot_1.snapshot.sram"),
    ] {
        let path = replay.dir.join(rel_path);
        let orig = fs::read(&path).unwrap();
        let mut mutated = orig.clone();
        mutated[0x201] ^= 0x01;
        fs::write(&path, &mutated).unwrap();
        harness.assert_order_rejected(&replay.dir, case);
        fs::write(&path, &orig).unwrap();
    }
    {
        let mut r = harness.build_replay("snapshot-disagrees-with-live");
        let wrong_perm = build_synthetic_sram([4, 0, 1, 2, 255], 0);
        fs::write(r.dir.join("slot_1.snapshot.sram"), &wrong_perm).unwrap();
        r.receipt.snapshot_sha256 = Some(sha256(&wrong_perm));
        write_receipt(&r.dir, &r.receipt).unwrap();
        harness.assert_order_rejected(&r.dir, "snapshot-disagrees-with-live");
    }
    {
        let mut r = harness.build_replay("extra-payload-byte");
        let mut extra = harness.order.ordered.clone();
        extra[0x201] ^= 0x01;
        fs::write(r.dir.join("saves/slot_1.sram"), &extra).unwrap();
        fs::write(r.dir.join("slot_1.snapshot.sram"), &extra).unwrap();
        let digest = sha256(&extra);
        r.receipt.live_slot_sha256 = Some(digest.clone());
        r.receipt.snapshot_sha256 = Some(digest);
        write_receipt(&r.dir, &r.receipt).unwrap();
        harness.assert_order_rejected(&r.dir, "extra-payload-byte");
    }
    {
        let mut r = harness.build_replay("unchanged-save");
        fs::write(r.dir.join("saves/slot_1.sram"), &harness.order.source).unwrap();
        fs::write(r.dir.join("slot_1.snapshot.sram"), &harness.order.source).unwrap();
        let digest = sha256(&harness.order.source);
        r.receipt.live_slot_sha256 = Some(digest.clone());
        r.receipt.snapshot_sha256 = Some(digest);
        write_receipt(&r.dir, &r.receipt).unwrap();
        harness.assert_order_rejected(&r.dir, "unchanged-save");
    }

    // 6. Replay directory permissions must be strictly 0700 (root, observations, saves).
    for (case, rel) in [
        ("root-mode-0755", ""),
        ("observations-mode-0755", "observations"),
        ("saves-mode-0755", "saves"),
    ] {
        let target = if rel.is_empty() {
            replay.dir.clone()
        } else {
            replay.dir.join(rel)
        };
        fs::set_permissions(&target, Permissions::from_mode(0o755)).unwrap();
        harness.assert_order_rejected(&replay.dir, case);
        fs::set_permissions(&target, Permissions::from_mode(0o700)).unwrap();
    }

    // 7. Symlinked `--replay` directory with or without trailing separators.
    let alias = replay.dir.with_file_name("linked-godot-order-replay");
    symlink(&replay.dir, &alias).expect("symlink replay dir");
    for (idx, suffix) in ["", "/", "/.", "/./"].into_iter().enumerate() {
        let linked = format!("{}{suffix}", alias.display());
        let out = harness.fresh_verdict_path(&format!("symlink-{idx}"));
        harness.assert_order_rejected_with(
            &[],
            &harness.order.source_path,
            Path::new(&linked),
            &harness.order.oracle_ram_path,
            &harness.order.oracle_frames,
            &out,
            &format!("symlink-{idx}"),
        );
    }

    // 8. Oracle RAM mismatch/truncation and missing/mismatched oracle frames.
    let bad_ram = harness.order.bevy.checkout.dir.join("godot-bad-ram.bin");
    fs::write(&bad_ram, build_oracle_ram(ORIGINAL_PARTY)).unwrap();
    let out = harness.fresh_verdict_path("bad-oracle-ram");
    harness.assert_order_rejected_with(
        &[],
        &harness.order.source_path,
        &replay.dir,
        &bad_ram,
        &harness.order.oracle_frames,
        &out,
        "bad-oracle-ram",
    );

    let short_ram = harness.order.bevy.checkout.dir.join("godot-short-ram.bin");
    fs::write(
        &short_ram,
        &harness.order.oracle_ram[..ORACLE_RAM_PARTY_OFFSET + 4],
    )
    .unwrap();
    let out = harness.fresh_verdict_path("short-oracle-ram");
    harness.assert_order_rejected_with(
        &[],
        &harness.order.source_path,
        &replay.dir,
        &short_ram,
        &harness.order.oracle_frames,
        &out,
        "short-oracle-ram",
    );

    let missing_frames = harness.order.bevy.checkout.dir.join("godot-frames-missing");
    write_oracle_frames(&missing_frames);
    fs::remove_file(missing_frames.join("frame_1858.png")).unwrap();
    let out = harness.fresh_verdict_path("missing-oracle-frame");
    harness.assert_order_rejected_with(
        &[],
        &harness.order.source_path,
        &replay.dir,
        &harness.order.oracle_ram_path,
        &missing_frames,
        &out,
        "missing-oracle-frame",
    );

    let mismatch_frames = harness
        .order
        .bevy
        .checkout
        .dir
        .join("godot-frames-mismatch");
    write_oracle_frames(&mismatch_frames);
    fs::write(
        mismatch_frames.join("frame_1880.png"),
        solid_rgb_png(RETAIL_W, RETAIL_H, [9, 9, 9]),
    )
    .unwrap();
    let out = harness.fresh_verdict_path("mismatch-oracle-frame");
    harness.assert_order_rejected_with(
        &[],
        &harness.order.source_path,
        &replay.dir,
        &harness.order.oracle_ram_path,
        &mismatch_frames,
        &out,
        "mismatch-oracle-frame",
    );

    // Restored replay directory passes again after all in-place mutations.
    let restored_out = harness.fresh_verdict_path("restored");
    let restored = harness.run_order_default(&replay.dir, &restored_out);
    assert_eq!(restored.status.code(), Some(0));
}
