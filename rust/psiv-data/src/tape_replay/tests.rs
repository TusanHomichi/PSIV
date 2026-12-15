use super::*;
use serde_json::json;

fn sha(ch: char) -> String {
    std::iter::repeat_n(ch, 64).collect()
}

fn passing_report() -> (TapeReplayReport, ReplayReportExpectation) {
    let cp0 = CheckpointSpec {
        frame: 10,
        label: "00-academy".to_owned(),
        expect_save: PathBuf::from("00-academy/slot_1.sram"),
    };
    let cp1 = CheckpointSpec {
        frame: 25,
        label: "01-holt".to_owned(),
        expect_save: PathBuf::from("01-holt/slot_1.sram"),
    };
    let obs = ObservationRequest {
        frame: 12,
        label: "mid_field".to_owned(),
        capture: None,
    };
    let mut state = Map::new();
    state.insert("map".to_owned(), json!(16));
    state.insert("cell".to_owned(), json!([10, 20]));

    let report = TapeReplayReport {
        tape: "/tmp/route.tape".to_owned(),
        result: ReplayResult::Pass,
        error: None,
        start_kind: Some(TapeStartKind::NewGame),
        frames_declared: Some(25),
        frames_limit: None,
        frames_consumed: Some(25),
        source_fnv_hex: Some(String::new()),
        source_hash_verified_before_copy: None,
        source_copied: false,
        source_bytes: None,
        title_input_edges: Some(4),
        title_handoff_shell_tick: Some(120),
        first_gameplay_shell_tick: Some(121),
        first_gameplay_session_frame: Some(1),
        first_pad: Some(0x80),
        last_pad: Some(0x20),
        stop_shell_tick: Some(145),
        post_stop_callbacks_checked: Some(2),
        post_stop_session_frames: Some(25),
        camp_save_acks: Some([1, 0, 0]),
        snapshot_bytes: Some(2048),
        snapshot_matches_chapter: Some(true),
        endpoint: Some(ReplayEndpoint {
            map: 16,
            cell: [10, 20],
            title: false,
            scene: false,
        }),
        endpoint_line: Some("map 16 cell [10, 20]".to_owned()),
        checkpoints_declared: Some(2),
        checkpoints: Some(vec![
            CheckpointOutcome {
                label: cp0.label.clone(),
                frame: cp0.frame,
                elapsed_ms: 100,
                snapshot_bytes: 2048,
                expected_bytes: 2048,
                snapshot_sha256: sha('a'),
                matched: true,
                first_differing_byte: None,
                divergent_snapshot: None,
            },
            CheckpointOutcome {
                label: cp1.label.clone(),
                frame: cp1.frame,
                elapsed_ms: 250,
                snapshot_bytes: 2048,
                expected_bytes: 2048,
                snapshot_sha256: sha('b'),
                matched: true,
                first_differing_byte: None,
                divergent_snapshot: None,
            },
        ]),
        observations: Some(vec![ObservationOutcome {
            label: obs.label.clone(),
            frame: obs.frame,
            state,
            capture: None,
            capture_file_sha256: None,
        }]),
        dropped_pad_at: None,
    };
    let expectation = ReplayReportExpectation {
        start_kind: TapeStartKind::NewGame,
        frames_declared: 25,
        frames_limit: None,
        source_fnv_hex: None,
        first_pad: Some(0x80),
        last_pad: Some(0x20),
        expect_chapter_snapshot: true,
        require_camp_save_slot: Some(0),
        expect_map: Some(16),
        expect_cell: Some([10, 20]),
        checkpoints: vec![
            ExpectedCheckpoint {
                spec: cp0,
                expected_sha256: sha('a'),
            },
            ExpectedCheckpoint {
                spec: cp1,
                expected_sha256: sha('b'),
            },
        ],
        observations: vec![obs],
    };
    (report, expectation)
}

#[test]
fn portable_report_round_trips_and_validates_against_expectations() {
    let (report, expected) = passing_report();
    report.validate_pass(&expected).expect("valid report");
    let encoded = serde_json::to_string(&report).expect("encode");
    let decoded: TapeReplayReport = serde_json::from_str(&encoded).expect("decode");
    assert_eq!(decoded, report);
    assert!(decoded.ordinary_save_acknowledged());
    assert!(!decoded.source_save_verified());
}

#[test]
fn portable_report_rejects_godot_only_and_unknown_fields() {
    let (report, _) = passing_report();
    let base = serde_json::to_value(&report).expect("to_value");
    for (key, value) in [
        ("rss_samples", json!([])),
        ("rss_probes", json!({})),
        ("capture", json!("/tmp/selected-1280x800.png")),
        ("forged_extra", json!(true)),
    ] {
        let mut mutated = base.clone();
        mutated
            .as_object_mut()
            .expect("object")
            .insert(key.to_owned(), value);
        assert!(
            serde_json::from_value::<TapeReplayReport>(mutated).is_err(),
            "must reject {key}"
        );
    }
}

