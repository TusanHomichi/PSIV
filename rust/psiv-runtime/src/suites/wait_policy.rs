//! Runtime update-policy regressions for `DoMainUpdatesLoop`, `DoMapUpdateLoop`,
//! `Event_StepObject`, and `VInt_PrepareLoop` waits, plus live Strength/Courage
//! tower scene timing (#573).

use psiv_core::{
    ActorRef, CameraSubject, Cell, Direction, EventIndex, Flag, Input, Leash, PixelPos, Scene,
    SceneOp, StepFrames, WanderAnimation, WanderState,
};
use psiv_data::GameData;
use serde_json::{Value, json};

use crate::{Runtime, RuntimeEvent};

/// Builds a scratch copy of the zero-ROM sandbox pack where `SandboxTown`
/// (`0x10`) has a live `NPCType2` wanderer (slot 0), a stationary NPC (slot 1)
/// for `Event_StepObject`, and a `map_updates` entry so `Field_UpdateObjects`,
/// map-NPC stepping, and `RunMapUpdates` are independently observable on every
/// frame.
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

/// One frame's observed update behavior: `(field_objects_advanced, map_updated, stepped_npc_moved)`.
type FrameObservation = (bool, bool, bool);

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
        let before_npc1 = rt.map().npcs()[1].pixel_pos();
        let events = rt.tick(Input::Neutral);
        let after_progress = rt.wander.get(0).unwrap().progress();
        let after_anim = rt.wander.get(0).unwrap().animation();
        let after_calls = rt.map_updates().calls;
        let after_npc1 = rt.map().npcs()[1].pixel_pos();

        let objects_advanced = after_progress != before_progress || after_anim != before_anim;
        let map_updated = after_calls == before_calls + 1;
        let stepped_moved = after_npc1.y == before_npc1.y + 1 && after_npc1.x == before_npc1.x;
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
        observations.push((objects_advanced, map_updated, stepped_moved));
        ticks += 1;
    }
    assert!(!rt.scene_active(), "probe scene finished");
    (observations, saw_anim_on_end_tick, ticks)
}

fn expected_probe_observations() -> Vec<FrameObservation> {
    let mut want = Vec::new();
    // Tick 0: scene warmup frame (neither objects nor map updates).
    want.push((false, false, false));
    // `WaitFrames(4)`: VInt-only (neither objects nor map updates).
    want.extend([(false, false, false); 4]);
    // `Wait(4)`: map updates without `Field_UpdateObjects`.
    want.extend([(false, true, false); 4]);
    // `StepObjectAlongFacing` (4 passes): NPC 1 advances 1 px/pass with map
    // updates and without `Field_UpdateObjects`.
    want.extend([(false, true, true); 4]);
    // `WaitMainUpdates(4)`: both `Field_UpdateObjects` and `RunMapUpdates`.
    want.extend([(true, true, false); 4]);
    // Final tick: `ObjectAnimation` (non-blocking) + `End`.
    want.push((false, false, false));
    want
}

