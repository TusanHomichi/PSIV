//! Process integration and Lavapipe GPU parity tests for rendered tape
//! observations in `psiv-bevy-tape` (`CARGO_BIN_EXE_psiv-bevy-tape`).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use kit_bevy_host::{AdapterBackend, AdapterDeviceType, AdapterPolicy};
use psiv_bevy_preview::bevy_host::verify_rgb24_exact;
use psiv_bevy_preview::capture::{CAPTURE_BACKEND, CAPTURE_PATH, CaptureReceipt};
use psiv_bevy_preview::controls::default_sandbox_pack;
use psiv_bevy_preview::isolation::{hash_directory_tree, sha256_hex};
use psiv_bevy_preview::session_host::FULL_RECT;
use psiv_core::RetailSlot;
use psiv_data::tape_replay::{
    ObservationOutcome, ObservationRequest, ReplayEndpoint, ReplayReportExpectation,
    TapeReplayReport, TapeReplayRequest, TapeStartKind, is_lowercase_hex,
};
use psiv_data::{BattleFiles, GameData, PackOverlay};
use psiv_frame::harness::{
    BootOptions, HarnessStepper, LaunchSelectors, ShotSchedule, TapeAction, TapeNext,
    TapeReplayConfig, TapeSequencer, boot_session,
};
use psiv_frame::presenter::PresentationState;
use psiv_frame::software::{RenderCaches, RenderOptions, Renderer};
use psiv_frame::{HEIGHT, WIDTH};
use psiv_runtime::tape::{Tape, TapeStart};
use psiv_runtime::{Button, Pad, SaveStore};
use serde_json::{Value, json};

const SANDBOX_TOWN_MAP: u16 = 0x010;

fn tape_bin() -> &'static str {
    env!("CARGO_BIN_EXE_psiv-bevy-tape")
}

fn sandbox_pack() -> PathBuf {
    fs::canonicalize(default_sandbox_pack()).expect("canonical packs/sandbox path")
}

fn create_temp_root(label: &str) -> PathBuf {
    let raw = super::unique_temp(&format!("tape-{label}"));
    super::make_private_dir(&raw);
    fs::canonicalize(&raw).expect("canonical temp root")
}

struct RunDirs {
    out: PathBuf,
    saves: PathBuf,
}

fn fresh_run_dirs(root: &Path, label: &str) -> RunDirs {
    let out = root.join(format!("{label}-out"));
    let saves = root.join(format!("{label}-saves"));
    super::make_private_dir(&out);
    super::make_private_dir(&saves);
    RunDirs {
        out: fs::canonicalize(&out).expect("canonical out dir"),
        saves: fs::canonicalize(&saves).expect("canonical saves dir"),
    }
}

fn is_dir_empty(path: &Path) -> bool {
    fs::read_dir(path)
        .unwrap_or_else(|e| panic!("read_dir {}: {e}", path.display()))
        .next()
        .is_none()
}

fn tape_cmd(pack: &Path, saves: &Path, request: &Path, out: &Path) -> Command {
    let mut cmd = Command::new(tape_bin());
    cmd.env_remove("PSIV_SETTINGS")
        .env("PSIV_RUNTIME_PACK", pack)
        .env("PSIV_SAVE_DIR", saves)
        .arg("--request")
        .arg(request)
        .arg("--out")
        .arg(out);
    cmd
}

fn cpu_tape_cmd(pack: &Path, saves: &Path, request: &Path, out: &Path) -> Command {
    let mut cmd = tape_cmd(pack, saves, request, out);
    cmd.env_remove("DISPLAY").env_remove("WAYLAND_DISPLAY");
    cmd
}

fn write_request(path: &Path, request: &TapeReplayRequest) {
    let bytes = serde_json::to_vec_pretty(request).expect("serialize TapeReplayRequest");
    fs::write(path, bytes).unwrap();
}

fn obs_req(frame: u64, label: &str, capture: Option<bool>) -> ObservationRequest {
    ObservationRequest {
        frame,
        label: label.to_owned(),
        capture,
    }
}

