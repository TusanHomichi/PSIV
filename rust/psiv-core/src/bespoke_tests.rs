use super::*;
use crate::battle::SliceRolls;
use crate::collision::CollisionGrid;
use crate::map::{MapId, Npc, NpcId};

fn map_with_npc(cell: Cell) -> FieldMap {
    let grid = CollisionGrid::filled(8, 8, 0).unwrap();
    FieldMap::new(
        MapId(0),
        grid,
        vec![],
        vec![Npc::new(NpcId(0), cell, Direction::Down)],
    )
    .unwrap()
}

fn map_with_object_pair() -> FieldMap {
    let grid = CollisionGrid::filled(8, 8, 0).unwrap();
    FieldMap::new(
        MapId(0),
        grid,
        vec![],
        vec![
            Npc::new(NpcId(0), Cell::new(2, 2), Direction::Right),
            Npc::new(NpcId(1), Cell::new(4, 5), Direction::Down),
        ],
    )
    .unwrap()
}

fn context<'a>(party: &'a [Cell], flags: BespokeFlags, frame: u16) -> BespokeContext<'a> {
    BespokeContext {
        frame,
        driver_pixels: (32, 16),
        party,
        flags,
    }
}

#[test]
fn a_fixed_attempt_keeps_the_facing_without_spending_rng() {
    let mut map = map_with_npc(Cell::new(2, 2));
    let kind = BespokeKind::Fixed {
        command: 4,
        speed: WanderSpeed::Selector0,
        leash: Leash {
            x_max: 2,
            y_max: 16,
            x: 2,
            y: 8,
        },
    };
    let mut set = BespokeSet::build(&map, &[(0, kind)]).unwrap();
    let mut rolls = SliceRolls::new(&[0x1234]);
    set.tick_one_for_npc(
        0,
        &mut map,
        &mut rolls,
        context(&[], BespokeFlags::default(), 0),
    );

    assert_eq!(map.npcs()[0].facing, Direction::Right);
    assert_eq!(map.npcs()[0].cell, Cell::new(2, 2));
    assert_eq!(rolls.drawn(), 0);
}

fn mouse(speed: WanderSpeed) -> BespokeKind {
    BespokeKind::Random {
        kind: BespokeRandom::Mouse,
        speed,
        leash: Leash {
            x_max: 16,
            y_max: 16,
            x: 8,
            y: 8,
        },
    }
}

#[test]
fn mouse_uses_one_shared_roll_when_its_timer_expires() {
    let mut map = map_with_npc(Cell::new(2, 2));
    let kind = mouse(WanderSpeed::Selector0);
    let mut set = BespokeSet::build(&map, &[(0, kind)]).unwrap();
    let mut rolls = SliceRolls::new(&[0]);
    set.tick_one_for_npc(
        0,
        &mut map,
        &mut rolls,
        context(&[], BespokeFlags::default(), 0),
    );

    assert_eq!(map.npcs()[0].facing, Direction::Up);
    assert_eq!(map.npcs()[0].cell, Cell::new(2, 1));
    assert_eq!(rolls.drawn(), 1);
    assert_eq!(set.get(0).unwrap().timer(), 0x20);
}

#[test]
fn a_flagged_random_routine_is_quiet_until_its_event_gate() {
    let mut map = map_with_npc(Cell::new(2, 2));
    let kind = BespokeKind::FlaggedRandom {
        flag: BespokeFlag::IgglanovaZema,
        kind: BespokeRandom::Igglanova,
        speed: WanderSpeed::Selector0,
        leash: Leash {
            x_max: 16,
            y_max: 16,
            x: 8,
            y: 8,
        },
    };
    let mut set = BespokeSet::build(&map, &[(0, kind)]).unwrap();
    let mut rolls = SliceRolls::new(&[2]);
    set.tick_one_for_npc(
        0,
        &mut map,
        &mut rolls,
        context(&[], BespokeFlags::default(), 0),
    );
    assert_eq!(rolls.drawn(), 0);
    assert_eq!(map.npcs()[0].cell, Cell::new(2, 2));

    let flags = BespokeFlags::default().with(BespokeFlag::IgglanovaZema);
    set.tick_one_for_npc(0, &mut map, &mut rolls, context(&[], flags, 0));
    assert_eq!(rolls.drawn(), 1);
    assert_eq!(map.npcs()[0].facing, Direction::Down);
}

