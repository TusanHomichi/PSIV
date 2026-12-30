//! Core timing, update-policy, palette/sound ordering, and outcome tests for
//! `Event_ReFaze` (`$0063`), `Event_DeVarsDefeated` (`$0064`), and
//! `Event_SaLewsDefeated` (`$0065`) (#574).

mod common;

use std::borrow::Cow;

use psiv_core::{
    ActorRef, Cell, CharId, CollisionGrid, Direction, EventIndex, FieldMap, Flag, GameState, MapId,
    PaletteBuffer, PaletteHold, PaletteSource, PresentationOp, SceneEffect, SceneInput, SceneOp,
    SceneRunner, SceneUpdatePolicy, ScriptedActor, StepFrames, scene_for,
};

fn empty_map() -> FieldMap {
    let grid = CollisionGrid::new(8, 8, vec![0; 64]).unwrap();
    FieldMap::new(MapId(0), grid, Vec::new(), Vec::new()).unwrap()
}

/// Captures one tick of `SceneRunner`: the emitted effects and the post-tick
/// update policy (`MapOnly`, `MainUpdates`, or `VIntOnly`).
#[derive(Debug, Clone)]
struct TraceEntry {
    effects: Vec<SceneEffect>,
    policy: SceneUpdatePolicy,
}

/// Runs a scene op slice to completion (or battle start), answering dialogue
/// closes, the YES/NO choice, and palette-fade releases with caller-supplied
/// frame counts so tests control exact variable-fade durations deterministically.
fn run_scene_ops(
    ops: &'static [SceneOp],
    state: &mut GameState,
    choice_yes: bool,
    palette_frames: &[u16],
) -> Vec<TraceEntry> {
    let map = empty_map();
    let cast = vec![ScriptedActor::new(
        ActorRef::PartyMember(0),
        Cell::new(2, 2),
        Direction::Up,
    )];
    let mut runner = SceneRunner::new(ops, cast, StepFrames::new(8).unwrap());
    let mut trace = Vec::new();
    let mut next_input = SceneInput::None;
    let mut palette_idx = 0usize;

    for _ in 0..5_000 {
        let effects = runner.tick(&map, state, next_input);
        next_input = SceneInput::None;

        if runner.awaits_palette() {
            let frames = palette_frames.get(palette_idx).copied().unwrap_or(3);
            palette_idx += 1;
            runner.release_palette(frames);
        }

        let policy = runner.update_policy();
        let mut ended = false;
        for effect in &effects {
            match effect {
                SceneEffect::DialogueOpen(_) | SceneEffect::DialogueResume => {
                    next_input = SceneInput::DialogueClosed;
                }
                SceneEffect::ChoiceRequested => {
                    next_input = SceneInput::Choice(choice_yes);
                }
                SceneEffect::BattleRequested { .. } | SceneEffect::Finished => {
                    ended = true;
                }
                SceneEffect::Faulted(fault) => panic!("scene faulted: {fault:?}"),
                _ => {}
            }
        }
        trace.push(TraceEntry { effects, policy });
        if ended || runner.is_finished() {
            break;
        }
    }
    assert_eq!(
        palette_idx,
        palette_frames.len(),
        "exact expected palette waits"
    );
    trace
}

/// Collects contiguous runs of `(SceneUpdatePolicy, ticks)` across wait/fade
/// frames, skipping non-blocking dialogue/choice/end handshake ticks.
fn policy_runs(trace: &[TraceEntry]) -> Vec<(SceneUpdatePolicy, usize)> {
    let mut runs: Vec<(SceneUpdatePolicy, usize)> = Vec::new();
    let mut broke = true;
    for entry in trace {
        let is_handshake = entry.effects.iter().any(|e| {
            matches!(
                e,
                SceneEffect::DialogueOpen(_)
                    | SceneEffect::DialogueResume
                    | SceneEffect::ChoiceRequested
                    | SceneEffect::BattleRequested { .. }
                    | SceneEffect::Finished
            )
        });
        if is_handshake {
            broke = true;
            continue;
        }
        if !broke
            && let Some((last_policy, count)) = runs.last_mut()
            && *last_policy == entry.policy
        {
            *count += 1;
        } else {
            runs.push((entry.policy, 1));
            broke = false;
        }
    }
    runs
}

