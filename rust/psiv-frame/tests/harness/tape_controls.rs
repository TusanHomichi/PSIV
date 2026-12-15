//! Discriminating zero-private-input negative controls and boundary checks
//! for [`psiv_frame::harness`] tape sequencing: wrong/missing/doubled steps,
//! fixture non-counting, ordinary camp `SAVE` acks, and stop/freeze/paused
//! invariance.

use super::tape::{
    ActionLatchSource, ordinary_camp_save_slot0_pads, run_replay, sandbox_title_host,
};

use psiv_frame::battle::setup::BattleSetup;
use psiv_frame::harness::{
    TapeAction, TapeBoundaryCounters, TapeConfigError, TapeNext, TapeObservation, TapeReplayConfig,
    TapeSequenceError, TapeSequencer, TapeSessionState, TitleDriver, TitleGoal,
};
use psiv_runtime::tape::{Tape, TapeStart, fnv1a64};
use psiv_runtime::{BattleStart, BattleView, Button, CampPage, EnemyStatus, Pad, PartyStatus};

#[test]
fn wrong_missing_doubled_steps_and_fixture_non_counting() {
    let tape = Tape {
        start: TapeStart::NewGame,
        pads: vec![
            Button::Right.bit(),
            Button::Down.bit(),
            Button::Left.bit(),
            Button::Up.bit(),
        ],
    };

    // 1. drop_pad_at negative control replaces injected pad with neutral and
    //    trips immediate PadMismatch while recording dropped_pad_at in summary.
    let (assets, mut session, mut presenter, mut stepper) = sandbox_title_host(None);
    let mut seq = TapeSequencer::new(
        tape.clone(),
        TapeReplayConfig {
            drop_pad_at: Some(2),
            ..TapeReplayConfig::default()
        },
    )
    .unwrap();
    let err = loop {
        let obs = stepper.tape_observation(Some(&session), &presenter);
        match seq.observe(obs) {
            Ok(TapeAction::ApplyTitlePad(pad)) => {
                let _ = stepper.step(&mut session, &mut presenter, &assets, pad);
            }
            Ok(TapeAction::Handoff {
                next: TapeNext::ApplyPad { pad, dropped, .. },
                ..
            }) => {
                assert!(!dropped);
                let _ = stepper.step(&mut session, &mut presenter, &assets, pad);
            }
            Ok(TapeAction::FrameConsumed {
                consumed,
                next:
                    TapeNext::ApplyPad {
                        index,
                        pad,
                        dropped,
                    },
                ..
            }) => {
                if index == 2 {
                    assert!(dropped);
                    assert_eq!(pad, Pad::NEUTRAL);
                    assert_eq!(consumed, 2);
                    // An earlier checkpoint can still refuse the replay before
                    // the host applies this input.
                    assert_eq!(seq.summary().dropped_pad_at, None);
                }
                let _ = stepper.step(&mut session, &mut presenter, &assets, pad);
            }
            Err(error) => break error,
            Ok(other) => panic!("unexpected: {other:?}"),
        }
    };
    assert_eq!(
        err,
        TapeSequenceError::PadMismatch {
            index: 2,
            expected: Pad::new(Button::Left),
            actual: Some(Pad::NEUTRAL),
        }
    );
    assert_eq!(seq.summary().dropped_pad_at, Some(2));
    assert_eq!(seq.summary().frames_consumed, 2);

    // 2. Wrong pad directly injected (Up instead of Down on byte 1).
    let (assets, mut session, mut presenter, mut stepper) = sandbox_title_host(None);
    let mut seq = TapeSequencer::new(tape.clone(), TapeReplayConfig::default()).unwrap();
    let err = loop {
        let obs = stepper.tape_observation(Some(&session), &presenter);
        match seq.observe(obs) {
            Ok(TapeAction::ApplyTitlePad(pad)) => {
                let _ = stepper.step(&mut session, &mut presenter, &assets, pad);
            }
            Ok(TapeAction::Handoff {
                next: TapeNext::ApplyPad { pad, .. },
                ..
            }) => {
                let _ = stepper.step(&mut session, &mut presenter, &assets, pad);
            }
            Ok(TapeAction::FrameConsumed { consumed: 1, .. }) => {
                let _ = stepper.step(&mut session, &mut presenter, &assets, Pad::new(Button::Up));
            }
            Err(error) => break error,
            Ok(other) => panic!("unexpected: {other:?}"),
        }
    };
    assert_eq!(
        err,
        TapeSequenceError::PadMismatch {
            index: 1,
            expected: Pad::new(Button::Down),
            actual: Some(Pad::new(Button::Up)),
        }
    );

    // 3. Pre-step Wait (same obs before stepping) succeeds, then doubled step
    //    (two stepper.step calls before observe) fails with GameplayBoundaryJump.
    let (assets, mut session, mut presenter, mut stepper) = sandbox_title_host(None);
    let mut seq = TapeSequencer::new(tape.clone(), TapeReplayConfig::default()).unwrap();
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
                assert_eq!(seq.observe(obs), Ok(TapeAction::Wait));
                let _ = stepper.step(&mut session, &mut presenter, &assets, pad);
                let _ = stepper.step(&mut session, &mut presenter, &assets, pad);
                break;
            }
            other => panic!("unexpected: {other:?}"),
        }
    }
    let doubled_obs = stepper.tape_observation(Some(&session), &presenter);
    assert_eq!(doubled_obs.gameplay_frames, 2);
    assert_eq!(
        seq.observe(doubled_obs),
        Err(TapeSequenceError::GameplayBoundaryJump {
            consumed: 0,
            observed: 2,
            expected_frames: 4,
        })
    );

    // 4. Static BattleDriver::Fixture increments presenter.tick() WITHOUT
    //    incrementing TapeBoundaryCounters, and sequencer rejects the missing
    //    gameplay step with ShellTickWithoutGameplayStep.
    let (assets, mut session, mut presenter, mut stepper) = sandbox_title_host(None);
    let mut seq = TapeSequencer::new(tape.clone(), TapeReplayConfig::default()).unwrap();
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
    let obs1 = stepper.tape_observation(Some(&session), &presenter);
    assert!(matches!(
        seq.observe(obs1),
        Ok(TapeAction::FrameConsumed { consumed: 1, .. })
    ));
    let before_counters = stepper.tape_counters();
    let setup = BattleSetup::from_start(
        session.battle_files().expect("sandbox battle files"),
        session.runtime(),
        BattleStart::Encounter(0),
    )
    .expect("sandbox formation 0");
    let party = setup
        .party
        .iter()
        .map(|m| PartyStatus {
            fighter: m.fighter_id,
            name: m.name.as_str().into(),
            hp: m.hp,
            max_hp: m.hp,
            tp: m.tp,
            status: 0,
        })
        .collect();
    let enemies = setup
        .enemies
        .iter()
        .map(|e| EnemyStatus {
            fighter: e.fighter_id,
            name: e.name.as_str().into(),
            visible: true,
            enemy_id: e.enemy_id,
            position: None,
        })
        .collect();
    let _ = presenter
        .begin_battle_fixture(
            &assets,
            Some(&session),
            &setup,
            BattleView::command_idle(party, enemies),
        )
        .expect("static fixture installs");
    let fixture_out = stepper.step(
        &mut session,
        &mut presenter,
        &assets,
        Pad::new(Button::Down),
    );
    assert_eq!(fixture_out.pad, None);
    assert_eq!(
        stepper.tape_counters(),
        before_counters,
        "BattleDriver::Fixture must never increment TapeBoundaryCounters"
    );
    let after_fixture = stepper.tape_observation(Some(&session), &presenter);
    assert_eq!(
        seq.observe(after_fixture),
        Err(TapeSequenceError::ShellTickWithoutGameplayStep {
            consumed: 1,
            expected_shell_tick: obs1.shell_tick,
            observed_shell_tick: obs1.shell_tick + 1,
        })
    );

    // 5. Boundary clock checks: gameplay before first pad, first-frame shell
    //    tick gap, and mid-tape shell tick skip.
    let mut seq_pre = TapeSequencer::new(tape.clone(), TapeReplayConfig::default()).unwrap();
    assert_eq!(
        seq_pre.observe(TapeObservation {
            session_stamp: Some(session.state_stamp()),
            gameplay_frames: 1,
            last_pad: Some(Pad::NEUTRAL),
            camp_save_writes: [0; 3],
            session: TapeSessionState::Gameplay,
            shell_tick: 10,
        }),
        Err(TapeSequenceError::GameplayBeforeFirstPad { observed: 1 })
    );

    let mut seq_gap = TapeSequencer::new(tape.clone(), TapeReplayConfig::default()).unwrap();
    assert!(matches!(
        seq_gap.observe(TapeObservation {
            session_stamp: Some(session.state_stamp()),
            gameplay_frames: 0,
            last_pad: None,
            camp_save_writes: [0; 3],
            session: TapeSessionState::Gameplay,
            shell_tick: 10,
        }),
        Ok(TapeAction::Handoff { shell_tick: 10, .. })
    ));
    assert_eq!(
        seq_gap.observe(TapeObservation {
            session_stamp: Some(session.state_stamp()),
            gameplay_frames: 1,
            last_pad: Some(Pad::new(Button::Right)),
            camp_save_writes: [0; 3],
            session: TapeSessionState::Gameplay,
            shell_tick: 12,
        }),
        Err(TapeSequenceError::FirstFrameShellTickGap {
            handoff_tick: 10,
            first_tick: 12,
        })
    );

    let mut seq_mid = TapeSequencer::new(tape, TapeReplayConfig::default()).unwrap();
    let _ = seq_mid.observe(TapeObservation {
        session_stamp: Some(session.state_stamp()),
        gameplay_frames: 0,
        last_pad: None,
        camp_save_writes: [0; 3],
        session: TapeSessionState::Gameplay,
        shell_tick: 10,
    });
    let _ = seq_mid
        .observe(TapeObservation {
            session_stamp: Some(session.state_stamp()),
            gameplay_frames: 1,
            last_pad: Some(Pad::new(Button::Right)),
            camp_save_writes: [0; 3],
            session: TapeSessionState::Gameplay,
            shell_tick: 11,
        })
        .unwrap();
    assert_eq!(
        seq_mid.observe(TapeObservation {
            session_stamp: Some(session.state_stamp()),
            gameplay_frames: 2,
            last_pad: Some(Pad::new(Button::Down)),
            camp_save_writes: [0; 3],
            session: TapeSessionState::Gameplay,
            shell_tick: 13,
        }),
        Err(TapeSequenceError::ShellTickStepMismatch {
            consumed: 2,
            expected_shell_tick: 12,
            observed_shell_tick: 13,
        })
    );
}

