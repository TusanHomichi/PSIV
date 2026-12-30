//! Frame-by-frame timing and update-policy checks for `Event_StrengthTowerTop`
//! (`$005E`, `$070E4E..$071101`) and `Event_CourageTowerTop` (`$005F`,
//! `$071102..$071449`) (#573).
//!
//! Both scenes live in `rust/psiv-core/src/scenes/dezo_endgame.rs`. Every
//! retail `DoMainUpdatesLoop` (`$05A73C`) wait runs `Field_UpdateObjects` and
//! `RunMapUpdates` (`SceneUpdatePolicy::MainUpdates`), while both 8-pass
//! `Event_StepObject` (`$05A99E`) loops in Strength Tower step guards 5 and 6
//! (`$FFFFC440`/`$FFFFC480`) down 1 pixel per pass with `RunMapUpdates` and no
//! `Field_UpdateObjects` (`SceneUpdatePolicy::MapOnly`). `ObjectAnimation`
//! carries presentation metadata only and never blocks.
//!
//! Deferred to `#565`: Strength's closing pan back to `Character_1` (`$0710E4`)
//! and Courage's final `$071426` 30-frame wait + closing pan (`$07143C`).
//! Deferred to `#164`: Courage's `Event_UpdateObjFacing` frame (`$07110A`).

use psiv_core::{
    ActorRef, CameraSubject, Cell, CharId, CollisionGrid, Direction, FieldMap, Flag, GameState,
    MapId, Npc, NpcId, PixelPos, PresentationOp, SceneEffect, SceneInput, SceneOp, SceneRunner,
    SceneUpdatePolicy, ScriptedActor, StepFrames, SubCellOffset,
};

fn scene_ops(name: &str) -> &'static [SceneOp] {
    psiv_core::SCENES
        .iter()
        .find(|s| s.name == name)
        .unwrap_or_else(|| panic!("{name} is registered"))
        .ops
}

fn frame_line(effects: &[SceneEffect], runner: &SceneRunner) -> String {
    let mut parts = Vec::new();
    for effect in effects {
        let part = match effect {
            SceneEffect::Presentation { op } => match op {
                SceneOp::PanCamera {
                    subject: CameraSubject::At { x, y },
                    speed,
                } => format!("pan {x:X},{y:X}@{speed}"),
                SceneOp::ObjectAnimation {
                    slot,
                    object_id,
                    frames,
                    ..
                } => format!("anim {object_id:X}@{slot}({frames})"),
                SceneOp::Presentation(PresentationOp::NpcPixelPosition { npc, x, y }) => {
                    format!("npc{npc}@{x},{y}")
                }
                SceneOp::PlaySound(id) => format!("sound {id:02X}"),
                other => format!("{other:?}"),
            },
            SceneEffect::ActorFaced { actor, facing } => match actor {
                ActorRef::Npc(slot) => format!("face npc{slot} {facing:?}"),
                _ => format!("face {facing:?}"),
            },
            SceneEffect::FlagChanged { flag, value } => format!("flag {:02X}={value}", flag.id),
            SceneEffect::Faulted(fault) => format!("fault {fault:?}"),
            _ => continue,
        };
        parts.push(part);
    }
    let tail = if runner.is_finished() {
        "end"
    } else {
        match runner.update_policy() {
            SceneUpdatePolicy::MainUpdates => "main",
            SceneUpdatePolicy::MapOnly => "map",
            SceneUpdatePolicy::VIntOnly => "vint",
        }
    };
    parts.push(tail.to_owned());
    parts.join(", ")
}

struct Trace {
    runs: Vec<(String, usize)>,
    ticks: usize,
    flag_set_tick: Option<(u16, usize)>,
    guard_pixels: (Option<PixelPos>, Option<PixelPos>),
    guard5_history: Vec<PixelPos>,
    guard6_history: Vec<PixelPos>,
}

