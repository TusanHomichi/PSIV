//! `BranchIfActorCoord` and `DriftNpcs`.

use std::borrow::Cow;

use super::drift::{CoordCmp, NpcDrift};
use super::*;
use crate::map::{Npc, NpcId};
use crate::{Axis, CollisionGrid, Direction, Flag, MapId, SceneEffect};

/// A 64 x 64 map with objects standing at the given cells.
fn map_of(cells: &[(u16, u16)]) -> FieldMap {
    let npcs = cells
        .iter()
        .enumerate()
        .map(|(i, &(x, y))| Npc::new(NpcId(i as u16), Cell::new(x, y), Direction::Down))
        .collect();
    FieldMap::new(
        MapId(3),
        CollisionGrid::filled(64, 64, 0).unwrap(),
        vec![],
        npcs,
    )
    .unwrap()
}

/// Applies the position reports the way `Runtime::translate_scene_effect` does.
fn apply(map: &mut FieldMap, effects: &[SceneEffect]) {
    for effect in effects {
        if let SceneEffect::Presentation {
            op:
                SceneOp::Presentation {
                    op: crate::PresentationOp::NpcPixelPosition { npc, x, y },
                },
        } = effect
        {
            map.set_npc_pixel_position(*npc, *x, *y).unwrap();
        }
    }
}

fn cast(count: usize) -> Vec<ScriptedActor> {
    (0..count)
        .map(|i| ScriptedActor::new(ActorRef::Npc(i), Cell::new(0, 0), crate::Direction::Down))
        .collect()
}

#[test]
fn the_branch_conditions_are_the_unsigned_word_bcc_family() {
    use CoordCmp::{Above, AtLeast, AtMost, Below, Equal, NotEqual};
    // (cmp, coordinate, literal, expected): `cmpi.w #literal, coordinate`.
    let cases = [
        (Equal, 0x120, 0x120, true),
        (Equal, 0x11F, 0x120, false),
        (NotEqual, 0x120, 0x120, false),
        (NotEqual, 0x110, 0x120, true),
        (Below, 0x11F, 0x120, true),
        (Below, 0x120, 0x120, false),
        (AtMost, 0x120, 0x120, true),
        (AtMost, 0x121, 0x120, false),
        (Above, 0x121, 0x120, true),
        (Above, 0x120, 0x120, false),
        (AtLeast, 0x120, 0x120, true),
        (AtLeast, 0x11F, 0x120, false),
        // Unsigned: a word with the high bit set is above any small literal.
        (Above, 0xFFF0, 0x120, true),
        (Below, 0xFFF0, 0x120, false),
    ];
    for (cmp, coordinate, value, expected) in cases {
        assert_eq!(
            cmp.holds(coordinate, value),
            expected,
            "{cmp:?} {coordinate:#X} against {value:#X}"
        );
    }
}

static BRANCH: &[SceneOp] = &[
    SceneOp::BranchIfActorCoord {
        actor: ActorRef::Npc(0),
        axis: Axis::X,
        cmp: CoordCmp::Equal,
        value: 0x120,
        if_true: 1,
        if_false: 3,
    },
    SceneOp::SetFlag {
        flag: Flag::event(0x01),
        value: true,
    },
    SceneOp::End,
    SceneOp::SetFlag {
        flag: Flag::event(0x02),
        value: true,
    },
    SceneOp::End,
];

#[test]
fn a_coordinate_branch_takes_each_arm() {
    for (cell, flag) in [((18, 25), 0x01), ((19, 25), 0x02)] {
        let map = map_of(&[cell]);
        let mut state = GameState::new();
        let mut runner = SceneRunner::new(BRANCH, cast(1), StepFrames::default());
        runner.tick(&map, &mut state, SceneInput::None);
        assert!(runner.is_finished());
        assert!(state.is_set(Flag::event(flag)), "cell {cell:?}");
        assert!(!state.is_set(Flag::event(0x03 - flag)), "cell {cell:?}");
    }
}

