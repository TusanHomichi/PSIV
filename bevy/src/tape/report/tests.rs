use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

use psiv_data::tape_replay::{
    CheckpointSpec, ExpectedCheckpoint, ObservationRequest, ReplayReportExpectation, ReplayResult,
    TapeReplayReport, TapeReplayRequest, TapeStartKind,
};
use psiv_frame::harness::TapeReplayConfig;
use psiv_runtime::tape::{Tape, TapeStart, fnv1a64};
use psiv_runtime::{Button, Pad};
use serde_json::{Value, json};

use crate::controls::default_sandbox_pack;
use crate::isolation::{set_dir_private_mode, sha256_hex};
use crate::tape::{TapeHostConfig, TapeIsolation, run_tape_replay};

use super::{
    NATIVE_REPORT_FILE, RUNTIME_PACK_ENV, SAVE_DIR_ENV, SETTINGS_ENV, SNAPSHOT_FILE,
    run_tape_replay_request,
};

const SANDBOX_TOWN_MAP: u16 = 0x010;

fn create_temp_root(label: &str) -> PathBuf {
    let raw = std::env::temp_dir().join(format!(
        "psiv-bevy-tape-report-{label}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock")
            .as_nanos()
    ));
    fs::create_dir_all(&raw).unwrap();
    fs::canonicalize(&raw).unwrap()
}

fn create_private_dir(path: &Path) -> PathBuf {
    fs::create_dir(path).unwrap();
    set_dir_private_mode(path).unwrap();
    fs::canonicalize(path).unwrap()
}

fn dir_is_empty(path: &Path) -> bool {
    fs::read_dir(path).unwrap().next().is_none()
}

fn push_run(pads: &mut Vec<u8>, pad: Pad, count: usize) {
    pads.extend(std::iter::repeat_n(pad.bits(), count));
}

fn push_edge(pads: &mut Vec<u8>, button: Button) {
    pads.push(Pad::new(button).bits());
    pads.push(Pad::NEUTRAL.bits());
}

struct SyntheticSandboxTape {
    tape: Tape,
    cp_walk: u64,
    cp_msg_speed: u64,
    cp_saved: u64,
    first_right_index: u64,
}

fn build_synthetic_sandbox_tape() -> SyntheticSandboxTape {
    let mut pads = Vec::new();
    push_run(&mut pads, Pad::NEUTRAL, 24);
    let first_right_index = pads.len() as u64;
    push_run(&mut pads, Pad::new(Button::Right), 8);
    push_run(&mut pads, Pad::NEUTRAL, 2);
    let cp_walk = pads.len() as u64;

    push_edge(&mut pads, Button::Start);
    push_edge(&mut pads, Button::Down);
    push_edge(&mut pads, Button::Speak);
    push_edge(&mut pads, Button::Right);
    push_edge(&mut pads, Button::Speak);
    let cp_msg_speed = pads.len() as u64;

    push_edge(&mut pads, Button::Start);
    push_edge(&mut pads, Button::Speak);
    push_edge(&mut pads, Button::Speak);
    let cp_saved = pads.len() as u64;

    push_edge(&mut pads, Button::Cancel);
    push_edge(&mut pads, Button::Cancel);
    push_run(&mut pads, Pad::new(Button::Right), 8);
    push_run(&mut pads, Pad::NEUTRAL, 2);

    SyntheticSandboxTape {
        tape: Tape {
            start: TapeStart::NewGame,
            pads,
        },
        cp_walk,
        cp_msg_speed,
        cp_saved,
        first_right_index,
    }
}

struct ReferenceFixture {
    tape_path: PathBuf,
    cp_walk_save: PathBuf,
    cp_saved_save: PathBuf,
    final_save: PathBuf,
    cp_walk_sha256: String,
    cp_saved_sha256: String,
    final_bytes: Vec<u8>,
    written_slot_save: PathBuf,
    synth: SyntheticSandboxTape,
}