/// Builds a map with the seven Strength Tower F4 object slots (`0..=6`),
/// seeding guards 5 and 6 at their retail US pixel coordinates:
/// slot 5 (`$FFFFC440`) at `(480, 488)` (`cell (30, 31) + sub-cell (0, 8)`),
/// slot 6 (`$FFFFC480`) at `(512, 480)` (`cell (32, 31)`).
fn tower_map() -> (FieldMap, Vec<ScriptedActor>) {
    let mut npcs: Vec<Npc> = (0..5)
        .map(|i| Npc::new(NpcId(0x74), Cell::new(30 + i, 29), Direction::Down))
        .collect();
    let mut guard5 = Npc::new(NpcId(0x2A8), Cell::new(30, 31), Direction::Down);
    guard5.offset = SubCellOffset { x: 0, y: 8 };
    let guard6 = Npc::new(NpcId(0x2A8), Cell::new(32, 31), Direction::Down);
    npcs.push(guard5);
    npcs.push(guard6);

    let grid = CollisionGrid::filled(40, 40, 0).expect("40x40 grid");
    let map = FieldMap::new(MapId(0x0F6), grid, vec![], npcs).expect("tower map");
    let mut cast = vec![ScriptedActor::new(
        ActorRef::PartyMember(0),
        Cell::new(30, 38),
        Direction::Up,
    )];
    for (slot, npc) in map.npcs().iter().enumerate() {
        cast.push(ScriptedActor::with_offset(
            ActorRef::Npc(slot),
            npc.cell,
            npc.facing,
            npc.offset,
        ));
    }
    (map, cast)
}

/// Drives `ops` frame by frame, answering each `PanCamera` on the following
/// tick, and records run-length encoded frame lines plus completion boundary.
fn run_scene(ops: &'static [SceneOp], expected_flag: u16) -> Trace {
    let (map, cast) = tower_map();
    let mut state = GameState::new();
    state.set_party([Some(CharId(0)), None, None, None, None]);
    let mut runner = SceneRunner::new(ops, cast, StepFrames::new(8).unwrap());
    let mut input = SceneInput::None;
    let mut runs: Vec<(String, usize)> = Vec::new();
    let mut ticks = 0usize;
    let mut flag_set_tick = None;
    let mut guard5_history = vec![runner.actor(ActorRef::Npc(5)).unwrap().pixel_pos()];
    let mut guard6_history = vec![runner.actor(ActorRef::Npc(6)).unwrap().pixel_pos()];

    for _ in 0..2_000 {
        if runner.is_finished() {
            break;
        }
        ticks += 1;
        let was_set = state.is_set(Flag::event(expected_flag));
        let effects = runner.tick(&map, &mut state, input);
        guard5_history.push(runner.actor(ActorRef::Npc(5)).unwrap().pixel_pos());
        guard6_history.push(runner.actor(ActorRef::Npc(6)).unwrap().pixel_pos());
        if !was_set && state.is_set(Flag::event(expected_flag)) {
            flag_set_tick = Some((expected_flag, ticks));
        }
        input = if runner.is_waiting_for_camera() {
            SceneInput::CameraArrived
        } else {
            SceneInput::None
        };
        let line = frame_line(&effects, &runner);
        match runs.last_mut() {
            Some((last, count)) if *last == line => *count += 1,
            _ => runs.push((line, 1)),
        }
    }
    assert!(runner.is_finished(), "scene finished within 2000 ticks");
    let guard_pixels = (
        runner.actor(ActorRef::Npc(5)).map(ScriptedActor::pixel_pos),
        runner.actor(ActorRef::Npc(6)).map(ScriptedActor::pixel_pos),
    );
    Trace {
        runs,
        ticks,
        flag_set_tick,
        guard_pixels,
        guard5_history,
        guard6_history,
    }
}

