//! Runtime update-policy regressions for `DoMainUpdatesLoop`, `DoMapUpdateLoop`,
//! `Event_StepObject`, and `VInt_PrepareLoop` waits, plus live Strength/Courage
//! tower scene timing (#573).

use psiv_core::{
    CameraSubject, Cell, Direction, EventIndex, Flag, Input, Leash, Scene, SceneOp, StepFrames,
    WanderAnimation, WanderState,
};
use psiv_data::GameData;
use serde_json::{Value, json};

use crate::{Runtime, RuntimeEvent};

/// Builds a scratch copy of the zero-ROM sandbox pack where `SandboxTown`
/// (`0x10`) has both a live `NPCType2` wanderer (slot 0) and a `map_updates`
/// entry so `Field_UpdateObjects` and `RunMapUpdates` are independently
/// observable on every frame.
fn sandbox_with_wanderer_and_map_update(label: &str) -> psiv_testkit::TempDir {
    let dir = psiv_testkit::scratch_dir(label);
    psiv_testkit::editable_copy(&psiv_testkit::sandbox_pack(), dir.path());

    let town_path = dir.join("maps/010_SandboxTown.json");
    let mut town: Value = serde_json::from_slice(&std::fs::read(&town_path).unwrap()).unwrap();
    town["npcs"][0]["symbol"] = json!("NPCType2");
    town["npcs"][0]["object_id"] = json!(0x3C);
    town["map_update_palette"] = json!(vec![0u16; 64]);
    town["map_updates"] = json!([
        {
            "index": 0,
            "routine": "MapUpdate_Noop",
            "address": "0x000000",
            "program": { "kind": "noop" }
        }
    ]);
    std::fs::write(&town_path, serde_json::to_vec_pretty(&town).unwrap()).unwrap();
    dir
}

/// One frame's observed update behavior: `(field_objects_advanced, map_updated)`.
type FrameObservation = (bool, bool);

fn observe_scene(data: GameData, ops: &'static [SceneOp]) -> (Vec<FrameObservation>, bool, usize) {
    let mut rt = Runtime::new(
        data,
        0x10,
        Cell::new(8, 6),
        Direction::Up,
        StepFrames::DEFAULT,
    )
    .expect("sandbox runtime");
    // Seed slot 0 mid-step on screen so every `Field_UpdateObjects` pass
    // deterministically advances both its step progress and animation duration.
    rt.restore_object(
        0,
        Cell::new(8, 5),
        Direction::Right,
        WanderState {
            timer: 20,
            leash: Leash::default(),
            step: Some((Direction::Right, 4, Cell::new(7, 5))),
            animation: Some(WanderAnimation {
                index: 2,
                duration: 7,
            }),
        },
    )
    .expect("mid-step wanderer");

    let scene: &'static Scene = Box::leak(Box::new(Scene {
        name: "WaitPolicyProbe",
        event: EventIndex(0x00FE),
        ops,
    }));
    assert!(rt.install_runner(scene, scene.event));

    let mut observations = Vec::new();
    let mut saw_anim_on_end_tick = false;
    let mut ticks = 0usize;
    while rt.scene_active() && ticks < 100 {
        let before_progress = rt.wander.get(0).unwrap().progress();
        let before_anim = rt.wander.get(0).unwrap().animation();
        let before_calls = rt.map_updates().calls;
        let events = rt.tick(Input::Neutral);
        let after_progress = rt.wander.get(0).unwrap().progress();
        let after_anim = rt.wander.get(0).unwrap().animation();
        let after_calls = rt.map_updates().calls;

        let objects_advanced = after_progress != before_progress || after_anim != before_anim;
        let map_updated = after_calls == before_calls + 1;
        assert!(
            after_calls == before_calls || after_calls == before_calls + 1,
            "at most one RunMapUpdates call per tick"
        );
        if events.iter().any(|e| matches!(e, RuntimeEvent::SceneEnded))
            && events.iter().any(|e| {
                matches!(
                    e,
                    RuntimeEvent::ScenePresentation {
                        op: SceneOp::ObjectAnimation {
                            slot: 10,
                            object_id: 0x2AC,
                            ..
                        },
                        ..
                    }
                )
            })
        {
            saw_anim_on_end_tick = true;
        }
        observations.push((objects_advanced, map_updated));
        ticks += 1;
    }
    assert!(!rt.scene_active(), "probe scene finished");
    (observations, saw_anim_on_end_tick, ticks)
}