fn generate_reference_fixture(pack: &Path, root: &Path) -> ReferenceFixture {
    let synth = build_synthetic_sandbox_tape();
    let ref_dir = root.join("reference");
    fs::create_dir(&ref_dir).unwrap();
    let tape_path = ref_dir.join("sandbox.tape");
    fs::write(&tape_path, synth.tape.render()).unwrap();

    let mut cp_bytes: Vec<Vec<u8>> = Vec::new();
    let outcome = run_tape_replay(
        &TapeHostConfig {
            pack_dir: pack.to_path_buf(),
            isolation: TapeIsolation::FreshScratch(ref_dir.join("seed-run")),
            tape: synth.tape.clone(),
            replay: TapeReplayConfig {
                require_save_slot: Some(0),
                ..TapeReplayConfig::default()
            },
            source_save: None,
            checkpoint_frames: vec![synth.cp_walk, synth.cp_saved],
        },
        |cp| {
            cp_bytes.push(cp.slot_0_bytes.to_vec());
            Ok(())
        },
        |_| Ok(()),
    )
    .expect("reference replay succeeds");
    assert_eq!(cp_bytes.len(), 2);

    let cp_walk_save = ref_dir.join("expect-walk.sram");
    let cp_saved_save = ref_dir.join("expect-saved.sram");
    let final_save = ref_dir.join("expect-final.sram");
    let written_slot_save = ref_dir.join("written-slot-1.sram");
    fs::write(&cp_walk_save, &cp_bytes[0]).unwrap();
    fs::write(&cp_saved_save, &cp_bytes[1]).unwrap();
    fs::write(&final_save, &outcome.slot_0_bytes).unwrap();
    fs::copy(outcome.save_dir.join("slot_1.sram"), &written_slot_save).unwrap();

    ReferenceFixture {
        tape_path,
        cp_walk_save,
        cp_saved_save,
        final_save,
        cp_walk_sha256: sha256_hex(&cp_bytes[0]),
        cp_saved_sha256: sha256_hex(&cp_bytes[1]),
        final_bytes: outcome.slot_0_bytes,
        written_slot_save,
        synth,
    }
}

fn write_request(path: &Path, request: &TapeReplayRequest) {
    let body = serde_json::to_string_pretty(request).expect("serialize TapeReplayRequest");
    fs::write(path, body).unwrap();
}

fn make_env(
    pack: &Path,
    save_dir: &Path,
    settings: Option<&str>,
) -> impl FnMut(&str) -> Option<OsString> {
    let pack_os = pack.as_os_str().to_os_string();
    let save_os = save_dir.as_os_str().to_os_string();
    let settings_os = settings.map(OsString::from);
    move |name| match name {
        RUNTIME_PACK_ENV => Some(pack_os.clone()),
        SAVE_DIR_ENV => Some(save_os.clone()),
        SETTINGS_ENV => settings_os.clone(),
        _ => None,
    }
}