/// Flattens every `SceneEffect::Presentation` in execution order.
fn presented_ops(trace: &[TraceEntry]) -> Vec<SceneOp> {
    trace
        .iter()
        .flat_map(|entry| entry.effects.iter())
        .filter_map(|effect| match effect {
            SceneEffect::Presentation { op } => Some(op.clone()),
            _ => None,
        })
        .collect()
}

/// Checks `Event_ReFaze` pre-choice sequence invariants:
/// - `$07160C` `WaitMainUpdates(63)` follows `ObjectAnimation` `$2C0`,
/// - `$071636` `PaletteRestoreTone(64)` + `WaitFrames(64)` (`VIntOnly`) runs
///   BEFORE `PlaySound(0xC2)` (`SFXID_FireBreath`),
/// - `$071652` `WaitMainUpdates(136)` runs AFTER `PlaySound(0xC2)`.
fn check_refaze_pre_choice(ops: &[SceneOp]) -> Result<(), &'static str> {
    let obj_idx = ops
        .iter()
        .position(|op| {
            matches!(
                op,
                SceneOp::ObjectAnimation {
                    slot: 1,
                    object_id: 0x2C0,
                    frames: 63,
                    ..
                }
            )
        })
        .ok_or("missing $2C0 ObjectAnimation")?;
    if ops.get(obj_idx + 1) != Some(&SceneOp::WaitMainUpdates(63)) {
        return Err("missing 63-frame WaitMainUpdates after $2C0");
    }
    let restore_idx = ops
        .iter()
        .position(|op| {
            matches!(
                op,
                SceneOp::Presentation(PresentationOp::PaletteRestoreTone { frames: 64 })
            )
        })
        .ok_or("missing 64-frame PaletteRestoreTone")?;
    if ops.get(restore_idx + 1) != Some(&SceneOp::WaitFrames(64)) {
        return Err("64-frame restore must block with VInt-only WaitFrames(64)");
    }
    let fire_idx = ops
        .iter()
        .position(|op| *op == SceneOp::PlaySound(0xC2))
        .ok_or("missing FireBreath SFX")?;
    if restore_idx + 1 >= fire_idx {
        return Err("64-frame restore must precede FireBreath SFX");
    }
    if ops.get(fire_idx + 1) != Some(&SceneOp::WaitMainUpdates(136)) {
        return Err("missing 136-frame WaitMainUpdates after FireBreath SFX");
    }
    Ok(())
}

