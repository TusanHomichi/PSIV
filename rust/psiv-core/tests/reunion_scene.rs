//! Core regressions for `Cutscene_Reunion` (`$801F`, `$078A7C..$078D2F`) and
//! `Event_MoveObjectStatic` (`$05AA46`, call `$078AAA`, #576).

mod common;

use psiv_core::{
    ActorRef, Cell, CharId, CollisionGrid, Direction, EventIndex, FieldMap, Flag, GameState, MapId,
    Npc, NpcId, PixelPos, PresentationOp, SceneEffect, SceneInput, SceneOp, SceneRunner,
    SceneUpdatePolicy, ScriptedActor, StepFrames, SubCellOffset, scene_for,
};

const REUNION_EVENT: EventIndex = EventIndex(0x801F);

fn test_map() -> FieldMap {
    let grid = CollisionGrid::filled(64, 64, 0).expect("64x64 grid");
    let npc = |id: u16, cell: Cell, facing: Direction| Npc {
        id: NpcId(id),
        cell,
        offset: SubCellOffset::ALIGNED,
        facing,
        active: true,
        camera_bypass: false,
        interactable: true,
        talkable: true,
    };
    FieldMap::new(
        MapId(0x0D4),
        grid,
        vec![],
        vec![
            npc(0x2CC, Cell::new(30, 23), Direction::Right),
            npc(0x2C8, Cell::new(31, 23), Direction::Left),
        ],
    )
    .expect("dezo spaceport test map")
}

fn actor_pixel(runner: &SceneRunner, actor: ActorRef) -> PixelPos {
    let entry = runner.actor(actor).expect("actor in cast");
    let origin = PixelPos::from_cell(entry.cell);
    let (dx, dy) = entry.render_offset_16ths(StepFrames::DEFAULT);
    PixelPos {
        x: origin.x + dx,
        y: origin.y + dy,
    }
}

#[derive(Debug)]
struct ReunionTrace {
    leader_arrival_tick: Option<usize>,
    kyra_at_leader_arrival: Option<(PixelPos, Direction)>,
    raja_at_leader_arrival: Option<(PixelPos, Direction)>,
    camera_hold_at_leader_arrival: Option<bool>,
    main_update_ticks: usize,
    raja_positions: Vec<(usize, PixelPos, Direction)>,
    kyra_positions: Vec<(usize, PixelPos, Direction)>,
    raja_arrival_tick: Option<usize>,
    kyra_walking_at_release: Option<bool>,
    first_wait_tick: Option<usize>,
    wait_map_only_ticks: usize,
    first_fade_out_tick: Option<usize>,
    camera_holds: Vec<bool>,
    world_indices: Vec<u8>,
    loaded_maps: Vec<u16>,
    dialogues: Vec<u16>,
    returned: Option<u16>,
}

