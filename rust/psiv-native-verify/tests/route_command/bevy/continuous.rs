//! Healthy continuous replay, `--until-chapter` prefix, final acknowledged
//! camp SAVE (`route/slot_1.sram`), and state and rendered observation tests
//! for `psiv-native-verify route --backend bevy` (`#887`).

use std::fs;

use psiv_data::tape_replay::{ReplayResult, TapeReplayReport, TapeReplayRequest, TapeStartKind};
use psiv_native_verify::sha256;
use serde_json::{Map, json};

use crate::read_json;
use crate::run_root_common::sorted_names;
use crate::signal_helpers::assert_lock_released;

use super::fake_host::HostBehavior;
use super::{
    BevyRouteHarness, FIRST_PAD, FULL_LAST_PAD, HANDOFF_TICK, PREFIX_LAST_PAD, ROUTE_PREFIX_FRAMES,
    ROUTE_TOTAL_FRAMES, assert_bevy_tape_receipt, assert_no_godot_only_fields,
    assert_strict_host_isolation, read_host_record, write_state_observations,
};

#[test]
fn full_continuous_route_passes_with_bevy_tape_layout_env_isolation_and_single_gate() {
    let harness = BevyRouteHarness::new("bevy-route-full-pass");
    let (host, record_path) = harness.write_host("full", &HostBehavior::default());

    let (output, out) = harness.run_route(
        "out-full",
        &host,
        &[],
        &[
            ("PSIV_AUTOSTART", "must-be-stripped"),
            ("PSIV_RETAIL_PACE", "1"),
            ("PSIV_SETTINGS", "/tmp/forbidden-settings.json"),
            ("PSIV_TAPE_FILE", "/tmp/wrong.tape"),
            ("PSIV_GODOT", "/tmp/wrong-godot"),
            ("PSIV_BEVY_HOST", "/tmp/wrong-host"),
            ("DISPLAY", ":99"),
            ("WAYLAND_DISPLAY", "wayland-0"),
            ("WGPU_BACKEND", "gl"),
        ],
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        output.status.code(),
        Some(0),
        "stdout:\n{stdout}\nstderr:\n{stderr}"
    );

    harness.assert_gate_handoffs(1);
    harness.assert_no_godot_or_xvfb_or_library();

    let pack_manifest = fs::read(harness.fixture.pack.join("manifest.json")).unwrap();
    let record = read_host_record(&record_path);
    assert_strict_host_isolation(
        &record,
        &out.join("native-tape/request.json"),
        &out.join("native-tape/native"),
        &out.join("native-tape/saves"),
        &pack_manifest,
    );

    let summary = read_json(&out.join("summary.json"));
    assert_eq!(summary["backend"], json!("bevy"));
    assert_eq!(summary["pass"], json!(true));
    assert_eq!(summary["chapters_total"], json!(3));
    assert_eq!(summary["chapters_matched"], json!(3));
    assert_eq!(summary["identity_stable"], json!(true));
    assert_eq!(summary["ordinary_save_acknowledged"], json!(false));
    assert!(summary["final_pad_save_matches"].is_null());
    assert_eq!(summary["frames"], json!(ROUTE_TOTAL_FRAMES));
    assert_eq!(
        summary["chapters"],
        json!(["00-academy", "01-holt", "02-rune-dorin"])
    );
    assert_no_godot_only_fields(&summary, "full continuous summary.json");

    assert!(out.join("checkpoints.json").is_file());
    assert!(out.join(crate::cli_and_replay::CHAPTER_TABLE).is_file());
    assert_eq!(
        sorted_names(&out.join("chapters")),
        vec!["00-academy.json", "01-holt.json", "02-rune-dorin.json"]
    );
    for (file, bytes) in [
        ("00-academy.json", b"save-0".as_slice()),
        ("01-holt.json", b"save-1".as_slice()),
        ("02-rune-dorin.json", b"save-2".as_slice()),
    ] {
        let ch = read_json(&out.join("chapters").join(file));
        assert_eq!(ch["reached"], json!(true), "{file}");
        assert_eq!(ch["match"], json!(true), "{file}");
        assert_eq!(ch["snapshot_sha256"], json!(sha256(bytes)), "{file}");
    }

    // Bevy tape layout under <out>/native-tape/ with zero Godot run-root.
    assert!(!out.join("native-tape/run-root").exists());
    assert_bevy_tape_receipt(&out.join("native-tape/receipt.json"), true, "full route");

    let request: TapeReplayRequest = serde_json::from_str(
        &fs::read_to_string(out.join("native-tape/request.json")).expect("read request.json"),
    )
    .expect("strict decode TapeReplayRequest");
    assert_eq!(
        fs::canonicalize(&request.tape).unwrap(),
        fs::canonicalize(harness.fixture.run_dir.join("run.tape")).unwrap()
    );
    assert_eq!(request.from_save, None);
    assert_eq!(
        fs::canonicalize(request.expect_save.as_ref().expect("expect_save")).unwrap(),
        fs::canonicalize(harness.fixture.run_dir.join("02-rune-dorin/slot_1.sram")).unwrap()
    );
    assert_eq!(request.stop_at, None);
    assert_eq!(request.drop_pad_at, None);
    assert_eq!(request.require_save_slot, None);
    assert_eq!(request.checkpoints.len(), 3);
    assert_eq!(request.checkpoints[0].label, "00-academy");
    assert_eq!(request.checkpoints[0].frame, 10);
    assert_eq!(request.checkpoints[1].label, "01-holt");
    assert_eq!(request.checkpoints[1].frame, 15);
    assert_eq!(request.checkpoints[2].label, "02-rune-dorin");
    assert_eq!(request.checkpoints[2].frame, 22);
    assert!(request.observations.is_empty());

    let report: TapeReplayReport = serde_json::from_str(
        &fs::read_to_string(out.join("native-tape/native/native.json")).expect("read native.json"),
    )
    .expect("strict decode TapeReplayReport");
    assert_eq!(report.result, ReplayResult::Pass);
    assert_eq!(report.start_kind, Some(TapeStartKind::NewGame));
    assert_eq!(report.frames_declared, Some(ROUTE_TOTAL_FRAMES));
    assert_eq!(report.frames_limit, None);
    assert_eq!(report.frames_consumed, Some(ROUTE_TOTAL_FRAMES));
    assert_eq!(report.first_pad, Some(FIRST_PAD));
    assert_eq!(report.last_pad, Some(FULL_LAST_PAD));
    assert_eq!(report.checkpoints.as_ref().map(Vec::len), Some(3));

    assert_eq!(
        fs::read(out.join("native-tape/native/checkpoint-0.sram")).unwrap(),
        b"save-0"
    );
    assert_eq!(
        fs::read(out.join("native-tape/native/checkpoint-1.sram")).unwrap(),
        b"save-1"
    );
    assert_eq!(
        fs::read(out.join("native-tape/native/checkpoint-2.sram")).unwrap(),
        b"save-2"
    );
    assert_eq!(
        fs::read(out.join("native-tape/native/slot_1.snapshot.sram")).unwrap(),
        b"save-2"
    );
}

