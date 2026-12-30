//! `Cutscene_ProfoundDarkness` (`$8020`, `$078D30..$078F3D`) scene-core timing
//! and update-policy tests (#575).

use psiv_core::{
    ActorRef, Cell, CharId, CollisionGrid, DialogueId, DialogueSource, DialogueWindow, Direction,
    EventIndex, FieldMap, Flag, GameState, MapId, PresentationOp, SceneEffect, SceneInput, SceneOp,
    SceneRunner, SceneUpdatePolicy, ScriptedActor, StepFrames, scene_for,
};

fn make_map() -> FieldMap {
    let grid = CollisionGrid::new(32, 32, vec![0; 32 * 32]).unwrap();
    FieldMap::new(MapId(0x108), grid, vec![], vec![]).unwrap()
}

fn make_state() -> GameState {
    let mut state = GameState::new();
    state.set_party([
        Some(CharId(0)),
        Some(CharId(3)),
        Some(CharId(5)),
        Some(CharId(8)),
        Some(CharId(9)),
    ]);
    state
}

fn make_cast() -> Vec<ScriptedActor> {
    (0..5)
        .map(|slot| {
            ScriptedActor::new(
                ActorRef::PartyMember(slot),
                Cell::new(16, 22),
                Direction::Up,
            )
        })
        .collect()
}

fn run_to_flash_loop(
    ops: &'static [SceneOp],
) -> (SceneRunner, FieldMap, GameState, Vec<SceneEffect>) {
    let map = make_map();
    let mut state = make_state();
    let mut runner = SceneRunner::new(ops, make_cast(), StepFrames::default());

    // Tick 0: PlaySound(SFX_TELEPORT), VariablePaletteFade(out, 1) -> Blocked::Palette.
    let eff = runner.tick(&map, &mut state, SceneInput::None);
    assert!(eff.iter().any(|e| matches!(
        e,
        SceneEffect::Presentation {
            op: SceneOp::Presentation(PresentationOp::VariablePaletteFade {
                fade_in: false,
                mode: 1
            })
        }
    )));
    runner.release_palette(1);

    // Tick 1: ClearPlanes .. DmaPlanes -> Blocked::Ticks(1).
    let eff = runner.tick(&map, &mut state, SceneInput::None);
    assert!(eff.iter().any(|e| matches!(
        e,
        SceneEffect::Presentation {
            op: SceneOp::DmaPlanes
        }
    )));

    // Tick 2: RESTORE_PALETTE, PlaySound(SFX_TELEPORT), VariablePaletteFade(in, 7).
    let eff = runner.tick(&map, &mut state, SceneInput::None);
    assert!(eff.iter().any(|e| matches!(
        e,
        SceneEffect::Presentation {
            op: SceneOp::Presentation(PresentationOp::VariablePaletteFade {
                fade_in: true,
                mode: 7
            })
        }
    )));
    runner.release_palette(1);

    // Tick 3: SOUND_STOP_ALL, then op 12 (ProfoundDarknessFlashLoop or negative-control Wait).
    let eff = runner.tick(&map, &mut state, SceneInput::None);
    (runner, map, state, eff)
}