#[test]
fn validate_pass_rejects_wrong_pad_wrong_snapshot_hash_and_reordered_or_forged_fields() {
    let (base, expected) = passing_report();

    // Wrong first or last pad.
    let mut wrong_first = base.clone();
    wrong_first.first_pad = Some(0x00);
    assert!(wrong_first.validate_pass(&expected).is_err());

    let mut wrong_last = base.clone();
    wrong_last.last_pad = Some(0x01);
    assert!(wrong_last.validate_pass(&expected).is_err());

    // Wrong checkpoint snapshot SHA-256.
    let mut wrong_hash = base.clone();
    wrong_hash.checkpoints.as_mut().unwrap()[1].snapshot_sha256 = sha('f');
    assert!(wrong_hash.validate_pass(&expected).is_err());

    // Reordered checkpoints.
    let mut reordered_cp = base.clone();
    reordered_cp.checkpoints.as_mut().unwrap().swap(0, 1);
    assert!(reordered_cp.validate_pass(&expected).is_err());

    // Forged dropped pad or error on a passing report.
    let mut dropped = base.clone();
    dropped.dropped_pad_at = Some(3);
    assert!(dropped.validate_pass(&expected).is_err());

    let mut forged_err = base.clone();
    forged_err.error = Some("ignored error".to_owned());
    assert!(forged_err.validate_pass(&expected).is_err());

    // Missing camp SAVE ack when slot 0 is required.
    let mut no_ack = base.clone();
    no_ack.camp_save_acks = Some([0, 1, 0]);
    assert!(no_ack.validate_pass(&expected).is_err());

    // Post-stop N+1 frame leakage.
    let mut leaked_frame = base.clone();
    leaked_frame.post_stop_session_frames = Some(26);
    assert!(leaked_frame.validate_pass(&expected).is_err());

    // Title handoff gap.
    let mut handoff_gap = base;
    handoff_gap.first_gameplay_shell_tick = Some(122);
    assert!(handoff_gap.validate_pass(&expected).is_err());
}

#[test]
fn zero_frame_save_probe_contract_accepts_clean_probe_and_rejects_gameplay_leakage() {
    let fnv = "0123456789abcdef".to_owned();
    let report = TapeReplayReport {
        tape: "/tmp/probe.tape".to_owned(),
        result: ReplayResult::Pass,
        error: None,
        start_kind: Some(TapeStartKind::Save),
        frames_declared: Some(0),
        frames_limit: None,
        frames_consumed: Some(0),
        source_fnv_hex: Some(fnv.clone()),
        source_hash_verified_before_copy: Some(true),
        source_copied: true,
        source_bytes: Some(2048),
        title_input_edges: Some(5),
        title_handoff_shell_tick: Some(90),
        first_gameplay_shell_tick: None,
        first_gameplay_session_frame: None,
        first_pad: None,
        last_pad: None,
        stop_shell_tick: None,
        post_stop_callbacks_checked: Some(2),
        post_stop_session_frames: Some(0),
        camp_save_acks: Some([0, 0, 0]),
        snapshot_bytes: Some(2048),
        snapshot_matches_chapter: Some(true),
        endpoint: Some(ReplayEndpoint {
            map: 16,
            cell: [4, 5],
            title: false,
            scene: false,
        }),
        endpoint_line: Some("map 16 cell [4, 5]".to_owned()),
        checkpoints_declared: None,
        checkpoints: None,
        observations: None,
        dropped_pad_at: None,
    };
    let expected = ReplayReportExpectation {
        start_kind: TapeStartKind::Save,
        frames_declared: 0,
        frames_limit: None,
        source_fnv_hex: Some(fnv),
        first_pad: None,
        last_pad: None,
        expect_chapter_snapshot: true,
        require_camp_save_slot: None,
        expect_map: None,
        expect_cell: None,
        checkpoints: Vec::new(),
        observations: Vec::new(),
    };
    report
        .validate_pass(&expected)
        .expect("valid 0-frame save probe");
    assert!(report.source_save_verified());

    // Zero-frame probe must reject forged gameplay pad.
    let mut leaked_pad = report.clone();
    leaked_pad.first_pad = Some(0x00);
    assert!(leaked_pad.validate_pass(&expected).is_err());

    // Missing pre-copy verification fails closed.
    let mut unverified = report;
    unverified.source_hash_verified_before_copy = Some(false);
    assert!(unverified.validate_pass(&expected).is_err());
}