#[test]
fn object_follow_uses_the_retail_horizontal_first_target() {
    let mut map = map_with_object_pair();
    let kind = BespokeKind::Follow {
        target: FollowTarget::PreviousObject,
        speed: WanderSpeed::Selector0,
        leash: Leash {
            x_max: 32,
            y_max: 32,
            x: 16,
            y: 16,
        },
    };
    let mut set = BespokeSet::build(&map, &[(1, kind)]).unwrap();
    let mut rolls = SliceRolls::new(&[]);

    set.tick_one_for_npc(
        1,
        &mut map,
        &mut rolls,
        context(&[], BespokeFlags::default(), 0),
    );

    assert_eq!(map.npcs()[1].facing, Direction::Left);
    assert_eq!(map.npcs()[1].cell, Cell::new(3, 5));
    assert_eq!(rolls.drawn(), 0);
}

#[test]
fn object_follow_uses_the_retail_vertical_direction_when_aligned() {
    let mut map = map_with_object_pair();
    map.set_npc_facing(0, Direction::Down).unwrap();
    map.set_npc_cell(1, Cell::new(2, 5)).unwrap();
    let kind = BespokeKind::Follow {
        target: FollowTarget::ObjectAt(0),
        speed: WanderSpeed::Selector0,
        leash: Leash {
            x_max: 32,
            y_max: 32,
            x: 16,
            y: 16,
        },
    };
    let mut set = BespokeSet::build(&map, &[(1, kind)]).unwrap();
    let mut rolls = SliceRolls::new(&[]);

    set.tick_one_for_npc(
        1,
        &mut map,
        &mut rolls,
        context(&[], BespokeFlags::default(), 0),
    );

    assert_eq!(map.npcs()[1].facing, Direction::Up);
    assert_eq!(map.npcs()[1].cell, Cell::new(2, 4));
    assert_eq!(rolls.drawn(), 0);
}

fn guard_pair() -> FieldMap {
    let grid = CollisionGrid::filled(12, 8, 0).unwrap();
    FieldMap::new(
        MapId(0),
        grid,
        vec![],
        vec![
            Npc::new(NpcId(0), Cell::new(5, 3), Direction::Down),
            Npc::new(NpcId(0), Cell::new(6, 3), Direction::Down),
        ],
    )
    .unwrap()
}

fn door_guard(after: &'static [u8]) -> BespokeKind {
    BespokeKind::FlaggedPattern {
        flag: BespokeFlag::EspMansionGuards,
        before: 2,
        after,
        speed: WanderSpeed::Selector0,
        // `FieldObj_EsperGuard`'s init: `$3C = $10`, `$3D = 0`, `$3E = 8`, `$3F = 0`.
        leash: Leash {
            x_max: 16,
            y_max: 0,
            x: 8,
            y: 0,
        },
    }
}

/// Runs `ticks` frames with the permission flag set and returns the cells.
fn run_guards(kinds: [BespokeKind; 2], ticks: u16) -> (Cell, Cell) {
    let mut map = guard_pair();
    let mut set = BespokeSet::build(&map, &[(0, kinds[0]), (1, kinds[1])]).unwrap();
    let mut rolls = SliceRolls::new(&[]);
    let flags = BespokeFlags::default().with(BespokeFlag::EspMansionGuards);
    for frame in 0..ticks {
        for npc in 0..2 {
            set.tick_one_for_npc(npc, &mut map, &mut rolls, context(&[], flags, frame));
        }
    }
    (map.npcs()[0].cell, map.npcs()[1].cell)
}

/// `loc_4A0A4` with the tables `loc_4A0EC` (`03 02 FF`) and `loc_4A0F0`
/// (`04 02 FF`): the first guard steps left once, the second right once, the
/// vertical command is refused by the `$3D = 0` leash, and the `$FF` latches
/// (`move.w #2, $1C(a4)`), so neither moves again however long the frames run.
#[test]
fn the_esper_door_guards_step_aside_once_and_stay() {
    let kinds = [
        door_guard(PATTERN_ESPER_GUARD),
        door_guard(PATTERN_ESPER_GUARD_SECOND),
    ];
    let (left, right) = run_guards(kinds, 600);
    assert_eq!(left, Cell::new(4, 3), "the first guard stepped left once");
    assert_eq!(
        right,
        Cell::new(7, 3),
        "the second guard stepped right once"
    );
    let (left_later, right_later) = run_guards(kinds, 6000);
    assert_eq!((left, right), (left_later, right_later), "the latch holds");
}