#[test]
fn prefix_route_and_final_acknowledged_save_enforced_only_on_full_run() {
    let harness = BevyRouteHarness::new("bevy-route-prefix-and-save");
    let final_save_bytes = b"final-camp-save-bytes";
    fs::create_dir_all(harness.fixture.run_dir.join("route")).unwrap();
    fs::write(
        harness.fixture.run_dir.join("route/slot_1.sram"),
        final_save_bytes,
    )
    .unwrap();

    // 1. Prefix run ignores route/slot_1.sram and sets stop_at = 15.
    let (prefix_host, _) = harness.write_host("prefix", &HostBehavior::default());
    let (res_prefix, out_prefix) = harness.run_route(
        "out-prefix",
        &prefix_host,
        &["--until-chapter", "holt"],
        &[],
    );
    assert_eq!(
        res_prefix.status.code(),
        Some(0),
        "stdout={}\nstderr={}",
        String::from_utf8_lossy(&res_prefix.stdout),
        String::from_utf8_lossy(&res_prefix.stderr)
    );

    let prefix_summary = read_json(&out_prefix.join("summary.json"));
    assert_eq!(prefix_summary["backend"], json!("bevy"));
    assert_eq!(prefix_summary["pass"], json!(true));
    assert_eq!(prefix_summary["frames"], json!(ROUTE_PREFIX_FRAMES));
    assert_eq!(prefix_summary["chapters_total"], json!(2));
    assert_eq!(prefix_summary["chapters_matched"], json!(2));
    assert_eq!(prefix_summary["identity_stable"], json!(true));
    assert_eq!(prefix_summary["ordinary_save_acknowledged"], json!(false));
    assert!(prefix_summary["final_pad_save_matches"].is_null());
    assert_eq!(prefix_summary["chapters"], json!(["00-academy", "01-holt"]));
    assert_no_godot_only_fields(&prefix_summary, "prefix summary.json");
    assert_eq!(
        sorted_names(&out_prefix.join("chapters")),
        vec!["00-academy.json", "01-holt.json"]
    );
    assert_bevy_tape_receipt(
        &out_prefix.join("native-tape/receipt.json"),
        true,
        "prefix route",
    );

    let prefix_req: TapeReplayRequest = serde_json::from_str(
        &fs::read_to_string(out_prefix.join("native-tape/request.json")).unwrap(),
    )
    .expect("decode prefix request.json");
    assert_eq!(prefix_req.stop_at, Some(ROUTE_PREFIX_FRAMES));
    assert_eq!(prefix_req.require_save_slot, None);
    assert_eq!(prefix_req.checkpoints.len(), 2);

    let prefix_report: TapeReplayReport = serde_json::from_str(
        &fs::read_to_string(out_prefix.join("native-tape/native/native.json")).unwrap(),
    )
    .expect("decode prefix native.json");
    assert_eq!(prefix_report.frames_declared, Some(ROUTE_TOTAL_FRAMES));
    assert_eq!(prefix_report.frames_limit, Some(ROUTE_PREFIX_FRAMES));
    assert_eq!(prefix_report.frames_consumed, Some(ROUTE_PREFIX_FRAMES));
    assert_eq!(prefix_report.last_pad, Some(PREFIX_LAST_PAD));

    // 2. Full run verifies matching acknowledged camp SAVE in isolated saves/slot_1.sram.
    let (ack_host, _) = harness.write_host(
        "full-ack",
        &HostBehavior {
            write_live_slot: Some(final_save_bytes.to_vec()),
            camp_save_acks: Some([2, 0, 0]),
            ..HostBehavior::default()
        },
    );
    let (res_full, out_full) = harness.run_route("out-full-ack", &ack_host, &[], &[]);
    assert_eq!(
        res_full.status.code(),
        Some(0),
        "stdout={}\nstderr={}",
        String::from_utf8_lossy(&res_full.stdout),
        String::from_utf8_lossy(&res_full.stderr)
    );
    let full_summary = read_json(&out_full.join("summary.json"));
    assert_eq!(full_summary["backend"], json!("bevy"));
    assert_eq!(full_summary["pass"], json!(true));
    assert_eq!(full_summary["chapters_total"], json!(3));
    assert_eq!(full_summary["chapters_matched"], json!(3));
    assert_eq!(full_summary["identity_stable"], json!(true));
    assert_eq!(full_summary["ordinary_save_acknowledged"], json!(true));
    assert_eq!(full_summary["final_pad_save_matches"], json!(true));
    assert_eq!(full_summary["frames"], json!(ROUTE_TOTAL_FRAMES));
    assert_no_godot_only_fields(&full_summary, "full acknowledged summary.json");
    assert_bevy_tape_receipt(
        &out_full.join("native-tape/receipt.json"),
        true,
        "full acknowledged route",
    );
    let full_req: TapeReplayRequest = serde_json::from_str(
        &fs::read_to_string(out_full.join("native-tape/request.json")).unwrap(),
    )
    .expect("decode full request.json");
    assert_eq!(full_req.stop_at, None);
    assert_eq!(full_req.require_save_slot, Some(0));
    assert_eq!(
        fs::read(out_full.join("native-tape/saves/slot_1.sram")).unwrap(),
        final_save_bytes
    );

    // 3. Negative control: mismatched written save fails full route despite host exit 0.
    let (bad_save_host, _) = harness.write_host(
        "bad-written",
        &HostBehavior {
            write_live_slot: Some(b"wrong-camp-save-bytes".to_vec()),
            camp_save_acks: Some([2, 0, 0]),
            ..HostBehavior::default()
        },
    );
    let (res_bad, out_bad) = harness.run_route("out-bad-written", &bad_save_host, &[], &[]);
    assert_eq!(res_bad.status.code(), Some(1));
    assert_bevy_tape_receipt(
        &out_bad.join("native-tape/receipt.json"),
        false,
        "mismatched written save",
    );
    let bad_summary = read_json(&out_bad.join("summary.json"));
    assert_eq!(bad_summary["backend"], json!("bevy"));
    assert_eq!(bad_summary["pass"], json!(false));
    assert_eq!(bad_summary["final_pad_save_matches"], json!(false));
    assert_no_godot_only_fields(&bad_summary, "mismatched written save summary.json");

    // 4. Negative control: matching bytes without camp SAVE acknowledgement fail full route.
    let (unacked_host, _) = harness.write_host(
        "unacked-written",
        &HostBehavior {
            write_live_slot: Some(final_save_bytes.to_vec()),
            camp_save_acks: Some([0, 0, 0]),
            ..HostBehavior::default()
        },
    );
    let (res_unacked, out_unacked) = harness.run_route("out-unacked", &unacked_host, &[], &[]);
    assert_eq!(res_unacked.status.code(), Some(1));
    assert_bevy_tape_receipt(
        &out_unacked.join("native-tape/receipt.json"),
        false,
        "unacknowledged written save",
    );
    let unacked_summary = read_json(&out_unacked.join("summary.json"));
    assert_eq!(unacked_summary["backend"], json!("bevy"));
    assert_eq!(unacked_summary["pass"], json!(false));
    assert_eq!(unacked_summary["ordinary_save_acknowledged"], json!(false));
    assert_eq!(unacked_summary["final_pad_save_matches"], json!(false));
    assert_no_godot_only_fields(&unacked_summary, "unacknowledged save summary.json");

    harness.assert_gate_handoffs(4);
    harness.assert_no_godot_or_xvfb_or_library();
}