fn run_reunion(
    ops: Vec<SceneOp>,
    leader_start: Cell,
    kyra_start: Cell,
    raja_start: Cell,
) -> (ReunionTrace, GameState) {
    let map = test_map();
    let mut state = GameState::new();
    state.set_party([
        Some(CharId(0)),
        Some(CharId(5)),
        Some(CharId(3)),
        Some(CharId(7)),
        None,
    ]);
    for id in [2, 4, 6, 8, 9] {
        state
            .roster_mut()
            .seat(CharId(id), common::stats())
            .unwrap();
    }
    state.write(Flag::event(0xD9), true).unwrap();

    let cast = vec![
        ScriptedActor::new(ActorRef::PartyMember(0), leader_start, Direction::Up),
        ScriptedActor::new(ActorRef::Npc(0), kyra_start, Direction::Right),
        ScriptedActor::new(ActorRef::Npc(1), raja_start, Direction::Left),
    ];
    let mut runner = SceneRunner::from_vec(ops, cast, StepFrames::DEFAULT);

    let mut trace = ReunionTrace {
        leader_arrival_tick: None,
        kyra_at_leader_arrival: None,
        raja_at_leader_arrival: None,
        camera_hold_at_leader_arrival: None,
        main_update_ticks: 0,
        raja_positions: Vec::new(),
        kyra_positions: Vec::new(),
        raja_arrival_tick: None,
        kyra_walking_at_release: None,
        first_wait_tick: None,
        wait_map_only_ticks: 0,
        first_fade_out_tick: None,
        camera_holds: Vec::new(),
        world_indices: Vec::new(),
        loaded_maps: Vec::new(),
        dialogues: Vec::new(),
        returned: None,
    };

    let mut next_input = SceneInput::None;
    let mut after_main_updates = false;
    for tick in 0..2_000 {
        if runner.is_finished() {
            break;
        }
        let effects = runner.tick(&map, &mut state, next_input);
        next_input = SceneInput::None;
        if runner.awaits_palette() {
            runner.release_palette(1);
        }
        let policy = runner.update_policy();
        if trace.first_fade_out_tick.is_none() {
            if policy == SceneUpdatePolicy::MainUpdates {
                trace.main_update_ticks += 1;
                trace.raja_positions.push((
                    tick,
                    actor_pixel(&runner, ActorRef::Npc(1)),
                    runner.actor(ActorRef::Npc(1)).unwrap().facing,
                ));
                trace.kyra_positions.push((
                    tick,
                    actor_pixel(&runner, ActorRef::Npc(0)),
                    runner.actor(ActorRef::Npc(0)).unwrap().facing,
                ));
                trace.camera_holds.push(runner.holds_static_camera());
                after_main_updates = true;
            } else if after_main_updates && policy == SceneUpdatePolicy::MapOnly {
                if trace.first_wait_tick.is_none() {
                    trace.first_wait_tick = Some(tick);
                    trace.kyra_walking_at_release =
                        Some(runner.actor(ActorRef::Npc(0)).unwrap().is_walking());
                }
                trace.wait_map_only_ticks += 1;
            }
        }
        for effect in effects {
            match effect {
                SceneEffect::Faulted(fault) => panic!("unexpected fault at tick {tick}: {fault:?}"),
                SceneEffect::ActorArrived {
                    actor: ActorRef::PartyMember(0),
                    ..
                } if trace.leader_arrival_tick.is_none() => {
                    trace.leader_arrival_tick = Some(tick);
                    trace.kyra_at_leader_arrival = Some((
                        actor_pixel(&runner, ActorRef::Npc(0)),
                        runner.actor(ActorRef::Npc(0)).unwrap().facing,
                    ));
                    trace.raja_at_leader_arrival = Some((
                        actor_pixel(&runner, ActorRef::Npc(1)),
                        runner.actor(ActorRef::Npc(1)).unwrap().facing,
                    ));
                    trace.camera_hold_at_leader_arrival = Some(runner.holds_static_camera());
                }
                SceneEffect::ActorArrived {
                    actor: ActorRef::Npc(1),
                    ..
                } => {
                    if trace.raja_arrival_tick.is_none() {
                        trace.raja_arrival_tick = Some(tick);
                    }
                }
                SceneEffect::DialogueOpen(id) => {
                    trace.dialogues.push(id.0);
                    next_input = SceneInput::DialogueClosed;
                }
                SceneEffect::MapRequested {
                    op: SceneOp::LoadMap { map: target, .. },
                } => {
                    trace.loaded_maps.push(target);
                    next_input = SceneInput::MapLoaded;
                }
                SceneEffect::WorldIndexSet { world } => trace.world_indices.push(world),
                SceneEffect::Returned { value } => trace.returned = Some(value),
                SceneEffect::Presentation {
                    op: SceneOp::FadeOut,
                } if trace.first_fade_out_tick.is_none() => {
                    trace.first_fade_out_tick = Some(tick);
                }
                _ => {}
            }
        }
    }
    assert!(runner.is_finished(), "Cutscene_Reunion must finish");
    (trace, state)
}