/// `loc_4A022` with the table `loc_4A05A` (`03 03 02 FF`) and
/// `move.w #3, $1C(a4)`: two steps left, the refused down, then idle for good.
#[test]
fn the_musk_cat_guard_steps_aside_twice_and_stays() {
    let kinds = [door_guard(PATTERN_MUSK_GUARD), BespokeKind::StaticAnimation];
    let (guard, _) = run_guards(kinds, 600);
    assert_eq!(guard, Cell::new(3, 3));
    let (later, _) = run_guards(kinds, 6000);
    assert_eq!(guard, later);
}

/// The looping routines (`loc_49FCE`: `clr.w $1C(a4)`) restart on `$FF`; the
/// latch is the guards' alone. A looped pattern still comes round again.
#[test]
fn a_looping_pattern_restarts_on_its_terminator() {
    let mut map = map_with_npc(Cell::new(2, 2));
    let kind = BespokeKind::Pattern {
        commands: &[4, 3, IDLE],
        speed: WanderSpeed::Selector0,
        leash: Leash {
            x_max: 16,
            y_max: 16,
            x: 8,
            y: 8,
        },
    };
    let mut set = BespokeSet::build(&map, &[(0, kind)]).unwrap();
    let mut rolls = SliceRolls::new(&[]);
    let mut visits = vec![map.npcs()[0].cell.x];
    for frame in 0..600 {
        set.tick_one_for_npc(
            0,
            &mut map,
            &mut rolls,
            context(&[], BespokeFlags::default(), frame),
        );
        let x = map.npcs()[0].cell.x;
        if visits.last() != Some(&x) {
            visits.push(x);
        }
    }
    assert!(
        visits.len() >= 6 && visits.starts_with(&[2, 3, 2, 3, 2]),
        "right, left, and round again: {visits:?}"
    );
}

#[test]
fn the_departing_routine_is_loc_489d6s_walk_up() {
    // `$BC`: `d0 = 1`, `d7 = 2`, `$3C..$3F` = `$20 $20 $10 $10`.
    assert_eq!(
        scene_routine_kind(0xBC),
        Some(BespokeKind::Departing {
            command: 1,
            speed: WanderSpeed::Selector2,
            leash: Leash {
                x_max: 0x20,
                y_max: 0x20,
                x: 0x10,
                y: 0x10,
            },
        })
    );
    // Negative control: a routine no transcribed scene writes.
    assert_eq!(scene_routine_kind(0x3C), None);
}

#[test]
fn a_departing_object_walks_through_the_party_but_not_a_wall() {
    let kind = scene_routine_kind(0xBC).unwrap();
    // The party stands on the cell above: `bclr #3, $2(a4)` turns
    // `loc_4A316` off, so the step is taken.
    let mut map = map_with_npc(Cell::new(2, 4));
    let mut set = BespokeSet::build(&map, &[]).unwrap();
    set.install(0, kind);
    let mut rolls = SliceRolls::new(&[]);
    let party = [Cell::new(2, 3)];
    set.tick_one_for_npc(
        0,
        &mut map,
        &mut rolls,
        context(&party, BespokeFlags::default(), 0),
    );
    assert_eq!(map.npcs()[0].cell, Cell::new(2, 3));
    assert_eq!(map.npcs()[0].facing, Direction::Up);
    assert_eq!(set.get(0).unwrap().leash().y, 0x0F);

    // A fixed walker with the same command stops for the party.
    let mut map = map_with_npc(Cell::new(2, 4));
    let fixed = BespokeKind::Fixed {
        command: 1,
        speed: WanderSpeed::Selector2,
        leash: kind.leash(),
    };
    let mut set = BespokeSet::build(&map, &[(0, fixed)]).unwrap();
    set.tick_one_for_npc(
        0,
        &mut map,
        &mut rolls,
        context(&party, BespokeFlags::default(), 0),
    );
    assert_eq!(map.npcs()[0].cell, Cell::new(2, 4));

    // Terrain still stops a departing object: the US build's
    // `FieldObj_NPCMove` checks collision, so it stands against a wall.
    let mut grid = CollisionGrid::filled(8, 8, 0).unwrap();
    // Raw `$8`, `CollisionType::Solid`.
    grid.set(Cell::new(2, 3), 0x8).unwrap();
    let mut map = FieldMap::new(
        MapId(0),
        grid,
        vec![],
        vec![Npc::new(NpcId(0), Cell::new(2, 4), Direction::Down)],
    )
    .unwrap();
    let mut set = BespokeSet::build(&map, &[]).unwrap();
    set.install(0, kind);
    set.tick_one_for_npc(
        0,
        &mut map,
        &mut rolls,
        context(&[], BespokeFlags::default(), 0),
    );
    assert_eq!(map.npcs()[0].cell, Cell::new(2, 4));
    assert_eq!(map.npcs()[0].facing, Direction::Up);
}