#[test]
fn internal_state_observations_verify_without_xvfb_and_reject_forged_tick() {
    let harness = BevyRouteHarness::new("bevy-route-observations");
    let obs_path = write_state_observations(
        &harness.fixture.checkout.dir,
        "observations.json",
        &harness.fixture.run_dir.join("run.tape"),
        &[(6, "mid_academy", None), (22, "route_end", Some(false))],
    );
    let obs_str = obs_path.to_str().unwrap();

    // 1. Healthy internal state-only observations through linked built-in psiv-gate.
    let (ok_host, _) = harness.write_host("obs-ok", &HostBehavior::default());
    let (res_ok, out_ok) =
        harness.run_route_linked_gate("out-obs-ok", &ok_host, &["--observations", obs_str], &[]);
    assert_eq!(
        res_ok.status.code(),
        Some(0),
        "stdout={}\nstderr={}",
        String::from_utf8_lossy(&res_ok.stdout),
        String::from_utf8_lossy(&res_ok.stderr)
    );
    harness.assert_linked_gate_only();
    harness.assert_no_godot_or_xvfb_or_library();

    let summary = read_json(&out_ok.join("summary.json"));
    assert_eq!(summary["backend"], json!("bevy"));
    assert_eq!(summary["pass"], json!(true));
    assert_eq!(summary["chapters_total"], json!(3));
    assert_eq!(summary["chapters_matched"], json!(3));
    assert_eq!(summary["identity_stable"], json!(true));
    assert_eq!(summary["frames"], json!(ROUTE_TOTAL_FRAMES));
    assert_no_godot_only_fields(&summary, "observations summary.json");
    assert_bevy_tape_receipt(
        &out_ok.join("native-tape/receipt.json"),
        true,
        "observations route",
    );

    let request: TapeReplayRequest =
        serde_json::from_str(&fs::read_to_string(out_ok.join("native-tape/request.json")).unwrap())
            .expect("decode observations request.json");
    assert_eq!(request.observations.len(), 2);
    assert_eq!(request.observations[0].frame, 6);
    assert_eq!(request.observations[0].label, "mid_academy");
    assert_ne!(request.observations[0].capture, Some(true));
    assert_eq!(request.observations[1].frame, 22);
    assert_eq!(request.observations[1].label, "route_end");
    assert_eq!(request.observations[1].capture, Some(false));

    let report: TapeReplayReport = serde_json::from_str(
        &fs::read_to_string(out_ok.join("native-tape/native/native.json")).unwrap(),
    )
    .expect("decode observations native.json");
    let obs = report.observations.as_ref().expect("recorded observations");
    assert_eq!(obs.len(), 2);
    for (item, expected_frame) in obs.iter().zip([6u64, 22u64]) {
        assert_eq!(item.frame, expected_frame);
        assert_eq!(item.capture, None);
        assert_eq!(item.capture_file_sha256, None);
        assert_eq!(
            item.state.get("tick"),
            Some(&json!(HANDOFF_TICK + expected_frame))
        );
    }

    // 2. Negative control: forged observation tick fails despite host exit 0 + result "pass".
    let mut bad_obs_patch = Map::new();
    bad_obs_patch.insert(
        "observations".to_owned(),
        json!([
            {
                "label": "mid_academy",
                "frame": 6,
                "state": { "map": 19, "cell": [12, 34], "tick": 999, "scene_active": false }
            },
            {
                "label": "route_end",
                "frame": 22,
                "state": { "map": 19, "cell": [12, 34], "tick": HANDOFF_TICK + 22, "scene_active": false }
            }
        ]),
    );
    let (bad_host, _) = harness.write_host(
        "obs-bad-tick",
        &HostBehavior {
            report_patch: Some(bad_obs_patch),
            ..HostBehavior::default()
        },
    );
    let (res_bad, out_bad) =
        harness.run_route_linked_gate("out-obs-bad", &bad_host, &["--observations", obs_str], &[]);
    assert_eq!(res_bad.status.code(), Some(1));
    assert_lock_released(&harness.fixture.lock_file);
    assert_bevy_tape_receipt(
        &out_bad.join("native-tape/receipt.json"),
        false,
        "forged observation tick",
    );
    let bad_summary = read_json(&out_bad.join("summary.json"));
    assert_eq!(bad_summary["backend"], json!("bevy"));
    assert_eq!(bad_summary["pass"], json!(false));
    assert_no_godot_only_fields(&bad_summary, "forged observation summary.json");
}