fn expected_probe_observations() -> Vec<FrameObservation> {
    let mut want = Vec::new();
    // Tick 0: scene warmup frame (neither objects nor map updates).
    want.push((false, false));
    // `WaitFrames(4)`: VInt-only (neither objects nor map updates).
    want.extend([(false, false); 4]);
    // `Wait(4)`: map updates without `Field_UpdateObjects`.
    want.extend([(false, true); 4]);
    // `StepFieldObject { frames: 4 }`: map updates without `Field_UpdateObjects`.
    want.extend([(false, true); 4]);
    // `WaitMainUpdates(4)`: both `Field_UpdateObjects` and `RunMapUpdates`.
    want.extend([(true, true); 4]);
    // Final tick: `ObjectAnimation` (non-blocking) + `End`.
    want.push((false, false));
    want
}

#[test]
fn scene_wait_policies_control_field_objects_and_map_updates() {
    let dir = sandbox_with_wanderer_and_map_update("scene-wait-policy");
    let data = GameData::load(dir.path()).unwrap();
    static PROBE: &[SceneOp] = &[
        SceneOp::WaitFrames(4),
        SceneOp::Wait(4),
        SceneOp::StepFieldObject {
            slot: 5,
            step_x: 0,
            step_y: 0x10000,
            frames: 4,
        },
        SceneOp::WaitMainUpdates(4),
        SceneOp::ObjectAnimation {
            slot: 10,
            object_id: 0x2AC,
            art_tile: 0,
            frames: 15,
        },
        SceneOp::End,
    ];

    let (observations, saw_anim_on_end_tick, ticks) = observe_scene(data, PROBE);
    assert_eq!(observations, expected_probe_observations());
    assert!(
        saw_anim_on_end_tick,
        "ObjectAnimation metadata must not block before SceneEnded"
    );
    assert_eq!(ticks, 1 + 4 + 4 + 4 + 4 + 1);
}

#[test]
fn controls_reject_wrong_runtime_wait_policies() {
    let dir = sandbox_with_wanderer_and_map_update("scene-wait-policy-controls");
    let data = GameData::load(dir.path()).unwrap();
    let want = expected_probe_observations();

    let leak = |ops: Vec<SceneOp>| -> &'static [SceneOp] { Box::leak(ops.into_boxed_slice()) };
    let base = vec![
        SceneOp::WaitFrames(4),
        SceneOp::Wait(4),
        SceneOp::StepFieldObject {
            slot: 5,
            step_x: 0,
            step_y: 0x10000,
            frames: 4,
        },
        SceneOp::WaitMainUpdates(4),
        SceneOp::ObjectAnimation {
            slot: 10,
            object_id: 0x2AC,
            art_tile: 0,
            frames: 15,
        },
        SceneOp::End,
    ];

    // Pre-#573 defect: `WaitMainUpdates` downgraded to map-only `Wait` fails
    // because `Field_UpdateObjects` stays idle.
    let mut main_as_map = base.clone();
    main_as_map[3] = SceneOp::Wait(4);
    assert_ne!(observe_scene(data.clone(), leak(main_as_map)).0, want);

    // `StepFieldObject` upgraded to `WaitMainUpdates` fails because
    // `Event_StepObject` must not run `Field_UpdateObjects`.
    let mut step_as_main = base.clone();
    step_as_main[2] = SceneOp::WaitMainUpdates(4);
    assert_ne!(observe_scene(data.clone(), leak(step_as_main)).0, want);

    // `StepFieldObject` downgraded to `WaitFrames` fails because
    // `Event_StepObject` must run `RunMapUpdates`.
    let mut step_as_vint = base.clone();
    step_as_vint[2] = SceneOp::WaitFrames(4);
    assert_ne!(observe_scene(data.clone(), leak(step_as_vint)).0, want);

    // `WaitFrames` promoted to `Wait` fails because VInt-only waits must not
    // run `RunMapUpdates`.
    let mut vint_as_map = base;
    vint_as_map[0] = SceneOp::Wait(4);
    assert_ne!(observe_scene(data, leak(vint_as_map)).0, want);
}

