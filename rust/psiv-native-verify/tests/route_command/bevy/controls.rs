//! Post-launch negative controls for continuous `psiv-native-verify route --backend bevy`
//! (`#887`): `--drop-pad-at` forged/genuine failures, checkpoint/snapshot mismatches
//! despite host pass, planted `summary.json`, and mid-run `report.json`/chapter-save
//! mutations.

use std::fs;

use psiv_data::tape_replay::TapeReplayRequest;
use serde_json::{Map, json};

use crate::read_json;

use super::fake_host::HostBehavior;
use super::{BevyRouteHarness, assert_bevy_tape_receipt, assert_no_godot_only_fields};

#[test]
fn drop_pad_at_cannot_certify_even_if_host_claims_pass_and_retains_genuine_failure() {
    let harness = BevyRouteHarness::new("bevy-route-drop-pad");
    let drop_args = ["--drop-pad-at", "1"];

    // 1. Host exits 0 claiming pass while recording dropped_pad_at: 1.
    let mut with_drop = Map::new();
    with_drop.insert("dropped_pad_at".to_owned(), json!(1));
    let (host_with_field, _) = harness.write_host(
        "drop-forged-field",
        &HostBehavior {
            report_patch: Some(with_drop),
            ..HostBehavior::default()
        },
    );
    let (res1, out1) = harness.run_route("out-drop-field", &host_with_field, &drop_args, &[]);
    assert_eq!(res1.status.code(), Some(1));
    assert_bevy_tape_receipt(
        &out1.join("native-tape/receipt.json"),
        false,
        "drop-pad forged pass with field",
    );
    let req1: TapeReplayRequest =
        serde_json::from_str(&fs::read_to_string(out1.join("native-tape/request.json")).unwrap())
            .expect("decode drop-pad request.json");
    assert_eq!(req1.drop_pad_at, Some(1));
    let sum1 = read_json(&out1.join("summary.json"));
    assert_eq!(sum1["backend"], json!("bevy"));
    assert_eq!(sum1["pass"], json!(false));
    assert_no_godot_only_fields(&sum1, "drop-pad forged field summary.json");

    // 2. Host exits 0 claiming pass while silently omitting dropped_pad_at.
    let (host_omitted, _) = harness.write_host("drop-forged-omit", &HostBehavior::default());
    let (res2, out2) = harness.run_route("out-drop-omit", &host_omitted, &drop_args, &[]);
    assert_eq!(res2.status.code(), Some(1));
    assert_bevy_tape_receipt(
        &out2.join("native-tape/receipt.json"),
        false,
        "drop-pad forged pass omitting field",
    );
    let sum2 = read_json(&out2.join("summary.json"));
    assert_eq!(sum2["backend"], json!("bevy"));
    assert_eq!(sum2["pass"], json!(false));
    assert_no_godot_only_fields(&sum2, "drop-pad forged omit summary.json");

    // 3. Genuine drop-pad divergence exits 1, fails summary, and retains evidence.
    let mut fail_patch = Map::new();
    fail_patch.insert("result".to_owned(), json!("fail"));
    fail_patch.insert("error".to_owned(), json!("pad mismatch at frame 2"));
    fail_patch.insert("dropped_pad_at".to_owned(), json!(1));
    let (host_genuine, _) = harness.write_host(
        "drop-genuine-fail",
        &HostBehavior {
            report_mismatch_checkpoint: Some(0),
            omit_checkpoints_from: Some(1),
            skip_snapshot: true,
            report_patch: Some(fail_patch),
            exit_code: 1,
            ..HostBehavior::default()
        },
    );
    let (res3, out3) = harness.run_route("out-drop-genuine", &host_genuine, &drop_args, &[]);
    assert_eq!(res3.status.code(), Some(1));
    assert_bevy_tape_receipt(
        &out3.join("native-tape/receipt.json"),
        false,
        "drop-pad genuine failure",
    );
    assert!(out3.join("native-tape/request.json").is_file());
    assert!(out3.join("native-tape/native/native.json").is_file());
    let sum3 = read_json(&out3.join("summary.json"));
    assert_eq!(sum3["backend"], json!("bevy"));
    assert_eq!(sum3["pass"], json!(false));
    assert_eq!(sum3["chapters_total"], json!(3));
    assert_eq!(sum3["chapters_matched"], json!(0));
    assert_no_godot_only_fields(&sum3, "drop-pad genuine failure summary.json");

    harness.assert_gate_handoffs(3);
    harness.assert_no_godot_or_xvfb_or_library();
}