/// Checks `Event_ReFaze` Megid (YES) arm invariants:
/// two 40-frame `PaletteIncreaseTone` + `WaitFrames(40)` loops with retail
/// holds, `WaitMainUpdates(10)`, `MapLines` copy to `Saved`, `SFXID_BarrierBroken`
/// (`0xE6`), `PaletteRestoreTone(40)` + `WaitFrames(40)`, Tower music, and
/// `TwoLinePaletteFade` in mode 2.
fn check_refaze_yes_arm(ops: &[SceneOp]) -> Result<(), &'static str> {
    let megid_idx = ops
        .iter()
        .position(|op| {
            *op == SceneOp::LearnTechnique {
                character: 0,
                technique: 0x10,
            }
        })
        .ok_or("missing Megid LearnTechnique")?;
    let arm = &ops[megid_idx..];
    let hold_line3 = PaletteHold {
        source: PaletteSource::Rom(0x0029_6300),
        destination_ram: 0xFFFF_FB40,
        words: 16,
    };
    let expected_holds1 = [
        PaletteHold {
            source: PaletteSource::Fill(0),
            destination_ram: 0xFFFF_FB00,
            words: 32,
        },
        hold_line3,
    ];
    if arm.get(1)
        != Some(&SceneOp::Presentation(
            PresentationOp::PaletteIncreaseTone {
                frames: 40,
                holds: Cow::Owned(expected_holds1.to_vec()),
            },
        ))
        || arm.get(2) != Some(&SceneOp::WaitFrames(40))
    {
        return Err("missing Megid loop 1 (40 VInt frames holding lines 0-1 black + line 2)");
    }
    if arm.get(3)
        != Some(&SceneOp::Presentation(
            PresentationOp::PaletteIncreaseTone {
                frames: 40,
                holds: Cow::Owned(vec![hold_line3]),
            },
        ))
        || arm.get(4) != Some(&SceneOp::WaitFrames(40))
    {
        return Err("missing Megid loop 2 (40 VInt frames holding line 2)");
    }
    if arm.get(5) != Some(&SceneOp::WaitMainUpdates(10)) {
        return Err("missing 10-frame WaitMainUpdates in Megid branch");
    }
    if arm.get(6)
        != Some(&SceneOp::Presentation(PresentationOp::PaletteCopy {
            source: PaletteSource::MapLines,
            destination: PaletteBuffer::Saved,
            start: 0,
            words: 32,
        }))
    {
        return Err("missing MapLines copy into Saved[0..32]");
    }
    if arm.get(7) != Some(&SceneOp::PlaySound(0xE6)) {
        return Err("missing SFXID_BarrierBroken (0xE6) before restore");
    }
    if arm.get(8)
        != Some(&SceneOp::Presentation(PresentationOp::PaletteRestoreTone {
            frames: 40,
        }))
        || arm.get(9) != Some(&SceneOp::WaitFrames(40))
    {
        return Err("missing 40-frame VInt restore after barrier SFX");
    }
    if arm.get(10) != Some(&SceneOp::PlaySound(0x9A))
        || arm.get(11) != Some(&SceneOp::SetSavedMusic(0x9A))
    {
        return Err("missing Tower music play/save in retail order");
    }
    if arm.get(12)
        != Some(&SceneOp::Presentation(PresentationOp::TwoLinePaletteFade {
            fade_in: true,
            mode: 2,
        }))
    {
        return Err("missing Pal_VariableFadeToPal2 mode 2");
    }
    Ok(())
}

/// Checks defeated-guardian invariants (`Event_DeVarsDefeated` /
/// `Event_SaLewsDefeated`): `SAVE_PALETTE`, two 40-frame brightening loops
/// (never `FadeOut` / `Wait(40)`), `WaitMainUpdates(10)`, `PlaySound(0xE6)`,
/// and 40-frame VInt-only restore.
fn check_guardian_sequence(ops: &[SceneOp]) -> Result<(), &'static str> {
    if ops.contains(&SceneOp::FadeOut) {
        return Err("guardian scene must not call FadeOut");
    }
    let hold_line3 = PaletteHold {
        source: PaletteSource::Rom(0x0029_6300),
        destination_ram: 0xFFFF_FB40,
        words: 16,
    };
    let expected_holds1 = [
        PaletteHold {
            source: PaletteSource::MapLines,
            destination_ram: 0xFFFF_FB00,
            words: 32,
        },
        hold_line3,
    ];
    if ops.get(1)
        != Some(&SceneOp::Presentation(PresentationOp::PaletteCopy {
            source: PaletteSource::Buffer(PaletteBuffer::Live),
            destination: PaletteBuffer::Saved,
            start: 0,
            words: 64,
        }))
    {
        return Err("missing SAVE_PALETTE");
    }
    if ops.get(2)
        != Some(&SceneOp::Presentation(
            PresentationOp::PaletteIncreaseTone {
                frames: 40,
                holds: Cow::Owned(expected_holds1.to_vec()),
            },
        ))
        || ops.get(3) != Some(&SceneOp::WaitFrames(40))
    {
        return Err("missing guardian loop 1 (40 VInt frames holding MapLines + line 2)");
    }
    if ops.get(4)
        != Some(&SceneOp::Presentation(
            PresentationOp::PaletteIncreaseTone {
                frames: 40,
                holds: Cow::Owned(vec![hold_line3]),
            },
        ))
        || ops.get(5) != Some(&SceneOp::WaitFrames(40))
    {
        return Err("missing guardian loop 2 (40 VInt frames holding line 2)");
    }
    if ops.get(7) != Some(&SceneOp::WaitMainUpdates(10)) {
        return Err("missing 10-frame WaitMainUpdates after object clears");
    }
    if ops.get(8) != Some(&SceneOp::PlaySound(0xE6)) {
        return Err("missing SFXID_BarrierBroken (0xE6)");
    }
    if ops.get(9)
        != Some(&SceneOp::Presentation(PresentationOp::PaletteRestoreTone {
            frames: 40,
        }))
        || ops.get(10) != Some(&SceneOp::WaitFrames(40))
    {
        return Err("missing 40-frame VInt restore after barrier SFX");
    }
    Ok(())
}