#[test]
fn tower_top_scenes_execute_retail_order_waits_and_flags_on_runtime() {
    let Some(data) = crate::test_pack::try_game_data("maps/0F6_StrengthTower_F4.json") else {
        return;
    };

    // Strength Tower F4 (`0x0F6`), `Event_StrengthTowerTop` (`0x005E`).
    let mut strength = Runtime::new(
        data.clone(),
        0x0F6,
        Cell::new(0x1E, 0x26),
        Direction::Up,
        StepFrames::DEFAULT,
    )
    .expect("StrengthTower_F4 runtime");
    assert!(strength.start_event(0x005E));
    let mut s_sounds = Vec::new();
    let mut s_anims = Vec::new();
    let mut s_steps = Vec::new();
    let mut speed8_pan_tick = None;
    let mut enemy_killed_tick = None;
    let mut s_ticks = 0usize;
    let mut s_calls_before_end = 0u64;
    let start_calls = strength.map_updates().calls;
    while strength.scene_active() && s_ticks < 2_000 {
        assert!(
            strength.game().is_clear(Flag::event(0xE2)),
            "flag $E2 stays clear before completion (tick {s_ticks})"
        );
        let events = strength.tick(Input::Neutral);
        s_ticks += 1;
        for event in &events {
            assert!(
                !matches!(event, RuntimeEvent::SceneFaulted { .. }),
                "{event:?}"
            );
            if let RuntimeEvent::ScenePresentation { op, .. } = event {
                match op {
                    SceneOp::PlaySound(id) => {
                        s_sounds.push(*id);
                        if *id == 0xB9 {
                            enemy_killed_tick = Some(s_ticks);
                        }
                    }
                    SceneOp::ObjectAnimation {
                        slot, object_id, ..
                    } => s_anims.push((*slot, *object_id)),
                    SceneOp::StepFieldObject {
                        slot,
                        step_x,
                        step_y,
                        frames,
                    } => s_steps.push((*slot, *step_x, *step_y, *frames)),
                    SceneOp::PanCamera {
                        subject: CameraSubject::At { x: 0x1F0, y: 0x270 },
                        speed: 8,
                    } => speed8_pan_tick = Some(s_ticks),
                    _ => {}
                }
            }
        }
        if !strength.scene_active() {
            s_calls_before_end = strength.map_updates().calls - start_calls;
        }
    }
    assert!(!strength.scene_active(), "StrengthTowerTop finished");
    assert!(strength.game().is_set(Flag::event(0xE2)));
    assert_eq!(s_sounds, [0xC2, 0xC3, 0xB9]);
    assert_eq!(
        s_anims,
        [(10, 0x2AC), (11, 0x2AC), (12, 0x2AC), (13, 0x2AC)]
    );
    assert_eq!(s_steps, [(5, 0, 0x10000, 8), (6, 0, 0x10000, 8)]);
    let pan_tick = speed8_pan_tick.expect("speed-8 pan emitted");
    let killed_tick = enemy_killed_tick.expect("EnemyKilled emitted");
    assert!(
        killed_tick > pan_tick,
        "EnemyKilled ($0710A8) and its 30+60 waits follow the speed-8 pan ($071074)"
    );
    // 425 main-update wait frames + 16 step frames + camera pan frames.
    assert!(
        s_calls_before_end >= 441,
        "StrengthTowerTop map-update calls: {s_calls_before_end}"
    );

    // Courage Tower F4 (`0x0FB`), `Event_CourageTowerTop` (`0x005F`).
    let mut courage = Runtime::new(
        data,
        0x0FB,
        Cell::new(0x1E, 0x26),
        Direction::Up,
        StepFrames::DEFAULT,
    )
    .expect("CourageTower_F4 runtime");
    assert!(courage.start_event(0x005F));
    let mut c_sounds = Vec::new();
    let mut c_anims = Vec::new();
    let mut c_ticks = 0usize;
    let c_start_calls = courage.map_updates().calls;
    while courage.scene_active() && c_ticks < 2_000 {
        assert!(
            courage.game().is_clear(Flag::event(0xE3)),
            "flag $E3 stays clear before completion (tick {c_ticks})"
        );
        let events = courage.tick(Input::Neutral);
        c_ticks += 1;
        for event in &events {
            assert!(
                !matches!(event, RuntimeEvent::SceneFaulted { .. }),
                "{event:?}"
            );
            if let RuntimeEvent::ScenePresentation { op, .. } = event {
                match op {
                    SceneOp::PlaySound(id) => c_sounds.push(*id),
                    SceneOp::ObjectAnimation {
                        slot, object_id, ..
                    } => c_anims.push((*slot, *object_id)),
                    _ => {}
                }
            }
        }
    }
    assert!(!courage.scene_active(), "CourageTowerTop finished");
    assert!(courage.game().is_set(Flag::event(0xE3)));
    assert_eq!(c_sounds, [0xBE, 0xBE, 0xBE, 0xBE, 0xCD, 0xC5, 0xB9]);
    assert_eq!(
        c_anims,
        [
            (9, 0x2BC),
            (10, 0x2BC),
            (11, 0x2BC),
            (12, 0x2BC),
            (9, 0x2BC),
            (10, 0x2BC),
            (11, 0x2BC),
            (12, 0x2BC),
            (9, 0x2B4),
            (10, 0x2B4),
        ]
    );
    let c_calls = courage.map_updates().calls - c_start_calls;
    // 201 main-update wait frames + camera pan frames.
    assert!(
        c_calls >= 201,
        "CourageTowerTop map-update calls: {c_calls}"
    );
}