fn expected_strength_runs() -> Vec<(String, usize)> {
    let mut runs = vec![
        // `$070E4E`: camera pan `($1F0,$1C8)` speed 1 (1 tick in core test).
        ("pan 1F0,1C8@1, map".to_owned(), 1),
        // `$070E60`: 60 main-update frames.
        ("main".to_owned(), 60),
        // `$070E66..$070E7C`: guards 5 & 6 face Up, then 15 main-update frames before spawn 1.
        ("face npc5 Up, face npc6 Up, main".to_owned(), 1),
        ("main".to_owned(), 14),
        // `$070E82..$070E9E`: spawn slot 10, 15 main-update frames.
        ("anim 2AC@10(15), main".to_owned(), 1),
        ("main".to_owned(), 14),
        // `$070EA4..$070EC0`: spawn slot 11, 15 main-update frames.
        ("anim 2AC@11(15), main".to_owned(), 1),
        ("main".to_owned(), 14),
        // `$070EC6..$070EE2`: spawn slot 12, 15 main-update frames.
        ("anim 2AC@12(15), main".to_owned(), 1),
        ("main".to_owned(), 14),
        // `$070EE8..$070F09`: spawn slot 13, 39 main-update frames.
        ("anim 2AC@13(15), main".to_owned(), 1),
        ("main".to_owned(), 38),
        // `$070F0A..$070F1B`: guard 5 faces Down, 4 main-update frames.
        ("face npc5 Down, main".to_owned(), 1),
        ("main".to_owned(), 3),
        // `$070F1C..$070F35`: guard 6 faces Down, 60 + 30 = 90 main-update frames.
        ("face npc6 Down, main".to_owned(), 1),
        ("main".to_owned(), 89),
    ];
    // `$070F44`: 8-pass `Event_StepObject` on guard 5 (`$C440`, `(480, 488)` -> `(480, 496)`), map-only.
    for y in 489..=496 {
        runs.push((format!("npc5@480,{y}, map"), 1));
    }
    // `$070F58`: 8-pass `Event_StepObject` on guard 6 (`$C480`, `(512, 480)` -> `(512, 488)`), map-only.
    for y in 481..=488 {
        runs.push((format!("npc6@512,{y}, map"), 1));
    }
    runs.extend([
        // `$070F60`: 20 main-update frames.
        ("main".to_owned(), 20),
        // `$070FA8/$070FB4/$07100C`: FireBreath (`$C2`), 48 + 6 = 54 main-update frames.
        ("sound C2, main".to_owned(), 1),
        ("main".to_owned(), 53),
        // `$071042/$07104C`: Efess (`$C3`), 8 main-update frames.
        ("sound C3, main".to_owned(), 1),
        ("main".to_owned(), 7),
        // `$071074`: speed-8 camera pan `($1F0,$270)`.
        ("pan 1F0,270@8, map".to_owned(), 1),
        // `$0710A8/$0710B2/$0710DE`: EnemyKilled (`$B9`), 30 + 60 = 90 main-update frames.
        ("sound B9, main".to_owned(), 1),
        ("main".to_owned(), 89),
        // `$0710FA`: flag `$E2` set on the completion tick.
        ("flag E2=true, end".to_owned(), 1),
    ]);
    runs
}

fn expected_courage_runs() -> Vec<(String, usize)> {
    vec![
        // `$071102..$07111F`: face Up, camera pan `($1F0,$1C0)` speed 1.
        ("face Up, pan 1F0,1C0@1, map".to_owned(), 1),
        // `$071122`: 60 main-update frames.
        ("main".to_owned(), 60),
        // Round 1 (`$071128..$0711FF`): 4× `$2BC` spawns, 2× Foi (`$BE`), 4×2 + 15 frames.
        ("anim 2BC@9(2), main".to_owned(), 1),
        ("main".to_owned(), 1),
        ("anim 2BC@10(2), sound BE, main".to_owned(), 1),
        ("main".to_owned(), 1),
        ("anim 2BC@11(2), main".to_owned(), 1),
        ("main".to_owned(), 1),
        ("anim 2BC@12(2), sound BE, main".to_owned(), 1),
        // 1 remaining frame of `$0711F2` + 15 frames of `$0711FA` = 16 frames.
        ("main".to_owned(), 16),
        // Round 2 (`$071200..$0712D7`): 4× `$2BC` spawns, 2× Foi (`$BE`), 4×2 + 10 frames.
        ("anim 2BC@9(2), main".to_owned(), 1),
        ("main".to_owned(), 1),
        ("anim 2BC@10(2), sound BE, main".to_owned(), 1),
        ("main".to_owned(), 1),
        ("anim 2BC@11(2), main".to_owned(), 1),
        ("main".to_owned(), 1),
        ("anim 2BC@12(2), sound BE, main".to_owned(), 1),
        // 1 remaining frame of `$0712CA` + 10 frames of `$0712D2` = 11 frames.
        ("main".to_owned(), 11),
        // `$0712D8..$071337`: two `$2B4` spawns + Recovery (`$CD`) + 40 frames.
        (
            "anim 2B4@9(40), anim 2B4@10(40), sound CD, main".to_owned(),
            1,
        ),
        ("main".to_owned(), 39),
        // `$071396..$0713F5`: LaserAttack (`$C5`) + 2 + 8 + 20 = 30 frames.
        ("sound C5, main".to_owned(), 1),
        ("main".to_owned(), 29),
        // `$07140A..$071419`: EnemyKilled (`$B9`) + 30 frames.
        ("sound B9, main".to_owned(), 1),
        ("main".to_owned(), 29),
        // `$071442`: flag `$E3` set on the completion tick (`$071426` + closing pan are #565).
        ("flag E3=true, end".to_owned(), 1),
    ]
}