#[test]
fn install_replaces_and_keeps_object_order() {
    let map = map_with_object_pair();
    let mut set = BespokeSet::build(&map, &[(1, BespokeKind::StaticAnimation)]).unwrap();
    set.install(0, scene_routine_kind(0xBC).unwrap());
    set.install(1, scene_routine_kind(0xBC).unwrap());
    let order: Vec<usize> = set.actors().iter().map(BespokeActor::npc_index).collect();
    assert_eq!(order, vec![0, 1]);
    assert!(matches!(
        set.get(1).unwrap().kind(),
        BespokeKind::Departing { .. }
    ));
    set.remove(0);
    assert!(set.get(0).is_none());
}

#[test]
fn a_bespoke_step_draws_back_from_its_destination_at_its_own_speed() {
    let kind = scene_routine_kind(0xBC).unwrap();
    let frames = i32::from(kind.speed().frames());
    let mut map = map_with_npc(Cell::new(2, 4));
    let mut set = BespokeSet::build(&map, &[]).unwrap();
    set.install(0, kind);
    // Negative control: at rest the actor draws on its cell.
    assert_eq!(set.get(0).unwrap().render_offset_16ths(), (0, 0));
    let mut rolls = SliceRolls::new(&[]);
    let mut offsets = Vec::new();
    for _ in 0..frames {
        set.tick_one_for_npc(
            0,
            &mut map,
            &mut rolls,
            context(&[], BespokeFlags::default(), 0),
        );
        offsets.push(set.get(0).unwrap().render_offset_16ths());
    }
    // The object commits to the cell above on the step's first frame, and
    // the drawn offset runs from below it back to zero, one even share of
    // the cell per frame.
    assert_eq!(map.npcs()[0].cell, Cell::new(2, 3));
    let expected: Vec<(i32, i32)> = (1..=frames)
        .map(|n| {
            let travelled = (-n * crate::field::SUBCELL_UNITS).div_euclid(frames);
            if n == frames {
                (0, 0)
            } else {
                (0, travelled + crate::field::SUBCELL_UNITS)
            }
        })
        .collect();
    assert_eq!(offsets, expected);
    assert!(
        offsets
            .windows(2)
            .all(|w| w[1].1 < w[0].1 || w[1] == (0, 0))
    );
}

/// `FieldObj_StripClubCustomer` (`$34C`, `ps4.asm:99915-99948`): the init
/// clears `facing_dir`, so its first frame turns him up and writes `$39`
/// whatever he faced before; every 256th frame after that he turns back, with
/// `$38` facing down.
#[test]
fn the_strip_club_customer_turns_and_rewrites_his_line_every_256_frames() {
    let mut map = map_with_npc(Cell::new(2, 2));
    map.set_npc_facing(0, Direction::Up).unwrap();
    let kind = scene_routine_kind(0x34C).expect("the scene installs $34C");
    let mut set = BespokeSet::build(&map, &[(0, kind)]).unwrap();
    let mut rolls = SliceRolls::new(&[]);
    let mut seen = Vec::new();
    for frame in 0..=512u16 {
        set.tick_one_for_npc(
            0,
            &mut map,
            &mut rolls,
            context(&[], BespokeFlags::default(), frame),
        );
        seen.push((map.npcs()[0].facing, set.get(0).unwrap().dialogue_id()));
    }
    let up = (Direction::Up, Some(0x39));
    let down = (Direction::Down, Some(0x38));
    assert_eq!(seen[0], up, "the init's facing 0 reads down: he turns up");
    assert_eq!(seen[255], up);
    assert_eq!(seen[256], down);
    assert_eq!(seen[511], down);
    assert_eq!(seen[512], up);
    assert_eq!(map.npcs()[0].cell, Cell::new(2, 2), "he never steps");
}