#[test]
fn a_coordinate_branch_reads_the_live_sub_cell_pixel() {
    // Cell 18 is pixel $120; standing 8 px into the cell is $128.
    let mut map = map_of(&[(18, 25)]);
    map.set_npc_pixel_position(0, 0x128, 384).unwrap();
    let mut state = GameState::new();
    let mut runner = SceneRunner::new(BRANCH, cast(1), StepFrames::default());
    runner.tick(&map, &mut state, SceneInput::None);
    assert!(state.is_set(Flag::event(0x02)), "$128 is not $120");
}

#[test]
fn a_coordinate_branch_on_an_unknown_actor_faults() {
    let map = map_of(&[]);
    let mut state = GameState::new();
    let mut runner = SceneRunner::new(BRANCH, vec![], StepFrames::default());
    let effects = runner.tick(&map, &mut state, SceneInput::None);
    assert!(matches!(
        effects.last(),
        Some(SceneEffect::Faulted(SceneFault::UnknownActor {
            actor: ActorRef::Npc(0)
        }))
    ));
}

const LEFT: i32 = -0x4000;
const RIGHT: i32 = 0x8000;

static SLIDE: &[SceneOp] = &[
    SceneOp::DriftNpcs {
        drifts: Cow::Borrowed(&[
            NpcDrift {
                npc: 0,
                step_x: LEFT,
                step_y: 0,
            },
            NpcDrift {
                npc: 1,
                step_x: RIGHT,
                step_y: 0,
            },
        ]),
        frames: 64,
    },
    SceneOp::SetFlag {
        flag: Flag::event(0x01),
        value: true,
    },
];

static WRONG_SLIDE: &[SceneOp] = &[SceneOp::DriftNpcs {
    drifts: Cow::Borrowed(&[NpcDrift {
        npc: 0,
        // 17 px over 64 frames instead of 16.
        step_x: -0x4400,
        step_y: 0,
    }]),
    frames: 64,
}];

/// Runs `ops` to its end, applying position reports to the map as they come,
/// and returns the x pixel of each object after every tick.
fn slide(ops: &'static [SceneOp], objects: usize) -> (Vec<Vec<i32>>, GameState, FieldMap) {
    let mut map = map_of(&[(18, 25), (22, 25)][..objects]);
    let mut state = GameState::new();
    let mut runner = SceneRunner::new(ops, cast(objects), StepFrames::default());
    let mut frames = Vec::new();
    for _ in 0..200 {
        let effects = runner.tick(&map, &mut state, SceneInput::None);
        apply(&mut map, &effects);
        frames.push(
            map.npcs()
                .iter()
                .map(|npc| i32::from(npc.cell.x) * 16 + i32::from(npc.offset.x))
                .collect(),
        );
        if runner.is_finished() {
            break;
        }
    }
    assert!(runner.is_finished());
    (frames, state, map)
}

#[test]
fn objects_drift_at_their_step_constants_and_the_scene_waits_for_the_loop() {
    let (frames, state, _) = slide(SLIDE, 2);
    // Tick 1 runs the op; ticks 2..=65 are the 64 loop iterations, and the
    // caller resumes on tick 66, after the final update's VInt_Prepare.
    assert_eq!(frames.len(), 66);
    assert_eq!(frames[0], vec![0x120, 0x160], "the op itself moves nothing");
    // -0.25 px a frame: $120.0000 - $4000 is $11F.C000, so the first frame
    // already shows $11F; four frames make a whole pixel.
    assert_eq!(frames[1][0], 0x11F);
    assert_eq!(frames[4][0], 0x11F);
    assert_eq!(frames[5][0], 0x11E);
    // +0.5 px a frame: the first frame is still $160, the second $161.
    assert_eq!(frames[1][1], 0x160);
    assert_eq!(frames[2][1], 0x161);
    // Intermediate: after 32 frames, 8 px left and 16 px right.
    assert_eq!(frames[32], vec![0x118, 0x170]);
    // End: 16 px left, 32 px right.
    assert_eq!(frames[64], vec![0x110, 0x180]);
    assert!(state.is_set(Flag::event(0x01)), "the next op ran");

    let map = map_of(&[(18, 25), (22, 25)]);
    let mut state = GameState::new();
    let mut runner = SceneRunner::new(SLIDE, cast(2), StepFrames::default());
    for tick in 1..=65 {
        let effects = runner.tick(&map, &mut state, SceneInput::None);
        assert!(
            !state.is_set(Flag::event(0x01)),
            "next op waited through tick {tick}"
        );
        assert!(
            !runner.is_finished(),
            "final update is presented before return"
        );
        assert!(
            !effects
                .iter()
                .any(|effect| matches!(effect, SceneEffect::Finished))
        );
    }
    let effects = runner.tick(&map, &mut state, SceneInput::None);
    assert!(
        state.is_set(Flag::event(0x01)),
        "next tick runs the caller's flag write"
    );
    assert!(runner.is_finished());
    assert!(
        effects
            .iter()
            .any(|effect| matches!(effect, SceneEffect::Finished))
    );
}

