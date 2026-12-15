use std::fs;
use std::path::PathBuf;

use bevy::ecs::message::Messages;
use bevy::input::keyboard::KeyboardInput;
use bevy::prelude::{ButtonInput, Fixed, FixedUpdate, KeyCode, Real, Res, ResMut, Resource, Time};
use bevy::time::{TimePlugin, TimeUpdateStrategy};
use kit_bevy_host::{DEFAULT_FIXED_HZ, KeyboardEdgeFeeder};
use psiv_core::{
    RETAIL_HEADER_PHYSICAL_BYTES, RETAIL_SLOT_COUNT, RETAIL_SLOT_FILE_BYTES, RetailSlot, SaveError,
};
use psiv_frame::harness::{
    DEFAULT_POST_STOP_CHECKS, HarnessStepper, LaunchSelectors, ShotSchedule, TapeAction,
    TapeConfigError, TapeNext, TapeReplayConfig, TapeSequenceError, TapeSequencer,
};
use psiv_runtime::tape::{Tape, TapeStart, fnv1a64};
use psiv_runtime::{Button, Pad};

use crate::controls::default_sandbox_pack;
use crate::isolation::{IsolatedPaths, set_dir_private_mode, sha256_hex};
use crate::keymap;
use crate::session_host::{HarnessStepperResource, PsivSessionResource};

use super::{
    ReplayEndpoint, TapeHostConfig, TapeHostError, TapeIsolation, boot_tape_resource,
    build_tape_app, drive_tape_app, keys_for_pad_checked, observe_app, run_tape_replay,
    run_tape_replay_simple, step_app_with_pad,
};

const SANDBOX_TOWN_MAP: u16 = 0x010;

fn create_temp_root(label: &str) -> PathBuf {
    let raw = std::env::temp_dir().join(format!(
        "psiv-bevy-tape-{label}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock")
            .as_nanos()
    ));
    fs::create_dir_all(&raw).unwrap();
    fs::canonicalize(&raw).unwrap()
}

fn push_run(pads: &mut Vec<u8>, pad: Pad, count: usize) {
    pads.extend(std::iter::repeat_n(pad.bits(), count));
}

fn push_edge(pads: &mut Vec<u8>, button: Button) {
    pads.push(Pad::new(button).bits());
    pads.push(Pad::NEUTRAL.bits());
}

/// Deterministic synthetic sandbox tape exercising neutral settle, 1-cell walk
/// right `(10, 7) -> (11, 7)`, System menu `Start` + `Down` + `Speak` + `Right`
/// (`MSG.SPEED 2 -> 3`), ordinary camp `SAVE` to `slot`, closing System menu,
/// and walking 1 more cell right `(11, 7) -> (12, 7)`.
struct SyntheticSandboxTape {
    tape: Tape,
    cp_walk: u64,
    cp_msg_speed: u64,
    cp_saved: u64,
    first_right_index: u64,
}