fn check_runs(
    ops: &'static [SceneOp],
    flag: u16,
    want: &[(String, usize)],
) -> Result<Trace, String> {
    let trace = run_scene(ops, flag);
    if trace.runs == want {
        return Ok(trace);
    }
    let first = trace
        .runs
        .iter()
        .zip(want)
        .position(|(got, expected)| got != expected)
        .unwrap_or(trace.runs.len().min(want.len()));
    Err(format!(
        "run {first}: got {:?}, expected {:?}",
        trace.runs.get(first),
        want.get(first)
    ))
}

#[test]
fn strength_tower_top_runs_retail_waits_steps_and_final_flag_boundary() {
    let ops = scene_ops("Event_StrengthTowerTop");
    let trace = check_runs(ops, 0xE2, &expected_strength_runs()).unwrap();
    // 2 pan ticks + 425 main-update wait ticks + 16 step ticks + 1 completion tick.
    assert_eq!(trace.ticks, 444);
    assert_eq!(trace.flag_set_tick, Some((0xE2, 444)));
    assert_eq!(
        trace.guard_pixels,
        (
            Some(PixelPos { x: 480, y: 496 }),
            Some(PixelPos { x: 512, y: 488 }),
        )
    );
    // Pre-step scripted actor positions preserve guard 5's 8-pixel sub-cell
    // offset `(480, 488)` and advance 1 px/pass with no jump on step 1.
    assert!(
        trace
            .guard5_history
            .windows(2)
            .all(|w| w[1].x == 480 && (w[1].y == w[0].y || w[1].y == w[0].y + 1)),
        "guard 5 moves at most +1 px/tick from (480, 488)"
    );
    assert_eq!(trace.guard5_history[0], PixelPos { x: 480, y: 488 });
    assert!(
        trace
            .guard6_history
            .windows(2)
            .all(|w| w[1].x == 512 && (w[1].y == w[0].y || w[1].y == w[0].y + 1)),
        "guard 6 moves at most +1 px/tick from (512, 480)"
    );
    assert_eq!(trace.guard6_history[0], PixelPos { x: 512, y: 480 });
}

#[test]
fn courage_tower_top_runs_both_foi_rounds_waits_and_final_flag_boundary() {
    let ops = scene_ops("Event_CourageTowerTop");
    let trace = check_runs(ops, 0xE3, &expected_courage_runs()).unwrap();
    // 1 pan tick + 201 main-update wait ticks + 1 completion tick.
    assert_eq!(trace.ticks, 203);
    assert_eq!(trace.flag_set_tick, Some((0xE3, 203)));
}

#[test]
fn controls_reject_original_strength_defects_and_policy_regressions() {
    let ops = scene_ops("Event_StrengthTowerTop");
    let want = expected_strength_runs();
    let leak = |v: Vec<SceneOp>| -> &'static [SceneOp] { Box::leak(v.into_boxed_slice()) };

    // Original pre-#573 Strength transcription: missing waits, missing steps,
    // plain `Wait`, and `$0710DE` placed before the speed-8 pan.
    let original = vec![
        SceneOp::PanCamera {
            subject: CameraSubject::At { x: 0x1F0, y: 0x1C8 },
            speed: 1,
        },
        SceneOp::Wait(60),
        SceneOp::ObjectAnimation {
            slot: 5,
            object_id: 0x2AC,
            art_tile: 0,
            frames: 15,
        },
        SceneOp::ObjectAnimation {
            slot: 6,
            object_id: 0x2AC,
            art_tile: 0,
            frames: 15,
        },
        SceneOp::ObjectAnimation {
            slot: 7,
            object_id: 0x2AC,
            art_tile: 0,
            frames: 15,
        },
        SceneOp::ObjectAnimation {
            slot: 8,
            object_id: 0x2AC,
            art_tile: 0,
            frames: 15,
        },
        SceneOp::Wait(39),
        SceneOp::PlaySound(0xC2),
        SceneOp::Wait(48),
        SceneOp::PlaySound(0xC3),
        SceneOp::Wait(8),
        SceneOp::PlaySound(0xB9),
        SceneOp::Wait(60),
        SceneOp::PanCamera {
            subject: CameraSubject::At { x: 0x1F0, y: 0x270 },
            speed: 8,
        },
        SceneOp::SetFlag {
            flag: Flag::event(0xE2),
            value: true,
        },
    ];
    assert!(check_runs(leak(original), 0xE2, &want).is_err());

    // Dropping the 15-frame wait before spawn 1 proves `ObjectAnimation` does not block.
    let mut no_first_15 = ops.to_vec();
    no_first_15.remove(4);
    assert!(check_runs(leak(no_first_15), 0xE2, &want).is_err());

    // Replacing a `WaitMainUpdates` with map-only `Wait` fails the update-policy check.
    let mut map_only_wait = ops.to_vec();
    map_only_wait[1] = SceneOp::Wait(60);
    assert!(check_runs(leak(map_only_wait), 0xE2, &want).is_err());

    // Replacing an 8-pass NPC step with non-moving `StepFieldObject`, `WaitMainUpdates`,
    // or `WaitFrames` fails because the guard does not move or uses the wrong policy.
    let mut step_as_meta = ops.to_vec();
    step_as_meta[18] = SceneOp::StepFieldObject {
        slot: 5,
        step_x: 0,
        step_y: 0x10000,
        frames: 8,
    };
    assert!(check_runs(leak(step_as_meta), 0xE2, &want).is_err());

    let mut step_as_main = ops.to_vec();
    step_as_main[18] = SceneOp::WaitMainUpdates(8);
    assert!(check_runs(leak(step_as_main), 0xE2, &want).is_err());

    let mut step_as_vint = ops.to_vec();
    step_as_vint[19] = SceneOp::WaitFrames(8);
    assert!(check_runs(leak(step_as_vint), 0xE2, &want).is_err());

    // Moving `$0710DE`'s 60-frame wait before the speed-8 pan fails.
    let mut misplaced_60 = ops.to_vec();
    let wait_60 = misplaced_60.remove(29);
    misplaced_60.insert(26, wait_60);
    assert!(check_runs(leak(misplaced_60), 0xE2, &want).is_err());
}

