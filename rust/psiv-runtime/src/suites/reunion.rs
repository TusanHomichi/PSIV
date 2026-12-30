//! Runtime regressions for `Event_MoveObjectStatic` (`$05AA46`) and
//! `Cutscene_Reunion` (`$801F`, `$078A7C..$078D2F`) (#576).

use psiv_core::{
    ActorRef, Cell, CharId, Direction, EventIndex, Flag, Input, Leash, MapId, PixelPos,
    PresentationOp, Scene, SceneOp, StepFrames, WanderAnimation, WanderState, scene_for,
};
use psiv_data::GameData;
use serde_json::{Value, json};

use crate::{Runtime, RuntimeEvent};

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

fn actor_draw_pixel(rt: &Runtime, actor: ActorRef) -> (PixelPos, Direction) {
    let found = rt
        .scene_actor_draws()
        .into_iter()
        .find(|entry| entry.actor == actor)
        .unwrap_or_else(|| panic!("{actor:?} missing from scene_actor_draws"));
    let origin = PixelPos::from_cell(found.cell);
    let (dx, dy) = found.render_offset_16ths(rt.step_frames());
    (
        PixelPos {
            x: origin.x + dx,
            y: origin.y + dy,
        },
        found.facing,
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ProbeFrame {
    objects_advanced: bool,
    map_updated: bool,
    camera_moved: bool,
}

fn run_static_probe(
    data: GameData,
    ops: Vec<SceneOp>,
    tracked: ActorRef,
) -> (Vec<ProbeFrame>, Vec<(PixelPos, Direction)>) {
    let mut rt = Runtime::new(
        data,
        0x10,
        Cell::new(8, 6),
        Direction::Up,
        StepFrames::DEFAULT,
    )
    .expect("sandbox runtime");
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

    let ops: &'static [SceneOp] = Box::leak(ops.into_boxed_slice());
    let scene: &'static Scene = Box::leak(Box::new(Scene {
        name: "StaticObjectProbe",
        event: EventIndex(0x00FD),
        ops,
    }));
    assert!(rt.install_runner(scene, scene.event));

    let mut frames = Vec::new();
    let mut positions = Vec::new();
    let mut ticks = 0usize;
    while rt.scene_active() && ticks < 100 {
        let before_progress = rt.wander.get(0).unwrap().progress();
        let before_anim = rt.wander.get(0).unwrap().animation();
        let before_calls = rt.map_updates().calls;
        let before_cam = rt.camera().raw();
        let _ = rt.tick(Input::Neutral);
        let after_progress = rt.wander.get(0).unwrap().progress();
        let after_anim = rt.wander.get(0).unwrap().animation();
        let after_calls = rt.map_updates().calls;
        let after_cam = rt.camera().raw();
        assert!(after_calls == before_calls || after_calls == before_calls + 1);
        frames.push(ProbeFrame {
            objects_advanced: after_progress != before_progress || after_anim != before_anim,
            map_updated: after_calls == before_calls + 1,
            camera_moved: after_cam != before_cam,
        });
        if rt.scene_active() {
            let draw = actor_draw_pixel(&rt, tracked);
            if let ActorRef::Npc(index) = tracked {
                let live = &rt.map().npcs()[index];
                assert_eq!(
                    (live.pixel_pos(), live.facing),
                    draw,
                    "live map NPC {index} must match scene cast on tick {ticks}"
                );
            }
            positions.push(draw);
        }
        ticks += 1;
    }
    assert!(!rt.scene_active(), "probe scene finished");
    (frames, positions)
}