#[test]
fn chapter_and_snapshot_mismatches_fail_despite_host_claiming_success() {
    let harness = BevyRouteHarness::new("bevy-route-mismatch-neg");

    // 1. Swapped chapter checkpoint bytes on disk while host claims match: true and exit 0.
    let (swap_cp_host, _) = harness.write_host(
        "swap-checkpoint",
        &HostBehavior {
            swap_checkpoint: Some((1, b"forged-chapter-1-bytes".to_vec())),
            ..HostBehavior::default()
        },
    );
    let (res1, out1) = harness.run_route("out-swap-cp", &swap_cp_host, &[], &[]);
    assert_eq!(res1.status.code(), Some(1));
    assert_bevy_tape_receipt(
        &out1.join("native-tape/receipt.json"),
        false,
        "swapped checkpoint file",
    );
    let sum1 = read_json(&out1.join("summary.json"));
    assert_eq!(sum1["backend"], json!("bevy"));
    assert_eq!(sum1["pass"], json!(false));
    assert_eq!(sum1["chapters_total"], json!(3));
    assert_eq!(sum1["chapters_matched"], json!(2));
    assert_no_godot_only_fields(&sum1, "swapped checkpoint summary.json");
    assert_eq!(
        read_json(&out1.join("chapters/01-holt.json"))["match"],
        json!(false)
    );

    // 2. Swapped final snapshot on disk while host claims snapshot_matches_chapter: true and exit 0.
    let (swap_snap_host, _) = harness.write_host(
        "swap-snapshot",
        &HostBehavior {
            snapshot_bytes: Some(b"forged-final-snapshot".to_vec()),
            ..HostBehavior::default()
        },
    );
    let (res2, out2) = harness.run_route("out-swap-snap", &swap_snap_host, &[], &[]);
    assert_eq!(res2.status.code(), Some(1));
    assert_bevy_tape_receipt(
        &out2.join("native-tape/receipt.json"),
        false,
        "swapped final snapshot",
    );
    let sum2 = read_json(&out2.join("summary.json"));
    assert_eq!(sum2["backend"], json!("bevy"));
    assert_eq!(sum2["pass"], json!(false));
    assert_no_godot_only_fields(&sum2, "swapped snapshot summary.json");

    // 3. Host reports checkpoint 2 match: false while still exiting 0 and claiming result: "pass".
    let (claimed_pass_host, _) = harness.write_host(
        "claimed-pass-diff",
        &HostBehavior {
            report_mismatch_checkpoint: Some(2),
            ..HostBehavior::default()
        },
    );
    let (res3, out3) = harness.run_route("out-claimed-pass", &claimed_pass_host, &[], &[]);
    assert_eq!(res3.status.code(), Some(1));
    assert_bevy_tape_receipt(
        &out3.join("native-tape/receipt.json"),
        false,
        "claimed pass with differing chapter",
    );
    let sum3 = read_json(&out3.join("summary.json"));
    assert_eq!(sum3["backend"], json!("bevy"));
    assert_eq!(sum3["pass"], json!(false));
    assert_eq!(sum3["chapters_total"], json!(3));
    assert_eq!(sum3["chapters_matched"], json!(2));
    assert_no_godot_only_fields(&sum3, "claimed pass diff summary.json");

    let ch2 = read_json(&out3.join("chapters/02-rune-dorin.json"));
    assert_eq!(ch2["reached"], json!(true));
    assert_eq!(ch2["match"], json!(false));
    assert_eq!(ch2["first_differing_byte"], json!(44));
    let md = fs::read_to_string(out3.join(crate::cli_and_replay::CHAPTER_TABLE))
        .expect("read the chapter table");
    assert!(
        md.contains("DIFFERS at frame 22 (first byte 44)"),
        "md={md}"
    );

    harness.assert_gate_handoffs(3);
    harness.assert_no_godot_or_xvfb_or_library();
}

