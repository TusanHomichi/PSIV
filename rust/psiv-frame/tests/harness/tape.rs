//! Focused zero-private-input tests for shared [`psiv_frame::harness`] tape
//! observation and sequencing over the committed MIT sandbox pack
//! (`packs/sandbox/`): title driving, repeat held pads, and two distinct host
//! input sources.

use crate::{SandboxPictures, selectors_from, with_stage};

use psiv_core::{
    CharId, GameState, RETAIL_HEADER_PHYSICAL_BYTES, RetailLocation, RetailSave, RetailSlot,
    SaveError,
};
use psiv_data::GameData;
use psiv_frame::harness::{
    BootOptions, HarnessStepper, LaunchSelectors, ShotSchedule, TapeAction, TapeNext,
    TapeReplayConfig, TapeSequenceError, TapeSequencer, TapeSummary, TitleDriver, TitleGoal,
    boot_session,
};
use psiv_frame::presenter::PresentationState;
use psiv_runtime::tape::{Tape, TapeStart, fnv1a64};
use psiv_runtime::{Button, Pad, SaveStore, Session};

/// Host input pipeline abstraction used only in tests to exercise two distinct
/// host input mechanisms against the same `HarnessStepper` + `TapeSequencer`.
pub(super) trait TestInputSource {
    fn apply_pad(&mut self, pad: Pad);
    fn read_pad(&mut self) -> Pad;
}

/// Source 1: Godot-style action latch (`Input.action_press`/`action_release`
/// over the 8 retail buttons in bit order).
#[derive(Default)]
pub(super) struct ActionLatchSource {
    held: [bool; 8],
}

impl TestInputSource for ActionLatchSource {
    fn apply_pad(&mut self, pad: Pad) {
        for (bit, button) in Button::ALL.iter().enumerate() {
            self.held[bit] = pad.held(*button);
        }
    }