#[test]
fn new_game_and_zero_frame_continue_publish_strict_portable_reports_and_evidence() {
    let pack = default_sandbox_pack();
    let root = create_temp_root("positive");
    let fx = generate_reference_fixture(&pack, &root);

    let cp0 = CheckpointSpec {
        frame: fx.synth.cp_walk,
        label: "00-walk".to_owned(),
        expect_save: fx.cp_walk_save.clone(),
    };
    let cp1 = CheckpointSpec {
        frame: fx.synth.cp_saved,
        label: "01-saved".to_owned(),
        expect_save: fx.cp_saved_save.clone(),
    };
    let observations = vec![
        ObservationRequest {
            frame: fx.synth.cp_walk,
            label: "at_walk".to_owned(),
            capture: None,
        },
        ObservationRequest {
            frame: fx.synth.cp_msg_speed,
            label: "msg_speed_a".to_owned(),
            capture: None,
        },
        ObservationRequest {
            frame: fx.synth.cp_msg_speed,
            label: "msg_speed_b".to_owned(),
            capture: Some(false),
        },
    ];

    let req_path = root.join("new-game-request.json");
    write_request(
        &req_path,
        &TapeReplayRequest {
            tape: fx.tape_path.clone(),
            from_save: None,
            expect_save: Some(fx.final_save.clone()),
            stop_at: None,
            drop_pad_at: None,
            require_save_slot: Some(0),
            checkpoints: vec![cp0.clone(), cp1.clone()],
            observations: observations.clone(),
        },
    );
    let out_dir = create_private_dir(&root.join("out-new-game"));
    let save_dir = create_private_dir(&root.join("save-new-game"));

    let report = run_tape_replay_request(&req_path, &out_dir, make_env(&pack, &save_dir, None))
        .expect("new-game request succeeds");

    let raw_json = fs::read_to_string(out_dir.join(NATIVE_REPORT_FILE)).unwrap();
    let raw_value: Value = serde_json::from_str(&raw_json).unwrap();
    let raw_obj = raw_value.as_object().expect("native.json object");
    for forbidden in ["rss_samples", "rss_probes", "capture"] {
        assert!(
            !raw_obj.contains_key(forbidden),
            "portable native.json must not emit Godot-only field {forbidden}"
        );
    }
    let decoded: TapeReplayReport = serde_json::from_str(&raw_json).expect("strict decode");
    assert_eq!(decoded, report);

    let full_len = fx.synth.tape.pads.len() as u64;
    let expected = ReplayReportExpectation {
        start_kind: TapeStartKind::NewGame,
        frames_declared: full_len,
        frames_limit: None,
        source_fnv_hex: None,
        first_pad: fx.synth.tape.pads.first().copied(),
        last_pad: fx.synth.tape.pads.last().copied(),
        expect_chapter_snapshot: true,
        require_camp_save_slot: Some(0),
        expect_map: Some(SANDBOX_TOWN_MAP),
        expect_cell: Some([12, 7]),
        checkpoints: vec![
            ExpectedCheckpoint {
                spec: cp0,
                expected_bytes: fs::read(&fx.cp_walk_save).unwrap().len(),
                expected_sha256: fx.cp_walk_sha256.clone(),
            },
            ExpectedCheckpoint {
                spec: cp1,
                expected_bytes: fs::read(&fx.cp_saved_save).unwrap().len(),
                expected_sha256: fx.cp_saved_sha256.clone(),
            },
        ],
        observations,
    };
    decoded
        .validate_pass(&expected)
        .expect("report satisfies strict ReplayReportExpectation");
    assert!(decoded.ordinary_save_acknowledged());
    assert!(!decoded.source_save_verified());

    // Verifier can independently hash slot_1.snapshot.sram and checkpoint-{0,1}.sram.
    let snapshot_bytes = fs::read(out_dir.join(SNAPSHOT_FILE)).unwrap();
    assert_eq!(snapshot_bytes, fx.final_bytes);
    assert_eq!(decoded.snapshot_bytes, Some(snapshot_bytes.len()));

    let cp0_bytes = fs::read(out_dir.join("checkpoint-0.sram")).unwrap();
    let cp1_bytes = fs::read(out_dir.join("checkpoint-1.sram")).unwrap();
    assert_eq!(sha256_hex(&cp0_bytes), fx.cp_walk_sha256);
    assert_eq!(sha256_hex(&cp1_bytes), fx.cp_saved_sha256);

    let obs_out = decoded.observations.as_ref().expect("observations present");
    assert_eq!(obs_out.len(), 3);
    assert_eq!(
        obs_out[0].state.get("tick").and_then(Value::as_u64),
        Some(decoded.title_handoff_shell_tick.unwrap() + fx.synth.cp_walk)
    );
    assert_eq!(
        obs_out[0].state.get("map").and_then(Value::as_u64),
        Some(u64::from(SANDBOX_TOWN_MAP))
    );
    assert_eq!(obs_out[0].state.get("cell"), Some(&json!([11, 7])));
    assert_eq!(obs_out[1].state, obs_out[2].state);
    assert!(save_dir.join("slot_1.sram").is_file());

    // Zero-frame Save CONTINUE probe reuses verified written_slot_save without checkpoints/observations.
    let written_bytes = fs::read(&fx.written_slot_save).unwrap();
    let written_fnv = fnv1a64(&written_bytes);
    let written_sha_before = sha256_hex(&written_bytes);
    let probe_tape_path = root.join("probe.tape");
    let probe_tape = Tape::new(TapeStart::Save { hash: written_fnv });
    fs::write(&probe_tape_path, probe_tape.render()).unwrap();

    let probe_req_path = root.join("probe-request.json");
    write_request(
        &probe_req_path,
        &TapeReplayRequest {
            tape: probe_tape_path,
            from_save: Some(fx.written_slot_save.clone()),
            expect_save: Some(fx.written_slot_save.clone()),
            stop_at: None,
            drop_pad_at: None,
            require_save_slot: None,
            checkpoints: Vec::new(),
            observations: Vec::new(),
        },
    );
    let probe_out = create_private_dir(&root.join("out-probe"));
    let probe_save = create_private_dir(&root.join("save-probe"));
    let probe_report = run_tape_replay_request(
        &probe_req_path,
        &probe_out,
        make_env(&pack, &probe_save, None),
    )
    .expect("0-frame CONTINUE probe succeeds");

    let probe_expected = ReplayReportExpectation {
        start_kind: TapeStartKind::Save,
        frames_declared: 0,
        frames_limit: None,
        source_fnv_hex: Some(format!("{written_fnv:016x}")),
        first_pad: None,
        last_pad: None,
        expect_chapter_snapshot: true,
        require_camp_save_slot: None,
        expect_map: Some(SANDBOX_TOWN_MAP),
        expect_cell: Some([11, 7]),
        checkpoints: Vec::new(),
        observations: Vec::new(),
    };
    probe_report
        .validate_pass(&probe_expected)
        .expect("0-frame CONTINUE probe report passes validation");
    assert!(probe_report.source_save_verified());
    assert_eq!(
        fs::read(probe_out.join(SNAPSHOT_FILE)).unwrap(),
        written_bytes
    );
    assert_eq!(
        sha256_hex(&fs::read(&fx.written_slot_save).unwrap()),
        written_sha_before
    );

    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn negative_mismatches_preserve_actuals_and_fail_diagnostics() {
    let pack = default_sandbox_pack();
    let root = create_temp_root("neg-mismatches");
    let fx = generate_reference_fixture(&pack, &root);

    // 1. Checkpoint byte mismatch preserves checkpoint-0.sram & divergent checkpoint-1.sram.
    let mut bad_cp1_bytes = fs::read(&fx.cp_saved_save).unwrap();
    bad_cp1_bytes[7] ^= 0xff;
    let bad_cp1_path = root.join("bad-cp1.sram");
    fs::write(&bad_cp1_path, &bad_cp1_bytes).unwrap();

    let cp_req = root.join("cp-mismatch.json");
    write_request(
        &cp_req,
        &TapeReplayRequest {
            tape: fx.tape_path.clone(),
            from_save: None,
            expect_save: None,
            stop_at: None,
            drop_pad_at: None,
            require_save_slot: None,
            checkpoints: vec![
                CheckpointSpec {
                    frame: fx.synth.cp_walk,
                    label: "00-walk".to_owned(),
                    expect_save: fx.cp_walk_save.clone(),
                },
                CheckpointSpec {
                    frame: fx.synth.cp_saved,
                    label: "01-saved".to_owned(),
                    expect_save: bad_cp1_path,
                },
            ],
            observations: Vec::new(),
        },
    );
    let cp_out = create_private_dir(&root.join("out-cp-mismatch"));
    let cp_save = create_private_dir(&root.join("save-cp-mismatch"));
    let cp_err = run_tape_replay_request(&cp_req, &cp_out, make_env(&pack, &cp_save, None))
        .expect_err("checkpoint mismatch must fail");
    assert!(cp_err.contains("first differing byte 7"), "got: {cp_err}");
    assert!(!cp_out.join(SNAPSHOT_FILE).exists());
    let cp_report: TapeReplayReport =
        serde_json::from_str(&fs::read_to_string(cp_out.join(NATIVE_REPORT_FILE)).unwrap())
            .unwrap();
    assert_eq!(cp_report.result, ReplayResult::Fail);
    assert!(cp_report.error.is_some());
    assert_eq!(cp_report.checkpoints_declared, Some(2));
    let cps = cp_report.checkpoints.as_ref().expect("checkpoints array");
    assert_eq!(cps.len(), 2);
    assert!(cps[0].matched);
    assert_eq!(cps[0].first_differing_byte, None);
    assert_eq!(cps[0].divergent_snapshot, None);
    assert!(!cps[1].matched);
    assert_eq!(cps[1].first_differing_byte, Some(7));
    assert_eq!(
        cps[1].divergent_snapshot.as_deref(),
        Some(cp_out.join("checkpoint-1.sram").to_str().unwrap())
    );
    let actual_cp1 = fs::read(cp_out.join("checkpoint-1.sram")).unwrap();
    assert_eq!(sha256_hex(&actual_cp1), fx.cp_saved_sha256);
    assert_eq!(cps[1].snapshot_sha256, fx.cp_saved_sha256);

    // 2. Final expect_save mismatch preserves actual slot_1.snapshot.sram and failure report.
    let mut bad_final_bytes = fx.final_bytes.clone();
    bad_final_bytes[13] ^= 0x55;
    let bad_final_path = root.join("bad-final.sram");
    fs::write(&bad_final_path, &bad_final_bytes).unwrap();

    let final_req = root.join("final-mismatch.json");
    write_request(
        &final_req,
        &TapeReplayRequest {
            tape: fx.tape_path.clone(),
            from_save: None,
            expect_save: Some(bad_final_path),
            stop_at: None,
            drop_pad_at: None,
            require_save_slot: Some(0),
            checkpoints: Vec::new(),
            observations: Vec::new(),
        },
    );
    let final_out = create_private_dir(&root.join("out-final-mismatch"));
    let final_save = create_private_dir(&root.join("save-final-mismatch"));
    let final_err =
        run_tape_replay_request(&final_req, &final_out, make_env(&pack, &final_save, None))
            .expect_err("final expect_save mismatch must fail");
    assert!(
        final_err.contains("first differing byte 13"),
        "got: {final_err}"
    );
    assert_eq!(
        fs::read(final_out.join(SNAPSHOT_FILE)).unwrap(),
        fx.final_bytes
    );
    let final_report: TapeReplayReport =
        serde_json::from_str(&fs::read_to_string(final_out.join(NATIVE_REPORT_FILE)).unwrap())
            .unwrap();
    assert_eq!(final_report.result, ReplayResult::Fail);
    assert_eq!(final_report.snapshot_bytes, Some(fx.final_bytes.len()));
    assert_eq!(final_report.snapshot_matches_chapter, Some(false));
    assert!(final_report.endpoint.is_some());
    assert!(final_report.endpoint_line.is_some());
    assert_eq!(final_report.camp_save_acks, Some([1, 0, 0]));

    // 3. drop_pad_at negative control fails and records dropped_pad_at in native.json.
    let drop_req = root.join("drop-pad.json");
    write_request(
        &drop_req,
        &TapeReplayRequest {
            tape: fx.tape_path.clone(),
            from_save: None,
            expect_save: None,
            stop_at: None,
            drop_pad_at: Some(fx.synth.first_right_index),
            require_save_slot: None,
            checkpoints: Vec::new(),
            observations: Vec::new(),
        },
    );
    let drop_out = create_private_dir(&root.join("out-drop-pad"));
    let drop_save = create_private_dir(&root.join("save-drop-pad"));
    assert!(
        run_tape_replay_request(&drop_req, &drop_out, make_env(&pack, &drop_save, None)).is_err()
    );
    assert!(!drop_out.join(SNAPSHOT_FILE).exists());
    let drop_report: TapeReplayReport =
        serde_json::from_str(&fs::read_to_string(drop_out.join(NATIVE_REPORT_FILE)).unwrap())
            .unwrap();
    assert_eq!(drop_report.result, ReplayResult::Fail);
    assert_eq!(drop_report.dropped_pad_at, Some(fx.synth.first_right_index));

    // 4. Missing camp SAVE ack records camp_save_acks == [0, 0, 0] and fails.
    let ack_req = root.join("missing-ack.json");
    write_request(
        &ack_req,
        &TapeReplayRequest {
            tape: fx.tape_path.clone(),
            from_save: None,
            expect_save: None,
            stop_at: Some(fx.synth.cp_walk),
            drop_pad_at: None,
            require_save_slot: Some(0),
            checkpoints: Vec::new(),
            observations: Vec::new(),
        },
    );
    let ack_out = create_private_dir(&root.join("out-missing-ack"));
    let ack_save = create_private_dir(&root.join("save-missing-ack"));
    assert!(run_tape_replay_request(&ack_req, &ack_out, make_env(&pack, &ack_save, None)).is_err());
    let ack_report: TapeReplayReport =
        serde_json::from_str(&fs::read_to_string(ack_out.join(NATIVE_REPORT_FILE)).unwrap())
            .unwrap();
    assert_eq!(ack_report.result, ReplayResult::Fail);
    assert_eq!(ack_report.camp_save_acks, Some([0, 0, 0]));

    // 5. Wrong source save FNV-1a fails before copying and leaves PSIV_SAVE_DIR empty.
    let bad_fnv = fnv1a64(&fs::read(&fx.written_slot_save).unwrap()) ^ 1;
    let bad_save_tape = root.join("bad-fnv.tape");
    fs::write(
        &bad_save_tape,
        Tape::new(TapeStart::Save { hash: bad_fnv }).render(),
    )
    .unwrap();
    let fnv_req = root.join("bad-fnv.json");
    write_request(
        &fnv_req,
        &TapeReplayRequest {
            tape: bad_save_tape,
            from_save: Some(fx.written_slot_save.clone()),
            expect_save: None,
            stop_at: None,
            drop_pad_at: None,
            require_save_slot: None,
            checkpoints: Vec::new(),
            observations: Vec::new(),
        },
    );
    let fnv_out = create_private_dir(&root.join("out-bad-fnv"));
    let fnv_save = create_private_dir(&root.join("save-bad-fnv"));
    assert!(run_tape_replay_request(&fnv_req, &fnv_out, make_env(&pack, &fnv_save, None)).is_err());
    assert!(
        dir_is_empty(&fnv_save),
        "FNV mismatch must not copy source save into PSIV_SAVE_DIR"
    );
    let fnv_report: TapeReplayReport =
        serde_json::from_str(&fs::read_to_string(fnv_out.join(NATIVE_REPORT_FILE)).unwrap())
            .unwrap();
    assert_eq!(fnv_report.result, ReplayResult::Fail);
    assert!(!fnv_report.source_copied);
    assert_eq!(fnv_report.source_hash_verified_before_copy, None);

    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn negative_preflight_refusals_leave_out_and_save_dirs_untouched() {
    let pack = default_sandbox_pack();
    let root = create_temp_root("neg-preflight");
    let synth = build_synthetic_sandbox_tape();
    let tape_path = root.join("sandbox.tape");
    fs::write(&tape_path, synth.tape.render()).unwrap();

    let valid_req = root.join("valid.json");
    write_request(
        &valid_req,
        &TapeReplayRequest {
            tape: tape_path.clone(),
            from_save: None,
            expect_save: None,
            stop_at: Some(1),
            drop_pad_at: None,
            require_save_slot: None,
            checkpoints: Vec::new(),
            observations: Vec::new(),
        },
    );
    let out_dir = create_private_dir(&root.join("out"));
    let save_dir = create_private_dir(&root.join("save"));

    // 1. PSIV_SETTINGS present (even empty) -> refused with zero writes.
    assert!(
        run_tape_replay_request(&valid_req, &out_dir, make_env(&pack, &save_dir, Some("")))
            .is_err()
    );
    assert!(dir_is_empty(&out_dir) && dir_is_empty(&save_dir));

    // 2. Relative --request or --out -> refused.
    assert!(
        run_tape_replay_request(
            Path::new("relative.json"),
            &out_dir,
            make_env(&pack, &save_dir, None)
        )
        .is_err()
    );
    assert!(
        run_tape_replay_request(
            &valid_req,
            Path::new("relative-out"),
            make_env(&pack, &save_dir, None)
        )
        .is_err()
    );
    assert!(dir_is_empty(&out_dir) && dir_is_empty(&save_dir));

    // 3. Overlapping --out and PSIV_SAVE_DIR -> refused.
    assert!(
        run_tape_replay_request(&valid_req, &out_dir, make_env(&pack, &out_dir, None)).is_err()
    );
    assert!(dir_is_empty(&out_dir));

    // 4. Case-insensitive PNG filename collision -> refused before any writes.
    let gfx_req = root.join("gfx-obs.json");
    write_request(
        &gfx_req,
        &TapeReplayRequest {
            tape: tape_path.clone(),
            from_save: None,
            expect_save: None,
            stop_at: Some(2),
            drop_pad_at: None,
            require_save_slot: None,
            checkpoints: Vec::new(),
            observations: vec![
                ObservationRequest {
                    frame: 1,
                    label: "wants_png".to_owned(),
                    capture: Some(true),
                },
                ObservationRequest {
                    frame: 2,
                    label: "WANTS_PNG".to_owned(),
                    capture: Some(true),
                },
            ],
        },
    );
    let gfx_err = run_tape_replay_request(&gfx_req, &out_dir, make_env(&pack, &save_dir, None))
        .expect_err("graphics capture collision must be rejected");
    assert!(gfx_err.contains("graphics capture"), "got: {gfx_err}");
    assert!(dir_is_empty(&out_dir) && dir_is_empty(&save_dir));

    // 5. Unknown field in request JSON -> refused by deny_unknown_fields.
    let unknown_req = root.join("unknown-field.json");
    fs::write(
        &unknown_req,
        serde_json::to_string(&json!({
            "tape": tape_path,
            "checkpoints": [],
            "observations": [],
            "rss_every": 10
        }))
        .unwrap(),
    )
    .unwrap();
    assert!(
        run_tape_replay_request(&unknown_req, &out_dir, make_env(&pack, &save_dir, None)).is_err()
    );
    assert!(dir_is_empty(&out_dir) && dir_is_empty(&save_dir));

    // 6. Observation frame exceeding stop_at -> refused before any writes.
    let oob_req = root.join("oob-obs.json");
    write_request(
        &oob_req,
        &TapeReplayRequest {
            tape: tape_path.clone(),
            from_save: None,
            expect_save: None,
            stop_at: Some(2),
            drop_pad_at: None,
            require_save_slot: None,
            checkpoints: Vec::new(),
            observations: vec![ObservationRequest {
                frame: 3,
                label: "past_stop".to_owned(),
                capture: None,
            }],
        },
    );
    assert!(run_tape_replay_request(&oob_req, &out_dir, make_env(&pack, &save_dir, None)).is_err());
    assert!(dir_is_empty(&out_dir) && dir_is_empty(&save_dir));

    // 7. Non-empty --out -> refused without touching sentinel.
    let non_empty_out = create_private_dir(&root.join("non-empty-out"));
    let sentinel = non_empty_out.join("keep.txt");
    fs::write(&sentinel, b"keep").unwrap();
    assert!(
        run_tape_replay_request(&valid_req, &non_empty_out, make_env(&pack, &save_dir, None))
            .is_err()
    );
    assert_eq!(fs::read(&sentinel).unwrap(), b"keep");
    assert!(dir_is_empty(&save_dir));

    // 8. Non-0700 --out and symlinked --request -> refused on Unix.
    #[cfg(unix)]
    {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let public_out = root.join("public-out");
        fs::create_dir(&public_out).unwrap();
        fs::set_permissions(&public_out, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(
            run_tape_replay_request(&valid_req, &public_out, make_env(&pack, &save_dir, None))
                .is_err()
        );
        assert!(dir_is_empty(&public_out) && dir_is_empty(&save_dir));

        let linked_req = root.join("linked-req.json");
        symlink(&valid_req, &linked_req).unwrap();
        assert!(
            run_tape_replay_request(&linked_req, &out_dir, make_env(&pack, &save_dir, None))
                .is_err()
        );
        assert!(dir_is_empty(&out_dir) && dir_is_empty(&save_dir));
    }

    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn a_prepared_request_cannot_be_substituted_before_launch() {
    // All paths here are disposable. Even the pack is a tiny invalid fixture:
    // rejection has to happen before boot or publication of any artifacts.
    let root = create_temp_root("input-drift");
    let pack = create_private_dir(&root.join("pack"));
    let manifest = pack.join("manifest.json");
    let request = root.join("request.json");
    let source = root.join("from.sram");
    let tape = root.join("probe.tape");
    let out = create_private_dir(&root.join("out"));
    let saves = create_private_dir(&root.join("saves"));
    fs::write(&manifest, b"{}").unwrap();
    fs::write(&source, b"fixture").unwrap();
    fs::write(
        &tape,
        Tape::new(TapeStart::Save {
            hash: fnv1a64(b"fixture"),
        })
        .render(),
    )
    .unwrap();
    write_request(
        &request,
        &TapeReplayRequest {
            tape: tape.clone(),
            from_save: Some(source.clone()),
            expect_save: None,
            stop_at: None,
            drop_pad_at: None,
            require_save_slot: None,
            checkpoints: Vec::new(),
            observations: Vec::new(),
        },
    );

    for input in [&request, &source, &tape, &manifest] {
        let (plan, sequencer) =
            super::prepare_request_plan(&request, &out, make_env(&pack, &saves, None)).unwrap();
        let original = fs::read(input).unwrap();
        fs::write(input, b"substitution").unwrap();
        let error = super::execute_request_plan(&plan, sequencer).unwrap_err();
        assert!(
            dir_is_empty(&out) && dir_is_empty(&saves),
            "drift in {} was detected too late: {error}",
            input.display()
        );
        fs::write(input, original).unwrap();
    }
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn output_directories_must_still_be_empty_at_launch() {
    let root = create_temp_root("output-drift");
    let pack = default_sandbox_pack();
    let request = root.join("request.json");
    let tape = root.join("start.tape");
    let out = create_private_dir(&root.join("out"));
    let saves = create_private_dir(&root.join("saves"));
    let mut run = Tape::new(TapeStart::NewGame);
    run.pads.push(0);
    fs::write(&tape, run.render()).unwrap();
    write_request(
        &request,
        &TapeReplayRequest {
            tape,
            from_save: None,
            expect_save: None,
            stop_at: None,
            drop_pad_at: None,
            require_save_slot: None,
            checkpoints: Vec::new(),
            observations: Vec::new(),
        },
    );
    for dir in [&out, &saves] {
        let (plan, sequencer) =
            super::prepare_request_plan(&request, &out, make_env(&pack, &saves, None)).unwrap();
        let other = dir.join("other");
        fs::write(&other, b"existing").unwrap();
        let error = super::execute_request_plan(&plan, sequencer).unwrap_err();
        assert!(error.contains("empty"), "{error}");
        assert_eq!(fs::read(&other).unwrap(), b"existing");
        fs::remove_file(other).unwrap();
        assert!(dir_is_empty(&out) && dir_is_empty(&saves));
    }
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn dropping_a_neutral_pad_is_refused_before_saves_or_reports() {
    let root = create_temp_root("neutral-control");
    let pack = default_sandbox_pack();
    let tape = root.join("one.tape");
    fs::write(&tape, "psiv-tape 1\nstart new-game\nframes 1\npads\n00 1\n").unwrap();
    let req = root.join("request.json");
    write_request(
        &req,
        &TapeReplayRequest {
            tape,
            from_save: None,
            expect_save: None,
            stop_at: None,
            drop_pad_at: Some(0),
            require_save_slot: None,
            checkpoints: Vec::new(),
            observations: Vec::new(),
        },
    );
    let saves = create_private_dir(&root.join("saves"));
    let out = create_private_dir(&root.join("out"));
    let result = run_tape_replay_request(&req, &out, make_env(&pack, &saves, None));
    let clean = dir_is_empty(&out) && dir_is_empty(&saves);
    fs::remove_dir_all(&root).unwrap();
    assert!(result.unwrap_err().contains("neutral"));
    assert!(clean);
}

#[test]
fn cpu_observation_replay_fits_inside_one_mib_stack() {
    use std::mem::size_of;

    assert!(
        size_of::<crate::session_host::PsivSessionResource>() <= 4096,
        "PsivSessionResource grew to {} bytes",
        size_of::<crate::session_host::PsivSessionResource>()
    );

    // Guard the CPU observation replay path (matching Windows's 1 MiB main stack).
    let pack = default_sandbox_pack();
    let root = create_temp_root("one-mib-stack");
    let synth = build_synthetic_sandbox_tape();
    let tape_path = root.join("sandbox.tape");
    fs::write(&tape_path, synth.tape.render()).unwrap();
    let req_path = root.join("request.json");
    write_request(
        &req_path,
        &TapeReplayRequest {
            tape: tape_path,
            from_save: None,
            expect_save: None,
            stop_at: Some(synth.cp_walk),
            drop_pad_at: None,
            require_save_slot: None,
            checkpoints: Vec::new(),
            observations: vec![ObservationRequest {
                frame: synth.cp_walk,
                label: "at_walk".to_owned(),
                capture: Some(false),
            }],
        },
    );
    let out_dir = create_private_dir(&root.join("out"));
    let save_dir = create_private_dir(&root.join("saves"));

    let req_clone = req_path.clone();
    let out_clone = out_dir.clone();
    let handle = std::thread::Builder::new()
        .name("one-mib-tape-replay".to_owned())
        .stack_size(1024 * 1024)
        .spawn(move || {
            run_tape_replay_request(&req_clone, &out_clone, make_env(&pack, &save_dir, None))
        })
        .expect("spawn 1 MiB stack thread");
    let joined = handle.join();
    let _ = fs::remove_dir_all(&root);
    let report = joined
        .expect("1 MiB replay thread must not overflow its stack")
        .expect("CPU observation replay succeeds on 1 MiB stack");
    assert_eq!(report.observations.as_ref().map(Vec::len), Some(1));
}