fn build_synthetic_sandbox_tape(save_slot: usize) -> SyntheticSandboxTape {
    assert!(save_slot < RETAIL_SLOT_COUNT);
    let mut pads = Vec::new();
    // 1. Settle GameStart transition on SandboxTown (10, 7).
    push_run(&mut pads, Pad::NEUTRAL, 24);
    let first_right_index = pads.len() as u64;
    // 2. Walk 1 cell right to (11, 7) (8 ticks per cell) and settle.
    push_run(&mut pads, Pad::new(Button::Right), 8);
    push_run(&mut pads, Pad::NEUTRAL, 2);
    let cp_walk = pads.len() as u64;

    // 3. Open System menu (Start), move Down to MSG.SPEED, open (Speak),
    //    increment 2 -> 3 (Right), confirm/close (Speak).
    push_edge(&mut pads, Button::Start);
    push_edge(&mut pads, Button::Down);
    push_edge(&mut pads, Button::Speak);
    push_edge(&mut pads, Button::Right);
    push_edge(&mut pads, Button::Speak);
    let cp_msg_speed = pads.len() as u64;

    // 4. Open System menu (Start) -> SaveSlots (Speak) -> optional Down to slot
    //    -> confirm SAVE (Speak) -> neutral release.
    push_edge(&mut pads, Button::Start);
    push_edge(&mut pads, Button::Speak);
    for _ in 0..save_slot {
        push_edge(&mut pads, Button::Down);
    }
    push_edge(&mut pads, Button::Speak);
    let cp_saved = pads.len() as u64;

    // 5. Dismiss SaveResult -> SystemRoot -> field, then walk to (12, 7).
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

#[derive(Resource, Default)]
struct RecordedPads(Vec<Pad>);

fn record_fixed_pad_system(keys: Res<ButtonInput<KeyCode>>, mut out: ResMut<RecordedPads>) {
    out.0.push(keymap::pad_from_keys(&keys));
}

#[test]
fn keymap_keyboard_feeder_roundtrips_all_256_pad_bytes_through_fixed_update() {
    let mut app = bevy::prelude::App::new();
    app.add_plugins((TimePlugin, bevy::input::InputPlugin))
        .insert_resource(Time::<Fixed>::from_hz(DEFAULT_FIXED_HZ))
        .insert_resource(TimeUpdateStrategy::FixedTimesteps(0))
        .init_resource::<RecordedPads>()
        .add_systems(FixedUpdate, record_fixed_pad_system);

    let mut feeder = KeyboardEdgeFeeder::new();
    let mut expected = Vec::with_capacity(257);
    for bits in 0u8..=u8::MAX {
        let pad = Pad::from_bits(bits);
        let keys = keys_for_pad_checked(pad).expect("lossless keymap encoding");
        feeder.step(&mut app, &keys).expect("keyboard feeder step");
        expected.push(pad);
    }
    // Explicit final neutral release clears all 8 keys back to Pad::NEUTRAL.
    feeder.step(&mut app, &[]).expect("final neutral release");
    expected.push(Pad::NEUTRAL);

    assert!(feeder.held().is_empty());
    assert_eq!(app.world().resource::<RecordedPads>().0, expected);
}

#[test]
fn new_game_tape_checkpoints_camp_save_prefix_and_continue_roundtrip() {
    let pack = default_sandbox_pack();
    let root = create_temp_root("full-prefix-continue");
    let synth = build_synthetic_sandbox_tape(0);
    let full_len = synth.tape.pads.len() as u64;

    // 1. Full NewGame replay with checkpoints, camp SAVE ack, and on-disk SRAM.
    let full_scratch = root.join("full");
    let full_cfg = TapeHostConfig {
        pack_dir: pack.clone(),
        isolation: TapeIsolation::FreshScratch(full_scratch.clone()),
        tape: synth.tape.clone(),
        replay: TapeReplayConfig {
            require_save_slot: Some(0),
            ..TapeReplayConfig::default()
        },
        source_save: None,
        checkpoint_frames: vec![synth.cp_walk, synth.cp_msg_speed, synth.cp_saved],
    };

    #[derive(Clone)]
    struct SeenCheckpoint {
        index: usize,
        frame: u64,
        endpoint: ReplayEndpoint,
        acks: [u64; RETAIL_SLOT_COUNT],
        slot_bytes: Vec<u8>,
        slot_sha256: String,
    }

    let mut seen = Vec::new();
    let mut finish_calls = 0usize;
    let mut finish_sha = String::new();
    let full = run_tape_replay(
        &full_cfg,
        |cp| {
            seen.push(SeenCheckpoint {
                index: cp.checkpoint_index,
                frame: cp.frame,
                endpoint: cp.endpoint,
                acks: cp.camp_save_acks,
                slot_bytes: cp.slot_0_bytes.to_vec(),
                slot_sha256: cp.slot_0_sha256.to_owned(),
            });
            Ok(())
        },
        |fin| {
            finish_calls += 1;
            finish_sha = fin.slot_0_sha256.to_owned();
            assert_eq!(fin.checkpoints_visited, 3);
            assert!(fin.source_save.is_none());
            Ok(())
        },
    )
    .expect("full sandbox tape replay succeeds");

    assert_eq!(finish_calls, 1);
    assert_eq!(finish_sha, full.slot_0_sha256);
    assert_eq!(full.checkpoints_visited, 3);
    assert_eq!(seen.len(), 3);
    assert_eq!(full.summary.frames_declared, full_len);
    assert_eq!(full.summary.expected_frames, full_len);
    assert_eq!(full.summary.frames_consumed, full_len);
    assert_eq!(
        full.summary.post_stop_callbacks_checked,
        Some(DEFAULT_POST_STOP_CHECKS)
    );
    assert_eq!(full.summary.post_stop_session_frames, Some(full_len));
    let handoff = full
        .summary
        .title_handoff_shell_tick
        .expect("title handoff shell tick");
    assert_eq!(full.summary.first_gameplay_shell_tick, Some(handoff + 1));
    assert_eq!(full.summary.first_gameplay_session_frame, Some(1));
    assert_eq!(full.summary.stop_shell_tick, Some(handoff + full_len));
    assert!(full.summary.title_input_edges >= 4);
    assert_eq!(full.camp_save_acks, [1, 0, 0]);
    assert_eq!(
        full.endpoint,
        ReplayEndpoint {
            map: SANDBOX_TOWN_MAP,
            cell: [12, 7],
            title: false,
            scene: false,
        }
    );

    // Checkpoints captured exact progression and camp SAVE acknowledgement edge.
    assert_eq!(seen[0].index, 0);
    assert_eq!(seen[0].frame, synth.cp_walk);
    assert_eq!(seen[0].endpoint.cell, [11, 7]);
    assert_eq!(seen[0].acks, [0, 0, 0]);

    assert_eq!(seen[1].index, 1);
    assert_eq!(seen[1].frame, synth.cp_msg_speed);
    assert_eq!(seen[1].endpoint.cell, [11, 7]);
    assert_eq!(seen[1].acks, [0, 0, 0]);
    assert_ne!(
        seen[0].slot_sha256, seen[1].slot_sha256,
        "MSG.SPEED mutation must change slot snapshot hash"
    );

    assert_eq!(seen[2].index, 2);
    assert_eq!(seen[2].frame, synth.cp_saved);
    assert_eq!(seen[2].endpoint.cell, [11, 7]);
    assert_eq!(seen[2].acks, [1, 0, 0]);
    assert_ne!(
        seen[2].slot_sha256, full.slot_0_sha256,
        "post-save walk to (12, 7) must change final slot snapshot hash"
    );

    // On-disk slot_1.sram matches checkpoint cp_saved byte-for-byte and decodes cleanly.
    let written_slot = full.save_dir.join("slot_1.sram");
    let disk_bytes = fs::read(&written_slot).expect("written slot_1.sram");
    assert_eq!(disk_bytes.len(), RETAIL_SLOT_FILE_BYTES);
    assert_eq!(disk_bytes, seen[2].slot_bytes);
    assert_eq!(sha256_hex(&disk_bytes), seen[2].slot_sha256);
    let decoded = RetailSlot::from_bytes(&disk_bytes, 0)
        .expect("valid retail slot 0")
        .decode()
        .expect("valid retail save payload");
    assert_eq!(decoded.location.map_index, SANDBOX_TOWN_MAP);
    assert_eq!(decoded.location.char_x, 11 * 16);
    assert_eq!(decoded.location.char_y, 7 * 16);
    assert_eq!(decoded.snapshot.message_speed, 3);

    // 2. Independent replay prefix (`stop_at = cp_msg_speed`) matches full run's
    //    checkpoint byte-for-byte in a separate fresh session.
    let prefix_cfg = TapeHostConfig {
        pack_dir: pack.clone(),
        isolation: TapeIsolation::FreshScratch(root.join("prefix")),
        tape: synth.tape.clone(),
        replay: TapeReplayConfig {
            stop_at: Some(synth.cp_msg_speed),
            ..TapeReplayConfig::default()
        },
        source_save: None,
        checkpoint_frames: vec![synth.cp_walk],
    };
    let mut prefix_cp_sha = String::new();
    let prefix = run_tape_replay(
        &prefix_cfg,
        |cp| {
            prefix_cp_sha = cp.slot_0_sha256.to_owned();
            Ok(())
        },
        |_| Ok(()),
    )
    .expect("prefix replay succeeds");
    assert_eq!(prefix.summary.frames_limit, Some(synth.cp_msg_speed));
    assert_eq!(prefix.summary.frames_consumed, synth.cp_msg_speed);
    assert_eq!(prefix_cp_sha, seen[0].slot_sha256);
    assert_eq!(prefix.slot_0_bytes, seen[1].slot_bytes);
    assert_eq!(prefix.slot_0_sha256, seen[1].slot_sha256);
    assert_eq!(prefix.endpoint, seen[1].endpoint);

    // 3. Fresh-session 0-frame CONTINUE probe using ExistingEmptySaveDir.
    let probe_save_dir = root.join("continue-probe-saves");
    fs::create_dir_all(&probe_save_dir).unwrap();
    set_dir_private_mode(&probe_save_dir).unwrap();
    let source_fnv = fnv1a64(&disk_bytes);
    let probe_cfg = TapeHostConfig {
        pack_dir: pack.clone(),
        isolation: TapeIsolation::ExistingEmptySaveDir(probe_save_dir.clone()),
        tape: Tape::new(TapeStart::Save { hash: source_fnv }),
        replay: TapeReplayConfig::default(),
        source_save: Some(written_slot.clone()),
        checkpoint_frames: Vec::new(),
    };
    let probe = run_tape_replay_simple(&probe_cfg).expect("0-frame CONTINUE probe succeeds");
    assert_eq!(probe.summary.frames_declared, 0);
    assert_eq!(probe.summary.frames_consumed, 0);
    assert_eq!(probe.summary.post_stop_session_frames, Some(0));
    assert_eq!(
        probe.summary.post_stop_callbacks_checked,
        Some(DEFAULT_POST_STOP_CHECKS)
    );
    assert_eq!(probe.camp_save_acks, [0, 0, 0]);
    assert_eq!(
        probe.endpoint,
        ReplayEndpoint {
            map: SANDBOX_TOWN_MAP,
            cell: [11, 7],
            title: false,
            scene: false,
        }
    );
    assert_eq!(probe.slot_0_bytes, disk_bytes);
    assert_eq!(probe.slot_0_sha256, sha256_hex(&disk_bytes));
    let proof = probe
        .source_save
        .as_ref()
        .expect("source save proof recorded");
    assert!(proof.verified_before_copy);
    assert_eq!(proof.fnv1a64, source_fnv);
    assert_eq!(proof.sha256, sha256_hex(&disk_bytes));
    assert_eq!(proof.bytes_len, disk_bytes.len());

    // 4. Fresh-session non-zero CONTINUE tape walks Down 1 cell (11, 7) -> (11, 8).
    let mut walk_down = Vec::new();
    push_run(&mut walk_down, Pad::new(Button::Down), 8);
    push_run(&mut walk_down, Pad::NEUTRAL, 2);
    let cont_cfg = TapeHostConfig {
        pack_dir: pack,
        isolation: TapeIsolation::FreshScratch(root.join("continue-walk")),
        tape: Tape {
            start: TapeStart::Save { hash: source_fnv },
            pads: walk_down,
        },
        replay: TapeReplayConfig::default(),
        source_save: Some(written_slot),
        checkpoint_frames: vec![8],
    };
    let cont = run_tape_replay_simple(&cont_cfg).expect("CONTINUE + walk succeeds");
    assert_eq!(cont.summary.frames_consumed, 10);
    assert_eq!(
        cont.endpoint,
        ReplayEndpoint {
            map: SANDBOX_TOWN_MAP,
            cell: [11, 8],
            title: false,
            scene: false,
        }
    );
    let cont_decoded = RetailSlot::from_bytes(&cont.slot_0_bytes, 0)
        .unwrap()
        .decode()
        .unwrap();
    assert_eq!(cont_decoded.snapshot.message_speed, 3);

    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn title_handoff_uses_start_for_frame_zero_speak_and_drives_down_edge_with_existing_save() {
    let pack = default_sandbox_pack();
    let root = create_temp_root("title-edges");

    // Part A: Title confirms with Start (0x80), so pads[0] = Speak (0x20) lands
    // directly on tick handoff + 1 without neutral gap or #537 Speak block.
    let speak_cfg = TapeHostConfig {
        pack_dir: pack.clone(),
        isolation: TapeIsolation::FreshScratch(root.join("speak-frame0")),
        tape: Tape {
            start: TapeStart::NewGame,
            pads: vec![Pad::new(Button::Speak).bits(), Pad::NEUTRAL.bits()],
        },
        replay: TapeReplayConfig::default(),
        source_save: None,
        checkpoint_frames: Vec::new(),
    };
    let speak_out = run_tape_replay_simple(&speak_cfg).expect("frame-0 Speak tape succeeds");
    let handoff = speak_out.summary.title_handoff_shell_tick.unwrap();
    assert_eq!(
        speak_out.summary.first_gameplay_shell_tick,
        Some(handoff + 1)
    );
    assert_eq!(speak_out.summary.first_pad, Some(Pad::new(Button::Speak)));
    assert_eq!(speak_out.summary.frames_consumed, 2);

    // Part B: Generate a real save at (11, 7) with MSG.SPEED == 3, seed it into
    // a fresh isolated save_dir before booting Title so TitleWindow::SaveOptions
    // appears, then drive NewGame via TitleDriver (which MUST emit Down + Start
    // + neutral releases through KeyboardEdgeFeeder to pick START over CONTINUE).
    let synth = build_synthetic_sandbox_tape(0);
    let writer_out = run_tape_replay_simple(&TapeHostConfig {
        pack_dir: pack.clone(),
        isolation: TapeIsolation::FreshScratch(root.join("writer")),
        tape: synth.tape,
        replay: TapeReplayConfig {
            stop_at: Some(synth.cp_saved),
            require_save_slot: Some(0),
            ..TapeReplayConfig::default()
        },
        source_save: None,
        checkpoint_frames: Vec::new(),
    })
    .expect("writer run succeeds");
    let saved_slot = writer_out.save_dir.join("slot_1.sram");

    let mut paths = IsolatedPaths::create(&pack, &root.join("new-game-with-save")).unwrap();
    paths.seed_slot(&saved_slot, 0).unwrap();

    let stepper = HarnessStepper::new(LaunchSelectors::default(), ShotSchedule::default());
    let (resource, _) = boot_tape_resource(paths.pack_dir(), paths.save_dir(), &stepper)
        .expect("boot with seeded slot");
    let mut app = build_tape_app(resource, stepper);
    let mut sequencer = TapeSequencer::new(
        Tape {
            start: TapeStart::NewGame,
            pads: vec![Pad::NEUTRAL.bits(), Pad::NEUTRAL.bits()],
        },
        TapeReplayConfig::default(),
    )
    .unwrap();
    drive_tape_app(&mut app, &mut sequencer, &[], |_| Ok(()))
        .expect("NewGame with existing save must step Down from CONTINUE to START");

    let summary = sequencer.summary();
    // Sega (Start), Reveal (Start), PressStart (Start), Menu (Down -> row 1), Menu (Start).
    assert_eq!(summary.title_input_edges, 5);
    assert_eq!(summary.frames_consumed, 2);
    let state = app.world().resource::<PsivSessionResource>();
    // Landed in fresh NewGame at (10, 7) with default MSG.SPEED 2, NOT the seeded (11, 7) / 3.
    assert_eq!(
        super::session_endpoint(state.session()),
        ReplayEndpoint {
            map: SANDBOX_TOWN_MAP,
            cell: [10, 7],
            title: false,
            scene: false,
        }
    );
    assert_eq!(state.session().runtime().game().message_speed(), 2);
    paths.verify_all_untouched().unwrap();

    fs::remove_dir_all(&root).unwrap();
}

mod failures;