#[test]
fn a_wrong_step_constant_misses_the_cartridges_end_position() {
    let (frames, _, _) = slide(WRONG_SLIDE, 1);
    let end = *frames.last().unwrap().first().unwrap();
    assert_ne!(end, 0x110, "-$4400 over 64 frames is 17 px, not 16");
    assert_eq!(end, 0x10F);
    let (frames, _, _) = slide(SLIDE, 2);
    assert_eq!(*frames.last().unwrap().first().unwrap(), 0x110);
}

/// The renderer draws a scene actor at its cell plus its offset in
/// sixteenths, so a drifting object's offset follows its whole-pixel
/// position every frame, as a stepped object's does: it glides a pixel at a
/// time and never jumps a cell (#163).
#[test]
fn a_drifting_actor_is_drawn_at_its_pixel_every_frame() {
    let mut map = map_of(&[(18, 25), (22, 25)]);
    let mut state = GameState::new();
    let mut runner = SceneRunner::new(SLIDE, cast(2), StepFrames::default());
    let mut drawn = Vec::new();
    for _ in 0..66 {
        let effects = runner.tick(&map, &mut state, SceneInput::None);
        apply(&mut map, &effects);
        let at = |npc: usize| {
            let actor = runner.actor(ActorRef::Npc(npc)).unwrap();
            let (dx, _) = actor.render_offset_16ths(StepFrames::default());
            i32::from(actor.cell.x) * 16 + dx
        };
        drawn.push(vec![at(0), at(1)]);
    }
    let (reported, _, _) = slide(SLIDE, 2);
    // Frame 0 runs the op itself and moves nothing; the drift's 64 frames
    // follow, then the caller resumes with the final position held.
    assert_eq!(
        drawn[1..],
        reported[1..],
        "drawn where the drift reports, every frame"
    );
    // A cell boundary is crossed one pixel at a time: $11F, then $11E.
    assert_eq!((drawn[4][0], drawn[5][0]), (0x11F, 0x11E));
    assert!(
        drawn[1..]
            .windows(2)
            .all(|pair| (pair[1][0] - pair[0][0]).abs() <= 1),
        "never more than a pixel a frame"
    );
}

#[test]
fn a_drift_reports_positions_to_the_runtime_every_frame() {
    let map = map_of(&[(18, 25), (22, 25)]);
    let mut state = GameState::new();
    let mut runner = SceneRunner::new(SLIDE, cast(2), StepFrames::default());
    let mut reports = 0;
    for _ in 0..65 {
        let effects = runner.tick(&map, &mut state, SceneInput::None);
        reports += effects
            .iter()
            .filter(|effect| {
                matches!(
                    effect,
                    SceneEffect::Presentation {
                        op: SceneOp::Presentation {
                            op: crate::PresentationOp::NpcPixelPosition { .. }
                        }
                    }
                )
            })
            .count();
    }
    assert_eq!(reports, 64 * 2, "one report per object per frame");
}

