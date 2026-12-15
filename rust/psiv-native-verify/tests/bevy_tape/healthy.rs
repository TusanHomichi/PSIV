//! Healthy end-to-end CLI integration tests for
//! `psiv-native-verify tape --backend bevy` (`#887`).

use std::fs;
use std::path::{Path, PathBuf};

use psiv_data::tape_replay::{
    ReplayEndpoint, ReplayResult, TapeReplayReport, TapeReplayRequest, TapeStartKind,
};
use psiv_native_verify::sha256;
use psiv_runtime::tape::{Tape, TapeStart, fnv1a64};
use serde_json::json;

use crate::fake_host::HostBehavior;
use crate::{
    BevyTapeFixture, CP0_FRAME, CP1_FRAME, ENDPOINT_CELL, ENDPOINT_MAP, FIRST_PAD, HANDOFF_TICK,
    LAST_PAD, OBS0_FRAME, OBS1_FRAME, TAPE_FRAMES, assert_lock_released, read_host_record,
    read_receipt,
};

#[test]
fn healthy_cli_replay_retains_artifacts_isolates_env_and_uses_linked_gate() {
    let fixture = BevyTapeFixture::new("bevy-tape-healthy");
    let behavior = HostBehavior {
        write_live_slot: Some(fs::read(&fixture.written_save).expect("read written save")),
        camp_save_acks: Some([1, 0, 0]),
        ..HostBehavior::default()
    };
    let (host, record_path) = fixture.write_host("healthy", &behavior);

    let (output, out) = fixture.run_bevy(
        "out-healthy",
        &host,
        &[
            "--expect-save",
            fixture.expect_save.to_str().unwrap(),
            "--expect-written-save",
            fixture.written_save.to_str().unwrap(),
            "--expect-map",
            "0x13",
            "--expect-cell",
            "12,34",
            "--checkpoints",
            fixture.checkpoints_file.to_str().unwrap(),
            "--observations",
            fixture.observations_file.to_str().unwrap(),
        ],
        &[
            ("PSIV_SETTINGS", "/tmp/forbidden-settings.json"),
            ("PSIV_AUTOSTART", "must-be-stripped"),
            ("PSIV_RETAIL_PACE", "1"),
            ("PSIV_TAPE_FILE", "/tmp/wrong.tape"),
            ("PSIV_GODOT", "/tmp/wrong-godot"),
            ("PSIV_BEVY_HOST", "/tmp/wrong-host"),
        ],
    );

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        output.status.code(),
        Some(0),
        "stdout:\n{stdout}\nstderr:\n{stderr}"
    );

    // Real linked psiv-gate acquired and released the isolated heavy lock;
    // no decoy psiv-gate, godot, or xvfb-run was touched.
    assert!(fixture.lock_file.exists(), "isolated heavy lock not used");
    assert_lock_released(&fixture.lock_file);
    fixture.assert_no_decoys_invoked();

    // Host invocation contract: `--request ABS --out ABS`, private empty 0700 dirs,
    // strictly PSIV_RUNTIME_PACK + PSIV_SAVE_DIR only, and display-free.
    let record = read_host_record(&record_path);
    assert_eq!(record.argv.len(), 4, "argv={:?}", record.argv);
    assert_eq!(record.argv[0], "--request");
    assert_eq!(record.argv[2], "--out");
    let invoked_req = Path::new(&record.argv[1]);
    let invoked_out = Path::new(&record.argv[3]);
    assert!(invoked_req.is_absolute(), "request path must be absolute");
    assert!(invoked_out.is_absolute(), "out path must be absolute");
    assert_eq!(
        fs::canonicalize(invoked_req).unwrap(),
        fs::canonicalize(out.join("request.json")).unwrap()
    );
    assert_eq!(
        fs::canonicalize(invoked_out).unwrap(),
        fs::canonicalize(out.join("native")).unwrap()
    );

    let psiv_keys: Vec<&str> = record.psiv_env.keys().map(String::as_str).collect();
    assert_eq!(
        psiv_keys,
        vec!["PSIV_RUNTIME_PACK", "PSIV_SAVE_DIR"],
        "unexpected PSIV_* keys leaked to host: {:?}",
        record.psiv_env
    );
    let pack_env = PathBuf::from(&record.psiv_env["PSIV_RUNTIME_PACK"]);
    let save_env = PathBuf::from(&record.psiv_env["PSIV_SAVE_DIR"]);
    assert!(pack_env.is_absolute());
    assert!(save_env.is_absolute());
    assert_eq!(
        fs::read(pack_env.join("manifest.json")).unwrap(),
        fs::read(fixture.pack.join("manifest.json")).unwrap()
    );
    assert_eq!(
        fs::canonicalize(&save_env).unwrap(),
        fs::canonicalize(out.join("saves")).unwrap()
    );
    assert_ne!(
        fs::canonicalize(&pack_env).unwrap(),
        fs::canonicalize(out.join("native")).unwrap()
    );
    assert_ne!(
        fs::canonicalize(&pack_env).unwrap(),
        fs::canonicalize(out.join("saves")).unwrap()
    );
    assert_eq!(record.display_env, None);
    assert_eq!(record.wayland_display_env, None);
    assert_eq!(record.out_dir_was_empty, Some(true));
    assert_eq!(record.save_dir_was_empty, Some(true));
    assert_eq!(record.out_dir_mode, Some(0o700));
    assert_eq!(record.save_dir_mode, Some(0o700));

    // Retained <out>/request.json decodes strictly as TapeReplayRequest.
    let request: TapeReplayRequest = serde_json::from_str(
        &fs::read_to_string(out.join("request.json")).expect("read retained request.json"),
    )
    .expect("strict decode TapeReplayRequest");
    assert!(request.tape.is_absolute());
    assert_eq!(
        fs::canonicalize(&request.tape).unwrap(),
        fs::canonicalize(&fixture.tape).unwrap()
    );
    assert_eq!(request.from_save, None);
    assert_eq!(
        fs::canonicalize(request.expect_save.as_ref().expect("expect_save")).unwrap(),
        fs::canonicalize(&fixture.expect_save).unwrap()
    );
    assert_eq!(request.stop_at, None);
    assert_eq!(request.drop_pad_at, None);
    assert_eq!(request.require_save_slot, Some(0));
    assert_eq!(request.checkpoints.len(), 2);
    assert_eq!(request.checkpoints[0].frame, CP0_FRAME);
    assert_eq!(request.checkpoints[0].label, "00-walk");
    assert_eq!(request.checkpoints[1].frame, CP1_FRAME);
    assert_eq!(request.checkpoints[1].label, "01-saved");
    assert_eq!(request.observations.len(), 2);
    assert_eq!(request.observations[0].frame, OBS0_FRAME);
    assert_eq!(request.observations[0].label, "mid_field");
    assert_eq!(request.observations[1].frame, OBS1_FRAME);
    assert_eq!(request.observations[1].label, "endpoint_state");
    assert_ne!(request.observations[1].capture, Some(true));

    // Retained <out>/native/native.json decodes strictly as TapeReplayReport.
    let report: TapeReplayReport = serde_json::from_str(
        &fs::read_to_string(out.join("native/native.json")).expect("read retained native.json"),
    )
    .expect("strict decode TapeReplayReport");
    assert_eq!(report.result, ReplayResult::Pass);
    assert_eq!(report.start_kind, Some(TapeStartKind::NewGame));
    assert_eq!(report.frames_declared, Some(TAPE_FRAMES));
    assert_eq!(report.frames_consumed, Some(TAPE_FRAMES));
    assert_eq!(report.first_pad, Some(FIRST_PAD));
    assert_eq!(report.last_pad, Some(LAST_PAD));
    assert_eq!(report.title_handoff_shell_tick, Some(HANDOFF_TICK));
    assert_eq!(report.first_gameplay_shell_tick, Some(HANDOFF_TICK + 1));
    assert_eq!(report.stop_shell_tick, Some(HANDOFF_TICK + TAPE_FRAMES));
    assert_eq!(
        report.endpoint,
        Some(ReplayEndpoint {
            map: ENDPOINT_MAP,
            cell: ENDPOINT_CELL,
            title: false,
            scene: false,
        })
    );
    assert_eq!(report.checkpoints.as_ref().map(Vec::len), Some(2));
    assert_eq!(report.observations.as_ref().map(Vec::len), Some(2));

    // Retained binary evidence files under <out>/native and <out>/saves.
    assert_eq!(
        fs::read(out.join("native/checkpoint-0.sram")).expect("read checkpoint-0.sram"),
        fs::read(&fixture.cp0_save).unwrap()
    );
    assert_eq!(
        fs::read(out.join("native/checkpoint-1.sram")).expect("read checkpoint-1.sram"),
        fs::read(&fixture.cp1_save).unwrap()
    );
    assert_eq!(
        fs::read(out.join("native/slot_1.snapshot.sram")).expect("read slot_1.snapshot.sram"),
        fs::read(&fixture.expect_save).unwrap()
    );
    assert_eq!(
        fs::read(out.join("saves/slot_1.sram")).expect("read saves/slot_1.sram"),
        fs::read(&fixture.written_save).unwrap()
    );

    // Retained <out>/receipt.json contract.
    let receipt = read_receipt(&out);
    assert_eq!(receipt["backend"], json!("bevy"));
    assert_eq!(receipt["pass"], json!(true));
    assert_eq!(receipt["evidence_errors"], json!([]));
}