#[test]
fn ordinary_camp_save_ack_title_reset_and_unacked_save_refusal() {
    let save_dir = psiv_testkit::scratch_dir("tape-save-ack");
    let (assets, mut session, mut presenter, mut stepper) =
        sandbox_title_host(Some(save_dir.path()));
    let pads = ordinary_camp_save_slot0_pads();
    let expected_len = pads.len() as u64;
    let mut latch = ActionLatchSource::default();
    let summary = run_replay(
        Tape {
            start: TapeStart::NewGame,
            pads,
        },
        TapeReplayConfig {
            require_save_slot: Some(0),
            ..TapeReplayConfig::default()
        },
        &assets,
        &mut session,
        &mut presenter,
        &mut stepper,
        &mut latch,
    )
    .expect("ordinary camp SAVE into slot 0 satisfies require_save_slot");

    assert_eq!(summary.frames_consumed, expected_len);
    assert_eq!(summary.camp_save_acks, Some([1, 0, 0]));
    assert_eq!(stepper.tape_counters().camp_save_writes(), [1, 0, 0]);
    assert_eq!(
        session.camp_view().map(|v| v.page),
        Some(CampPage::SaveResult)
    );
    let saved_bytes = std::fs::read(save_dir.join("slot_1.sram")).expect("slot_1.sram written");
    assert_eq!(
        session.runtime().slot_bytes(0).expect("slot 0 snapshot"),
        saved_bytes
    );

    // Returning to title and starting a new game resets TapeBoundaryCounters
    // on the title_entered frame (matching RSS bracket probe handoff).
    session.start_title();
    let _ = presenter.take_down_for_title_for_session(&session);
    assert_eq!(
        stepper.tape_counters().gameplay_frames(),
        expected_len,
        "returning to title does not clear counters before title_entered"
    );
    let mut reset_driver = TitleDriver::new(TitleGoal::NewGame);
    while session.title().is_some() {
        let view = session.title().unwrap();
        let pad = reset_driver.next_pad(view.into()).unwrap();
        let _ = stepper.step(&mut session, &mut presenter, &assets, pad);
    }
    assert_eq!(
        stepper.tape_counters(),
        TapeBoundaryCounters::new(),
        "title_entered must reset gameplay_frames, last_pad, and camp_save_writes"
    );

    // Fresh process CONTINUE over the written save: copied/pre-existing
    // slot_1.sram NEVER increments camp_save_writes!
    let continue_tape = Tape::new(TapeStart::Save {
        hash: fnv1a64(&saved_bytes),
    });
    let (assets_c, mut session_c, mut presenter_c, mut stepper_c) =
        sandbox_title_host(Some(save_dir.path()));
    let mut latch_c = ActionLatchSource::default();
    let ok_summary = run_replay(
        continue_tape.clone(),
        TapeReplayConfig::default(),
        &assets_c,
        &mut session_c,
        &mut presenter_c,
        &mut stepper_c,
        &mut latch_c,
    )
    .expect("0-frame CONTINUE passes without require_save_slot");
    assert_eq!(ok_summary.frames_consumed, 0);
    assert_eq!(ok_summary.camp_save_acks, Some([0, 0, 0]));
    assert_eq!(
        session_c.runtime().slot_bytes(0).expect("re-encoded slot"),
        saved_bytes
    );

    // Negative control: same pre-existing slot_1.sram with require_save_slot=0
    // MUST fail with MissingSaveAck while preserving camp_save_acks = [0, 0, 0].
    let (assets_n, mut session_n, mut presenter_n, mut stepper_n) =
        sandbox_title_host(Some(save_dir.path()));
    let mut seq = TapeSequencer::new(
        continue_tape,
        TapeReplayConfig {
            require_save_slot: Some(0),
            ..TapeReplayConfig::default()
        },
    )
    .unwrap();
    let mut frozen = false;
    let err = loop {
        let obs = stepper_n.tape_observation(Some(&session_n), &presenter_n);
        match seq.observe(obs) {
            Ok(TapeAction::ApplyTitlePad(pad)) => {
                let _ = stepper_n.step(&mut session_n, &mut presenter_n, &assets_n, pad);
            }
            Ok(TapeAction::Handoff {
                next: TapeNext::Freeze,
                ..
            }) => {
                frozen = true;
            }
            Ok(TapeAction::Wait) => assert!(frozen),
            Err(error) => break error,
            Ok(other) => panic!("unexpected: {other:?}"),
        }
    };
    assert_eq!(err, TapeSequenceError::MissingSaveAck { slot: 0 });
    assert_eq!(seq.summary().camp_save_acks, Some([0, 0, 0]));
}

