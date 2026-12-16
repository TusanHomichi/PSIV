//! Zero-ROM process integration tests for the CPU-only `psiv-bevy-tape` binary
//! (`CARGO_BIN_EXE_psiv-bevy-tape`) over the committed MIT `packs/sandbox` pack.

use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use psiv_bevy_preview::controls::default_sandbox_pack;
use psiv_bevy_preview::isolation::{hash_directory_tree, set_dir_private_mode, sha256_hex};
use psiv_data::tape_replay::{
    CheckpointSpec, ExpectedCheckpoint, ObservationRequest, ReplayReportExpectation, ReplayResult,
    TapeReplayReport, TapeReplayRequest, TapeStartKind,
};
use psiv_runtime::tape::{Tape, TapeStart, fnv1a64};
use psiv_runtime::{Button, Pad};
use serde_json::{Value, json};

const SANDBOX_TOWN_MAP: u16 = 0x010;

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_psiv-bevy-tape")
}

fn sandbox_pack() -> PathBuf {
    fs::canonicalize(default_sandbox_pack()).expect("canonical packs/sandbox path")
}

fn create_temp_root(label: &str) -> PathBuf {
    let raw = std::env::temp_dir().join(format!(
        "psiv-bevy-tape-cli-{label}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock")
            .as_nanos()
    ));
    fs::create_dir_all(&raw).unwrap();
    fs::canonicalize(&raw).unwrap()
}

fn make_private_dir(path: &Path) -> PathBuf {
    fs::create_dir_all(path).unwrap();
    set_dir_private_mode(path).unwrap();
    path.to_path_buf()
}

struct RunDirs {
    out: PathBuf,
    saves: PathBuf,
}

fn fresh_run_dirs(root: &Path, label: &str) -> RunDirs {
    RunDirs {
        out: make_private_dir(&root.join(format!("{label}-out"))),
        saves: make_private_dir(&root.join(format!("{label}-saves"))),
    }
}

fn base_cmd(pack: &Path, saves: &Path, request: &Path, out: &Path) -> Command {
    let mut cmd = Command::new(bin());
    cmd.env_remove("PSIV_SETTINGS")
        .env("PSIV_RUNTIME_PACK", pack)
        .env("PSIV_SAVE_DIR", saves)
        .arg("--request")
        .arg(request)
        .arg("--out")
        .arg(out);
    cmd
}

fn write_request(path: &Path, request: &TapeReplayRequest) {
    let bytes = serde_json::to_vec_pretty(request).expect("serialize TapeReplayRequest");
    fs::write(path, bytes).unwrap();
}