#[test]
fn zero_frame_save_replay_passes_and_retains_verified_source_snapshot() {
    let fixture = BevyTapeFixture::new("bevy-tape-zero-frame-save");
    let source_save = fixture.checkout.dir.join("continue-source.sram");
    let source_bytes = b"synthetic-zero-frame-save-slot!!";
    fs::write(&source_save, source_bytes).expect("write source save");
    let source_sha_before = sha256(source_bytes);

    let zero_tape_path = fixture.checkout.dir.join("zero-save.tape");
    let zero_tape = Tape::new(TapeStart::Save {
        hash: fnv1a64(source_bytes),
    });
    fs::write(&zero_tape_path, zero_tape.render()).expect("write 0-frame save tape");

    let (host, _) = fixture.write_host("zero-save", &HostBehavior::default());
    let out = fixture.checkout.dir.join("out-zero-save");

    let output = fixture
        .base_command()
        .arg("--bevy-host")
        .arg(&host)
        .arg("--pack")
        .arg(&fixture.pack)
        .arg("--tape")
        .arg(&zero_tape_path)
        .arg("--from-save")
        .arg(&source_save)
        .arg("--expect-save")
        .arg(&source_save)
        .arg("--expect-map")
        .arg("0x13")
        .arg("--expect-cell")
        .arg("12,34")
        .arg("--out")
        .arg(&out)
        .arg("--timeout")
        .arg("60")
        .output()
        .expect("run 0-frame save replay");

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        output.status.code(),
        Some(0),
        "stdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert_lock_released(&fixture.lock_file);
    fixture.assert_no_decoys_invoked();

    let request: TapeReplayRequest =
        serde_json::from_str(&fs::read_to_string(out.join("request.json")).unwrap())
            .expect("decode request.json");
    assert_eq!(
        fs::canonicalize(request.from_save.as_ref().expect("from_save")).unwrap(),
        fs::canonicalize(&source_save).unwrap()
    );
    assert!(request.checkpoints.is_empty());
    assert!(request.observations.is_empty());

    let report: TapeReplayReport =
        serde_json::from_str(&fs::read_to_string(out.join("native/native.json")).unwrap())
            .expect("decode native.json");
    assert_eq!(report.result, ReplayResult::Pass);
    assert_eq!(report.start_kind, Some(TapeStartKind::Save));
    assert_eq!(report.frames_declared, Some(0));
    assert_eq!(report.frames_consumed, Some(0));
    assert_eq!(report.first_pad, None);
    assert_eq!(report.last_pad, None);
    assert_eq!(report.first_gameplay_shell_tick, None);
    assert_eq!(report.stop_shell_tick, None);
    assert_eq!(report.source_hash_verified_before_copy, Some(true));
    assert!(report.source_copied);

    assert_eq!(
        fs::read(out.join("native/slot_1.snapshot.sram")).unwrap(),
        source_bytes
    );
    assert_eq!(
        fs::read(out.join("saves/slot_1.sram")).unwrap(),
        source_bytes
    );
    assert_eq!(sha256(&fs::read(&source_save).unwrap()), source_sha_before);

    let receipt = read_receipt(&out);
    assert_eq!(receipt["backend"], json!("bevy"));
    assert_eq!(receipt["pass"], json!(true));
    assert_eq!(receipt["evidence_errors"], json!([]));
}