#[test]
fn refaze_yes_branch_runs_retail_loops_policies_and_megid_outcome() {
    let scene = scene_for(EventIndex(0x0063)).expect("Event_ReFaze");
    assert_eq!(check_refaze_pre_choice(scene.ops), Ok(()));
    assert_eq!(check_refaze_yes_arm(scene.ops), Ok(()));

    let mut state = GameState::new();
    state.roster_mut().seat(CharId(0), common::stats()).unwrap();
    // Deterministic fade lengths: fade-out = 18 frames, fade-in = 3 frames.
    let trace = run_scene_ops(scene.ops, &mut state, true, &[18, 3]);

    // Every wait segment has the exact retail frame count and update policy.
    // Pre-choice: 40+20+20 MapOnly = 80, 18 VIntOnly (fade out), 60 MapOnly,
    // 63 MainUpdates, 8 MapOnly, 64 VIntOnly (restore BEFORE FireBreath),
    // 136 MainUpdates (AFTER FireBreath), 1 VIntOnly (bare VInt_Prepare).
    // YES arm: 40+40 VIntOnly = 80, 10 MainUpdates, 40+3 VIntOnly = 43.
    assert_eq!(
        policy_runs(&trace),
        vec![
            (SceneUpdatePolicy::MapOnly, 80),
            (SceneUpdatePolicy::VIntOnly, 18),
            (SceneUpdatePolicy::MapOnly, 60),
            (SceneUpdatePolicy::MainUpdates, 63),
            (SceneUpdatePolicy::MapOnly, 8),
            (SceneUpdatePolicy::VIntOnly, 64),
            (SceneUpdatePolicy::MainUpdates, 136),
            (SceneUpdatePolicy::VIntOnly, 1),
            (SceneUpdatePolicy::VIntOnly, 80),
            (SceneUpdatePolicy::MainUpdates, 10),
            (SceneUpdatePolicy::VIntOnly, 43),
        ]
    );

    let presented = presented_ops(&trace);
    let restore64 = presented
        .iter()
        .position(|op| {
            matches!(
                op,
                SceneOp::Presentation(PresentationOp::PaletteRestoreTone { frames: 64 })
            )
        })
        .unwrap();
    let fire_breath = presented
        .iter()
        .position(|op| *op == SceneOp::PlaySound(0xC2))
        .unwrap();
    let barrier_sfx = presented
        .iter()
        .position(|op| *op == SceneOp::PlaySound(0xE6))
        .unwrap();
    let restore40 = presented
        .iter()
        .position(|op| {
            matches!(
                op,
                SceneOp::Presentation(PresentationOp::PaletteRestoreTone { frames: 40 })
            )
        })
        .unwrap();
    let music_tower = presented
        .iter()
        .position(|op| *op == SceneOp::PlaySound(0x9A))
        .unwrap();
    let fade_up = presented
        .iter()
        .position(|op| {
            *op == SceneOp::Presentation(PresentationOp::TwoLinePaletteFade {
                fade_in: true,
                mode: 2,
            })
        })
        .unwrap();
    assert!(
        restore64 < fire_breath,
        "64-frame restore precedes FireBreath"
    );
    assert!(fire_breath < barrier_sfx && barrier_sfx < restore40);
    assert!(restore40 < music_tower && music_tower < fade_up);
    assert!(
        !presented.contains(&SceneOp::PlaySound(0xC0)),
        "old wrong SFX 0xC0 is gone"
    );

    // Final gameplay outcome: flag $E1 set, Chaz learned Megid (0x10) in slot 15,
    // saved music set to Tower (0x9A), no battle started, return 0.
    assert!(state.is_set(Flag::event(0xE1)));
    assert_eq!(state.roster().get(CharId(0)).unwrap().techniques[15], 0x10);
    assert!(presented.contains(&SceneOp::SetSavedMusic(0x9A)));
    assert!(
        trace
            .iter()
            .flat_map(|t| t.effects.iter())
            .any(|e| matches!(e, SceneEffect::Returned { value: 0 }))
    );
    assert!(
        !trace
            .iter()
            .flat_map(|t| t.effects.iter())
            .any(|e| matches!(e, SceneEffect::BattleRequested { .. }))
    );
}