#[test]
fn scene_wait_policies_control_field_objects_and_map_updates() {
    let dir = sandbox_with_wanderer_and_map_update("scene-wait-policy");
    let data = GameData::load(dir.path()).unwrap();
    static PROBE: &[SceneOp] = &[
        SceneOp::WaitFrames(4),
        SceneOp::Wait(4),
        SceneOp::Face {
            actor: ActorRef::Npc(1),
            facing: Direction::Down,
        },
        SceneOp::StepObjectAlongFacing {
            actor: ActorRef::Npc(1),
            backwards: false,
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
        SceneOp::Face {
            actor: ActorRef::Npc(1),
            facing: Direction::Down,
        },
        SceneOp::StepObjectAlongFacing {
            actor: ActorRef::Npc(1),
            backwards: false,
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
    main_as_map[4] = SceneOp::Wait(4);
    assert_ne!(observe_scene(data.clone(), leak(main_as_map)).0, want);

    // `StepObjectAlongFacing` replaced with `WaitMainUpdates` fails because
    // `Event_StepObject` must move the NPC without running `Field_UpdateObjects`.
    let mut step_as_main = base.clone();
    step_as_main[3] = SceneOp::WaitMainUpdates(4);
    assert_ne!(observe_scene(data.clone(), leak(step_as_main)).0, want);

    // `StepObjectAlongFacing` replaced with `StepFieldObject` fails because
    // `StepFieldObject` neither moves map NPCs nor runs `RunMapUpdates`.
    let mut step_as_meta = base.clone();
    step_as_meta[3] = SceneOp::StepFieldObject {
        slot: 1,
        step_x: 0,
        step_y: 0x10000,
        frames: 4,
    };
    assert_ne!(observe_scene(data.clone(), leak(step_as_meta)).0, want);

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
    assert_eq!(
        strength.map().npcs()[5].pixel_pos(),
        PixelPos { x: 480, y: 488 }
    );
    assert_eq!(
        strength.map().npcs()[6].pixel_pos(),
        PixelPos { x: 512, y: 480 }
    );
    assert!(strength.start_event(0x005E));
    // Pre-step scripted actors preserve retail sub-cell offsets (guard 5 at
    // `(480, 488)`, guard 6 at `(512, 480)`) so the renderer does not snap
    // guard 5 to `480` before step 1.
    let actor_pos = |rt: &Runtime, slot: usize| -> PixelPos {
        let actor = rt
            .scene_actors()
            .iter()
            .find(|a| a.actor == ActorRef::Npc(slot))
            .expect("guard in scene cast");
        let origin = PixelPos::from_cell(actor.cell);
        let (dx, dy) = actor.render_offset_16ths(rt.step_frames());
        PixelPos {
            x: origin.x + dx,
            y: origin.y + dy,
        }
    };
    assert_eq!(actor_pos(&strength, 5), PixelPos { x: 480, y: 488 });
    assert_eq!(actor_pos(&strength, 6), PixelPos { x: 512, y: 480 });

    let mut s_sounds = Vec::new();
    let mut s_anims = Vec::new();
    let mut guard5_steps = Vec::new();
    let mut guard6_steps = Vec::new();
    let mut guard5_cast_steps = Vec::new();
    let mut guard6_cast_steps = Vec::new();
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
        let prev5 = strength.map().npcs()[5].pixel_pos();
        let prev6 = strength.map().npcs()[6].pixel_pos();
        let prev_cast5 = actor_pos(&strength, 5);
        let prev_cast6 = actor_pos(&strength, 6);
        assert_eq!(
            prev_cast5, prev5,
            "guard 5 cast matches map on tick {s_ticks}"
        );
        assert_eq!(
            prev_cast6, prev6,
            "guard 6 cast matches map on tick {s_ticks}"
        );
        let events = strength.tick(Input::Neutral);
        s_ticks += 1;
        let now5 = strength.map().npcs()[5].pixel_pos();
        let now6 = strength.map().npcs()[6].pixel_pos();
        if now5 != prev5 {
            guard5_steps.push((s_ticks, now5));
        }
        if now6 != prev6 {
            guard6_steps.push((s_ticks, now6));
        }
        if strength.scene_active() {
            let now_cast5 = actor_pos(&strength, 5);
            let now_cast6 = actor_pos(&strength, 6);
            assert_eq!(
                now_cast5, now5,
                "guard 5 rendered anchor matches map on tick {s_ticks}"
            );
            assert_eq!(
                now_cast6, now6,
                "guard 6 rendered anchor matches map on tick {s_ticks}"
            );
            if now_cast5 != prev_cast5 {
                guard5_cast_steps.push((s_ticks, now_cast5));
            }
            if now_cast6 != prev_cast6 {
                guard6_cast_steps.push((s_ticks, now_cast6));
            }
        }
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
    // Guard 5 (`$FFFFC440`) steps 1 px/pass down from `(480, 488)` to `(480, 496)`,
    // followed immediately by guard 6 (`$FFFFC480`) from `(512, 480)` to `(512, 488)`.
    assert_eq!(guard5_cast_steps, guard5_steps);
    assert_eq!(guard6_cast_steps, guard6_steps);
    let g5_pos: Vec<PixelPos> = guard5_steps.iter().map(|&(_, p)| p).collect();
    let g6_pos: Vec<PixelPos> = guard6_steps.iter().map(|&(_, p)| p).collect();
    assert_eq!(
        g5_pos,
        (489..=496)
            .map(|y| PixelPos { x: 480, y })
            .collect::<Vec<_>>()
    );
    assert_eq!(
        g6_pos,
        (481..=488)
            .map(|y| PixelPos { x: 512, y })
            .collect::<Vec<_>>()
    );
    assert_eq!(
        guard6_steps[0].0,
        guard5_steps[7].0 + 1,
        "guard 6 steps on the tick immediately after guard 5's 8th pass"
    );
    assert!(guard5_steps.windows(2).all(|w| w[1].0 == w[0].0 + 1));
    assert!(guard6_steps.windows(2).all(|w| w[1].0 == w[0].0 + 1));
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