#[test]
fn a_drift_updates_the_branch_coordinate_even_without_a_runtime() {
    // The map here is never written: the overlay keeps the scene's own view.
    static THEN_BRANCH: &[SceneOp] = &[
        SceneOp::DriftNpcs {
            drifts: Cow::Borrowed(&[NpcDrift {
                npc: 0,
                step_x: LEFT,
                step_y: 0,
            }]),
            frames: 64,
        },
        SceneOp::BranchIfActorCoord {
            actor: ActorRef::Npc(0),
            axis: Axis::X,
            cmp: CoordCmp::Equal,
            value: 0x110,
            if_true: 2,
            if_false: 4,
        },
        SceneOp::SetFlag {
            flag: Flag::event(0x01),
            value: true,
        },
        SceneOp::End,
        SceneOp::SetFlag {
            flag: Flag::event(0x02),
            value: true,
        },
    ];
    let map = map_of(&[(18, 25)]);
    let mut state = GameState::new();
    let mut runner = SceneRunner::new(THEN_BRANCH, cast(1), StepFrames::default());
    for _ in 0..70 {
        runner.tick(&map, &mut state, SceneInput::None);
    }
    assert!(state.is_set(Flag::event(0x01)));
}

#[test]
fn a_drift_of_an_unknown_object_faults() {
    let map = map_of(&[(18, 25)]);
    let mut state = GameState::new();
    let mut runner = SceneRunner::new(SLIDE, cast(1), StepFrames::default());
    let effects = runner.tick(&map, &mut state, SceneInput::None);
    assert!(matches!(
        effects.last(),
        Some(SceneEffect::Faulted(SceneFault::UnknownActor {
            actor: ActorRef::Npc(1)
        }))
    ));
}

#[test]
fn the_drift_loop_runs_map_updates_like_do_main_updates_loop() {
    let map = map_of(&[(18, 25), (22, 25)]);
    let mut state = GameState::new();
    let mut runner = SceneRunner::new(SLIDE, cast(2), StepFrames::default());
    runner.tick(&map, &mut state, SceneInput::None);
    assert!(
        !runner.runs_map_updates(),
        "setup has not run an object update yet"
    );
    let mut update_frames = 0;
    for frame in 1..=64 {
        let completes_loop = runner.completes_map_update_loop();
        runner.tick(&map, &mut state, SceneInput::None);
        assert!(
            completes_loop,
            "object update {frame} owns RunMapUpdates, including the last"
        );
        if completes_loop || runner.runs_map_updates() {
            update_frames += 1;
        }
    }
    assert_eq!(update_frames, 64);
    assert!(
        !runner.runs_map_updates(),
        "the last drift frame has unblocked the loop"
    );
    assert!(
        !runner.completes_map_update_loop(),
        "the caller's next frame is outside the loop"
    );
}

/// `PlaceActor` is an absolute write to `$30`/`$34`: whatever sub-cell slide
/// an `Event_StepObject` left goes with the old position. Eight frames of a
/// one-pixel step leave the leader half a cell along; the placement lands him
/// on the cell exactly.
#[test]
fn a_placement_drops_the_slide_a_step_left() {
    static OPS: &[SceneOp] = &[
        SceneOp::StepObjectAlongFacing {
            actor: ActorRef::PartyMember(0),
            backwards: false,
            frames: 8,
        },
        SceneOp::PlaceActor {
            actor: ActorRef::PartyMember(0),
            x: 0x1F0,
            y: 0x1F0,
        },
    ];
    let map = map_of(&[]);
    let mut state = GameState::new();
    let leader = ActorRef::PartyMember(0);
    let mut runner = SceneRunner::new(
        OPS,
        vec![ScriptedActor::new(leader, Cell::new(5, 5), Direction::Down)],
        StepFrames::new(8).unwrap(),
    );
    let frames = StepFrames::new(8).unwrap();
    // The op's own tick and seven more: the step's eight frames.
    for _ in 0..7 {
        runner.tick(&map, &mut state, SceneInput::None);
        assert!(!runner.is_finished());
    }
    runner.tick(&map, &mut state, SceneInput::None);
    let stepped = runner.actor(leader).unwrap().clone();
    assert_eq!(
        stepped.render_offset_16ths(frames),
        (0, 8),
        "half a cell down"
    );
    for _ in 0..4 {
        runner.tick(&map, &mut state, SceneInput::None);
    }
    assert!(runner.is_finished());
    let placed = runner.actor(leader).unwrap().clone();
    assert_eq!(placed.cell, Cell::new(0x1F, 0x20));
    assert_eq!(placed.render_offset_16ths(frames), (0, 0));
}

