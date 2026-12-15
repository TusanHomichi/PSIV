use super::*;

#[test]
fn negative_bad_starts_config_and_checkpoint_bounds_refused_without_writes() {
    let pack = default_sandbox_pack();
    let root = create_temp_root("neg-preflight");

    let dummy_save = root.join("dummy.sram");
    fs::write(&dummy_save, b"not-a-matching-save").unwrap();
    let real_fnv = fnv1a64(b"not-a-matching-save");

    // 1. Save-start without source_save -> BadStart, scratch untouched.
    let s1 = root.join("scratch-1");
    assert!(matches!(
        run_tape_replay_simple(&TapeHostConfig {
            pack_dir: pack.clone(),
            isolation: TapeIsolation::FreshScratch(s1.clone()),
            tape: Tape::new(TapeStart::Save { hash: real_fnv }),
            replay: TapeReplayConfig::default(),
            source_save: None,
            checkpoint_frames: Vec::new(),
        }),
        Err(TapeHostError::BadStart(_))
    ));
    assert!(!s1.exists());

    // 2. NewGame with source_save -> BadStart, scratch untouched.
    let s2 = root.join("scratch-2");
    assert!(matches!(
        run_tape_replay_simple(&TapeHostConfig {
            pack_dir: pack.clone(),
            isolation: TapeIsolation::FreshScratch(s2.clone()),
            tape: Tape::new(TapeStart::NewGame),
            replay: TapeReplayConfig::default(),
            source_save: Some(dummy_save.clone()),
            checkpoint_frames: Vec::new(),
        }),
        Err(TapeHostError::BadStart(_))
    ));
    assert!(!s2.exists());

    // 3. Source save FNV-1a mismatch -> refused BEFORE creating scratch or copying into save_dir.
    let s3 = root.join("scratch-3");
    assert!(matches!(
        run_tape_replay_simple(&TapeHostConfig {
            pack_dir: pack.clone(),
            isolation: TapeIsolation::FreshScratch(s3.clone()),
            tape: Tape::new(TapeStart::Save { hash: real_fnv ^ 1 }),
            replay: TapeReplayConfig::default(),
            source_save: Some(dummy_save.clone()),
            checkpoint_frames: Vec::new(),
        }),
        Err(TapeHostError::SourceSaveHashMismatch { .. })
    ));
    assert!(!s3.exists());

    let empty_save_dir = root.join("empty-saves");
    fs::create_dir_all(&empty_save_dir).unwrap();
    set_dir_private_mode(&empty_save_dir).unwrap();
    assert!(matches!(
        run_tape_replay_simple(&TapeHostConfig {
            pack_dir: pack.clone(),
            isolation: TapeIsolation::ExistingEmptySaveDir(empty_save_dir.clone()),
            tape: Tape::new(TapeStart::Save { hash: real_fnv ^ 1 }),
            replay: TapeReplayConfig::default(),
            source_save: Some(dummy_save.clone()),
            checkpoint_frames: Vec::new(),
        }),
        Err(TapeHostError::SourceSaveHashMismatch { .. })
    ));
    assert!(
        fs::read_dir(&empty_save_dir).unwrap().next().is_none(),
        "save_dir must stay completely empty on FNV-1a mismatch"
    );

    // 4. Invalid TapeReplayConfig bounds -> Config error, scratch untouched.
    let small_tape = Tape {
        start: TapeStart::NewGame,
        pads: vec![0, 0, 0],
    };
    for (label, bad_replay) in [
        (
            "stop-zero",
            TapeReplayConfig {
                stop_at: Some(0),
                ..TapeReplayConfig::default()
            },
        ),
        (
            "stop-overflow",
            TapeReplayConfig {
                stop_at: Some(4),
                ..TapeReplayConfig::default()
            },
        ),
        (
            "drop-outside-prefix",
            TapeReplayConfig {
                stop_at: Some(2),
                drop_pad_at: Some(2),
                ..TapeReplayConfig::default()
            },
        ),
        (
            "bad-slot",
            TapeReplayConfig {
                require_save_slot: Some(RETAIL_SLOT_COUNT),
                ..TapeReplayConfig::default()
            },
        ),
        (
            "zero-freeze",
            TapeReplayConfig {
                post_stop_checks: 0,
                ..TapeReplayConfig::default()
            },
        ),
    ] {
        let scratch = root.join(label);
        let err = run_tape_replay_simple(&TapeHostConfig {
            pack_dir: pack.clone(),
            isolation: TapeIsolation::FreshScratch(scratch.clone()),
            tape: small_tape.clone(),
            replay: bad_replay,
            source_save: None,
            checkpoint_frames: Vec::new(),
        })
        .expect_err("invalid TapeReplayConfig must fail");
        assert!(matches!(
            err,
            TapeHostError::Config(
                TapeConfigError::InvalidStopAt { .. }
                    | TapeConfigError::InvalidRequiredSaveSlot { .. }
                    | TapeConfigError::UnusedDrop { .. }
                    | TapeConfigError::ZeroPostStopChecks
            )
        ));
        assert!(!scratch.exists());
    }

    // 5. Invalid checkpoint lists (0, duplicate, descending, > expected, or on 0-frame tape).
    for (label, tape, checkpoints) in [
        ("cp-zero", small_tape.clone(), vec![0]),
        ("cp-dup", small_tape.clone(), vec![2, 2]),
        ("cp-desc", small_tape.clone(), vec![3, 1]),
        ("cp-overflow", small_tape.clone(), vec![4]),
        ("cp-on-empty", Tape::new(TapeStart::NewGame), vec![1]),
    ] {
        let scratch = root.join(label);
        assert!(matches!(
            run_tape_replay_simple(&TapeHostConfig {
                pack_dir: pack.clone(),
                isolation: TapeIsolation::FreshScratch(scratch.clone()),
                tape,
                replay: TapeReplayConfig::default(),
                source_save: None,
                checkpoint_frames: checkpoints,
            }),
            Err(TapeHostError::InvalidCheckpointFrame { .. })
        ));
        assert!(!scratch.exists());
    }

    // 6. Isolation violations: non-empty ExistingEmptySaveDir, symlink source_save,
    //    existing FreshScratch, pack overlap.
    fs::write(empty_save_dir.join("preexisting.sram"), b"keep").unwrap();
    assert!(matches!(
        run_tape_replay_simple(&TapeHostConfig {
            pack_dir: pack.clone(),
            isolation: TapeIsolation::ExistingEmptySaveDir(empty_save_dir.clone()),
            tape: small_tape.clone(),
            replay: TapeReplayConfig::default(),
            source_save: None,
            checkpoint_frames: Vec::new(),
        }),
        Err(TapeHostError::Isolation(_))
    ));
    assert!(matches!(
        run_tape_replay_simple(&TapeHostConfig {
            pack_dir: pack.clone(),
            isolation: TapeIsolation::FreshScratch(pack.join("illegal-sub")),
            tape: small_tape.clone(),
            replay: TapeReplayConfig::default(),
            source_save: None,
            checkpoint_frames: Vec::new(),
        }),
        Err(TapeHostError::Isolation(_))
    ));
    assert!(!pack.join("illegal-sub").exists());

    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let link_save = root.join("link.sram");
        symlink(&dummy_save, &link_save).unwrap();
        let scratch = root.join("symlink-source");
        assert!(matches!(
            run_tape_replay_simple(&TapeHostConfig {
                pack_dir: pack,
                isolation: TapeIsolation::FreshScratch(scratch.clone()),
                tape: Tape::new(TapeStart::Save { hash: real_fnv }),
                replay: TapeReplayConfig::default(),
                source_save: Some(link_save),
                checkpoint_frames: Vec::new(),
            }),
            Err(TapeHostError::Isolation(_))
        ));
        assert!(!scratch.exists());
    }

    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn negative_corrupt_and_wrong_slot_source_saves_refused_at_title() {
    let pack = default_sandbox_pack();
    let root = create_temp_root("neg-corrupt-slot");

    // Generate real valid slot 0 (slot_1.sram) and slot 1 (slot_2.sram) saves.
    let synth_slot0 = build_synthetic_sandbox_tape(0);
    let out0 = run_tape_replay_simple(&TapeHostConfig {
        pack_dir: pack.clone(),
        isolation: TapeIsolation::FreshScratch(root.join("writer-slot0")),
        tape: synth_slot0.tape,
        replay: TapeReplayConfig {
            stop_at: Some(synth_slot0.cp_saved),
            require_save_slot: Some(0),
            ..TapeReplayConfig::default()
        },
        source_save: None,
        checkpoint_frames: Vec::new(),
    })
    .expect("slot 0 writer succeeds");

    let mut corrupt_bytes = fs::read(out0.save_dir.join("slot_1.sram")).unwrap();
    corrupt_bytes[RETAIL_HEADER_PHYSICAL_BYTES + 1] ^= 0x01;
    assert!(matches!(
        RetailSlot::from_bytes(&corrupt_bytes, 0),
        Err(SaveError::ChecksumMismatch { slot: 0, .. })
    ));
    let corrupt_path = root.join("corrupt.sram");
    fs::write(&corrupt_path, &corrupt_bytes).unwrap();
    let forged_fnv = fnv1a64(&corrupt_bytes);

    // Case A: 1-bit flip with forged matching FNV passes copy but fails at Title.
    let err_corrupt = run_tape_replay_simple(&TapeHostConfig {
        pack_dir: pack.clone(),
        isolation: TapeIsolation::FreshScratch(root.join("reader-corrupt")),
        tape: Tape::new(TapeStart::Save { hash: forged_fnv }),
        replay: TapeReplayConfig::default(),
        source_save: Some(corrupt_path),
        checkpoint_frames: Vec::new(),
    })
    .expect_err("corrupt SRAM must fail at Title");
    assert_eq!(
        err_corrupt,
        TapeHostError::Sequence(TapeSequenceError::SaveNotVisibleOnTitle)
    );

    // Case B: Valid slot_2.sram copied into slot_1.sram fails retail slot checksum at Title.
    let synth_slot1 = build_synthetic_sandbox_tape(1);
    let out1 = run_tape_replay_simple(&TapeHostConfig {
        pack_dir: pack.clone(),
        isolation: TapeIsolation::FreshScratch(root.join("writer-slot1")),
        tape: synth_slot1.tape,
        replay: TapeReplayConfig {
            stop_at: Some(synth_slot1.cp_saved),
            require_save_slot: Some(1),
            ..TapeReplayConfig::default()
        },
        source_save: None,
        checkpoint_frames: Vec::new(),
    })
    .expect("slot 1 writer succeeds");
    assert_eq!(out1.camp_save_acks, [0, 1, 0]);
    let slot2_path = out1.save_dir.join("slot_2.sram");
    let slot2_bytes = fs::read(&slot2_path).unwrap();
    assert!(RetailSlot::from_bytes(&slot2_bytes, 1).is_ok());
    assert!(matches!(
        RetailSlot::from_bytes(&slot2_bytes, 0),
        Err(SaveError::ChecksumMismatch { slot: 0, .. })
    ));
    let slot2_fnv = fnv1a64(&slot2_bytes);

    let err_wrong_slot = run_tape_replay_simple(&TapeHostConfig {
        pack_dir: pack,
        isolation: TapeIsolation::FreshScratch(root.join("reader-wrong-slot")),
        tape: Tape::new(TapeStart::Save { hash: slot2_fnv }),
        replay: TapeReplayConfig::default(),
        source_save: Some(slot2_path),
        checkpoint_frames: Vec::new(),
    })
    .expect_err("slot_2.sram placed in slot_1.sram must fail at Title");
    assert_eq!(
        err_wrong_slot,
        TapeHostError::Sequence(TapeSequenceError::SaveNotVisibleOnTitle)
    );

    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn negative_drop_pad_missing_save_ack_and_callback_abort_fail_closed() {
    let pack = default_sandbox_pack();
    let root = create_temp_root("neg-runtime");
    let synth = build_synthetic_sandbox_tape(0);

    // 1. drop_pad_at on a non-zero pad byte triggers immediate PadMismatch.
    let err_drop = run_tape_replay_simple(&TapeHostConfig {
        pack_dir: pack.clone(),
        isolation: TapeIsolation::FreshScratch(root.join("drop-pad")),
        tape: synth.tape.clone(),
        replay: TapeReplayConfig {
            stop_at: Some(synth.cp_walk),
            drop_pad_at: Some(synth.first_right_index),
            ..TapeReplayConfig::default()
        },
        source_save: None,
        checkpoint_frames: Vec::new(),
    })
    .expect_err("dropped non-zero pad must fail");
    assert_eq!(
        err_drop,
        TapeHostError::Sequence(TapeSequenceError::PadMismatch {
            index: synth.first_right_index,
            expected: Pad::new(Button::Right),
            actual: Some(Pad::NEUTRAL),
        })
    );

    // 2. require_save_slot on a NewGame prefix with no camp SAVE -> MissingSaveAck.
    let err_no_ack = run_tape_replay_simple(&TapeHostConfig {
        pack_dir: pack.clone(),
        isolation: TapeIsolation::FreshScratch(root.join("missing-ack-newgame")),
        tape: synth.tape.clone(),
        replay: TapeReplayConfig {
            stop_at: Some(synth.cp_msg_speed),
            require_save_slot: Some(0),
            ..TapeReplayConfig::default()
        },
        source_save: None,
        checkpoint_frames: Vec::new(),
    })
    .expect_err("missing camp SAVE ack must fail");
    assert_eq!(
        err_no_ack,
        TapeHostError::Sequence(TapeSequenceError::MissingSaveAck { slot: 0 })
    );

    // 3. Copied source save on CONTINUE must NEVER spoof camp_save_acks[0].
    let writer = run_tape_replay_simple(&TapeHostConfig {
        pack_dir: pack.clone(),
        isolation: TapeIsolation::FreshScratch(root.join("writer-for-ack")),
        tape: synth.tape.clone(),
        replay: TapeReplayConfig {
            stop_at: Some(synth.cp_saved),
            require_save_slot: Some(0),
            ..TapeReplayConfig::default()
        },
        source_save: None,
        checkpoint_frames: Vec::new(),
    })
    .expect("writer succeeds");
    let saved_slot = writer.save_dir.join("slot_1.sram");
    let saved_fnv = fnv1a64(&fs::read(&saved_slot).unwrap());
    let err_copied_ack = run_tape_replay_simple(&TapeHostConfig {
        pack_dir: pack.clone(),
        isolation: TapeIsolation::FreshScratch(root.join("copied-no-ack")),
        tape: Tape::new(TapeStart::Save { hash: saved_fnv }),
        replay: TapeReplayConfig {
            require_save_slot: Some(0),
            ..TapeReplayConfig::default()
        },
        source_save: Some(saved_slot),
        checkpoint_frames: Vec::new(),
    })
    .expect_err("copied source save without camp SAVE must fail MissingSaveAck");
    assert_eq!(
        err_copied_ack,
        TapeHostError::Sequence(TapeSequenceError::MissingSaveAck { slot: 0 })
    );

    // 4. Checkpoint callback error aborts immediately without running later checkpoints or on_finish.
    let mut visited = Vec::new();
    let mut finish_called = false;
    let err_cp = run_tape_replay(
        &TapeHostConfig {
            pack_dir: pack.clone(),
            isolation: TapeIsolation::FreshScratch(root.join("cp-abort")),
            tape: synth.tape.clone(),
            replay: TapeReplayConfig {
                stop_at: Some(synth.cp_msg_speed),
                ..TapeReplayConfig::default()
            },
            source_save: None,
            checkpoint_frames: vec![synth.cp_walk, synth.cp_msg_speed],
        },
        |cp| {
            visited.push(cp.frame);
            Err("simulated save hash mismatch".to_owned())
        },
        |_| {
            finish_called = true;
            Ok(())
        },
    )
    .expect_err("checkpoint callback failure must abort replay");
    assert_eq!(
        err_cp,
        TapeHostError::CheckpointCallback {
            index: 0,
            frame: synth.cp_walk,
            error: "simulated save hash mismatch".to_owned(),
        }
    );
    assert_eq!(visited, vec![synth.cp_walk]);
    assert!(!finish_called);

    // 5. Finish callback error propagates as TapeHostError::FinishCallback.
    let err_finish = run_tape_replay(
        &TapeHostConfig {
            pack_dir: pack,
            isolation: TapeIsolation::FreshScratch(root.join("finish-abort")),
            tape: Tape {
                start: TapeStart::NewGame,
                pads: vec![Pad::NEUTRAL.bits()],
            },
            replay: TapeReplayConfig::default(),
            source_save: None,
            checkpoint_frames: Vec::new(),
        },
        |_| Ok(()),
        |_| Err("final save hash mismatch".to_owned()),
    )
    .expect_err("finish callback failure must propagate");
    assert_eq!(
        err_finish,
        TapeHostError::FinishCallback("final save hash mismatch".to_owned())
    );

    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn negative_missing_resources_latched_step_error_and_post_stop_leakage_fail_closed() {
    let pack = default_sandbox_pack();
    let root = create_temp_root("neg-app-guards");

    let boot_fresh = |name: &str| {
        let paths = IsolatedPaths::create(&pack, &root.join(name)).unwrap();
        let stepper = HarnessStepper::new(LaunchSelectors::default(), ShotSchedule::default());
        let (resource, _) =
            boot_tape_resource(paths.pack_dir(), paths.save_dir(), &stepper).unwrap();
        build_tape_app(resource, stepper)
    };

    // 1. Missing required Bevy input/time resources fail closed cleanly instead of panicking.
    for (name, remove_fn, expected_res) in [
        (
            "missing-button-input",
            (|app: &mut bevy::prelude::App| {
                app.world_mut().remove_resource::<ButtonInput<KeyCode>>();
            }) as fn(&mut bevy::prelude::App),
            "ButtonInput<KeyCode>",
        ),
        (
            "missing-keyboard-messages",
            (|app: &mut bevy::prelude::App| {
                app.world_mut().remove_resource::<Messages<KeyboardInput>>();
            }) as fn(&mut bevy::prelude::App),
            "Messages<KeyboardInput>",
        ),
        (
            "missing-time-real",
            (|app: &mut bevy::prelude::App| {
                app.world_mut().remove_resource::<Time<Real>>();
            }) as fn(&mut bevy::prelude::App),
            "Time<Real>",
        ),
    ] {
        let mut app = boot_fresh(name);
        remove_fn(&mut app);
        let mut seq = TapeSequencer::new(
            Tape {
                start: TapeStart::NewGame,
                pads: vec![Pad::NEUTRAL.bits()],
            },
            TapeReplayConfig::default(),
        )
        .unwrap();
        let err = drive_tape_app(&mut app, &mut seq, &[], |_| Ok(()))
            .expect_err("missing Bevy resource must fail closed");
        assert_eq!(err, TapeHostError::MissingResource(expected_res));
    }

    // 2. Latched session step error is never ignored.
    {
        let mut app = boot_fresh("latched-step-error");
        app.world_mut()
            .resource_mut::<PsivSessionResource>()
            .latch_host_error("synthetic battle fault".to_owned());
        let mut seq = TapeSequencer::new(
            Tape {
                start: TapeStart::NewGame,
                pads: vec![Pad::NEUTRAL.bits()],
            },
            TapeReplayConfig::default(),
        )
        .unwrap();
        let err = drive_tape_app(&mut app, &mut seq, &[], |_| Ok(()))
            .expect_err("latched step error must fail closed");
        assert_eq!(
            err,
            TapeHostError::StepError("synthetic battle fault".to_owned())
        );
    }

    // 3. Post-stop N+1 leakage: unpausing HarnessStepperResource during freeze
    //    lets FixedUpdate step once more and trips GameplayAdvancedAfterStop.
    {
        let mut app = boot_fresh("post-stop-leak");
        let mut seq = TapeSequencer::new(
            Tape {
                start: TapeStart::NewGame,
                pads: vec![Pad::NEUTRAL.bits(), Pad::NEUTRAL.bits()],
            },
            TapeReplayConfig::default(),
        )
        .unwrap();
        let mut feeder = KeyboardEdgeFeeder::new();
        loop {
            let obs = observe_app(&app).unwrap();
            match seq.observe(obs).unwrap() {
                TapeAction::ApplyTitlePad(pad) => {
                    step_app_with_pad(&mut app, &mut feeder, pad).unwrap();
                }
                TapeAction::Handoff {
                    next: TapeNext::ApplyPad { pad, .. },
                    ..
                }
                | TapeAction::FrameConsumed {
                    next: TapeNext::ApplyPad { pad, .. },
                    ..
                } => {
                    step_app_with_pad(&mut app, &mut feeder, pad).unwrap();
                }
                TapeAction::FrameConsumed {
                    next: TapeNext::Freeze,
                    ..
                } => {
                    // Deliberately keep HarnessStepperResource unpaused to simulate N+1 leakage.
                    assert_eq!(
                        app.world()
                            .resource::<HarnessStepperResource>()
                            .stepper()
                            .tape_counters()
                            .gameplay_frames(),
                        2
                    );
                    step_app_with_pad(&mut app, &mut feeder, Pad::NEUTRAL).unwrap();
                    let leaked = observe_app(&app).unwrap();
                    let err = seq
                        .observe(leaked)
                        .expect_err("N+1 gameplay step during freeze must fail");
                    assert!(matches!(
                        err,
                        TapeSequenceError::GameplayAdvancedAfterStop {
                            expected_frames: 2,
                            observed_frames: 3,
                            ..
                        }
                    ));
                    break;
                }
                other => panic!("unexpected action before freeze: {other:?}"),
            }
        }
    }

    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn a_finish_callback_cannot_change_the_verified_source_save() {
    let root = create_temp_root("finish-save-drift");
    let pack = default_sandbox_pack();
    let synth = build_synthetic_sandbox_tape(0);
    let saved = run_tape_replay_simple(&TapeHostConfig {
        pack_dir: pack.clone(),
        isolation: TapeIsolation::FreshScratch(root.join("writer")),
        tape: synth.tape,
        replay: TapeReplayConfig {
            stop_at: Some(synth.cp_saved),
            require_save_slot: Some(0),
            ..Default::default()
        },
        source_save: None,
        checkpoint_frames: Vec::new(),
    })
    .unwrap();
    let source = saved.save_dir.join("slot_1.sram");
    let bytes = fs::read(&source).unwrap();
    let error = run_tape_replay(
        &TapeHostConfig {
            pack_dir: pack,
            isolation: TapeIsolation::FreshScratch(root.join("reader")),
            tape: Tape::new(TapeStart::Save {
                hash: fnv1a64(&bytes),
            }),
            replay: TapeReplayConfig::default(),
            source_save: Some(source.clone()),
            checkpoint_frames: Vec::new(),
        },
        |_| Ok(()),
        |finish| {
            assert_eq!(
                fs::read(finish.save_dir.join("slot_1.sram")).unwrap(),
                bytes
            );
            fs::write(&source, b"changed").unwrap();
            Ok(())
        },
    )
    .unwrap_err();
    assert!(matches!(error, TapeHostError::Isolation(_)), "{error}");
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn a_checkpoint_cannot_redirect_the_next_camp_save() {
    for mode in ["directory", "temporary", "slot", "symlink"] {
        if mode == "symlink" && !cfg!(unix) {
            continue;
        }
        let root = create_temp_root("swapped-save-dir");
        let scratch = root.join("writer");
        let saves = scratch.join("saves");
        let moved = root.join("original");
        let other = root.join("replacement");
        let synth = build_synthetic_sandbox_tape(0);
        let sentinel = root.join("unrelated");
        fs::write(&sentinel, b"untouched").unwrap();
        let mut reached = false;
        let result = run_tape_replay(
            &TapeHostConfig {
                pack_dir: default_sandbox_pack(),
                isolation: TapeIsolation::FreshScratch(scratch),
                tape: synth.tape,
                replay: TapeReplayConfig {
                    stop_at: Some(synth.cp_saved),
                    require_save_slot: Some(0),
                    ..Default::default()
                },
                source_save: None,
                checkpoint_frames: vec![synth.cp_walk],
            },
            |_| {
                match mode {
                    "temporary" => {
                        fs::hard_link(&sentinel, saves.join("slot_1.sram.tmp.123.0")).unwrap()
                    }
                    "slot" => fs::hard_link(&sentinel, saves.join("slot_1.sram")).unwrap(),
                    _ => {
                        fs::rename(&saves, &moved).unwrap();
                        fs::create_dir(&other).unwrap();
                        fs::set_permissions(&other, fs::metadata(&moved).unwrap().permissions())
                            .unwrap();
                        if mode == "symlink" {
                            #[cfg(unix)]
                            std::os::unix::fs::symlink(&other, &saves).unwrap();
                        } else {
                            fs::rename(&other, &saves).unwrap();
                        }
                    }
                }
                reached = true;
                Ok(())
            },
            |_| Ok(()),
        );
        let wrote_elsewhere =
            fs::read(saves.join("slot_1.sram")).is_ok_and(|bytes| bytes != b"untouched");
        assert_eq!(fs::read(&sentinel).unwrap(), b"untouched");
        fs::remove_dir_all(&root).unwrap();
        assert!(reached);
        assert!(!wrote_elsewhere, "SAVE ran after {mode} substitution");
        assert!(
            matches!(result, Err(TapeHostError::Isolation(_))),
            "{result:?}"
        );
    }
}