#[test]
fn move_object_static_runs_field_objects_and_map_updates_with_static_camera() {
    let dir = sandbox_with_wanderer_and_map_update("reunion-static-object-probe");
    let data = GameData::load(dir.path()).unwrap();

    // SandboxTown NPC 1 starts at a known cell; read it directly so the test
    // tracks 2 cells south and 0 cells (already arrived) from its true origin.
    let probe_rt = Runtime::new(
        data.clone(),
        0x10,
        Cell::new(8, 6),
        Direction::Up,
        StepFrames::DEFAULT,
    )
    .unwrap();
    let npc1_start = probe_rt.map().npcs()[1].pixel_pos();

    // 1. 2-cell move (`16` passes): every pass runs both `Field_UpdateObjects`
    //    and `RunMapUpdates`, then `Wait(4)` runs `RunMapUpdates` only, then `End`.
    let (frames_2, pos_2) = run_static_probe(
        data.clone(),
        vec![
            SceneOp::MoveObjectStatic {
                actor: ActorRef::Npc(1),
                x: npc1_start.x,
                y: npc1_start.y + 32,
            },
            SceneOp::Wait(4),
            SceneOp::End,
        ],
        ActorRef::Npc(1),
    );
    let mut expected_2 = vec![ProbeFrame {
        objects_advanced: false,
        map_updated: false,
        camera_moved: false,
    }];
    expected_2.extend(
        [ProbeFrame {
            objects_advanced: true,
            map_updated: true,
            camera_moved: false,
        }; 16],
    );
    expected_2.extend(
        [ProbeFrame {
            objects_advanced: false,
            map_updated: true,
            camera_moved: false,
        }; 4],
    );
    expected_2.push(ProbeFrame {
        objects_advanced: false,
        map_updated: false,
        camera_moved: false,
    });
    assert_eq!(frames_2, expected_2);
    let stepped_ys: Vec<i32> = pos_2[1..=16].iter().map(|&(p, _)| p.y).collect();
    assert_eq!(
        stepped_ys,
        (1..=16)
            .map(|pass| npc1_start.y + pass * 2)
            .collect::<Vec<_>>()
    );

    // 2. Already-arrived object (`0` distance): do-while executes exactly 1
    //    `MainUpdates` pass before `Wait(4)`.
    let (frames_0, _) = run_static_probe(
        data.clone(),
        vec![
            SceneOp::MoveObjectStatic {
                actor: ActorRef::Npc(1),
                x: npc1_start.x,
                y: npc1_start.y,
            },
            SceneOp::Wait(4),
            SceneOp::End,
        ],
        ActorRef::Npc(1),
    );
    let mut expected_0 = vec![ProbeFrame {
        objects_advanced: false,
        map_updated: false,
        camera_moved: false,
    }];
    expected_0.push(ProbeFrame {
        objects_advanced: true,
        map_updated: true,
        camera_moved: false,
    });
    expected_0.extend(
        [ProbeFrame {
            objects_advanced: false,
            map_updated: true,
            camera_moved: false,
        }; 4],
    );
    expected_0.push(ProbeFrame {
        objects_advanced: false,
        map_updated: false,
        camera_moved: false,
    });
    assert_eq!(frames_0, expected_0);

    // 3. Static camera proof: moving the leader (`PartyMember(0)`) 2 cells via
    //    `MoveObjectStatic` keeps the field camera frozen throughout the loop
    //    and does not replay leader velocity on the post-loop wait.
    let leader_origin = PixelPos::from_cell(Cell::new(8, 6));
    let (frames_cam, pos_cam) = run_static_probe(
        data,
        vec![
            SceneOp::MoveObjectStatic {
                actor: ActorRef::PartyMember(0),
                x: leader_origin.x + 32,
                y: leader_origin.y,
            },
            SceneOp::Wait(4),
            SceneOp::End,
        ],
        ActorRef::PartyMember(0),
    );
    assert_eq!(frames_cam, expected_2);
    assert!(
        frames_cam.iter().all(|f| !f.camera_moved),
        "Event_MoveObjectStatic must never move the field camera"
    );
    assert_eq!(
        pos_cam[1..=16]
            .iter()
            .map(|&(p, _)| p.x)
            .collect::<Vec<_>>(),
        (1..=16)
            .map(|pass| leader_origin.x + pass * 2)
            .collect::<Vec<_>>()
    );
}

struct DezoRun {
    rt: Runtime,
    leader_arrived_tick: usize,
    kyra_steps: Vec<(usize, PixelPos, Direction)>,
    raja_steps: Vec<(usize, PixelPos, Direction)>,
    arrived_tick: usize,
    fade_tick: usize,
    move_calls: u64,
    wait_calls: u64,
}