#[test]
fn controls_reject_original_courage_defects_and_policy_regressions() {
    let ops = scene_ops("Event_CourageTowerTop");
    let want = expected_courage_runs();
    let leak = |v: Vec<SceneOp>| -> &'static [SceneOp] { Box::leak(v.into_boxed_slice()) };

    // Original pre-#573 Courage transcription: no 2-frame waits, no round 2,
    // missing 2/20-frame waits, plain `Wait`.
    let original = vec![
        SceneOp::Face {
            actor: ActorRef::PartyMember(0),
            facing: Direction::Up,
        },
        SceneOp::PanCamera {
            subject: CameraSubject::At { x: 0x1F0, y: 0x1C0 },
            speed: 1,
        },
        SceneOp::Wait(60),
        SceneOp::ObjectAnimation {
            slot: 5,
            object_id: 0x2BC,
            art_tile: 0,
            frames: 2,
        },
        SceneOp::ObjectAnimation {
            slot: 6,
            object_id: 0x2BC,
            art_tile: 0,
            frames: 2,
        },
        SceneOp::ObjectAnimation {
            slot: 7,
            object_id: 0x2BC,
            art_tile: 0,
            frames: 2,
        },
        SceneOp::ObjectAnimation {
            slot: 8,
            object_id: 0x2BC,
            art_tile: 0,
            frames: 2,
        },
        SceneOp::PlaySound(0xBE),
        SceneOp::Wait(15),
        SceneOp::ObjectAnimation {
            slot: 5,
            object_id: 0x2B4,
            art_tile: 0,
            frames: 40,
        },
        SceneOp::ObjectAnimation {
            slot: 6,
            object_id: 0x2B4,
            art_tile: 0,
            frames: 40,
        },
        SceneOp::PlaySound(0xCD),
        SceneOp::Wait(40),
        SceneOp::PlaySound(0xC5),
        SceneOp::Wait(8),
        SceneOp::PlaySound(0xB9),
        SceneOp::Wait(30),
        SceneOp::SetFlag {
            flag: Flag::event(0xE3),
            value: true,
        },
    ];
    assert!(check_runs(leak(original), 0xE3, &want).is_err());

    // Dropping Round 2 (`ops[14..25]`) fails.
    let mut no_round_2 = ops.to_vec();
    no_round_2.drain(14..25);
    assert!(check_runs(leak(no_round_2), 0xE3, &want).is_err());

    // Dropping `$07139E` (2-frame wait after LaserAttack) fails.
    let mut no_2 = ops.to_vec();
    no_2.remove(30);
    assert!(check_runs(leak(no_2), 0xE3, &want).is_err());

    // Dropping `$0713F0` (20-frame wait before EnemyKilled) fails.
    let mut no_20 = ops.to_vec();
    no_20.remove(32);
    assert!(check_runs(leak(no_20), 0xE3, &want).is_err());

    // Downgrading `WaitMainUpdates` to plain `Wait` fails.
    let mut map_only = ops.to_vec();
    map_only[2] = SceneOp::Wait(60);
    assert!(check_runs(leak(map_only), 0xE3, &want).is_err());
}