fn read_report(out_dir: &Path) -> TapeReplayReport {
    let path = out_dir.join("native.json");
    let bytes = fs::read(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    serde_json::from_slice(&bytes)
        .unwrap_or_else(|e| panic!("parse strict TapeReplayReport {}: {e}", path.display()))
}

fn is_dir_empty(path: &Path) -> bool {
    fs::read_dir(path)
        .unwrap_or_else(|e| panic!("read_dir {}: {e}", path.display()))
        .next()
        .is_none()
}

fn assert_success(label: &str, output: &Output) {
    assert!(
        output.status.success(),
        "{label}: psiv-bevy-tape failed (status={}):\nstdout:\n{}\nstderr:\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn assert_refused_without_writes(label: &str, mut cmd: Command, out: &Path, saves: &Path) {
    let output = cmd.output().expect("spawn psiv-bevy-tape");
    assert!(
        !output.status.success(),
        "{label}: expected refusal, got success:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        is_dir_empty(out),
        "{label}: expected empty --out directory {}",
        out.display()
    );
    assert!(
        is_dir_empty(saves),
        "{label}: expected empty PSIV_SAVE_DIR {}",
        saves.display()
    );
}

struct SandboxTape {
    tape: Tape,
    first_right_index: u64,
    walk_frame: u64,
    save_frame: u64,
}

fn build_short_sandbox_tape() -> SandboxTape {
    let mut pads = Vec::new();
    // Settle GameStart transition on SandboxTown (10, 7).
    pads.extend(std::iter::repeat_n(Pad::NEUTRAL.bits(), 24));
    let first_right_index = pads.len() as u64;
    // Walk 1 cell right to (11, 7) and settle.
    pads.extend(std::iter::repeat_n(Pad::new(Button::Right).bits(), 8));
    pads.extend(std::iter::repeat_n(Pad::NEUTRAL.bits(), 2));
    let walk_frame = pads.len() as u64;
    // Open System menu (Start) -> SaveSlots (Speak) -> confirm slot 0 SAVE (Speak).
    for button in [Button::Start, Button::Speak, Button::Speak] {
        pads.push(Pad::new(button).bits());
        pads.push(Pad::NEUTRAL.bits());
    }
    let save_frame = pads.len() as u64;
    // Dismiss SaveResult and SystemRoot, then walk 1 cell right to (12, 7).
    for button in [Button::Cancel, Button::Cancel] {
        pads.push(Pad::new(button).bits());
        pads.push(Pad::NEUTRAL.bits());
    }
    pads.extend(std::iter::repeat_n(Pad::new(Button::Right).bits(), 8));
    pads.extend(std::iter::repeat_n(Pad::NEUTRAL.bits(), 2));

    SandboxTape {
        tape: Tape {
            start: TapeStart::NewGame,
            pads,
        },
        first_right_index,
        walk_frame,
        save_frame,
    }
}

fn base_request(tape: PathBuf) -> TapeReplayRequest {
    TapeReplayRequest {
        tape,
        from_save: None,
        expect_save: None,
        stop_at: None,
        drop_pad_at: None,
        require_save_slot: None,
        checkpoints: Vec::new(),
        observations: Vec::new(),
    }
}

#[test]
fn replay_persists_observation_checkpoint_and_save_backed_continuation() {
    let pack = sandbox_pack();
    let initial_pack_hash = hash_directory_tree(&pack).unwrap();
    let root = create_temp_root("pass-flow");

    let synth = build_short_sandbox_tape();
    let full_frames = synth.tape.pads.len() as u64;
    let new_game_tape = root.join("new-game.tape");
    fs::write(&new_game_tape, synth.tape.render()).unwrap();
    let new_game_tape_sha = sha256_hex(&fs::read(&new_game_tape).unwrap());

    let walk_obs = ObservationRequest {
        frame: synth.walk_frame,
        label: "after-walk".to_owned(),
        capture: None,
    };

    // 1. New-game replay with persisted observation and ordinary camp SAVE.
    let writer = fresh_run_dirs(&root, "writer");
    let writer_req_path = root.join("writer-request.json");
    write_request(
        &writer_req_path,
        &TapeReplayRequest {
            require_save_slot: Some(0),
            observations: vec![walk_obs.clone()],
            ..base_request(new_game_tape.clone())
        },
    );
    let writer_out = base_cmd(&pack, &writer.saves, &writer_req_path, &writer.out)
        .output()
        .expect("spawn psiv-bevy-tape");
    assert_success("writer replay", &writer_out);

    let writer_report = read_report(&writer.out);
    writer_report
        .validate_pass(&ReplayReportExpectation {
            start_kind: TapeStartKind::NewGame,
            frames_declared: full_frames,
            frames_limit: None,
            source_fnv_hex: None,
            first_pad: Some(Pad::NEUTRAL.bits()),
            last_pad: Some(Pad::NEUTRAL.bits()),
            expect_chapter_snapshot: false,
            require_camp_save_slot: Some(0),
            expect_map: Some(SANDBOX_TOWN_MAP),
            expect_cell: Some([12, 7]),
            checkpoints: Vec::new(),
            observations: vec![walk_obs.clone()],
        })
        .expect("writer report satisfies portable pass contract");
    assert!(writer_report.ordinary_save_acknowledged());

    let writer_obs = &writer_report.observations.as_ref().unwrap()[0];
    assert_eq!(writer_obs.label, "after-walk");
    assert_eq!(writer_obs.frame, synth.walk_frame);
    assert_eq!(
        writer_obs.state.get("map").and_then(Value::as_u64),
        Some(u64::from(SANDBOX_TOWN_MAP))
    );
    assert_eq!(writer_obs.state.get("cell"), Some(&json!([11, 7])));
    assert_eq!(
        writer_obs
            .state
            .get("scene_active")
            .and_then(Value::as_bool),
        Some(false)
    );
    for key in ["temporary_objects", "flags", "active_npcs", "npc_sheets"] {
        assert!(writer_obs.state[key].is_array(), "missing {key}");
    }
    assert_eq!(writer_obs.state.get("dialogue_page"), Some(&Value::Null));
    assert!(writer_obs.capture.is_none());
    assert!(writer_obs.capture_file_sha256.is_none());

    let saved_slot_bytes = fs::read(writer.saves.join("slot_1.sram")).expect("camp saved slot 1");
    let final_snapshot_bytes =
        fs::read(writer.out.join("slot_1.snapshot.sram")).expect("final snapshot");
    assert_eq!(
        writer_report.snapshot_bytes,
        Some(final_snapshot_bytes.len())
    );
    assert_ne!(saved_slot_bytes, final_snapshot_bytes);

    let expected_cp_path = root.join("expected-cp.sram");
    let expected_final_path = root.join("expected-final.sram");
    fs::write(&expected_cp_path, &saved_slot_bytes).unwrap();
    fs::write(&expected_final_path, &final_snapshot_bytes).unwrap();
    let expected_cp_sha = sha256_hex(&saved_slot_bytes);

    // 2. Second fresh replay verifies exact checkpoint, final snapshot, and observation parity.
    let checked = fresh_run_dirs(&root, "checked");
    let cp_spec = CheckpointSpec {
        frame: synth.save_frame,
        label: "camp-saved".to_owned(),
        expect_save: expected_cp_path.clone(),
    };
    let checked_req_path = root.join("checked-request.json");
    write_request(
        &checked_req_path,
        &TapeReplayRequest {
            expect_save: Some(expected_final_path),
            require_save_slot: Some(0),
            checkpoints: vec![cp_spec.clone()],
            observations: vec![walk_obs.clone()],
            ..base_request(new_game_tape.clone())
        },
    );
    let checked_out = base_cmd(&pack, &checked.saves, &checked_req_path, &checked.out)
        .output()
        .expect("spawn psiv-bevy-tape");
    assert_success("checkpoint replay", &checked_out);

    let checked_report = read_report(&checked.out);
    checked_report
        .validate_pass(&ReplayReportExpectation {
            start_kind: TapeStartKind::NewGame,
            frames_declared: full_frames,
            frames_limit: None,
            source_fnv_hex: None,
            first_pad: Some(Pad::NEUTRAL.bits()),
            last_pad: Some(Pad::NEUTRAL.bits()),
            expect_chapter_snapshot: true,
            require_camp_save_slot: Some(0),
            expect_map: Some(SANDBOX_TOWN_MAP),
            expect_cell: Some([12, 7]),
            checkpoints: vec![ExpectedCheckpoint {
                spec: cp_spec,
                expected_bytes: saved_slot_bytes.len(),
                expected_sha256: expected_cp_sha.clone(),
            }],
            observations: vec![walk_obs],
        })
        .expect("checked report satisfies portable pass contract");
    assert_eq!(
        fs::read(checked.out.join("checkpoint-0.sram")).unwrap(),
        saved_slot_bytes
    );
    assert_eq!(
        fs::read(checked.out.join("slot_1.snapshot.sram")).unwrap(),
        final_snapshot_bytes
    );
    assert_eq!(checked_report.observations, writer_report.observations);

    // 3. Fresh-process save-backed CONTINUE walks Down 1 cell: (11, 7) -> (11, 8).
    let source_fnv = fnv1a64(&saved_slot_bytes);
    let mut down_pads = Vec::with_capacity(10);
    down_pads.extend(std::iter::repeat_n(Pad::new(Button::Down).bits(), 8));
    down_pads.extend(std::iter::repeat_n(Pad::NEUTRAL.bits(), 2));
    let cont_tape = Tape {
        start: TapeStart::Save { hash: source_fnv },
        pads: down_pads,
    };
    let cont_tape_path = root.join("continue.tape");
    fs::write(&cont_tape_path, cont_tape.render()).unwrap();

    let cont = fresh_run_dirs(&root, "continue");
    let cont_obs = ObservationRequest {
        frame: 10,
        label: "after-down".to_owned(),
        capture: None,
    };
    let cont_req_path = root.join("continue-request.json");
    write_request(
        &cont_req_path,
        &TapeReplayRequest {
            from_save: Some(expected_cp_path.clone()),
            observations: vec![cont_obs.clone()],
            ..base_request(cont_tape_path)
        },
    );
    let cont_out = base_cmd(&pack, &cont.saves, &cont_req_path, &cont.out)
        .output()
        .expect("spawn psiv-bevy-tape");
    assert_success("continue replay", &cont_out);

    let cont_report = read_report(&cont.out);
    cont_report
        .validate_pass(&ReplayReportExpectation {
            start_kind: TapeStartKind::Save,
            frames_declared: 10,
            frames_limit: None,
            source_fnv_hex: Some(format!("{source_fnv:016x}")),
            first_pad: Some(Pad::new(Button::Down).bits()),
            last_pad: Some(Pad::NEUTRAL.bits()),
            expect_chapter_snapshot: false,
            require_camp_save_slot: None,
            expect_map: Some(SANDBOX_TOWN_MAP),
            expect_cell: Some([11, 8]),
            checkpoints: Vec::new(),
            observations: vec![cont_obs],
        })
        .expect("continue report satisfies portable pass contract");
    assert!(cont_report.source_save_verified());

    // Replay the same save and pads independently of the Bevy stepper.
    // Compare the entire final slot, including state absent from the cell
    // observation, and make sure the unmodified checkpoint still verifies.
    let mut snapshot = None;
    let replay = psiv_campaign::replay::replay_observing(
        &pack,
        &cont_tape,
        Some(&expected_cp_path),
        |frame, session| {
            if frame == cont_tape.pads.len() {
                snapshot = Some(session.snapshot_sram_bytes().unwrap());
            }
        },
    )
    .expect("campaign replay accepts the Bevy checkpoint");
    assert_eq!(Some(replay.frames), cont_report.frames_consumed);
    assert!(replay.faults.is_empty(), "{:?}", replay.faults);
    assert_eq!(
        fs::read(cont.out.join("slot_1.snapshot.sram")).unwrap(),
        snapshot.expect("campaign replay reached the final frame"),
        "Bevy and the campaign must produce the same save after CONTINUE",
    );

    let persisted_cont_obs = &cont_report.observations.as_ref().unwrap()[0];
    assert_eq!(
        persisted_cont_obs.state.get("map").and_then(Value::as_u64),
        Some(u64::from(SANDBOX_TOWN_MAP))
    );
    assert_eq!(persisted_cont_obs.state.get("cell"), Some(&json!([11, 8])));

    assert_eq!(
        sha256_hex(&fs::read(&expected_cp_path).unwrap()),
        expected_cp_sha
    );
    assert_eq!(
        sha256_hex(&fs::read(&new_game_tape).unwrap()),
        new_game_tape_sha
    );
    assert_eq!(hash_directory_tree(&pack).unwrap(), initial_pack_hash);
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn divergence_publishes_failed_receipt_for_dropped_pad_and_bad_expected_save() {
    let pack = sandbox_pack();
    let initial_pack_hash = hash_directory_tree(&pack).unwrap();
    let root = create_temp_root("divergence");

    let synth = build_short_sandbox_tape();
    let full_frames = synth.tape.pads.len() as u64;
    let tape_path = root.join("walk.tape");
    fs::write(&tape_path, synth.tape.render()).unwrap();

    // 1. Dropped non-zero pad fails closed and publishes failing native.json receipt.
    let drop_dirs = fresh_run_dirs(&root, "drop-pad");
    let drop_req_path = root.join("drop-request.json");
    write_request(
        &drop_req_path,
        &TapeReplayRequest {
            stop_at: Some(synth.walk_frame),
            drop_pad_at: Some(synth.first_right_index),
            ..base_request(tape_path.clone())
        },
    );
    let drop_out = base_cmd(&pack, &drop_dirs.saves, &drop_req_path, &drop_dirs.out)
        .output()
        .expect("spawn psiv-bevy-tape");
    assert!(!drop_out.status.success(), "dropped pad must exit non-zero");

    let drop_report = read_report(&drop_dirs.out);
    assert_eq!(drop_report.result, ReplayResult::Fail);
    assert!(
        drop_report
            .error
            .as_deref()
            .is_some_and(|msg| !msg.is_empty())
    );
    assert_eq!(drop_report.start_kind, Some(TapeStartKind::NewGame));
    assert_eq!(drop_report.frames_declared, Some(full_frames));
    assert_eq!(drop_report.frames_limit, Some(synth.walk_frame));
    assert_eq!(drop_report.frames_consumed, Some(synth.first_right_index));
    assert_eq!(drop_report.dropped_pad_at, Some(synth.first_right_index));
    assert!(drop_report.snapshot_bytes.is_none());
    assert!(!drop_dirs.out.join("slot_1.snapshot.sram").exists());

    // 2. Bad expect_save preserves actual slot_1.snapshot.sram and publishes failing receipt.
    let bad_expect = root.join("bad-expect.sram");
    fs::write(&bad_expect, b"not-the-expected-snapshot").unwrap();
    let bad_dirs = fresh_run_dirs(&root, "bad-expect");
    let bad_req_path = root.join("bad-expect-request.json");
    write_request(
        &bad_req_path,
        &TapeReplayRequest {
            stop_at: Some(synth.walk_frame),
            expect_save: Some(bad_expect.clone()),
            ..base_request(tape_path)
        },
    );
    let bad_out = base_cmd(&pack, &bad_dirs.saves, &bad_req_path, &bad_dirs.out)
        .output()
        .expect("spawn psiv-bevy-tape");
    assert!(
        !bad_out.status.success(),
        "bad expected save must exit non-zero"
    );

    let bad_report = read_report(&bad_dirs.out);
    assert_eq!(bad_report.result, ReplayResult::Fail);
    assert!(
        bad_report
            .error
            .as_deref()
            .is_some_and(|msg| !msg.is_empty())
    );
    assert_eq!(bad_report.frames_consumed, Some(synth.walk_frame));
    assert_eq!(bad_report.snapshot_matches_chapter, Some(false));
    assert!(bad_report.dropped_pad_at.is_none());
    let preserved = fs::read(bad_dirs.out.join("slot_1.snapshot.sram"))
        .expect("divergent slot_1.snapshot.sram preserved");
    assert!(!preserved.is_empty());
    assert_eq!(bad_report.snapshot_bytes, Some(preserved.len()));
    assert_eq!(fs::read(&bad_expect).unwrap(), b"not-the-expected-snapshot");

    assert_eq!(hash_directory_tree(&pack).unwrap(), initial_pack_hash);
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn cli_refuses_psiv_settings_overlaps_and_relative_paths_before_writes() {
    let pack = sandbox_pack();
    let initial_pack_hash = hash_directory_tree(&pack).unwrap();
    let root = create_temp_root("refusals");

    let ok_tape = root.join("ok.tape");
    fs::write(
        &ok_tape,
        Tape {
            start: TapeStart::NewGame,
            pads: vec![Pad::NEUTRAL.bits(); 2],
        }
        .render(),
    )
    .unwrap();
    let dummy_sram = root.join("dummy.sram");
    let dummy_bytes = b"dummy-save-bytes";
    fs::write(&dummy_sram, dummy_bytes).unwrap();
    let save_tape = root.join("save.tape");
    fs::write(
        &save_tape,
        Tape {
            start: TapeStart::Save {
                hash: fnv1a64(dummy_bytes),
            },
            pads: vec![Pad::NEUTRAL.bits(); 2],
        }
        .render(),
    )
    .unwrap();
    let ok_req = root.join("ok-request.json");
    write_request(&ok_req, &base_request(ok_tape.clone()));

    let malformed = root.join("positional.json");
    let mut raw = serde_json::to_value(base_request(ok_tape.clone())).unwrap();
    raw["observations"] = serde_json::json!([[1, "settled", false]]);
    fs::write(&malformed, serde_json::to_vec(&raw).unwrap()).unwrap();
    let dirs = fresh_run_dirs(&root, "positional");
    assert_refused_without_writes(
        "positional observation",
        base_cmd(&pack, &dirs.saves, &malformed, &dirs.out),
        &dirs.out,
        &dirs.saves,
    );

    // 1. Inherited PSIV_SETTINGS (empty or set) refused before any writes.
    let settings_file = root.join("settings.json");
    fs::write(&settings_file, b"{}").unwrap();
    for (label, value) in [
        ("empty-settings", OsStr::new("")),
        ("path-settings", settings_file.as_os_str()),
    ] {
        let dirs = fresh_run_dirs(&root, label);
        let mut cmd = base_cmd(&pack, &dirs.saves, &ok_req, &dirs.out);
        cmd.env("PSIV_SETTINGS", value);
        assert_refused_without_writes(label, cmd, &dirs.out, &dirs.saves);
    }

    // 2. Overlaps: --out == PSIV_SAVE_DIR, --out/PSIV_SAVE_DIR == pack, inputs inside pack.
    let shared_dir = make_private_dir(&root.join("overlap-out-saves"));
    assert_refused_without_writes(
        "out equals saves",
        base_cmd(&pack, &shared_dir, &ok_req, &shared_dir),
        &shared_dir,
        &shared_dir,
    );

    let out_eq_pack = fresh_run_dirs(&root, "out-eq-pack");
    let res = base_cmd(&pack, &out_eq_pack.saves, &ok_req, &pack)
        .output()
        .expect("spawn psiv-bevy-tape");
    assert!(!res.status.success(), "--out == pack must be refused");
    assert!(is_dir_empty(&out_eq_pack.saves));

    let saves_eq_pack = fresh_run_dirs(&root, "saves-eq-pack");
    let res = base_cmd(&pack, &pack, &ok_req, &saves_eq_pack.out)
        .output()
        .expect("spawn psiv-bevy-tape");
    assert!(
        !res.status.success(),
        "PSIV_SAVE_DIR == pack must be refused"
    );
    assert!(is_dir_empty(&saves_eq_pack.out));

    let req_in_pack = fresh_run_dirs(&root, "req-in-pack");
    assert_refused_without_writes(
        "request inside pack",
        base_cmd(
            &pack,
            &req_in_pack.saves,
            &pack.join("manifest.json"),
            &req_in_pack.out,
        ),
        &req_in_pack.out,
        &req_in_pack.saves,
    );

    let expect_in_pack_req = root.join("expect-in-pack-request.json");
    write_request(
        &expect_in_pack_req,
        &TapeReplayRequest {
            expect_save: Some(pack.join("manifest.json")),
            ..base_request(ok_tape.clone())
        },
    );
    let expect_in_pack = fresh_run_dirs(&root, "expect-in-pack");
    assert_refused_without_writes(
        "expect_save inside pack",
        base_cmd(
            &pack,
            &expect_in_pack.saves,
            &expect_in_pack_req,
            &expect_in_pack.out,
        ),
        &expect_in_pack.out,
        &expect_in_pack.saves,
    );

    // 3. Relative env and CLI paths (resolving to real existing targets via current_dir).
    let pack_parent = pack.parent().expect("pack parent directory");
    let pack_leaf = pack.file_name().expect("pack directory name");
    let rel_pack_dirs = fresh_run_dirs(&root, "rel-pack");
    let mut rel_pack_cmd = base_cmd(
        Path::new(pack_leaf),
        &rel_pack_dirs.saves,
        &ok_req,
        &rel_pack_dirs.out,
    );
    rel_pack_cmd.current_dir(pack_parent);
    assert_refused_without_writes(
        "relative PSIV_RUNTIME_PACK",
        rel_pack_cmd,
        &rel_pack_dirs.out,
        &rel_pack_dirs.saves,
    );

    let rel_saves_dirs = fresh_run_dirs(&root, "rel-saves");
    let mut rel_saves_cmd = base_cmd(
        &pack,
        Path::new("rel-saves-saves"),
        &ok_req,
        &rel_saves_dirs.out,
    );
    rel_saves_cmd.current_dir(&root);
    assert_refused_without_writes(
        "relative PSIV_SAVE_DIR",
        rel_saves_cmd,
        &rel_saves_dirs.out,
        &rel_saves_dirs.saves,
    );

    let rel_req_dirs = fresh_run_dirs(&root, "rel-req");
    let mut rel_req_cmd = base_cmd(
        &pack,
        &rel_req_dirs.saves,
        Path::new("ok-request.json"),
        &rel_req_dirs.out,
    );
    rel_req_cmd.current_dir(&root);
    assert_refused_without_writes(
        "relative --request",
        rel_req_cmd,
        &rel_req_dirs.out,
        &rel_req_dirs.saves,
    );

    let rel_out_dirs = fresh_run_dirs(&root, "rel-out");
    let mut rel_out_cmd = base_cmd(
        &pack,
        &rel_out_dirs.saves,
        &ok_req,
        Path::new("rel-out-out"),
    );
    rel_out_cmd.current_dir(&root);
    assert_refused_without_writes(
        "relative --out",
        rel_out_cmd,
        &rel_out_dirs.out,
        &rel_out_dirs.saves,
    );

    // 4. Relative JSON input paths (each resolves to a real file in current_dir = root).
    let relative_json_cases = [
        ("rel-json-tape", base_request(PathBuf::from("ok.tape"))),
        (
            "rel-json-from-save",
            TapeReplayRequest {
                from_save: Some(PathBuf::from("dummy.sram")),
                ..base_request(save_tape)
            },
        ),
        (
            "rel-json-expect-save",
            TapeReplayRequest {
                expect_save: Some(PathBuf::from("dummy.sram")),
                ..base_request(ok_tape.clone())
            },
        ),
        (
            "rel-json-checkpoint-save",
            TapeReplayRequest {
                checkpoints: vec![CheckpointSpec {
                    frame: 1,
                    label: "cp0".to_owned(),
                    expect_save: PathBuf::from("dummy.sram"),
                }],
                ..base_request(ok_tape)
            },
        ),
    ];
    for (label, req) in relative_json_cases {
        let req_path = root.join(format!("{label}.json"));
        write_request(&req_path, &req);
        let dirs = fresh_run_dirs(&root, label);
        let mut cmd = base_cmd(&pack, &dirs.saves, &req_path, &dirs.out);
        cmd.current_dir(&root);
        assert_refused_without_writes(label, cmd, &dirs.out, &dirs.saves);
    }

    assert_eq!(hash_directory_tree(&pack).unwrap(), initial_pack_hash);
    fs::remove_dir_all(&root).unwrap();
}