#[test]
fn a_subcell_placement_preserves_its_pixel_remainder_across_vertical_steps() {
    static OPS: &[SceneOp] = &[
        SceneOp::PlaceActor {
            actor: ActorRef::PartyMember(0),
            x: 0x1E8,
            y: 0x1C0,
        },
        SceneOp::Wait { ticks: 1 },
        SceneOp::Face {
            actor: ActorRef::PartyMember(0),
            facing: Direction::Up,
        },
        SceneOp::StepObjectAlongFacing {
            actor: ActorRef::PartyMember(0),
            backwards: false,
            frames: 16,
        },
    ];
    let map = map_of(&[]);
    let mut state = GameState::new();
    let leader = ActorRef::PartyMember(0);
    let mut runner = SceneRunner::new(
        OPS,
        vec![ScriptedActor::new(leader, Cell::new(5, 5), Direction::Down)],
        StepFrames::new(8).unwrap(),
    );
    let frames = StepFrames::new(8).unwrap();
    runner.tick(&map, &mut state, SceneInput::None);
    let placed = runner.actor(leader).unwrap().clone();
    assert_eq!(placed.pixel_pos(), crate::PixelPos { x: 0x1E8, y: 0x1C0 });
    assert_eq!(placed.render_offset_16ths(frames), (8, 0));
    for _ in 0..32 {
        if runner.is_finished() {
            break;
        }
        runner.tick(&map, &mut state, SceneInput::None);
    }
    assert!(runner.is_finished());
    let stepped = runner.actor(leader).unwrap().clone();
    assert_eq!(stepped.pixel_pos(), crate::PixelPos { x: 0x1E8, y: 0x1B0 });
    assert_eq!(stepped.render_offset_16ths(frames), (8, 0));
}

/// Object row zero is pixel Y `-16` (`PixelPos::from_cell`), so a `PlaceActor`
/// at `y = -8` stands in row 0 with an 8-pixel slide, not in row 1 with a
/// negative one: the inverse floors, as `curr_y_pos + $10 >> 4` does.
#[test]
fn place_actor_on_row_zero_floors_into_row_zero() {
    static OPS: &[SceneOp] = &[SceneOp::PlaceActor {
        actor: ActorRef::Npc(0),
        x: 0x48,
        y: -8,
    }];
    let map = map_of(&[(4, 4)]);
    let mut state = GameState::new();
    let mut runner = SceneRunner::new(OPS, cast(1), StepFrames::default());
    runner.tick(&map, &mut state, SceneInput::None);
    let placed = runner.actor(ActorRef::Npc(0)).unwrap();
    assert_eq!(placed.cell, Cell::new(4, 0));
    assert_eq!(placed.slide, (8, 8));
    assert_eq!(placed.pixel_pos(), crate::PixelPos { x: 0x48, y: -8 });
    assert_eq!(pixel_cell(-1, -1), Cell::new(0, 0));
    assert_eq!(
        pixel_cell(-16, -17),
        Cell::new(0, 0),
        "clamped, not wrapped"
    );
    assert_eq!(pixel_cell(0x10, -16), Cell::new(1, 0));
}