fn drive_reunion_on_dezo(
    data: GameData,
    battle_files: &psiv_data::BattleFiles,
    override_ops: Option<&'static [SceneOp]>,
) -> DezoRun {
    let mut rt = Runtime::new(
        data,
        0x0D4,
        Cell::new(30, 43),
        Direction::Up,
        StepFrames::DEFAULT,
    )
    .expect("DezoSpaceport runtime");
    rt.enable_battles(battle_files).expect("seed retail roster");
    rt.game.set_party([
        Some(CharId(0)),
        Some(CharId(5)),
        Some(CharId(3)),
        Some(CharId(7)),
        None,
    ]);
    rt.game.write(Flag::event(0xD9), true).unwrap();
    rt.game.write(Flag::event(0xDA), false).unwrap();
    // Apply map effect `0x68` so `NPCKyraSpaceport` (slot 0) and
    // `NPCRajaSpaceport` (slot 1) match live Dezo Spaceport load state.
    rt.change_map(MapId(0x0D4), Cell::new(30, 43), Direction::Up)
        .expect("reload DezoSpaceport with Elsydeon set");
    assert!(rt.map().npcs()[0].active, "Kyra active on DezoSpaceport");
    assert!(rt.map().npcs()[1].active, "Raja active on DezoSpaceport");
    assert_eq!(
        rt.map().npcs()[0].pixel_pos(),
        PixelPos { x: 0x1E0, y: 0x160 }
    );
    assert_eq!(
        rt.map().npcs()[1].pixel_pos(),
        PixelPos { x: 0x1F0, y: 0x160 }
    );

    if let Some(ops) = override_ops {
        let scene: &'static Scene = Box::leak(Box::new(Scene {
            name: "Cutscene_Reunion_Control",
            event: EventIndex(0x801F),
            ops,
        }));
        assert!(rt.install_runner(scene, EventIndex(0x801F)));
    } else {
        assert!(rt.start_event(0x801F));
    }

    let mut kyra_steps = Vec::new();
    let mut raja_steps = Vec::new();
    let mut first_fade_out_tick = None;
    let mut leader_arrived_tick = None;
    let mut raja_arrived_tick = None;
    let mut calls_during_move = 0u64;
    let mut calls_during_wait = 0u64;
    let mut prev_kyra = (PixelPos { x: 0x1E0, y: 0x160 }, Direction::Right);
    let mut prev_raja = (PixelPos { x: 0x1F0, y: 0x160 }, Direction::Left);
    let mut camera_at_leader_arrival = None;

    for tick in 0..4_000 {
        if !rt.scene_active() {
            break;
        }
        let before_calls = rt.map_updates().calls;
        let events = rt.tick(Input::Neutral);
        let call_delta = rt.map_updates().calls.saturating_sub(before_calls);

        for event in &events {
            assert!(
                !matches!(event, RuntimeEvent::SceneFaulted { .. }),
                "{event:?}"
            );
            if matches!(
                event,
                RuntimeEvent::SceneDialogue { .. } | RuntimeEvent::SceneDialogueResume
            ) {
                rt.dialogue_closed();
            }
            if first_fade_out_tick.is_none()
                && matches!(
                    event,
                    RuntimeEvent::ScenePresentation {
                        op: SceneOp::FadeOut,
                        ..
                    }
                )
            {
                first_fade_out_tick = Some(tick);
            }
        }
        if first_fade_out_tick.is_none() && rt.scene_active() && rt.map_id().0 == 0x0D4 {
            let leader = actor_draw_pixel(&rt, ActorRef::PartyMember(0));
            let kyra = actor_draw_pixel(&rt, ActorRef::Npc(0));
            let raja = actor_draw_pixel(&rt, ActorRef::Npc(1));
            if override_ops.is_none() {
                let live_kyra = &rt.map().npcs()[0];
                let live_raja = &rt.map().npcs()[1];
                assert_eq!(
                    (live_kyra.pixel_pos(), live_kyra.facing),
                    kyra,
                    "live map Kyra matches cast on tick {tick}"
                );
                assert_eq!(
                    (live_raja.pixel_pos(), live_raja.facing),
                    raja,
                    "live map Raja matches cast on tick {tick}"
                );
            }
            if leader_arrived_tick.is_none() && leader.0 == (PixelPos { x: 0x1E0, y: 0x1C0 }) {
                leader_arrived_tick = Some(tick);
                camera_at_leader_arrival = Some(rt.camera().raw());
                if override_ops.is_none() {
                    assert_eq!(
                        kyra, prev_kyra,
                        "Kyra must stay at starting position on Chaz's arrival frame (tick {tick})"
                    );
                    assert_eq!(
                        raja, prev_raja,
                        "Raja must stay at starting position on Chaz's arrival frame (tick {tick})"
                    );
                }
            }
            if kyra != prev_kyra {
                kyra_steps.push((tick, kyra.0, kyra.1));
                prev_kyra = kyra;
            }
            if raja != prev_raja {
                assert_eq!(
                    Some(rt.camera().raw()),
                    camera_at_leader_arrival,
                    "camera must stay fixed from Chaz's arrival frame through Raja pass {} (tick {tick})",
                    raja_steps.len() + 1
                );
                raja_steps.push((tick, raja.0, raja.1));
                calls_during_move += call_delta;
                if raja.0 == (PixelPos { x: 0x1F0, y: 0x1B0 }) && raja_arrived_tick.is_none() {
                    raja_arrived_tick = Some(tick);
                }
                prev_raja = raja;
            } else if raja_arrived_tick.is_some() {
                calls_during_wait += call_delta;
            }
        }
    }
    assert!(!rt.scene_active(), "Cutscene_Reunion finished");
    DezoRun {
        rt,
        leader_arrived_tick: leader_arrived_tick.expect("Chaz arrived at ($1E0,$1C0)"),
        kyra_steps,
        raja_steps,
        arrived_tick: raja_arrived_tick.unwrap_or(0),
        fade_tick: first_fade_out_tick.expect("first FadeOut observed"),
        move_calls: calls_during_move,
        wait_calls: calls_during_wait,
    }
}