#[test]
fn failed_rendered_route_keeps_identity_without_state_only_observation_error() {
    let harness = BevyRouteHarness::new("bevy-route-rendered-recheck");
    let requests = write_state_observations(
        &harness.fixture.checkout.dir,
        "captures-failed-route.json",
        &harness.fixture.run_dir.join("run.tape"),
        &[(10, "first", Some(true)), (22, "end", Some(true))],
    );
    let obs_args = ["--observations", requests.to_str().unwrap()];
    let cases = [
        (
            "checkpoint-mismatch",
            HostBehavior {
                report_mismatch_checkpoint: Some(2),
                ..HostBehavior::default()
            },
        ),
        (
            "host-error",
            HostBehavior {
                skip_report: true,
                exit_code: 1,
                ..HostBehavior::default()
            },
        ),
    ];

    for (case, behavior) in cases {
        let out_name = format!("out-rendered-fail-{case}");
        let (host, _) = harness.write_host(&format!("rendered-fail-{case}"), &behavior);
        let (result, out) = harness.run_route_linked_gate(&out_name, &host, &obs_args, &[]);
        assert_eq!(
            result.status.code(),
            Some(1),
            "{case}: stdout={}\nstderr={}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(
            out.join("native-tape/native/observations/first.png")
                .is_file(),
            "{case}: rendered observation directory was not created"
        );
        let summary = read_json(&out.join("summary.json"));
        assert_eq!(summary["backend"], json!("bevy"), "{case}: {summary}");
        assert_eq!(summary["pass"], json!(false), "{case}: {summary}");
        assert_eq!(summary["identity_stable"], json!(true), "{case}: {summary}");
        let route_errors = summary["evidence_errors"]
            .as_array()
            .expect("summary evidence_errors array");
        assert!(
            !route_errors.is_empty(),
            "{case}: expected a failure reason in {summary}"
        );
        assert!(
            !summary["evidence_errors"]
                .to_string()
                .contains("unexpected observation directory during state-only replay"),
            "{case}: bogus state-only observation error in {summary}"
        );
        let receipt = read_json(&out.join("native-tape/receipt.json"));
        assert_eq!(receipt["pass"], json!(false), "{case}: {receipt}");
        let receipt_errors = receipt["evidence_errors"]
            .as_array()
            .expect("receipt evidence_errors array");
        assert!(
            !receipt_errors.is_empty(),
            "{case}: expected a failure reason in {receipt}"
        );
        assert!(
            !receipt["evidence_errors"]
                .to_string()
                .contains("unexpected observation directory during state-only replay"),
            "{case}: bogus state-only observation error in {receipt}"
        );
    }
    harness.assert_linked_gate_only();
    harness.assert_no_godot_or_xvfb_or_library();
}