/// A `PlaceActor` on a drifted object replaces the drift's overlay: the next
/// coordinate branch reads where the object was put, not where it drifted.
#[test]
fn place_actor_replaces_a_drifted_objects_overlay() {
    static DRIFTS: &[NpcDrift] = &[NpcDrift {
        npc: 0,
        step_x: 0x1_0000,
        step_y: 0,
    }];
    static OPS: &[SceneOp] = &[
        SceneOp::DriftNpcs {
            drifts: Cow::Borrowed(DRIFTS),
            frames: 2,
        },
        SceneOp::PlaceActor {
            actor: ActorRef::Npc(0),
            x: 0x200,
            y: 0x100,
        },
        SceneOp::Wait { ticks: 1 },
        SceneOp::BranchIfActorCoord {
            actor: ActorRef::Npc(0),
            axis: Axis::X,
            cmp: CoordCmp::Equal,
            value: 0x200,
            if_true: 5,
            if_false: 6,
        },
        SceneOp::End,
        SceneOp::SetFlag {
            flag: Flag::event(0x01),
            value: true,
        },
    ];
    // No runtime applies the reports: the overlay alone carries positions.
    let map = map_of(&[(18, 25)]);
    let mut state = GameState::new();
    let mut runner = SceneRunner::new(OPS, cast(1), StepFrames::default());
    for _ in 0..10 {
        runner.tick(&map, &mut state, SceneInput::None);
        if runner.is_finished() {
            break;
        }
    }
    assert!(runner.is_finished());
    assert!(state.is_set(Flag::event(0x01)), "the branch read x = $200");
}

/// `PlaceActor` and `PlacePartyFormation` are absolute writes: a walk step in
/// flight is dropped with the old position, or it would finish from there.
#[test]
fn absolute_placements_drop_a_step_in_flight() {
    static OPS: &[SceneOp] = &[
        SceneOp::PlaceActor {
            actor: ActorRef::Npc(0),
            x: 0x80,
            y: 0x70,
        },
        SceneOp::Object(crate::ObjectOp::PlacePartyFormation {
            positions: [(0x40, 0x30); crate::PARTY_SLOTS],
            facing: Direction::Left,
        }),
    ];
    let map = map_of(&[(4, 4)]);
    let mut state = GameState::new();
    let mut leader = ScriptedActor::new(ActorRef::PartyMember(0), Cell::new(9, 9), Direction::Up);
    leader.step = Some((Direction::Up, Cell::new(9, 10), 3));
    let mut npc = ScriptedActor::new(ActorRef::Npc(0), Cell::new(2, 2), Direction::Up);
    npc.step = Some((Direction::Up, Cell::new(2, 3), 3));
    let mut runner = SceneRunner::new(OPS, vec![leader, npc], StepFrames::default());
    runner.tick(&map, &mut state, SceneInput::None);
    for actor in [ActorRef::Npc(0), ActorRef::PartyMember(0)] {
        let placed = runner.actor(actor).unwrap();
        assert_eq!(placed.step, None, "{actor:?}");
        assert!(!placed.is_walking(), "{actor:?}");
    }
    assert_eq!(
        runner.actor(ActorRef::Npc(0)).unwrap().cell,
        Cell::new(8, 8)
    );
    assert_eq!(
        runner.actor(ActorRef::PartyMember(0)).unwrap().cell,
        Cell::new(4, 4)
    );
}

/// `ObjectOp::Spawn` into a slot the cast already has is a fresh object: the
/// old one's slide, pace and animation go with it.
#[test]
fn a_spawn_into_a_cast_slot_starts_a_fresh_object() {
    static OPS: &[SceneOp] = &[SceneOp::Object(crate::ObjectOp::Spawn {
        slot: 0,
        routine: 0x38,
        art_tile: 0,
        x: 0x60,
        y: 0x50,
        solid: true,
    })];
    let map = map_of(&[(4, 4)]);
    let mut state = GameState::new();
    let mut old = ScriptedActor::new(ActorRef::Npc(0), Cell::new(2, 2), Direction::Up);
    old.slide = (5, -3);
    old.pace = StepFrames::new(4).ok();
    old.animation = Some(crate::ActorAnimation {
        word: 0,
        index: 0,
        duration: 2,
        durations: Cow::Borrowed(&[2]),
    });
    let mut runner = SceneRunner::new(OPS, vec![old], StepFrames::default());
    runner.tick(&map, &mut state, SceneInput::None);
    let fresh = runner.actor(ActorRef::Npc(0)).unwrap();
    assert_eq!(fresh.cell, Cell::new(6, 6));
    assert_eq!(fresh.slide, (0, 0));
    assert_eq!(fresh.pace, None);
    assert_eq!(fresh.animation, None);
    assert_eq!(fresh.facing, Direction::Down);
}