#[test]
fn refaze_no_branch_preserves_pre_choice_timing_and_starts_battle_19() {
    let scene = scene_for(EventIndex(0x0063)).expect("Event_ReFaze");
    let mut state = GameState::new();
    state.roster_mut().seat(CharId(0), common::stats()).unwrap();
    let trace = run_scene_ops(scene.ops, &mut state, false, &[18]);

    assert_eq!(
        policy_runs(&trace),
        vec![
            (SceneUpdatePolicy::MapOnly, 80),
            (SceneUpdatePolicy::VIntOnly, 18),
            (SceneUpdatePolicy::MapOnly, 60),
            (SceneUpdatePolicy::MainUpdates, 63),
            (SceneUpdatePolicy::MapOnly, 8),
            (SceneUpdatePolicy::VIntOnly, 64),
            (SceneUpdatePolicy::MainUpdates, 136),
            (SceneUpdatePolicy::VIntOnly, 1),
        ]
    );
    assert!(state.is_set(Flag::event(0xE1)));
    assert_eq!(state.roster().get(CharId(0)).unwrap().techniques[15], 0);
    assert!(
        trace
            .iter()
            .flat_map(|t| t.effects.iter())
            .any(|e| matches!(e, SceneEffect::BattleRequested { index: 0x19 }))
    );
}