#[test]
fn stop_at_zero_frame_freeze_leakage_and_paused_observation() {
    let tape = Tape {
        start: TapeStart::NewGame,
        pads: vec![0x01, 0x02, 0x04, 0x08, 0x10, 0x20, 0x40, 0x80, 0x00, 0x08],
    };

    // 1. Pre-execution config refusals.
    assert_eq!(
        TapeSequencer::new(
            tape.clone(),
            TapeReplayConfig {
                stop_at: Some(0),
                ..TapeReplayConfig::default()
            }
        )
        .unwrap_err(),
        TapeConfigError::InvalidStopAt {
            stop_at: 0,
            declared_frames: 10,
        }
    );
    assert_eq!(
        TapeSequencer::new(
            tape.clone(),
            TapeReplayConfig {
                stop_at: Some(11),
                ..TapeReplayConfig::default()
            }
        )
        .unwrap_err(),
        TapeConfigError::InvalidStopAt {
            stop_at: 11,
            declared_frames: 10,
        }
    );
    assert_eq!(
        TapeSequencer::new(
            tape.clone(),
            TapeReplayConfig {
                require_save_slot: Some(3),
                ..TapeReplayConfig::default()
            }
        )
        .unwrap_err(),
        TapeConfigError::InvalidRequiredSaveSlot { slot: 3 }
    );
    assert_eq!(
        TapeSequencer::new(
            tape.clone(),
            TapeReplayConfig {
                post_stop_checks: 0,
                ..TapeReplayConfig::default()
            }
        )
        .unwrap_err(),
        TapeConfigError::ZeroPostStopChecks
    );

    // 2. Prefix stop_at=4 with paused-observation checks at frame 2 and frame 4,
    //    then exact 2-tick freeze verification and AlreadyFinished latch.
    let (assets, mut session, mut presenter, mut stepper) = sandbox_title_host(None);
    let mut seq = TapeSequencer::new(
        tape.clone(),
        TapeReplayConfig {
            stop_at: Some(4),
            ..TapeReplayConfig::default()
        },
    )
    .unwrap();
    let mut freeze_waits = 0u64;
    loop {
        let obs = stepper.tape_observation(Some(&session), &presenter);
        match seq.observe(obs).expect("prefix replay succeeds") {
            TapeAction::ApplyTitlePad(pad) => {
                let _ = stepper.step(&mut session, &mut presenter, &assets, pad);
            }
            TapeAction::Handoff {
                next: TapeNext::ApplyPad { pad, .. },
                ..
            } => {
                let _ = stepper.step(&mut session, &mut presenter, &assets, pad);
            }
            TapeAction::FrameConsumed { consumed, next, .. } => {
                if consumed == 2 || consumed == 4 {
                    let paused_obs = stepper.tape_observation(Some(&session), &presenter);
                    assert_eq!(seq.verify_paused(paused_obs), Ok(()));
                }
                match next {
                    TapeNext::ApplyPad { pad, .. } => {
                        let _ = stepper.step(&mut session, &mut presenter, &assets, pad);
                    }
                    TapeNext::Freeze => assert_eq!(consumed, 4),
                }
            }
            TapeAction::Wait => freeze_waits += 1,
            TapeAction::Finish => break,
            other => panic!("unexpected: {other:?}"),
        }
    }
    assert_eq!(freeze_waits, 1, "check 1 waits, check 2 finishes");
    let summary = seq.summary();
    assert_eq!(summary.frames_declared, 10);
    assert_eq!(summary.frames_limit, Some(4));
    assert_eq!(summary.frames_consumed, 4);
    assert_eq!(summary.first_pad, Some(Pad::from_bits(0x01)));
    assert_eq!(summary.last_pad, Some(Pad::from_bits(0x08)));
    assert_eq!(summary.post_stop_callbacks_checked, Some(2));
    assert_eq!(summary.post_stop_session_frames, Some(4));
    assert_eq!(
        summary.stop_shell_tick,
        summary.title_handoff_shell_tick.map(|t| t + 4)
    );
    assert!(seq.is_finished());
    let after = stepper.tape_observation(Some(&session), &presenter);
    assert_eq!(seq.observe(after), Err(TapeSequenceError::AlreadyFinished));

    // 3. Negative control: post-stop N+1 gameplay step leakage during freeze.
    let (assets, mut session, mut presenter, mut stepper) = sandbox_title_host(None);
    let mut seq = TapeSequencer::new(
        tape.clone(),
        TapeReplayConfig {
            stop_at: Some(2),
            ..TapeReplayConfig::default()
        },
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
            }
            | TapeAction::FrameConsumed {
                next: TapeNext::ApplyPad { pad, .. },
                ..
            } => {
                let _ = stepper.step(&mut session, &mut presenter, &assets, pad);
            }
            TapeAction::FrameConsumed {
                next: TapeNext::Freeze,
                ..
            } => break,
            other => panic!("unexpected: {other:?}"),
        }
    }
    let freeze_obs = stepper.tape_observation(Some(&session), &presenter);
    assert_eq!(seq.observe(freeze_obs), Ok(TapeAction::Wait));
    let _ = stepper.step(&mut session, &mut presenter, &assets, Pad::NEUTRAL);
    let leaked_obs = stepper.tape_observation(Some(&session), &presenter);
    assert_eq!(
        seq.observe(leaked_obs),
        Err(TapeSequenceError::GameplayAdvancedAfterStop {
            expected_frames: 2,
            observed_frames: 3,
            expected_shell_tick: freeze_obs.shell_tick,
            observed_shell_tick: freeze_obs.shell_tick + 1,
        })
    );

    // 4. Negative control: shell-tick-only advance while frozen fails too.
    let mut seq_shell =
        TapeSequencer::new(Tape::new(TapeStart::NewGame), TapeReplayConfig::default()).unwrap();
    assert_eq!(
        seq_shell.observe(TapeObservation {
            session_stamp: Some(session.state_stamp()),
            gameplay_frames: 0,
            last_pad: None,
            camp_save_writes: [0; 3],
            session: TapeSessionState::Gameplay,
            shell_tick: 7,
        }),
        Ok(TapeAction::Handoff {
            shell_tick: 7,
            next: TapeNext::Freeze,
        })
    );
    assert_eq!(
        seq_shell.observe(TapeObservation {
            session_stamp: Some(session.state_stamp()),
            gameplay_frames: 0,
            last_pad: None,
            camp_save_writes: [0; 3],
            session: TapeSessionState::Gameplay,
            shell_tick: 8,
        }),
        Err(TapeSequenceError::GameplayAdvancedAfterStop {
            expected_frames: 0,
            observed_frames: 0,
            expected_shell_tick: 7,
            observed_shell_tick: 8,
        })
    );

    // 5. Negative control: stepping while paused fails verify_paused.
    let (assets, mut session, mut presenter, mut stepper) = sandbox_title_host(None);
    let mut seq_pause = TapeSequencer::new(tape, TapeReplayConfig::default()).unwrap();
    loop {
        let obs = stepper.tape_observation(Some(&session), &presenter);
        match seq_pause.observe(obs).unwrap() {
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
    let obs1 = stepper.tape_observation(Some(&session), &presenter);
    assert!(matches!(
        seq_pause.observe(obs1),
        Ok(TapeAction::FrameConsumed { consumed: 1, .. })
    ));
    let _ = stepper.step(&mut session, &mut presenter, &assets, Pad::NEUTRAL);
    let leaked_pause = stepper.tape_observation(Some(&session), &presenter);
    assert_eq!(
        seq_pause.verify_paused(leaked_pause),
        Err(TapeSequenceError::SessionAdvancedWhilePaused {
            consumed: 1,
            observed: 2,
            expected_shell_tick: obs1.shell_tick,
            observed_shell_tick: obs1.shell_tick + 1,
        })
    );
}

#[test]
fn drop_index_must_name_a_consumed_pad_even_on_a_prefix() {
    for (count, stop_at, drop_pad_at) in [
        (0, None, 0),
        (3, None, 3),
        (3, Some(1), 1),
        (3, Some(2), u64::MAX),
    ] {
        let tape = Tape {
            start: TapeStart::NewGame,
            pads: vec![1; count],
        };
        let config = TapeReplayConfig {
            stop_at,
            drop_pad_at: Some(drop_pad_at),
            ..TapeReplayConfig::default()
        };
        assert!(
            TapeSequencer::new(tape, config).is_err(),
            "accepted unused negative control {drop_pad_at} on {count} frames, stop={stop_at:?}"
        );
    }
}

#[test]
fn unobserved_title_or_foreign_session_cannot_authorize_the_next_pad() {
    for foreign in [true, false] {
        let (assets, mut a, mut presenter, mut stepper) = sandbox_title_host(None);
        let (_, mut b, _, _) = sandbox_title_host(None);
        let mut seq = TapeSequencer::new(
            Tape {
                start: TapeStart::NewGame,
                pads: vec![Button::Right.bit()],
            },
            TapeReplayConfig::default(),
        )
        .unwrap();
        let initial = stepper.tape_observation(Some(&a), &presenter);
        assert!(matches!(
            seq.observe(initial),
            Ok(TapeAction::ApplyTitlePad(_))
        ));
        if foreign {
            let before = b.state_stamp();
            let step = stepper.step(&mut b, &mut presenter, &assets, Pad::NEUTRAL);
            assert_eq!(step.driver, psiv_frame::harness::StepDriver::Rejected);
            assert_eq!(b.state_stamp(), before);
        } else {
            let _lost = a.frame(Pad::NEUTRAL);
        }
        let obs = stepper.tape_observation(Some(if foreign { &b } else { &a }), &presenter);
        assert!(
            seq.observe(obs).is_err(),
            "accepted invalid observation {obs:?}"
        );
        assert_eq!(seq.observe(initial), Err(TapeSequenceError::AlreadyFailed));
        assert_eq!(stepper.tape_counters(), TapeBoundaryCounters::new());
    }
}

#[test]
fn tape_input_owns_the_front_door_and_debug_commands_cannot_drive_it() {
    use psiv_frame::harness::{HarnessStepper, ShotSchedule};
    let selectors = crate::selectors_from(
        &[
            ("PSIV_NATIVE_TAPE", "1"),
            ("PSIV_DEBUG_ROUTE", "1"),
            ("PSIV_DEBUG_CAMP", "1"),
            ("PSIV_DEBUG_TITLE_AUTOSTART", "1"),
            ("PSIV_DEBUG_AUTOCLOSE_SCENE", "1"),
            ("PSIV_DEBUG_RETAIL_PACE", "1"),
        ],
        &["--psiv-load-slot=1"],
    );
    assert!(!selectors.title_bypassed());
    assert!(!selectors.retail_pace_enabled());
    assert!(!selectors.scene_dialogue_autoclose());
    assert!(!selectors.title_autostart());
    assert!(selectors.camp_fixture().is_none());
    let pack = psiv_testkit::sandbox_pack();
    let (assets, mut session, mut presenter) = crate::sandbox_host_at(&pack, &selectors, None);
    let mut stepper = HarnessStepper::new(selectors, ShotSchedule::Unset);
    for _ in 0..31 {
        let step = stepper.step(&mut session, &mut presenter, &assets, Pad::NEUTRAL);
        assert_eq!(step.pad, Some(Pad::NEUTRAL));
        assert!(session.title().is_some());
        assert_eq!(stepper.tape_counters(), TapeBoundaryCounters::new());
    }
}

#[test]
fn frozen_replay_cannot_borrow_a_matching_hosts_save_acknowledgement() {
    let save_dir = psiv_testkit::scratch_dir("tape-foreign-ack");
    let (b_assets, mut b, mut b_presenter, mut b_stepper) =
        sandbox_title_host(Some(save_dir.path()));
    let pads = ordinary_camp_save_slot0_pads();
    let config = TapeReplayConfig {
        require_save_slot: Some(0),
        ..TapeReplayConfig::default()
    };
    run_replay(
        Tape {
            start: TapeStart::NewGame,
            pads: pads.clone(),
        },
        config,
        &b_assets,
        &mut b,
        &mut b_presenter,
        &mut b_stepper,
        &mut ActionLatchSource::default(),
    )
    .expect("independent ordinary SAVE");
    let b_obs = b_stepper.tape_observation(Some(&b), &b_presenter);
    assert_eq!(b_obs.camp_save_writes, [1, 0, 0]);

    for paused in [false, true] {
        let (assets, mut a, mut presenter, mut stepper) = sandbox_title_host(None);
        let mut seq = TapeSequencer::new(
            Tape {
                start: TapeStart::NewGame,
                pads: vec![0; pads.len()],
            },
            config,
        )
        .unwrap();
        for _ in 0..500 {
            let obs = stepper.tape_observation(Some(&a), &presenter);
            match seq.observe(obs).unwrap() {
                TapeAction::ApplyTitlePad(pad)
                | TapeAction::Handoff {
                    next: TapeNext::ApplyPad { pad, .. },
                    ..
                }
                | TapeAction::FrameConsumed {
                    next: TapeNext::ApplyPad { pad, .. },
                    ..
                } => {
                    let _ = stepper.step(&mut a, &mut presenter, &assets, pad);
                }
                TapeAction::FrameConsumed {
                    next: TapeNext::Freeze,
                    ..
                } => break,
                other => panic!("unexpected {other:?}"),
            }
        }
        let a_obs = stepper.tape_observation(Some(&a), &presenter);
        assert!(seq.is_frozen_or_terminal());
        assert_eq!(a_obs.shell_tick, b_obs.shell_tick);
        assert_eq!(a_obs.gameplay_frames, b_obs.gameplay_frames);
        assert_eq!(a_obs.last_pad, b_obs.last_pad);
        assert_eq!(a_obs.camp_save_writes, [0; 3]);
        seq.verify_paused(a_obs).unwrap();
        if paused {
            assert!(seq.verify_paused(b_obs).is_err());
        } else {
            assert!(seq.observe(b_obs).is_err());
        }
        assert_eq!(seq.observe(b_obs), Err(TapeSequenceError::AlreadyFailed));
        assert_eq!(seq.summary().camp_save_acks, None);
        let mixed = b_stepper.tape_observation(Some(&a), &presenter);
        assert_eq!(mixed.session, TapeSessionState::Unobserved);
    }
}

#[test]
fn a_fresh_stepper_cannot_hide_gameplay_before_handoff() {
    for (fresh, step_again) in [(true, false), (true, true), (false, true)] {
        let (assets, mut session, mut presenter, mut owner) = sandbox_title_host(None);
        let mut seq = TapeSequencer::new(
            Tape {
                start: TapeStart::NewGame,
                pads: vec![Button::Right.bit()],
            },
            TapeReplayConfig::default(),
        )
        .unwrap();
        while session.title().is_some() {
            let observation = owner.tape_observation(Some(&session), &presenter);
            let TapeAction::ApplyTitlePad(pad) = seq.observe(observation).unwrap() else {
                panic!("expected a title input");
            };
            let _ = owner.step(&mut session, &mut presenter, &assets, pad);
        }
        let handoff = owner.tape_observation(Some(&session), &presenter);
        assert_eq!(handoff.session, TapeSessionState::Gameplay);
        assert_eq!(handoff.gameplay_frames, 0);

        // The presenter is current, but the observer missed the first input.
        let mut observer = if fresh {
            Default::default()
        } else {
            owner.clone()
        };
        let _ = owner.step(&mut session, &mut presenter, &assets, Pad::NEUTRAL);
        if step_again {
            let _ = observer.step(&mut session, &mut presenter, &assets, Pad::NEUTRAL);
        }
        assert!(presenter.is_synced_with(&session));
        let lost = observer.tape_observation(Some(&session), &presenter);
        assert_eq!(seq.observe(lost), Err(TapeSequenceError::UnobservedSession));
        assert_eq!(seq.observe(handoff), Err(TapeSequenceError::AlreadyFailed));
    }
}

#[test]
fn identical_synchronized_title_hosts_cannot_take_over_one_anothers_replay() {
    let (_, a, a_presenter, a_stepper) = sandbox_title_host(None);
    let (_, b, b_presenter, b_stepper) = sandbox_title_host(None);
    let mut seq =
        TapeSequencer::new(Tape::new(TapeStart::NewGame), TapeReplayConfig::default()).unwrap();
    let first = a_stepper.tape_observation(Some(&a), &a_presenter);
    let other = b_stepper.tape_observation(Some(&b), &b_presenter);
    assert_eq!(first.session, other.session);
    assert_eq!(first.shell_tick, other.shell_tick);
    assert!(matches!(
        seq.observe(first),
        Ok(TapeAction::ApplyTitlePad(_))
    ));
    assert!(seq.observe(other).is_err());
    assert_eq!(seq.observe(first), Err(TapeSequenceError::AlreadyFailed));
}

#[test]
fn a_drop_must_actually_change_the_selected_input_and_preserve_the_tape_on_refusal() {
    let tape = Tape {
        start: TapeStart::NewGame,
        pads: vec![1, 0],
    };
    let config = TapeReplayConfig {
        drop_pad_at: Some(1),
        ..TapeReplayConfig::default()
    };
    let Err((retained, error)) = TapeSequencer::try_new(tape.clone(), config) else {
        panic!("dropping an already neutral pad leaves the control unchanged");
    };
    assert_eq!(retained, tape);
    assert!(error.to_string().contains("neutral"));
    TapeSequencer::new(
        retained,
        TapeReplayConfig {
            drop_pad_at: Some(0),
            ..config
        },
    )
    .unwrap();
}