#[test]
fn barrier_beams_keep_their_timer_visibility_and_pose_between_calls() {
    let mut map = map_with_object_pair();
    let mut set = BespokeSet::build(
        &map,
        &[
            (0, BespokeKind::BarrierBeam { even: false }),
            (1, BespokeKind::BarrierBeam { even: true }),
        ],
    )
    .unwrap();
    assert_eq!(set.actors()[0].beam_draw(), Some((true, 0)));
    assert_eq!(set.actors()[1].beam_draw(), Some((false, 0)));
    let mut rolls = SliceRolls::new(&[]);
    let mut ctx = context(&[], BespokeFlags::default(), 0);
    ctx.driver_pixels = (0x2F0, 0x380);
    for _ in 0..2 {
        for index in 0..2 {
            set.tick_one_for_npc(index, &mut map, &mut rolls, ctx);
        }
    }
    assert_eq!(set.actors()[0].beam_draw(), Some((false, 2)));
    assert_eq!(set.actors()[1].beam_draw(), Some((true, 2)));
    set.reveal_beams();
    for index in 0..2 {
        set.tick_one_for_npc(index, &mut map, &mut rolls, ctx);
    }
    assert_eq!(set.actors()[0].beam_draw(), Some((false, 3)));
    assert_eq!(set.actors()[1].beam_draw(), Some((true, 3)));
    ctx.driver_pixels = (0x2CF, 0x380);
    for index in 0..2 {
        set.tick_one_for_npc(index, &mut map, &mut rolls, ctx);
    }
    assert!(
        set.actors()
            .iter()
            .all(|actor| actor.beam_draw() == Some((false, 4)))
    );
    assert_eq!(rolls.drawn(), 0);
    for (x, y, visible) in [
        (0x2D0, 0x380, true),
        (0x320, 0x380, true),
        (0x321, 0x380, false),
        (0x2F0, 0x381, false),
        (0x2F0, 0, true),
    ] {
        let mut actor =
            BespokeSet::build(&map, &[(0, BespokeKind::BarrierBeam { even: true })]).unwrap();
        let mut ctx = context(&[], BespokeFlags::default(), 0);
        ctx.driver_pixels = (x, y);
        actor.reveal_beams();
        actor.tick_one_for_npc(0, &mut map, &mut rolls, ctx);
        assert_eq!(
            actor.actors()[0].beam_draw(),
            Some((visible, 1)),
            "({x:#x}, {y:#x})"
        );
    }
    assert_eq!(rolls.drawn(), 0);
}

#[test]
fn barrier_beam_mapping_follows_five_call_animate2_cadence() {
    let mut map = map_with_object_pair();
    let mut set = BespokeSet::build(
        &map,
        &[
            (0, BespokeKind::BarrierBeam { even: false }),
            (1, BespokeKind::PresentationOnly),
        ],
    )
    .unwrap();
    assert_eq!(set.actors()[0].beam_mapping(), Some(0));
    assert_eq!(set.actors()[1].beam_mapping(), None);

    let mut rolls = SliceRolls::new(&[]);
    let mut ctx = context(&[], BespokeFlags::default(), 0);
    ctx.driver_pixels = (0x2F0, 0x380);
    // Init writes duration 4; Animate2 decrements before testing, so calls
    // 1..=4 stay on mapping 0, call 5 advances to 1, call 10 to 2, call 15 to
    // 3, and call 20 wraps back to 0.
    for call in 1..=25u64 {
        set.tick_one_for_npc(0, &mut map, &mut rolls, ctx);
        let expected = ((call / 5) % 4) as u8;
        assert_eq!(
            set.actors()[0].beam_mapping(),
            Some(expected),
            "after call {call}"
        );
    }
    assert_eq!(rolls.drawn(), 0);
}