#[test]
fn rendered_observations_reuse_one_readback_at_the_first_checkpoint_and_cover_the_last_pad() {
    let harness = BevyRouteHarness::new("bevy-route-captures");
    let requests = write_state_observations(
        &harness.fixture.checkout.dir,
        "captures.json",
        &harness.fixture.run_dir.join("run.tape"),
        &[
            (10, "first", Some(true)),
            (10, "state", None),
            (10, "second", Some(true)),
            (22, "end", Some(true)),
        ],
    );
    let (host, _) = harness.write_host("rendered", &HostBehavior::default());
    let (result, out) = harness.run_route_linked_gate(
        "rendered-run",
        &host,
        &["--observations", requests.to_str().unwrap()],
        &[],
    );
    assert_eq!(result.status.code(), Some(0), "{result:?}");
    harness.assert_linked_gate_only();
    harness.assert_no_godot_or_xvfb_or_library();
    let summary = read_json(&out.join("summary.json"));
    assert_eq!(summary["pass"], true);
    assert_eq!(summary["chapters_matched"], 3);
    let tape = out.join("native-tape");
    let receipt = read_json(&tape.join("receipt.json"));
    let evidence = &receipt["evidence"];
    let recorded = read_json(&tape.join("native/native.json"));
    assert_eq!(recorded["checkpoints"][0]["frame"], 10);
    assert_eq!(
        recorded["observations"][0]["frame"],
        recorded["checkpoints"][0]["frame"]
    );
    assert_eq!(evidence["graphics"], recorded["graphics"]);
    assert_eq!(evidence["graphics"]["readbacks"], 2);
    assert!(!tape.join("native/observations/state.png").exists());
    for (index, label, frame) in [(0, "first", 10), (1, "second", 10), (2, "end", 22)] {
        let rel = format!("native/observations/{label}.png");
        let shot = tape.join(&rel);
        let pixels = fs::read(&shot).unwrap();
        assert_eq!(evidence["files"][&rel]["sha256"], sha256(&pixels));
        let entry = &evidence["graphics"]["captures"][index];
        assert_eq!(entry["tick"], HANDOFF_TICK + frame);
        assert_eq!(entry["shot"], shot.to_str().unwrap());
        let img = psiv_compare::read_rgb(&pixels).unwrap();
        assert_eq!((img.width, img.height), (320, 224));
    }
}