#[test]
fn reunion_on_dezo_spaceport_drives_raja_kyra_updates_and_preserves_outcomes() {
    let Some((data, battle_files)) = crate::test_pack::try_both("maps/0D4_DezoSpaceport.json")
    else {
        return;
    };

    let DezoRun {
        rt,
        leader_arrived_tick,
        kyra_steps,
        raja_steps,
        arrived_tick,
        fade_tick,
        move_calls,
        wait_calls,
    } = drive_reunion_on_dezo(data.clone(), battle_files, None);

    let expected_kyra: Vec<PixelPos> = (1..=40)
        .map(|pass| PixelPos {
            x: 0x1E0,
            y: 0x160 + pass * 2,
        })
        .collect();
    let expected_raja: Vec<PixelPos> = (1..=40)
        .map(|pass| PixelPos {
            x: 0x1F0,
            y: 0x160 + pass * 2,
        })
        .collect();
    assert_eq!(
        kyra_steps.iter().map(|&(_, p, _)| p).collect::<Vec<_>>(),
        expected_kyra
    );
    assert_eq!(
        raja_steps.iter().map(|&(_, p, _)| p).collect::<Vec<_>>(),
        expected_raja
    );
    assert!(kyra_steps.iter().all(|&(_, _, dir)| dir == Direction::Down));
    assert!(raja_steps.iter().all(|&(_, _, dir)| dir == Direction::Down));
    assert_eq!(
        raja_steps[0].0,
        leader_arrived_tick + 1,
        "Raja pass 1 starts on the tick after Chaz's arrival frame"
    );
    assert_eq!(
        kyra_steps[0].0,
        leader_arrived_tick + 1,
        "Kyra pass 1 starts on the tick after Chaz's arrival frame"
    );
    assert!(raja_steps.windows(2).all(|w| w[1].0 == w[0].0 + 1));
    assert_eq!(
        move_calls, 40,
        "RunMapUpdates runs on all 40 MoveObjectStatic passes"
    );
    assert_eq!(
        wait_calls, 40,
        "Wait(40) runs 40 map-update passes after Raja arrives"
    );
    assert_eq!(
        fade_tick,
        arrived_tick + 41,
        "InitVramAndCram fires immediately after 40 post-arrival Wait(40) ticks"
    );

    // Unchanged final outcomes on Mota Spaceport (`0x0BF`).
    assert_eq!(rt.map_id().0, 0x0BF);
    assert_eq!(rt.world_index(), 0);
    assert!(rt.game().is_set(Flag::event(0xDA)));
    assert_eq!(rt.state().cell(), Cell::new(30, 28));
    assert_eq!(rt.state().facing(), Direction::Down);
    assert_eq!(
        rt.game().roster().get(CharId(2)).unwrap().equipment,
        [0x71, 0x88, 0xA0, 0x7C]
    );
    assert_eq!(
        rt.game().roster().get(CharId(4)).unwrap().equipment,
        [0x78, 0x00, 0x68, 0x67]
    );
    assert_eq!(
        rt.game().roster().get(CharId(6)).unwrap().equipment,
        [0x79, 0x00, 0x70, 0x6F]
    );
    assert_eq!(
        rt.game().roster().get(CharId(8)).unwrap().equipment,
        [0x62, 0x00, 0x6A, 0x59]
    );
    assert_eq!(
        rt.game().roster().get(CharId(9)).unwrap().equipment,
        [0x5D, 0x65, 0x69, 0x59]
    );

    // Negative control: original nonblocking `SetObjectDestination` skips the
    // 40-frame loop and never moves Raja.
    let mut legacy = scene_for(EventIndex(0x801F)).unwrap().ops.to_vec();
    legacy[2] = SceneOp::Presentation(PresentationOp::SetObjectDestination {
        slot: 1,
        x: 0x1F0,
        y: 0x1B0,
    });
    let bad = drive_reunion_on_dezo(
        data,
        battle_files,
        Some(Box::leak(legacy.into_boxed_slice())),
    );
    assert!(
        bad.raja_steps.is_empty(),
        "original SetObjectDestination never moves Raja"
    );
    assert_eq!(
        bad.fade_tick + 41,
        fade_tick,
        "original SetObjectDestination collapses Chaz's arrival frame and skips all 40 Raja passes"
    );
}