    fn read_pad(&mut self) -> Pad {
        let mut pad = Pad::NEUTRAL;
        for (bit, button) in Button::ALL.iter().enumerate() {
            if self.held[bit] {
                pad = pad.with(*button);
            }
        }
        pad
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum KeyEdge {
    Down(usize),
    Up(usize),
}

/// Source 2: Bevy-style edge-event queue (`KeyboardEdgeFeeder` + `ButtonInput`)
/// that emits discrete press/release edges only when a bit changes, emitting
/// zero events on repeated held pads.
#[derive(Default)]
struct EdgeEventSource {
    desired: Pad,
    queue: Vec<KeyEdge>,
    keys: [bool; 8],
    edges_emitted: usize,
}

impl EdgeEventSource {
    fn edges_emitted(&self) -> usize {
        self.edges_emitted
    }
}

impl TestInputSource for EdgeEventSource {
    fn apply_pad(&mut self, pad: Pad) {
        let changed = self.desired.bits() ^ pad.bits();
        for bit in 0..8 {
            if changed & (1 << bit) != 0 {
                let edge = if pad.bits() & (1 << bit) != 0 {
                    KeyEdge::Down(bit)
                } else {
                    KeyEdge::Up(bit)
                };
                self.queue.push(edge);
                self.edges_emitted += 1;
            }
        }
        self.desired = pad;
    }

    fn read_pad(&mut self) -> Pad {
        for edge in self.queue.drain(..) {
            match edge {
                KeyEdge::Down(bit) => self.keys[bit] = true,
                KeyEdge::Up(bit) => self.keys[bit] = false,
            }
        }
        let mut bits = 0u8;
        for (bit, &down) in self.keys.iter().enumerate() {
            if down {
                bits |= 1 << bit;
            }
        }
        Pad::from_bits(bits)
    }
}

/// Buggy edge-only input source (negative control): clears held bits after one
/// read, breaking consecutive held-pad frames.
#[derive(Default)]
struct BrokenOneShotSource {
    pending: Pad,
}

impl TestInputSource for BrokenOneShotSource {
    fn apply_pad(&mut self, pad: Pad) {
        self.pending = pad;
    }

    fn read_pad(&mut self) -> Pad {
        std::mem::replace(&mut self.pending, Pad::NEUTRAL)
    }
}

pub(super) fn sandbox_title_host(
    save_dir: Option<&std::path::Path>,
) -> (SandboxPictures, Session, PresentationState, HarnessStepper) {
    let pack = psiv_testkit::sandbox_pack();
    let selectors = LaunchSelectors::default();
    let data = GameData::load(&pack).expect("sandbox data loads");
    let store = save_dir.map(SaveStore::new);
    let options = BootOptions {
        store: store.as_ref(),
        ..BootOptions::default()
    };
    let outcome = boot_session(data, &selectors, &options).expect("sandbox title boots");
    assert!(outcome.session.title().is_some(), "must boot at title");
    let (assets, session, presenter) = with_stage(&pack, outcome.session);
    let stepper = HarnessStepper::new(selectors, ShotSchedule::Unset);
    (assets, session, presenter, stepper)
}

pub(super) fn run_replay<I: TestInputSource>(
    tape: Tape,
    config: TapeReplayConfig,
    assets: &SandboxPictures,
    session: &mut Session,
    presenter: &mut PresentationState,
    stepper: &mut HarnessStepper,
    input: &mut I,
) -> Result<TapeSummary, TapeSequenceError> {
    let mut sequencer = TapeSequencer::new(tape, config).expect("valid replay config");
    let mut frozen = false;
    for _ in 0..500 {
        let obs = stepper.tape_observation(Some(session), presenter);
        match sequencer.observe(obs)? {
            TapeAction::Wait => {
                if !frozen {
                    let pad = input.read_pad();
                    let _ = stepper.step(session, presenter, assets, pad);
                }
            }
            TapeAction::ApplyTitlePad(pad) => {
                input.apply_pad(pad);
                let live_pad = input.read_pad();
                let _ = stepper.step(session, presenter, assets, live_pad);
            }
            TapeAction::Handoff { next, .. } | TapeAction::FrameConsumed { next, .. } => match next
            {
                TapeNext::ApplyPad { pad, .. } => {
                    input.apply_pad(pad);
                    let live_pad = input.read_pad();
                    let _ = stepper.step(session, presenter, assets, live_pad);
                }
                TapeNext::Freeze => {
                    frozen = true;
                    input.apply_pad(Pad::NEUTRAL);
                }
            },
            TapeAction::Finish => return Ok(sequencer.summary()),
        }
    }
    panic!("replay did not terminate within 500 host ticks");
}

/// Ordinary camp `SAVE` into slot 0 (`slot_1.sram`): Camp -> Down x4 (STATE)
/// -> Speak -> Down x2 (SAVE) -> Speak -> Speak (slot 0).
pub(super) fn ordinary_camp_save_slot0_pads() -> Vec<u8> {
    let mut pads = Vec::new();
    let press = |pads: &mut Vec<u8>, button: Button| {
        pads.push(button.bit());
        pads.push(0);
    };
    press(&mut pads, Button::Camp);
    for _ in 0..4 {
        press(&mut pads, Button::Down);
    }
    press(&mut pads, Button::Speak);
    for _ in 0..2 {
        press(&mut pads, Button::Down);
    }
    press(&mut pads, Button::Speak);
    press(&mut pads, Button::Speak);
    pads
}

fn sandbox_save_bytes_at(slot: usize, cell_x: u16, cell_y: u16) -> Vec<u8> {
    let pack = psiv_testkit::sandbox_pack();
    let mut game = GameState::new();
    game.set_party([Some(CharId(0)), None, None, None, None]);
    let save = RetailSave {
        snapshot: game.snapshot(),
        location: RetailLocation {
            world_index: 0,
            map_index_2: 0x010,
            map_index: 0x010,
            char_x: cell_x * 16,
            char_y: cell_y * 16,
        },
    };
    let session = Session::start(GameData::load(&pack).expect("sandbox data loads"))
        .from_save(save)
        .expect("sandbox save boots");
    session
        .runtime()
        .slot_bytes(slot)
        .expect("encode sandbox slot")
}

#[test]
fn title_driving_start_vs_speak_contrast_save_refusals_and_reappearance() {
    // 1. NewGame with NoSave uses ONLY Button::Start (0x80), never Speak (0x20),
    //    and enters gameplay cleanly with zero gameplay frames before pads[0].
    let empty_saves = psiv_testkit::scratch_dir("tape-title-empty");
    let (assets, mut session, mut presenter, mut stepper) =
        sandbox_title_host(Some(empty_saves.path()));
    let tape = Tape {
        start: TapeStart::NewGame,
        pads: vec![Button::Speak.bit()],
    };
    let mut seq = TapeSequencer::new(tape, TapeReplayConfig::default()).unwrap();
    let mut title_pads = Vec::new();
    let mut handoff_tick = None;
    loop {
        let obs = stepper.tape_observation(Some(&session), &presenter);
        match seq.observe(obs).expect("new-game title succeeds") {
            TapeAction::ApplyTitlePad(pad) => {
                if pad.any() {
                    title_pads.push(pad);
                }
                let _ = stepper.step(&mut session, &mut presenter, &assets, pad);
            }
            TapeAction::Handoff { shell_tick, next } => {
                handoff_tick = Some(shell_tick);
                assert_eq!(stepper.tape_counters().gameplay_frames(), 0);
                let TapeNext::ApplyPad { index: 0, pad, .. } = next else {
                    panic!("expected first gameplay pad");
                };
                assert_eq!(pad, Pad::new(Button::Speak));
                let _ = stepper.step(&mut session, &mut presenter, &assets, pad);
            }
            TapeAction::FrameConsumed {
                consumed: 1,
                actual_pad,
                next: TapeNext::Freeze,
                ..
            } => {
                assert_eq!(actual_pad, Pad::new(Button::Speak));
            }
            TapeAction::Wait => {}
            TapeAction::Finish => break,
            other => panic!("unexpected action: {other:?}"),
        }
    }
    assert!(!title_pads.is_empty());
    assert!(
        title_pads.iter().all(|&pad| pad == Pad::new(Button::Start)),
        "NoSave title must use Start (0x80) exclusively, got {title_pads:?}"
    );
    let summary = seq.summary();
    let handoff = handoff_tick.expect("handoff tick recorded");
    assert_eq!(summary.title_handoff_shell_tick, Some(handoff));
    assert_eq!(summary.first_gameplay_shell_tick, Some(handoff + 1));
    assert_eq!(summary.first_pad, Some(Pad::new(Button::Speak)));

    // 2. Discriminating #537 contrast: place leader directly above SandboxTown
    //    NPC 0 (at cell 8,5) facing Down, save slot 0, and CONTINUE into
    //    pads[0] = Button::Speak.
    //    - TitleDriver uses Button::Start (0x80) -> accept_blocked is false ->
    //      pads[0] = Speak immediately opens NPC dialogue on gameplay frame 1!
    //    - A broken title confirm using Button::Speak (0x20) sets
    //      accept_blocked = true -> pads[0] = Speak fails to open dialogue!
    let npc_dir = psiv_testkit::scratch_dir("tape-title-537");
    let npc_save = sandbox_save_bytes_at(0, 8, 4);
    std::fs::write(npc_dir.join("slot_1.sram"), &npc_save).unwrap();

    let (assets, mut session, mut presenter, mut stepper) =
        sandbox_title_host(Some(npc_dir.path()));
    let mut latch = ActionLatchSource::default();
    let summary = run_replay(
        Tape {
            start: TapeStart::Save {
                hash: fnv1a64(&npc_save),
            },
            pads: vec![Button::Speak.bit()],
        },
        TapeReplayConfig::default(),
        &assets,
        &mut session,
        &mut presenter,
        &mut stepper,
        &mut latch,
    )
    .expect("CONTINUE via Start succeeds");
    assert_eq!(summary.frames_consumed, 1);
    assert!(
        session.runtime().dialogue_open(),
        "Start-confirmed CONTINUE must NOT trip #537 accept_blocked on pads[0]=Speak"
    );

    let (assets_b, mut session_b, mut presenter_b, mut stepper_b) =
        sandbox_title_host(Some(npc_dir.path()));
    while session_b.title().is_some() {
        let _ = stepper_b.step(
            &mut session_b,
            &mut presenter_b,
            &assets_b,
            Pad::new(Button::Speak),
        );
        if session_b.title().is_some() {
            let _ = stepper_b.step(&mut session_b, &mut presenter_b, &assets_b, Pad::NEUTRAL);
        }
    }
    let _ = stepper_b.step(
        &mut session_b,
        &mut presenter_b,
        &assets_b,
        Pad::new(Button::Speak),
    );
    assert!(
        !session_b.runtime().dialogue_open(),
        "contrast control: Speak-confirmed CONTINUE trips #537 accept_blocked"
    );

    // 3. NewGame when a save EXISTS (TitleWindow::SaveOptions): TitleDriver
    //    presses Down to row 1 (START) and starts a new game (not CONTINUE).
    let (assets, mut session, mut presenter, mut stepper) =
        sandbox_title_host(Some(npc_dir.path()));
    let mut seq = TapeSequencer::new(
        Tape {
            start: TapeStart::NewGame,
            pads: vec![0],
        },
        TapeReplayConfig::default(),
    )
    .unwrap();
    let mut saw_down = false;
    loop {
        let obs = stepper.tape_observation(Some(&session), &presenter);
        match seq.observe(obs).expect("NewGame with SaveOptions succeeds") {
            TapeAction::ApplyTitlePad(pad) => {
                if pad == Pad::new(Button::Down) {
                    saw_down = true;
                }
                let _ = stepper.step(&mut session, &mut presenter, &assets, pad);
            }
            TapeAction::Handoff {
                next: TapeNext::ApplyPad { pad, .. },
                ..
            } => {
                let _ = stepper.step(&mut session, &mut presenter, &assets, pad);
            }
            TapeAction::FrameConsumed {
                next: TapeNext::Freeze,
                ..
            }
            | TapeAction::Wait => {}
            TapeAction::Finish => break,
            other => panic!("unexpected action: {other:?}"),
        }
    }
    assert!(
        saw_down,
        "NewGame on SaveOptions must press Down to row 1 (START)"
    );
    assert_ne!(
        (
            session.runtime().state().cell().x,
            session.runtime().state().cell().y
        ),
        (8, 4),
        "NewGame must start fresh rather than loading slot 1 at (8,4)"
    );

    // 4. Save-start refusals: missing save and 1-bit corrupt save fail closed
    //    with SaveNotVisibleOnTitle; save only in slot 2 fails with WrongContinueSlot.
    for corrupt in [false, true] {
        let dir = psiv_testkit::scratch_dir(if corrupt {
            "tape-title-corrupt"
        } else {
            "tape-title-missing"
        });
        if corrupt {
            let mut bad = npc_save.clone();
            // The interleaved header occupies two physical bytes per byte.
            // Verify the exact failure before exercising the title driver.
            bad[RETAIL_HEADER_PHYSICAL_BYTES + 1] ^= 1;
            assert!(matches!(
                RetailSlot::from_bytes(&bad, 0),
                Err(SaveError::ChecksumMismatch { slot: 0, .. })
            ));
            std::fs::write(dir.join("slot_1.sram"), &bad).unwrap();
        }
        let (assets, mut session, mut presenter, mut stepper) =
            sandbox_title_host(Some(dir.path()));
        let mut latch = ActionLatchSource::default();
        let err = run_replay(
            Tape::new(TapeStart::Save {
                hash: fnv1a64(&npc_save),
            }),
            TapeReplayConfig::default(),
            &assets,
            &mut session,
            &mut presenter,
            &mut stepper,
            &mut latch,
        )
        .expect_err("missing/corrupt save must fail at title");
        assert_eq!(err, TapeSequenceError::SaveNotVisibleOnTitle);
    }

    let slot2_only = psiv_testkit::scratch_dir("tape-title-slot2-only");
    let slot2_bytes = sandbox_save_bytes_at(1, 5, 5);
    std::fs::write(slot2_only.join("slot_2.sram"), &slot2_bytes).unwrap();
    let (assets, mut session, mut presenter, mut stepper) =
        sandbox_title_host(Some(slot2_only.path()));
    let mut latch = ActionLatchSource::default();
    let err = run_replay(
        Tape::new(TapeStart::Save {
            hash: fnv1a64(&slot2_bytes),
        }),
        TapeReplayConfig::default(),
        &assets,
        &mut session,
        &mut presenter,
        &mut stepper,
        &mut latch,
    )
    .expect_err("isolated slot-1 CONTINUE must refuse slot-2-only cursor");
    assert_eq!(err, TapeSequenceError::WrongContinueSlot { cursor: 1 });

    // 5. TitleDriver::ContinueSlot(1) steps cursor 0 -> 1 when both slots exist.
    let both_slots = psiv_testkit::scratch_dir("tape-title-slot2-probe");
    std::fs::write(both_slots.join("slot_1.sram"), &npc_save).unwrap();
    std::fs::write(both_slots.join("slot_2.sram"), &slot2_bytes).unwrap();
    let (assets, mut session, mut presenter, mut stepper) =
        sandbox_title_host(Some(both_slots.path()));
    let mut probe_driver = TitleDriver::new(TitleGoal::continue_slot(1).expect("slot 1 valid"));
    for _ in 0..40 {
        let Some(view) = session.title() else {
            break;
        };
        let pad = probe_driver
            .next_pad(view.into())
            .expect("probe title drives to slot 2");
        let _ = stepper.step(&mut session, &mut presenter, &assets, pad);
    }
    assert!(session.title().is_none(), "probe must enter slot 2");
    assert_eq!(
        (
            session.runtime().state().cell().x,
            session.runtime().state().cell().y
        ),
        (5, 5),
        "ContinueSlot(1) must load slot 2's location"
    );

    // 6. Title reappearing mid-tape fails closed and latches AlreadyFailed.
    let (assets, mut session, mut presenter, mut stepper) = sandbox_title_host(None);
    let mut seq = TapeSequencer::new(
        Tape {
            start: TapeStart::NewGame,
            pads: vec![0, 0, 0],
        },
        TapeReplayConfig::default(),
    )
    .unwrap();
    loop {
        let obs = stepper.tape_observation(Some(&session), &presenter);
        match seq.observe(obs).unwrap() {
            TapeAction::ApplyTitlePad(pad) => {
                let _ = stepper.step(&mut session, &mut presenter, &assets, pad);
            }
            TapeAction::Handoff {
                next: TapeNext::ApplyPad { pad, .. },
                ..
            } => {
                let _ = stepper.step(&mut session, &mut presenter, &assets, pad);
                break;
            }
            other => panic!("unexpected: {other:?}"),
        }
    }
    session.start_title();
    assert!(
        presenter
            .take_down_for_title_for_session(&session)
            .title_restored
    );
    let obs = stepper.tape_observation(Some(&session), &presenter);
    assert!(matches!(
        seq.observe(obs),
        Err(TapeSequenceError::TitleReappeared { .. })
    ));
    assert_eq!(seq.observe(obs), Err(TapeSequenceError::AlreadyFailed));
}

#[test]
fn repeat_held_pad_moves_leader_and_catches_dropped_hold() {
    let mut pads = vec![Button::Right.bit(); 16];
    pads.extend([Button::Speak.bit(), Button::Speak.bit()]);
    let tape = Tape {
        start: TapeStart::NewGame,
        pads,
    };

    let (assets, mut session, mut presenter, mut stepper) = sandbox_title_host(None);
    let mut latch = ActionLatchSource::default();
    let mut start_cell = None;
    let mut seq = TapeSequencer::new(tape.clone(), TapeReplayConfig::default()).unwrap();
    let mut frozen = false;
    loop {
        let obs = stepper.tape_observation(Some(&session), &presenter);
        match seq.observe(obs).expect("repeat held pad succeeds") {
            TapeAction::ApplyTitlePad(pad) => {
                latch.apply_pad(pad);
                let live = latch.read_pad();
                let _ = stepper.step(&mut session, &mut presenter, &assets, live);
            }
            TapeAction::Handoff {
                next: TapeNext::ApplyPad { pad, .. },
                ..
            } => {
                start_cell = Some(session.runtime().state().cell());
                latch.apply_pad(pad);
                let live = latch.read_pad();
                let _ = stepper.step(&mut session, &mut presenter, &assets, live);
            }
            TapeAction::FrameConsumed {
                consumed,
                actual_pad,
                next,
                ..
            } => {
                let expected = if consumed <= 16 {
                    Pad::new(Button::Right)
                } else {
                    Pad::new(Button::Speak)
                };
                assert_eq!(actual_pad, expected, "frame {consumed}");
                match next {
                    TapeNext::ApplyPad { pad, .. } => {
                        latch.apply_pad(pad);
                        let live = latch.read_pad();
                        let _ = stepper.step(&mut session, &mut presenter, &assets, live);
                    }
                    TapeNext::Freeze => frozen = true,
                }
            }
            TapeAction::Wait => {
                assert!(frozen);
            }
            TapeAction::Finish => break,
            other => panic!("unexpected: {other:?}"),
        }
    }
    let start_cell = start_cell.expect("captured start cell");
    assert!(
        session.runtime().state().cell().x > start_cell.x,
        "16 held Right frames must move leader east from {start_cell:?} to {:?}",
        session.runtime().state().cell()
    );

    // Negative control: an edge-only input source that clears held state after
    // one frame fails immediately on byte 1 (the second consecutive Right).
    let (assets, mut session, mut presenter, mut stepper) = sandbox_title_host(None);
    let mut broken = BrokenOneShotSource::default();
    let mut seq = TapeSequencer::new(tape, TapeReplayConfig::default()).unwrap();
    let mut last_applied = None;
    let err = loop {
        let obs = stepper.tape_observation(Some(&session), &presenter);
        match seq.observe(obs) {
            Ok(TapeAction::ApplyTitlePad(pad)) => {
                broken.apply_pad(pad);
                let live = broken.read_pad();
                let _ = stepper.step(&mut session, &mut presenter, &assets, live);
            }
            Ok(TapeAction::Handoff {
                next: TapeNext::ApplyPad { pad, .. },
                ..
            }) => {
                broken.apply_pad(pad);
                last_applied = Some(pad);
                let live = broken.read_pad();
                let _ = stepper.step(&mut session, &mut presenter, &assets, live);
            }
            Ok(TapeAction::FrameConsumed {
                next: TapeNext::ApplyPad { pad, .. },
                ..
            }) => {
                if last_applied != Some(pad) {
                    broken.apply_pad(pad);
                    last_applied = Some(pad);
                }
                let live = broken.read_pad();
                let _ = stepper.step(&mut session, &mut presenter, &assets, live);
            }
            Err(error) => break error,
            Ok(other) => panic!("expected PadMismatch, got {other:?}"),
        }
    };
    assert_eq!(
        err,
        TapeSequenceError::PadMismatch {
            index: 1,
            expected: Pad::new(Button::Right),
            actual: Some(Pad::NEUTRAL),
        }
    );
}

#[test]
fn two_input_sources_action_latch_and_edge_stream_produce_identical_replay() {
    // 1. Lossless 256-byte Pad bijection on both sources, including opposing
    //    d-pad pairs (Up|Down = 0x03, Left|Right = 0x0C) and all bits (0xFF).
    let mut latch = ActionLatchSource::default();
    let mut edges = EdgeEventSource::default();
    for byte in 0u8..=u8::MAX {
        let pad = Pad::from_bits(byte);
        latch.apply_pad(pad);
        edges.apply_pad(pad);
        assert_eq!(latch.read_pad(), pad, "action latch byte {byte:#04x}");
        assert_eq!(edges.read_pad(), pad, "edge stream byte {byte:#04x}");
    }

    // 2. Multi-phase tape: immediate Speak on frame 0, 8x repeat held Right,
    //    opposing Up|Down, neutral, then ordinary camp SAVE into slot 0.
    let mut pads = vec![Button::Speak.bit()];
    pads.extend([Button::Right.bit(); 8]);
    pads.push(Pad::of(&[Button::Up, Button::Down]).bits());
    pads.push(0);
    pads.extend(ordinary_camp_save_slot0_pads());
    let tape = Tape {
        start: TapeStart::NewGame,
        pads,
    };

    let dir_a = psiv_testkit::scratch_dir("tape-source-latch");
    let (assets_a, mut session_a, mut presenter_a, mut stepper_a) =
        sandbox_title_host(Some(dir_a.path()));
    let mut source_a = ActionLatchSource::default();
    let summary_a = run_replay(
        tape.clone(),
        TapeReplayConfig {
            require_save_slot: Some(0),
            ..TapeReplayConfig::default()
        },
        &assets_a,
        &mut session_a,
        &mut presenter_a,
        &mut stepper_a,
        &mut source_a,
    )
    .expect("action-latch replay succeeds");

    let dir_b = psiv_testkit::scratch_dir("tape-source-edges");
    let (assets_b, mut session_b, mut presenter_b, mut stepper_b) =
        sandbox_title_host(Some(dir_b.path()));
    let mut source_b = EdgeEventSource::default();
    let mut seq_b = TapeSequencer::new(
        tape,
        TapeReplayConfig {
            require_save_slot: Some(0),
            ..TapeReplayConfig::default()
        },
    )
    .unwrap();
    let mut frozen = false;
    let mut repeat_right_edges = 0usize;
    loop {
        let obs = stepper_b.tape_observation(Some(&session_b), &presenter_b);
        match seq_b.observe(obs).expect("edge-stream replay succeeds") {
            TapeAction::ApplyTitlePad(pad) => {
                source_b.apply_pad(pad);
                let live = source_b.read_pad();
                let _ = stepper_b.step(&mut session_b, &mut presenter_b, &assets_b, live);
            }
            TapeAction::Handoff {
                next: TapeNext::ApplyPad { pad, .. },
                ..
            } => {
                source_b.apply_pad(pad);
                let live = source_b.read_pad();
                let _ = stepper_b.step(&mut session_b, &mut presenter_b, &assets_b, live);
            }
            TapeAction::FrameConsumed {
                consumed,
                next: TapeNext::ApplyPad { index, pad, .. },
                ..
            } => {
                let edges_before = source_b.edges_emitted();
                source_b.apply_pad(pad);
                if (2..=8).contains(&index) {
                    repeat_right_edges += source_b.edges_emitted() - edges_before;
                }
                let live = source_b.read_pad();
                let _ = stepper_b.step(&mut session_b, &mut presenter_b, &assets_b, live);
                assert_eq!(stepper_b.tape_counters().gameplay_frames(), consumed + 1);
            }
            TapeAction::FrameConsumed {
                next: TapeNext::Freeze,
                ..
            } => {
                frozen = true;
                source_b.apply_pad(Pad::NEUTRAL);
            }
            TapeAction::Wait => assert!(frozen),
            TapeAction::Finish => break,
            other => panic!("unexpected: {other:?}"),
        }
    }
    let summary_b = seq_b.summary();

    assert_eq!(
        repeat_right_edges, 0,
        "edge-event source must emit zero key edges across repeat held Right frames"
    );
    assert_eq!(summary_a, summary_b);
    assert_eq!(
        session_a.runtime().state().cell(),
        session_b.runtime().state().cell()
    );
    assert_eq!(
        session_a.runtime().slot_bytes(0).unwrap(),
        session_b.runtime().slot_bytes(0).unwrap(),
        "both input sources must produce byte-for-byte identical runtime slot state"
    );
    assert_eq!(
        std::fs::read(dir_a.join("slot_1.sram")).unwrap(),
        std::fs::read(dir_b.join("slot_1.sram")).unwrap(),
        "both input sources must write byte-for-byte identical slot_1.sram"
    );

    assert!(!selectors_from(&[], &[]).retail_pace_enabled());
}