#[test]
fn planted_summary_json_is_rejected_whether_host_exits_zero_or_nonzero() {
    let harness = BevyRouteHarness::new("bevy-route-planted-summary");
    let planted_payload = serde_json::to_vec_pretty(&json!({
        "backend": "bevy",
        "pass": true,
        "chapters_total": 3,
        "chapters_matched": 3,
        "identity_stable": true,
        "ordinary_save_acknowledged": false,
        "final_pad_save_matches": null,
        "frames": 22,
        "chapters": ["00-academy", "01-holt", "02-rune-dorin"],
    }))
    .expect("encode planted summary.json");

    // 1. Otherwise passing host (exit 0) plants <out>/summary.json.
    let out_zero_path = harness.fixture.checkout.dir.join("out-planted-zero");
    let (host_zero, _) = harness.write_host(
        "plant-zero",
        &HostBehavior {
            write_files: vec![(out_zero_path.join("summary.json"), planted_payload.clone())],
            ..HostBehavior::default()
        },
    );
    let (res_zero, out_zero) = harness.run_route("out-planted-zero", &host_zero, &[], &[]);
    assert_eq!(
        res_zero.status.code(),
        Some(1),
        "planted summary with exit 0 must fail\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&res_zero.stdout),
        String::from_utf8_lossy(&res_zero.stderr)
    );
    let sum_zero = read_json(&out_zero.join("summary.json"));
    assert_eq!(sum_zero["backend"], json!("bevy"));
    assert_eq!(sum_zero["pass"], json!(false));
    assert!(
        sum_zero["evidence_errors"].to_string().contains("summary"),
        "expected planted summary error in {sum_zero}"
    );
    assert_eq!(
        read_json(&out_zero.join("untrusted-0/summary.json"))["pass"],
        json!(true)
    );
    assert_no_godot_only_fields(&sum_zero, "planted summary (exit 0)");

    // 2. Failing host (exit 1) plants a passing <out>/summary.json.
    let out_fail_path = harness.fixture.checkout.dir.join("out-planted-fail");
    let (host_fail, _) = harness.write_host(
        "plant-fail",
        &HostBehavior {
            skip_report: true,
            skip_snapshot: true,
            write_files: vec![(out_fail_path.join("summary.json"), planted_payload)],
            exit_code: 1,
            ..HostBehavior::default()
        },
    );
    let (res_fail, out_fail) = harness.run_route("out-planted-fail", &host_fail, &[], &[]);
    assert_eq!(
        res_fail.status.code(),
        Some(1),
        "planted summary with exit 1 must fail\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&res_fail.stdout),
        String::from_utf8_lossy(&res_fail.stderr)
    );
    let sum_fail = read_json(&out_fail.join("summary.json"));
    assert_eq!(sum_fail["backend"], json!("bevy"));
    assert_eq!(sum_fail["pass"], json!(false));
    assert!(
        sum_fail["evidence_errors"].to_string().contains("summary"),
        "expected planted summary error in {sum_fail}"
    );
    assert_eq!(
        read_json(&out_fail.join("untrusted-0/summary.json"))["pass"],
        json!(true)
    );
    assert_no_godot_only_fields(&sum_fail, "planted summary (exit 1)");

    harness.assert_gate_handoffs(2);
    harness.assert_no_godot_or_xvfb_or_library();
}