#[test]
fn defeated_guardians_run_retail_tone_main_and_restore_policies() {
    for (event, flag) in [(0x0064, 0xE5), (0x0065, 0xE6)] {
        let scene = scene_for(EventIndex(event)).expect("guardian defeated scene");
        assert_eq!(
            check_guardian_sequence(scene.ops),
            Ok(()),
            "event {event:#x}"
        );

        let mut state = GameState::new();
        let trace = run_scene_ops(scene.ops, &mut state, true, &[]);

        // 40 + 40 VIntOnly (two tone loops), 10 MainUpdates (DoMainUpdatesLoop),
        // 40 VIntOnly (loc_58666 restore after SFXID_BarrierBroken).
        assert_eq!(
            policy_runs(&trace),
            vec![
                (SceneUpdatePolicy::VIntOnly, 80),
                (SceneUpdatePolicy::MainUpdates, 10),
                (SceneUpdatePolicy::VIntOnly, 40),
            ],
            "event {event:#x}"
        );
        let presented = presented_ops(&trace);
        let tone_count = presented
            .iter()
            .filter(|op| {
                matches!(
                    op,
                    SceneOp::Presentation(PresentationOp::PaletteIncreaseTone { frames: 40, .. })
                )
            })
            .count();
        assert_eq!(tone_count, 2, "two 40-frame tone loops on {event:#x}");
        let sfx = presented
            .iter()
            .position(|op| *op == SceneOp::PlaySound(0xE6))
            .unwrap();
        let restore = presented
            .iter()
            .position(|op| {
                matches!(
                    op,
                    SceneOp::Presentation(PresentationOp::PaletteRestoreTone { frames: 40 })
                )
            })
            .unwrap();
        assert!(sfx < restore, "barrier SFX precedes restore on {event:#x}");
        assert!(state.is_set(Flag::event(flag)));
    }
}

/// Negative controls proving our invariants reject every original `#574` defect.
#[test]
fn checks_reject_original_refaze_and_guardian_defects() {
    let refaze = scene_for(EventIndex(0x0063)).unwrap().ops;

    // 1. Original defect: `ObjectAnimation` without `WaitMainUpdates(63)`.
    let mut no_main63 = refaze.to_vec();
    no_main63.remove(12);
    assert_eq!(
        check_refaze_pre_choice(&no_main63),
        Err("missing 63-frame WaitMainUpdates after $2C0")
    );

    // 2. Original defect: 64-frame restore run as map-updating `Wait(64)` instead of VInt-only.
    let mut map_wait64 = refaze.to_vec();
    map_wait64[16] = SceneOp::Wait(64);
    assert_eq!(
        check_refaze_pre_choice(&map_wait64),
        Err("64-frame restore must block with VInt-only WaitFrames(64)")
    );

    // 3. Original defect: 64-frame restore placed AFTER `FireBreath`.
    let mut after_fire = refaze.to_vec();
    let r_op = after_fire.remove(15);
    let r_wait = after_fire.remove(15);
    let fire = after_fire
        .iter()
        .position(|op| *op == SceneOp::PlaySound(0xC2))
        .unwrap();
    after_fire.insert(fire + 1, r_op);
    after_fire.insert(fire + 2, r_wait);
    assert_eq!(
        check_refaze_pre_choice(&after_fire),
        Err("64-frame restore must precede FireBreath SFX")
    );

    // 4. Original defect: missing 136-frame `WaitMainUpdates` after `FireBreath`.
    let mut no_main136 = refaze.to_vec();
    no_main136.remove(18);
    assert_eq!(
        check_refaze_pre_choice(&no_main136),
        Err("missing 136-frame WaitMainUpdates after FireBreath SFX")
    );

    // 5. Original defect: wrong SFX `0xC0` instead of `0xE6` in Megid branch.
    let mut wrong_sfx = refaze.to_vec();
    wrong_sfx[30] = SceneOp::PlaySound(0xC0);
    assert_eq!(
        check_refaze_yes_arm(&wrong_sfx),
        Err("missing SFXID_BarrierBroken (0xE6) before restore")
    );

    // 6. Original defect: guardian scene with `FadeOut` or placeholder `Wait(40)`.
    let devars = scene_for(EventIndex(0x0064)).unwrap().ops;
    let mut with_fade = devars.to_vec();
    with_fade.insert(1, SceneOp::FadeOut);
    assert_eq!(
        check_guardian_sequence(&with_fade),
        Err("guardian scene must not call FadeOut")
    );
    let mut placeholder_wait = devars.to_vec();
    placeholder_wait[3] = SceneOp::Wait(40);
    assert_eq!(
        check_guardian_sequence(&placeholder_wait),
        Err("missing guardian loop 1 (40 VInt frames holding MapLines + line 2)")
    );
}