#[test]
fn reunion_blocks_on_static_object_arrival_across_distances_and_already_arrived() {
    let scene = scene_for(REUNION_EVENT).expect("Cutscene_Reunion registered");
    assert_eq!(scene.ops.len(), 38);
    assert_eq!(
        scene.ops[1],
        SceneOp::SetActorDest {
            actor: ActorRef::Npc(0),
            x: 0x1E0,
            y: 0x1B0,
        },
        "op 1 keeps the nonblocking destination write on $FFFFC300 distinct"
    );
    assert_eq!(
        scene.ops[2],
        SceneOp::MoveObjectStatic {
            actor: ActorRef::Npc(1),
            x: 0x1F0,
            y: 0x1B0,
        },
        "op 2 blocks via Event_MoveObjectStatic on $FFFFC340"
    );

    // 1. Retail starting state on Dezo Spaceport (`0x0D4`):
    //    Chaz at `(30, 43)` walks 14 cells (112 ticks) to `(30, 29)`,
    //    Kyra `(30, 23)` and Raja `(31, 23)` walk 5 cells (40 `MainUpdates` passes)
    //    down to `(30, 28)` / `(31, 28)`, followed by `Wait(40)` (`MapOnly`) and
    //    `InitVramAndCram`.
    let (retail, state) = run_reunion(
        scene.ops.to_vec(),
        Cell::new(30, 43),
        Cell::new(30, 23),
        Cell::new(31, 23),
    );
    assert_eq!(retail.main_update_ticks, 40);
    assert_eq!(retail.wait_map_only_ticks, 40);
    let expected_raja: Vec<PixelPos> = (1..=40)
        .map(|pass| PixelPos {
            x: 0x1F0,
            y: 0x160 + pass * 2,
        })
        .collect();
    let expected_kyra: Vec<PixelPos> = (1..=40)
        .map(|pass| PixelPos {
            x: 0x1E0,
            y: 0x160 + pass * 2,
        })
        .collect();
    assert_eq!(
        retail
            .raja_positions
            .iter()
            .map(|&(_, pos, _)| pos)
            .collect::<Vec<_>>(),
        expected_raja
    );
    assert_eq!(
        retail
            .kyra_positions
            .iter()
            .map(|&(_, pos, _)| pos)
            .collect::<Vec<_>>(),
        expected_kyra
    );
    assert!(
        retail
            .raja_positions
            .iter()
            .all(|&(_, _, dir)| dir == Direction::Down)
    );
    assert!(
        retail
            .kyra_positions
            .iter()
            .all(|&(_, _, dir)| dir == Direction::Down)
    );
    // Chaz's final walking frame (`Event_MoveCharacter`, `$05AAC4`) stays
    // separate from Raja & Kyra's pass 1: on Chaz's arrival tick both NPCs are
    // still at their starting cells and camera hold is false; pass 1 begins on
    // the following tick with camera hold true across all 40 passes.
    let leader_arrival = retail.leader_arrival_tick.expect("Chaz arrived");
    assert_eq!(
        retail.kyra_at_leader_arrival,
        Some((PixelPos { x: 0x1E0, y: 0x160 }, Direction::Right))
    );
    assert_eq!(
        retail.raja_at_leader_arrival,
        Some((PixelPos { x: 0x1F0, y: 0x160 }, Direction::Left))
    );
    assert_eq!(retail.camera_hold_at_leader_arrival, Some(false));
    assert_eq!(
        retail.raja_positions[0].0,
        leader_arrival + 1,
        "Raja pass 1 begins on the tick after Chaz's final walking frame"
    );
    assert!(
        retail.camera_holds.iter().all(|&held| held),
        "Event_MoveObjectStatic holds the camera static across all 40 passes"
    );
    let arrival = retail.raja_arrival_tick.expect("Raja arrived");
    let wait_start = retail.first_wait_tick.expect("Wait(40) started");
    let fade_start = retail.first_fade_out_tick.expect("InitVramAndCram started");
    assert_eq!(
        wait_start,
        arrival + 1,
        "Wait(40) begins on the tick after Raja's arrival frame"
    );
    assert_eq!(
        fade_start,
        wait_start + 40,
        "InitVramAndCram begins immediately after Wait(40)"
    );
    // Persistent outcomes and party configuration remain unchanged.
    assert_eq!(retail.world_indices, [0]);
    assert_eq!(retail.loaded_maps, [0x0BF, 0x0BF]);
    assert_eq!(retail.dialogues, [0, 1]);
    assert_eq!(retail.returned, Some(0));
    assert!(state.is_set(Flag::event(0xDA)));
    assert_eq!(
        state.roster().get(CharId(2)).unwrap().equipment,
        [0x71, 0x88, 0xA0, 0x7C]
    );
    assert_eq!(
        state.roster().get(CharId(4)).unwrap().equipment,
        [0x78, 0x00, 0x68, 0x67]
    );
    assert_eq!(
        state.roster().get(CharId(6)).unwrap().equipment,
        [0x79, 0x00, 0x70, 0x6F]
    );
    assert_eq!(
        state.roster().get(CharId(8)).unwrap().equipment,
        [0x62, 0x00, 0x6A, 0x59]
    );
    assert_eq!(
        state.roster().get(CharId(9)).unwrap().equipment,
        [0x5D, 0x65, 0x69, 0x59]
    );

    // 2. Closer starting distance (2 cells = 16 frames) for Raja while Kyra is
    //    still 5 cells away: rejects any fixed-count delay and proves Op 1's
    //    nonblocking destination write does not block Op 2's release.
    let (closer, _) = run_reunion(
        scene.ops.to_vec(),
        Cell::new(30, 29),
        Cell::new(30, 23),
        Cell::new(31, 26),
    );
    assert_eq!(closer.main_update_ticks, 16);
    assert_eq!(closer.wait_map_only_ticks, 40);
    assert_eq!(
        closer.kyra_walking_at_release,
        Some(true),
        "Op 2 releases when Raja arrives even while Kyra is still walking"
    );
    assert_eq!(
        closer.raja_positions.last().map(|&(_, p, _)| p),
        Some(PixelPos { x: 0x1F0, y: 0x1B0 })
    );
    assert_eq!(
        closer.first_wait_tick.unwrap(),
        closer.raja_arrival_tick.unwrap() + 1
    );

    // 3. Two-axis path (`($1D0,$180)` -> `($1F0,$1B0)`): X-first (16 ticks Right),
    //    then Y (24 ticks Down) = 40 `MainUpdates` passes.
    let (two_axis, _) = run_reunion(
        scene.ops.to_vec(),
        Cell::new(30, 29),
        Cell::new(30, 23),
        Cell::new(29, 25),
    );
    assert_eq!(two_axis.main_update_ticks, 40);
    assert!(
        two_axis.raja_positions[..16]
            .iter()
            .all(|&(_, p, dir)| p.y == 0x180 && dir == Direction::Right)
    );
    assert!(
        two_axis.raja_positions[16..]
            .iter()
            .all(|&(_, p, dir)| p.x == 0x1F0 && dir == Direction::Down)
    );
    assert_eq!(
        two_axis.raja_positions[39].1,
        PixelPos { x: 0x1F0, y: 0x1B0 }
    );

    // 4. Already-arrived object (`($1F0,$1B0)`): do-while semantics run
    //    exactly 1 `MainUpdates` pass, preserve facing, and release on the next tick.
    let (already, _) = run_reunion(
        scene.ops.to_vec(),
        Cell::new(30, 29),
        Cell::new(30, 23),
        Cell::new(31, 28),
    );
    assert_eq!(already.main_update_ticks, 1);
    assert_eq!(already.wait_map_only_ticks, 40);
    assert_eq!(already.raja_positions.len(), 1);
    assert_eq!(already.raja_positions[0].1, PixelPos { x: 0x1F0, y: 0x1B0 });
    assert_eq!(already.raja_positions[0].2, Direction::Left);
    assert_eq!(
        already.first_wait_tick.unwrap(),
        already.raja_arrival_tick.unwrap() + 1
    );
}

#[test]
fn negative_control_nonblocking_set_object_destination_fails_reunion_contract() {
    let scene = scene_for(REUNION_EVENT).expect("Cutscene_Reunion registered");
    let mut legacy = scene.ops.to_vec();
    legacy[2] = SceneOp::Presentation(PresentationOp::SetObjectDestination {
        slot: 1,
        x: 0x1F0,
        y: 0x1B0,
    });

    let (good, _) = run_reunion(
        scene.ops.to_vec(),
        Cell::new(30, 43),
        Cell::new(30, 23),
        Cell::new(31, 23),
    );
    let (bad, _) = run_reunion(
        legacy,
        Cell::new(30, 43),
        Cell::new(30, 23),
        Cell::new(31, 23),
    );
    assert_eq!(bad.main_update_ticks, 0);
    assert_eq!(bad.raja_arrival_tick, None);
    assert_eq!(
        bad.first_fade_out_tick.unwrap() + 41,
        good.first_fade_out_tick.unwrap(),
        "original nonblocking SetObjectDestination collapses Chaz's arrival frame and skips all 40 motion-loop frames"
    );
}