#[test]
fn mid_run_report_and_chapter_save_mutations_invalidate_passing_host() {
    let harness = BevyRouteHarness::new("bevy-route-midrun-mutation");

    // 1. Mutating <run_dir>/report.json mid-run (unknown to tape::bevy) fails route identity.
    let report_path = harness.fixture.run_dir.join("report.json");
    let orig_report = fs::read(&report_path).expect("snapshot report.json");
    let (host_report, _) = harness.write_host(
        "mutate-report",
        &HostBehavior {
            write_files: vec![(report_path.clone(), b"{}".to_vec())],
            ..HostBehavior::default()
        },
    );
    let (res_report, out_report) = harness.run_route("out-mutate-report", &host_report, &[], &[]);
    fs::write(&report_path, &orig_report).expect("restore report.json");
    assert_eq!(
        res_report.status.code(),
        Some(1),
        "mutated report.json must fail\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&res_report.stdout),
        String::from_utf8_lossy(&res_report.stderr)
    );
    let sum_report = read_json(&out_report.join("summary.json"));
    assert_eq!(sum_report["backend"], json!("bevy"));
    assert_eq!(sum_report["pass"], json!(false));
    assert_eq!(sum_report["identity_stable"], json!(false));
    assert_no_godot_only_fields(&sum_report, "mutated report summary.json");

    // 2. Mutating a chapter save (<run_dir>/00-academy/slot_1.sram) mid-run fails tape and route.
    let chapter_save = harness.fixture.run_dir.join("00-academy/slot_1.sram");
    let orig_save = fs::read(&chapter_save).expect("snapshot chapter save");
    let (host_save, _) = harness.write_host(
        "mutate-chapter-save",
        &HostBehavior {
            mutate_paths: vec![chapter_save.clone()],
            ..HostBehavior::default()
        },
    );
    let (res_save, out_save) = harness.run_route("out-mutate-save", &host_save, &[], &[]);
    fs::write(&chapter_save, &orig_save).expect("restore chapter save");
    assert_eq!(res_save.status.code(), Some(1));
    assert_bevy_tape_receipt(
        &out_save.join("native-tape/receipt.json"),
        false,
        "mutated chapter save",
    );
    let sum_save = read_json(&out_save.join("summary.json"));
    assert_eq!(sum_save["backend"], json!("bevy"));
    assert_eq!(sum_save["pass"], json!(false));
    assert_eq!(sum_save["identity_stable"], json!(false));
    assert_no_godot_only_fields(&sum_save, "mutated chapter save summary.json");

    // 3. Mutating <run_dir>/route/slot_1.sram mid-run invalidates full acknowledged save.
    let final_save = harness.fixture.run_dir.join("route/slot_1.sram");
    fs::create_dir_all(final_save.parent().unwrap()).unwrap();
    let final_bytes = b"final-pad-save-original";
    fs::write(&final_save, final_bytes).unwrap();
    let (host_final, _) = harness.write_host(
        "mutate-final-save",
        &HostBehavior {
            write_live_slot: Some(final_bytes.to_vec()),
            camp_save_acks: Some([1, 0, 0]),
            mutate_paths: vec![final_save.clone()],
            ..HostBehavior::default()
        },
    );
    let (res_final, out_final) = harness.run_route("out-mutate-final", &host_final, &[], &[]);
    assert_eq!(res_final.status.code(), Some(1));
    assert_bevy_tape_receipt(
        &out_final.join("native-tape/receipt.json"),
        false,
        "mutated route/slot_1.sram",
    );
    let sum_final = read_json(&out_final.join("summary.json"));
    assert_eq!(sum_final["backend"], json!("bevy"));
    assert_eq!(sum_final["pass"], json!(false));
    assert_eq!(sum_final["identity_stable"], json!(false));
    assert_no_godot_only_fields(&sum_final, "mutated final save summary.json");

    harness.assert_gate_handoffs(3);
    harness.assert_no_godot_or_xvfb_or_library();
}