fn base_request(tape: PathBuf, observations: Vec<ObservationRequest>) -> TapeReplayRequest {
    TapeReplayRequest {
        tape,
        from_save: None,
        expect_save: None,
        stop_at: None,
        drop_pad_at: None,
        require_save_slot: None,
        checkpoints: Vec::new(),
        observations,
    }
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

fn parse_report_and_raw(out_dir: &Path) -> (Value, TapeReplayReport) {
    let path = out_dir.join("native.json");
    let bytes = fs::read(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    let raw: Value = serde_json::from_slice(&bytes)
        .unwrap_or_else(|e| panic!("parse JSON {}: {e}", path.display()));
    let report: TapeReplayReport = serde_json::from_value(raw.clone())
        .unwrap_or_else(|e| panic!("decode TapeReplayReport {}: {e}", path.display()));
    (raw, report)
}

fn verify_slot_checksum(bytes: &[u8], slot: usize) -> u16 {
    RetailSlot::from_bytes(bytes, slot)
        .expect("valid retail SRAM slot bytes")
        .checksum(slot)
        .expect("valid retail SRAM checksum")
}

/// Host-specific check for Bevy's embedded `graphics` receipt under `native.json`.
fn verify_lavapipe_graphics_receipt(
    native_raw: &Value,
    expected_readbacks: u64,
    expected_captures: usize,
) -> CaptureReceipt {
    let graphics_val = native_raw
        .as_object()
        .expect("native.json object")
        .get("graphics")
        .expect("GPU native.json must include graphics object")
        .clone();
    let top_keys: BTreeSet<&str> = graphics_val
        .as_object()
        .expect("graphics must be a JSON object")
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(
        top_keys,
        BTreeSet::from(["adapter", "backend", "captures", "path", "readbacks"])
    );
    for entry in graphics_val["captures"]
        .as_array()
        .expect("graphics.captures array")
    {
        let entry_keys: BTreeSet<&str> = entry
            .as_object()
            .expect("capture entry object")
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            entry_keys,
            BTreeSet::from(["rgb_sha256", "shot", "state", "tick"])
        );
    }

    let receipt: CaptureReceipt =
        serde_json::from_value(graphics_val).expect("exact CaptureReceipt<AdapterReceipt>");
    assert_eq!(receipt.backend, CAPTURE_BACKEND);
    assert_eq!(receipt.path, CAPTURE_PATH);
    assert_eq!(receipt.adapter.backend, AdapterBackend::Vulkan);
    assert_eq!(receipt.adapter.device_type, AdapterDeviceType::Cpu);
    receipt
        .adapter
        .verify(AdapterPolicy::SoftwareVulkan)
        .expect("software Vulkan CPU adapter");
    assert_eq!(receipt.readbacks, expected_readbacks);
    assert_eq!(receipt.captures.len(), expected_captures);
    receipt
}

struct MovementSaveTape {
    tape: Tape,
    settled_frame: u64,
    moved_right_frame: u64,
    camp_save_frame: u64,
    final_frame: u64,
}

fn build_movement_save_tape() -> MovementSaveTape {
    let mut pads = Vec::new();
    // 1. Settle GameStart fade on SandboxTown (10, 7).
    pads.extend(std::iter::repeat_n(Pad::NEUTRAL.bits(), 24));
    let settled_frame = pads.len() as u64;
    // 2. Walk 1 cell right to (11, 7) and settle.
    pads.extend(std::iter::repeat_n(Pad::new(Button::Right).bits(), 8));
    pads.extend(std::iter::repeat_n(Pad::NEUTRAL.bits(), 2));
    let moved_right_frame = pads.len() as u64;
    // 3. Ordinary camp SAVE into slot 0 at (11, 7).
    for button in [Button::Start, Button::Speak, Button::Speak] {
        pads.push(Pad::new(button).bits());
        pads.push(Pad::NEUTRAL.bits());
    }
    let camp_save_frame = pads.len() as u64;
    // 4. Dismiss camp, walk 1 cell right to (12, 7), and turn Up toward Guide NPC #1 at (12, 6).
    for button in [Button::Cancel, Button::Cancel] {
        pads.push(Pad::new(button).bits());
        pads.push(Pad::NEUTRAL.bits());
    }
    pads.extend(std::iter::repeat_n(Pad::new(Button::Right).bits(), 8));
    pads.extend(std::iter::repeat_n(Pad::NEUTRAL.bits(), 2));
    pads.push(Pad::new(Button::Up).bits());
    let final_frame = pads.len() as u64;

    MovementSaveTape {
        tape: Tape {
            start: TapeStart::NewGame,
            pads,
        },
        settled_frame,
        moved_right_frame,
        camp_save_frame,
        final_frame,
    }
}

/// Independently steps `tape` through pure `psiv-frame` + `psiv-runtime` (no
/// Bevy or GPU) and composes cold full-coverage software RGB24 frames at each
/// requested 1-based gameplay frame.
fn cold_software_frames(
    pack_dir: &Path,
    save_dir: &Path,
    tape: &Tape,
    target_frames: &[u64],
) -> BTreeMap<u64, (u64, Vec<u8>)> {
    let pack = PackOverlay::base(pack_dir);
    let data = GameData::load(pack_dir).expect("load sandbox GameData");
    let renderer = Renderer::load(&data, &pack).expect("load software Renderer");
    let battle_files = BattleFiles::load_overlay(&pack).expect("load BattleFiles");
    let store = SaveStore::new(save_dir);
    let mut stepper = HarnessStepper::new(LaunchSelectors::default(), ShotSchedule::default());
    let mut session = boot_session(
        data,
        stepper.selectors(),
        &BootOptions {
            store: Some(&store),
            ..BootOptions::default()
        },
    )
    .expect("boot cold software session")
    .session;
    session
        .enable_battles(&battle_files)
        .expect("enable battles");
    let mut presenter = PresentationState::default();
    let manifest_errors = presenter.configure_manifest(&pack);
    assert!(
        manifest_errors.is_empty(),
        "manifest errors: {manifest_errors:?}"
    );
    let _ = presenter.enter_field(&session);

    let mut sequencer =
        TapeSequencer::new(tape.clone(), TapeReplayConfig::default()).expect("tape sequencer");
    let targets: BTreeSet<u64> = target_frames.iter().copied().collect();
    let mut frames = BTreeMap::new();
    let mut frozen = false;

    loop {
        let obs = stepper.tape_observation(Some(&session), &presenter);
        match sequencer.observe(obs).expect("cold sequencer observe") {
            TapeAction::ApplyTitlePad(pad) => {
                stepper.step(&mut session, &mut presenter, &pack, pad);
            }
            TapeAction::Handoff { next, .. } => match next {
                TapeNext::ApplyPad { pad, .. } => {
                    stepper.step(&mut session, &mut presenter, &pack, pad);
                }
                TapeNext::Freeze => frozen = true,
            },
            TapeAction::FrameConsumed { consumed, next, .. } => {
                if targets.contains(&consumed) {
                    let mut caches = RenderCaches::new();
                    let frame = renderer
                        .compose_frame(
                            &presenter,
                            &mut caches,
                            &session,
                            &pack,
                            RenderOptions::default(),
                        )
                        .expect("compose cold software frame");
                    frame.covered(FULL_RECT).expect("full 320x224 coverage");
                    frames.insert(consumed, (presenter.tick(), frame.rgb().to_vec()));
                    if frames.len() == targets.len() {
                        break;
                    }
                }
                match next {
                    TapeNext::ApplyPad { pad, .. } => {
                        stepper.step(&mut session, &mut presenter, &pack, pad);
                    }
                    TapeNext::Freeze => frozen = true,
                }
            }
            TapeAction::Wait => {
                assert!(frozen, "cold software stepper stalled unexpectedly");
                break;
            }
            TapeAction::Finish => break,
        }
    }
    assert_eq!(
        frames.len(),
        targets.len(),
        "cold software stepper missed target frames"
    );
    frames
}

#[test]
fn tape_cli_refuses_extra_flags_and_invalid_rendered_observations_before_writes() {
    let pack = sandbox_pack();
    let initial_pack_hash = hash_directory_tree(&pack).unwrap();
    let root = create_temp_root("refusals");

    let tape_path = root.join("short.tape");
    fs::write(
        &tape_path,
        Tape {
            start: TapeStart::NewGame,
            pads: vec![Pad::NEUTRAL.bits(); 3],
        }
        .render(),
    )
    .unwrap();

    let valid_capture_req = root.join("valid-capture.json");
    write_request(
        &valid_capture_req,
        &base_request(tape_path.clone(), vec![obs_req(1, "frame-1", Some(true))]),
    );

    // 1. Extra CLI flags refused (protocol reuses only --request and --out).
    for flag in ["--capture", "--live-planes"] {
        let dirs = fresh_run_dirs(&root, &format!("extra{}", flag.trim_start_matches('-')));
        let mut cmd = tape_cmd(&pack, &dirs.saves, &valid_capture_req, &dirs.out);
        cmd.arg(flag);
        assert_refused_without_writes(flag, cmd, &dirs.out, &dirs.saves);
    }

    // 2. PSIV_SETTINGS present with capture:true refused before GPU init or writes.
    let settings_dirs = fresh_run_dirs(&root, "settings");
    let mut settings_cmd = tape_cmd(
        &pack,
        &settings_dirs.saves,
        &valid_capture_req,
        &settings_dirs.out,
    );
    settings_cmd.env("PSIV_SETTINGS", "");
    assert_refused_without_writes(
        "PSIV_SETTINGS with capture:true",
        settings_cmd,
        &settings_dirs.out,
        &settings_dirs.saves,
    );

    // 3. Invalid capture:true observation requests refused before GPU init or writes.
    let bad_requests = [
        (
            "frame-zero",
            base_request(tape_path.clone(), vec![obs_req(0, "zero", Some(true))]),
        ),
        (
            "past-stop",
            TapeReplayRequest {
                stop_at: Some(2),
                ..base_request(tape_path.clone(), vec![obs_req(3, "too-late", Some(true))])
            },
        ),
        (
            "unsorted-frames",
            base_request(
                tape_path.clone(),
                vec![
                    obs_req(2, "second", Some(true)),
                    obs_req(1, "first", Some(true)),
                ],
            ),
        ),
        (
            "duplicate-label",
            base_request(
                tape_path.clone(),
                vec![
                    obs_req(1, "dup", Some(true)),
                    obs_req(2, "dup", Some(false)),
                ],
            ),
        ),
        (
            "oversize-file-name",
            base_request(
                tape_path.clone(),
                vec![obs_req(1, &"a".repeat(252), Some(true))],
            ),
        ),
        (
            "aliased-files",
            base_request(
                tape_path.clone(),
                vec![
                    obs_req(1, "Shot", Some(true)),
                    obs_req(2, "shot", Some(true)),
                ],
            ),
        ),
        (
            "unsafe-label",
            base_request(
                tape_path,
                vec![obs_req(1, &["..", "escape"].join("/"), Some(true))],
            ),
        ),
    ];
    for (label, req) in bad_requests {
        let req_path = root.join(format!("{label}.json"));
        write_request(&req_path, &req);
        let dirs = fresh_run_dirs(&root, label);
        assert_refused_without_writes(
            label,
            tape_cmd(&pack, &dirs.saves, &req_path, &dirs.out),
            &dirs.out,
            &dirs.saves,
        );
    }

    // 4. Pre-existing observations sentinel in --out refused without touching it.
    let sentinel_dirs = fresh_run_dirs(&root, "nonempty-out");
    let pre_obs = sentinel_dirs.out.join("observations");
    super::make_private_dir(&pre_obs);
    let sentinel = pre_obs.join("keep.txt");
    fs::write(&sentinel, b"keep").unwrap();
    let out = tape_cmd(
        &pack,
        &sentinel_dirs.saves,
        &valid_capture_req,
        &sentinel_dirs.out,
    )
    .output()
    .expect("spawn psiv-bevy-tape");
    assert!(!out.status.success(), "non-empty --out must be refused");
    assert_eq!(fs::read(&sentinel).unwrap(), b"keep");
    assert!(is_dir_empty(&sentinel_dirs.saves));

    assert_eq!(hash_directory_tree(&pack).unwrap(), initial_pack_hash);
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn tape_cpu_observations_run_without_display_and_omit_graphics() {
    let pack = sandbox_pack();
    let initial_pack_hash = hash_directory_tree(&pack).unwrap();
    let root = create_temp_root("cpu-no-display");

    let synth = build_movement_save_tape();
    let tape_path = root.join("walk.tape");
    fs::write(&tape_path, synth.tape.render()).unwrap();

    let observations = vec![
        obs_req(synth.settled_frame, "settled-none", None),
        obs_req(synth.settled_frame, "settled-false", Some(false)),
        obs_req(synth.moved_right_frame, "moved-right", None),
    ];
    let req_path = root.join("cpu-request.json");
    write_request(
        &req_path,
        &TapeReplayRequest {
            stop_at: Some(synth.moved_right_frame),
            ..base_request(tape_path, observations.clone())
        },
    );

    let dirs = fresh_run_dirs(&root, "cpu");
    let output = cpu_tape_cmd(&pack, &dirs.saves, &req_path, &dirs.out)
        .output()
        .expect("spawn CPU psiv-bevy-tape");
    assert_success("CPU no-display replay", &output);

    let (raw, report) = parse_report_and_raw(&dirs.out);
    assert!(
        !raw.as_object().unwrap().contains_key("graphics"),
        "CPU-only native.json must not emit a graphics member"
    );
    assert!(
        !dirs.out.join("observations").exists(),
        "CPU-only run must not create observations/ directory"
    );

    report
        .validate_pass(&ReplayReportExpectation {
            start_kind: TapeStartKind::NewGame,
            frames_declared: synth.tape.pads.len() as u64,
            frames_limit: Some(synth.moved_right_frame),
            source_fnv_hex: None,
            first_pad: Some(Pad::NEUTRAL.bits()),
            last_pad: Some(Pad::NEUTRAL.bits()),
            expect_chapter_snapshot: false,
            require_camp_save_slot: None,
            expect_map: Some(SANDBOX_TOWN_MAP),
            expect_cell: Some([11, 7]),
            checkpoints: Vec::new(),
            observations,
        })
        .expect("CPU report passes contract");

    let obs = report.observations.as_ref().expect("observations present");
    assert_eq!(obs[0].state, obs[1].state);
    assert_eq!(obs[0].state.get("cell"), Some(&json!([10, 7])));
    assert_eq!(obs[2].state.get("cell"), Some(&json!([11, 7])));
    for entry in obs {
        assert!(entry.capture.is_none());
        assert!(entry.capture_file_sha256.is_none());
    }

    assert_eq!(hash_directory_tree(&pack).unwrap(), initial_pack_hash);
    fs::remove_dir_all(&root).unwrap();
}

#[test]
#[ignore = "requires software Vulkan (lavapipe) ICD on warm host"]
fn lavapipe_rendered_tape_observations_match_cpu_run_and_cold_software_frames() {
    let pack = sandbox_pack();
    let initial_pack_hash = hash_directory_tree(&pack).unwrap();
    let root = create_temp_root("gpu-vs-cpu");

    let synth = build_movement_save_tape();
    let full_frames = synth.final_frame;
    let tape_path = root.join("movement-save.tape");
    fs::write(&tape_path, synth.tape.render()).unwrap();
    let tape_sha = sha256_hex(&fs::read(&tape_path).unwrap());

    let gpu_obs_reqs = vec![
        obs_req(synth.settled_frame, "idle-a", Some(true)),
        obs_req(synth.settled_frame, "idle-state", Some(false)),
        obs_req(synth.settled_frame, "idle-b", Some(true)),
        obs_req(synth.moved_right_frame, "moved-right", Some(true)),
        obs_req(synth.camp_save_frame, "camp-saved", None),
        obs_req(synth.final_frame, "moved-end", Some(true)),
    ];
    let cpu_obs_reqs: Vec<ObservationRequest> = gpu_obs_reqs
        .iter()
        .map(|req| ObservationRequest {
            frame: req.frame,
            label: req.label.clone(),
            capture: (req.capture == Some(false)).then_some(false),
        })
        .collect();

    let cpu_req_path = root.join("cpu-request.json");
    write_request(
        &cpu_req_path,
        &TapeReplayRequest {
            require_save_slot: Some(0),
            ..base_request(tape_path.clone(), cpu_obs_reqs.clone())
        },
    );
    let gpu_req_path = root.join("gpu-request.json");
    write_request(
        &gpu_req_path,
        &TapeReplayRequest {
            require_save_slot: Some(0),
            ..base_request(tape_path.clone(), gpu_obs_reqs.clone())
        },
    );

    let cpu = fresh_run_dirs(&root, "cpu");
    let gpu = fresh_run_dirs(&root, "gpu");
    let cold_saves = root.join("cold-saves");
    super::make_private_dir(&cold_saves);

    let cpu_out = cpu_tape_cmd(&pack, &cpu.saves, &cpu_req_path, &cpu.out)
        .output()
        .expect("spawn CPU psiv-bevy-tape");
    assert_success("CPU tape run", &cpu_out);

    let gpu_out = tape_cmd(&pack, &gpu.saves, &gpu_req_path, &gpu.out)
        .output()
        .expect("spawn GPU psiv-bevy-tape");
    assert_success("GPU rendered tape run", &gpu_out);

    let (cpu_raw, cpu_report) = parse_report_and_raw(&cpu.out);
    let (gpu_raw, gpu_report) = parse_report_and_raw(&gpu.out);

    assert!(
        !cpu_raw.as_object().unwrap().contains_key("graphics"),
        "CPU-only native.json must omit graphics"
    );
    assert!(
        !cpu.out.join("observations").exists(),
        "CPU-only run must not create observations/"
    );

    let base_expect = |observations: Vec<ObservationRequest>| ReplayReportExpectation {
        start_kind: TapeStartKind::NewGame,
        frames_declared: full_frames,
        frames_limit: None,
        source_fnv_hex: None,
        first_pad: Some(Pad::NEUTRAL.bits()),
        last_pad: Some(Pad::new(Button::Up).bits()),
        expect_chapter_snapshot: false,
        require_camp_save_slot: Some(0),
        expect_map: Some(SANDBOX_TOWN_MAP),
        expect_cell: Some([12, 7]),
        checkpoints: Vec::new(),
        observations,
    };
    cpu_report
        .validate_pass(&base_expect(cpu_obs_reqs))
        .expect("CPU report satisfies portable pass contract");
    gpu_report
        .validate_pass(&base_expect(gpu_obs_reqs.clone()))
        .expect("GPU report satisfies portable pass contract");

    // 1. CPU vs GPU parity on tick/frame evidence, first/last inputs, endpoint, and no extra steps.
    assert_eq!(gpu_report.start_kind, cpu_report.start_kind);
    assert_eq!(gpu_report.frames_declared, cpu_report.frames_declared);
    assert_eq!(gpu_report.frames_limit, cpu_report.frames_limit);
    assert_eq!(gpu_report.frames_consumed, cpu_report.frames_consumed);
    assert_eq!(gpu_report.title_input_edges, cpu_report.title_input_edges);
    assert_eq!(
        gpu_report.title_handoff_shell_tick,
        cpu_report.title_handoff_shell_tick
    );
    assert_eq!(
        gpu_report.first_gameplay_shell_tick,
        cpu_report.first_gameplay_shell_tick
    );
    assert_eq!(
        gpu_report.first_gameplay_session_frame,
        cpu_report.first_gameplay_session_frame
    );
    assert_eq!(gpu_report.stop_shell_tick, cpu_report.stop_shell_tick);
    assert_eq!(
        gpu_report.post_stop_callbacks_checked,
        cpu_report.post_stop_callbacks_checked
    );
    assert_eq!(
        gpu_report.post_stop_session_frames,
        cpu_report.post_stop_session_frames
    );
    assert_eq!(gpu_report.first_pad, cpu_report.first_pad);
    assert_eq!(gpu_report.last_pad, cpu_report.last_pad);
    assert_ne!(gpu_report.first_pad, gpu_report.last_pad);
    assert_eq!(gpu_report.camp_save_acks, cpu_report.camp_save_acks);
    assert_eq!(gpu_report.camp_save_acks, Some([1, 0, 0]));
    assert_eq!(
        gpu_report.endpoint,
        Some(ReplayEndpoint {
            map: SANDBOX_TOWN_MAP,
            cell: [12, 7],
            title: false,
            scene: false,
        })
    );
    assert_eq!(gpu_report.endpoint, cpu_report.endpoint);
    assert_eq!(gpu_report.endpoint_line, cpu_report.endpoint_line);
    assert_eq!(gpu_report.snapshot_bytes, cpu_report.snapshot_bytes);

    let handoff = gpu_report
        .title_handoff_shell_tick
        .expect("title_handoff_shell_tick");
    assert_eq!(gpu_report.stop_shell_tick, Some(handoff + full_frames));
    assert_eq!(gpu_report.post_stop_session_frames, Some(full_frames));

    // 2. Saved snapshots and retail SRAM checksums match byte-for-byte.
    let cpu_snapshot = fs::read(cpu.out.join("slot_1.snapshot.sram")).expect("CPU snapshot");
    let gpu_snapshot = fs::read(gpu.out.join("slot_1.snapshot.sram")).expect("GPU snapshot");
    assert_eq!(gpu_snapshot, cpu_snapshot);
    assert_eq!(gpu_report.snapshot_bytes, Some(gpu_snapshot.len()));
    assert_eq!(
        verify_slot_checksum(&gpu_snapshot, 0),
        verify_slot_checksum(&cpu_snapshot, 0)
    );

    let cpu_saved = fs::read(cpu.saves.join("slot_1.sram")).expect("CPU camp save");
    let gpu_saved = fs::read(gpu.saves.join("slot_1.sram")).expect("GPU camp save");
    assert_eq!(gpu_saved, cpu_saved);
    assert_ne!(gpu_saved, gpu_snapshot);
    assert_eq!(
        verify_slot_checksum(&gpu_saved, 0),
        verify_slot_checksum(&cpu_saved, 0)
    );

    // 3. Observation states match CPU byte-for-byte and reflect real movement.
    let cpu_obs = cpu_report.observations.as_ref().expect("CPU observations");
    let gpu_obs = gpu_report.observations.as_ref().expect("GPU observations");
    assert_eq!(gpu_obs.len(), cpu_obs.len());
    for (g, c) in gpu_obs.iter().zip(cpu_obs) {
        assert_eq!(g.label, c.label);
        assert_eq!(g.frame, c.frame);
        assert_eq!(g.state, c.state);
        assert_eq!(
            g.state.get("tick").and_then(Value::as_u64),
            Some(handoff + g.frame)
        );
        assert!(c.capture.is_none());
        assert!(c.capture_file_sha256.is_none());
    }
    assert_eq!(gpu_obs[0].state, gpu_obs[1].state);
    assert_eq!(gpu_obs[0].state, gpu_obs[2].state);
    assert_eq!(gpu_obs[0].state.get("cell"), Some(&json!([10, 7])));
    assert_eq!(gpu_obs[3].state.get("cell"), Some(&json!([11, 7])));
    assert_eq!(gpu_obs[4].state.get("cell"), Some(&json!([11, 7])));
    assert_eq!(gpu_obs[5].state.get("cell"), Some(&json!([12, 7])));

    // 4. Host graphics receipt, lossless RGB24 PNGs, hashes, and cold software parity.
    let graphics = verify_lavapipe_graphics_receipt(&gpu_raw, 3, 4);
    let cold_frames = cold_software_frames(
        &pack,
        &cold_saves,
        &synth.tape,
        &[
            synth.settled_frame,
            synth.moved_right_frame,
            synth.final_frame,
        ],
    );

    let native_json_path = gpu.out.join("native.json");
    let obs_dir = gpu.out.join("observations");
    let mut expected_obs_files = BTreeSet::new();
    let mut captured_rows: Vec<&ObservationOutcome> = Vec::new();
    for (req, out) in gpu_obs_reqs.iter().zip(gpu_obs) {
        if req.capture == Some(true) {
            expected_obs_files.insert(format!("{}.png", out.label));
            captured_rows.push(out);
        } else {
            assert!(out.capture.is_none());
            assert!(out.capture_file_sha256.is_none());
            assert!(!obs_dir.join(format!("{}.png", out.label)).exists());
        }
    }
    assert_eq!(captured_rows.len(), graphics.captures.len());

    let actual_obs_files: BTreeSet<String> = fs::read_dir(&obs_dir)
        .expect("read observations dir")
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(actual_obs_files, expected_obs_files);

    for (cap, obs) in graphics.captures.iter().zip(&captured_rows) {
        let expected_shot = obs_dir.join(format!("{}.png", obs.label));
        assert!(Path::new(&cap.shot).is_absolute());
        assert_eq!(cap.shot, expected_shot.to_str().unwrap());
        assert_eq!(obs.capture.as_deref(), Some(cap.shot.as_str()));
        assert_eq!(
            cap.state.as_deref(),
            Some(native_json_path.to_str().unwrap())
        );
        assert_eq!(
            Some(cap.tick),
            obs.state.get("tick").and_then(Value::as_u64)
        );
        assert!(is_lowercase_hex(&cap.rgb_sha256, 64));

        let png_bytes = fs::read(&expected_shot).expect("read captured PNG");
        let file_sha = obs
            .capture_file_sha256
            .as_deref()
            .expect("capture_file_sha256 present");
        assert!(is_lowercase_hex(file_sha, 64));
        assert_eq!(file_sha, sha256_hex(&png_bytes));

        let decoded = psiv_pack::png::decode(&png_bytes).expect("decode lossless PNG");
        assert_eq!(
            (decoded.width, decoded.height, decoded.colour),
            (WIDTH, HEIGHT, 2)
        );
        assert_eq!(decoded.pixels.len(), WIDTH * HEIGHT * 3);
        assert_eq!(sha256_hex(&decoded.pixels), cap.rgb_sha256);

        let (cold_tick, cold_rgb) = cold_frames
            .get(&obs.frame)
            .expect("cold software frame for capture");
        assert_eq!(cap.tick, *cold_tick);
        verify_rgb24_exact(cold_rgb, &decoded.pixels, WIDTH, HEIGHT).unwrap_or_else(|e| {
            panic!(
                "{} GPU readback diverged from cold software: {e}",
                obs.label
            )
        });
    }

    // Duplicate same-frame captures share one readback and exact file/decoded bytes.
    assert_eq!(graphics.captures[0].tick, graphics.captures[1].tick);
    assert_eq!(
        graphics.captures[0].rgb_sha256,
        graphics.captures[1].rgb_sha256
    );
    assert_ne!(graphics.captures[0].shot, graphics.captures[1].shot);
    assert_eq!(
        captured_rows[0].capture_file_sha256,
        captured_rows[1].capture_file_sha256
    );
    assert_eq!(
        fs::read(&graphics.captures[0].shot).unwrap(),
        fs::read(&graphics.captures[1].shot).unwrap()
    );

    // Distinct movement frames produce distinct rendered pixels (non-tautological).
    assert_ne!(
        graphics.captures[0].rgb_sha256,
        graphics.captures[2].rgb_sha256
    );
    assert_ne!(
        graphics.captures[2].rgb_sha256,
        graphics.captures[3].rgb_sha256
    );
    assert_ne!(
        graphics.captures[0].rgb_sha256,
        graphics.captures[3].rgb_sha256
    );

    assert_eq!(sha256_hex(&fs::read(&tape_path).unwrap()), tape_sha);
    assert_eq!(hash_directory_tree(&pack).unwrap(), initial_pack_hash);
    fs::remove_dir_all(&root).unwrap();
}