#[test]
fn profound_darkness_blocks_600_vint_only_passes_then_resets_camera_and_opens_dialogue() {
    let scene = scene_for(EventIndex(0x8020)).expect("Cutscene_ProfoundDarkness registered");
    assert_eq!(scene.ops.len(), 22);
    assert_eq!(
        scene.ops[12],
        SceneOp::Presentation(PresentationOp::ProfoundDarknessFlashLoop {
            passes: 600,
            initial_countdown: 16,
        })
    );
    assert_eq!(scene.ops[13], SceneOp::SetCameraPos { x: 0, y: 0 });
    assert_eq!(scene.ops[14], SceneOp::PlaySound(0xA8));
    assert_eq!(scene.ops[15], SceneOp::WaitFrames(1));
    assert_eq!(
        scene.ops[16],
        SceneOp::RunDialogue {
            source: DialogueSource::Entry(DialogueId(3)),
            window: DialogueWindow::Retained,
        }
    );

    let (mut runner, map, mut state, start_eff) = run_to_flash_loop(scene.ops);
    assert_eq!(
        start_eff,
        vec![
            SceneEffect::Presentation {
                op: SceneOp::PlaySound(0xFE),
            },
            SceneEffect::Presentation {
                op: SceneOp::Presentation(PresentationOp::ProfoundDarknessFlashLoop {
                    passes: 600,
                    initial_countdown: 16,
                }),
            },
        ]
    );
    assert_eq!(runner.update_policy(), SceneUpdatePolicy::VIntOnly);
    assert!(!runner.runs_map_updates());
    assert!(!runner.runs_field_object_updates());

    // Remaining 599 ticks stay blocked under `VIntOnly` with zero effects.
    for pass in 1..600 {
        let eff = runner.tick(&map, &mut state, SceneInput::None);
        assert!(eff.is_empty(), "unexpected effects on pass {pass}: {eff:?}");
        assert_eq!(
            runner.update_policy(),
            SceneUpdatePolicy::VIntOnly,
            "pass {pass} must stay VIntOnly"
        );
    }

    // Tick 600: loop releases -> SetCameraPos(0, 0), PlaySound(MUSIC_BLACK_BLOOD),
    // WaitFrames(1) (`$078E94` `jsr VInt_Prepare`, VIntOnly).
    let eff = runner.tick(&map, &mut state, SceneInput::None);
    assert_eq!(
        eff,
        vec![
            SceneEffect::Presentation {
                op: SceneOp::SetCameraPos { x: 0, y: 0 },
            },
            SceneEffect::Presentation {
                op: SceneOp::PlaySound(0xA8),
            },
            SceneEffect::Presentation {
                op: SceneOp::WaitFrames(1),
            },
        ]
    );
    assert_eq!(runner.update_policy(), SceneUpdatePolicy::VIntOnly);

    // Tick 601: retained dialogue entry 3 opens.
    let eff = runner.tick(&map, &mut state, SceneInput::None);
    assert_eq!(eff, vec![SceneEffect::DialogueOpen(DialogueId(3))]);

    // Closing dialogue sets flag $E8, saves $FE, sets map load flags $88, and
    // requests final battle $1A.
    let eff = runner.tick(&map, &mut state, SceneInput::DialogueClosed);
    assert_eq!(
        eff,
        vec![
            SceneEffect::FlagChanged {
                flag: Flag::event(0xE8),
                value: true,
            },
            SceneEffect::Presentation {
                op: SceneOp::SetSavedMusic(0xFE),
            },
            SceneEffect::Presentation {
                op: SceneOp::SetMapLoadFlags {
                    set: 0x88,
                    clear: 0,
                },
            },
            SceneEffect::BattleRequested { index: 0x1A },
        ]
    );
    assert!(state.is_set(Flag::event(0xE8)));

    let eff = runner.tick(
        &map,
        &mut state,
        SceneInput::BattleFinished {
            outcome: psiv_core::battle::Outcome::Victory,
        },
    );
    assert_eq!(
        eff,
        vec![SceneEffect::Returned { value: 0 }, SceneEffect::Finished]
    );
    assert!(runner.is_finished());
}

#[test]
fn negative_control_plain_wait_600_runs_map_updates_instead_of_vint_only() {
    let scene = scene_for(EventIndex(0x8020)).expect("Cutscene_ProfoundDarkness registered");
    let mut legacy = scene.ops.to_vec();
    legacy[12] = SceneOp::Wait(600);
    let legacy: &'static [SceneOp] = Box::leak(legacy.into_boxed_slice());

    let (runner, _, _, _) = run_to_flash_loop(legacy);
    assert_eq!(runner.update_policy(), SceneUpdatePolicy::MapOnly);
    assert!(
        runner.runs_map_updates(),
        "the old Wait(600) ran RunMapUpdates on every pass"
    );
}