#[test]
fn object_cell_follower_tracks_exact_cell_when_target_is_between_steps() {
    // Object 0 = Tinkerbell (`ObjectCell(1)`), Object 1 = Rocky (`Fixed` right).
    let mut map = map_with_object_pair();
    map.set_npc_cell(0, Cell::new(2, 4)).unwrap();
    map.set_npc_cell(1, Cell::new(4, 4)).unwrap();
    let mut set = BespokeSet::build(
        &map,
        &[
            (
                0,
                BespokeKind::Follow {
                    target: FollowTarget::ObjectCell(1),
                    speed: WanderSpeed::Selector0,
                    leash: Leash {
                        x_max: 32,
                        y_max: 32,
                        x: 16,
                        y: 16,
                    },
                },
            ),
            (
                1,
                BespokeKind::Fixed {
                    command: 4, // right
                    speed: WanderSpeed::Selector0,
                    leash: Leash {
                        x_max: 4,
                        y_max: 4,
                        x: 2,
                        y: 2,
                    },
                },
            ),
        ],
    )
    .unwrap();
    let mut rolls = SliceRolls::new(&[]);
    let ctx = context(&[], BespokeFlags::default(), 0);

    // Frame 0: Rocky is idle at (4,4), so Tinkerbell latches (4,4) and begins
    // stepping right to (3,4); then Rocky begins stepping right to (5,4).
    set.tick_one_for_npc(0, &mut map, &mut rolls, ctx);
    set.tick_one_for_npc(1, &mut map, &mut rolls, ctx);
    assert_eq!(map.npcs()[0].cell, Cell::new(3, 4));
    assert_eq!(map.npcs()[1].cell, Cell::new(5, 4));
    assert!(set.get(1).unwrap().is_stepping());

    // Advance enough ticks for both steps to complete and for Tinkerbell to
    // follow Rocky to the cell immediately behind him.
    for frame in 1..=64u16 {
        let ctx = context(&[], BespokeFlags::default(), frame);
        set.tick_one_for_npc(0, &mut map, &mut rolls, ctx);
        set.tick_one_for_npc(1, &mut map, &mut rolls, ctx);
    }
    assert!(
        map.npcs()[0].cell.x > 3,
        "Tinkerbell must keep walking after Rocky, got {:?}",
        map.npcs()[0].cell
    );
    assert_eq!(rolls.drawn(), 0);
}

fn filtered_cardinal() -> BespokeKind {
    BespokeKind::Random {
        kind: BespokeRandom::FilteredCardinal,
        speed: WanderSpeed::Selector0,
        leash: Leash {
            x_max: 16,
            y_max: 16,
            x: 8,
            y: 8,
        },
    }
}

/// `loc_49E20` (`ps4.asm:96963-96965`): `subq.w #1, $1C(a4) / bpl` returns
/// before `loc_49E34`'s draw loop while the rolled timer runs down, exactly
/// as `loc_49DCA` (mouse) and `loc_49CEA` (Igglanova) do.
#[test]
fn the_filtered_cardinal_walker_waits_out_its_timer_before_drawing() {
    let mut map = map_with_npc(Cell::new(4, 4));
    let mut set = BespokeSet::build(&map, &[(0, filtered_cardinal())]).unwrap();
    // `$0B & 7` is 3, left, accepted at once; `$0B & $3F` arms 11 frames.
    let mut rolls = SliceRolls::new(&[0x0B]);
    let tick = |set: &mut BespokeSet, map: &mut FieldMap, rolls: &mut SliceRolls<'_>| {
        set.tick_one_for_npc(0, map, rolls, context(&[], BespokeFlags::default(), 0));
    };
    tick(&mut set, &mut map, &mut rolls);
    assert_eq!(rolls.drawn(), 1);
    assert_eq!(set.get(0).unwrap().timer(), 0x0B);
    assert_eq!(map.npcs()[0].cell, Cell::new(3, 4));

    // Finish the step, then the twelve countdown frames (11 down to -1):
    // only the last one draws again.
    let step = usize::from(set.actors[0].frames) - 1;
    for _ in 0..step + 11 {
        tick(&mut set, &mut map, &mut rolls);
    }
    assert_eq!(rolls.drawn(), 1, "no draw while the timer is non-negative");
    tick(&mut set, &mut map, &mut rolls);
    assert_eq!(rolls.drawn(), 2, "the timer passing below zero draws");
}

/// The cartridge's `subq.w` wraps; a timer restored at `i16::MIN` must not
/// panic the debug build.
#[test]
fn bespoke_random_timers_wrap_like_subq_w() {
    for kind in [
        BespokeRandom::Mouse,
        BespokeRandom::Igglanova,
        BespokeRandom::FilteredCardinal,
    ] {
        let mut map = map_with_npc(Cell::new(4, 4));
        let routine = BespokeKind::Random {
            kind,
            speed: WanderSpeed::Selector0,
            leash: Leash {
                x_max: 16,
                y_max: 16,
                x: 8,
                y: 8,
            },
        };
        let mut set = BespokeSet::build(&map, &[(0, routine)]).unwrap();
        set.actors[0].timer = i16::MIN;
        let mut rolls = SliceRolls::new(&[0x0B]);
        set.tick_one_for_npc(
            0,
            &mut map,
            &mut rolls,
            context(&[], BespokeFlags::default(), 0),
        );
        assert_eq!(rolls.drawn(), 0, "{kind:?}: i16::MIN - 1 wraps positive");
        assert_eq!(set.get(0).unwrap().timer(), i16::MAX, "{kind:?}");
    }
}

/// Built in any order, the set ticks and looks up in object order.
#[test]
fn a_set_built_out_of_order_keeps_object_order() {
    let map = map_with_object_pair();
    let set = BespokeSet::build(
        &map,
        &[
            (1, BespokeKind::SceneDriven),
            (0, BespokeKind::StaticAnimation),
        ],
    )
    .unwrap();
    let order: Vec<usize> = set.actors().iter().map(|actor| actor.npc_index).collect();
    assert_eq!(order, [0, 1]);
    assert_eq!(set.get(1).unwrap().kind, BespokeKind::SceneDriven);
    assert!(set.get(2).is_none());
}

#[test]
fn mouse_maps_every_fifth_object_pass_through_landing_then_resets_on_idle() {
    let mut map = map_with_npc(Cell::new(2, 2));
    let mut set = BespokeSet::build(&map, &[(0, mouse(WanderSpeed::Selector0))]).unwrap();
    let mut rolls = SliceRolls::new(&[0]);
    assert_eq!(set.get(0).unwrap().motion_mapping(), Some(0));
    // Three off-screen passes leave the movement state and RNG untouched.
    for _ in 0..3 {
        set.tick_offscreen(0);
    }
    assert_eq!(set.get(0).unwrap().timer(), 0);
    for pass in 1..=32 {
        set.tick_one_for_npc(
            0,
            &mut map,
            &mut rolls,
            context(&[], BespokeFlags::default(), pass - 1),
        );
        let actor = set.get(0).unwrap();
        assert_eq!(
            actor.motion_mapping(),
            Some((((pass + 3) / 5) & 1) as u8),
            "pass {pass}"
        );
        assert_eq!(actor.is_stepping(), pass < 32);
        assert_eq!(actor.timer(), 0x20);
    }
    assert_eq!(map.npcs()[0].cell, Cell::new(2, 1));
    set.tick_one_for_npc(
        0,
        &mut map,
        &mut rolls,
        context(&[], BespokeFlags::default(), 32),
    );
    assert_eq!(set.get(0).unwrap().motion_mapping(), Some(0));
    // NPCMove reset to (0,1), then Animate2 decremented the byte to zero.
    set.tick_offscreen(0);
    assert_eq!(set.get(0).unwrap().motion_mapping(), Some(1));
    assert_eq!(rolls.drawn(), 1);
}

#[test]
fn only_a_known_reset_recovers_the_mouse_phase_and_type_12_never_borrows_it() {
    let mut map = map_with_object_pair();
    let mut set = BespokeSet::build(
        &map,
        &[
            (0, mouse(WanderSpeed::Selector0)),
            (1, mouse(WanderSpeed::Selector1)),
        ],
    )
    .unwrap();
    let mut rolls = SliceRolls::new(&[0, 0]);
    set.clear_motion_animation(0);
    for _ in 0..5 {
        set.tick_offscreen(0);
        set.tick_offscreen(1);
    }
    assert_eq!(set.get(0).unwrap().motion_mapping(), None);
    assert_eq!(set.get(1).unwrap().motion_mapping(), None);
    for (npc, blocked) in [(0, Cell::new(3, 2)), (1, Cell::new(5, 5))] {
        set.tick_one_for_npc(
            npc,
            &mut map,
            &mut rolls,
            context(&[blocked], BespokeFlags::default(), 1),
        );
        assert!(!set.get(npc).unwrap().is_stepping());
    }
    assert_eq!(rolls.drawn(), 2);
    assert_eq!(set.get(0).unwrap().motion_mapping(), Some(0));
    assert_eq!(set.get(1).unwrap().motion_mapping(), None);
}
