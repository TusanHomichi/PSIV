//! Test fixtures: synthetic maps drawn as ASCII so the specification tests
//! read like maps instead of like index arithmetic.

// Each integration test binary links this module separately, so any helper a
// given binary does not call reads as dead code there. This is the standard
// shape for shared test support, not an unused-code smell.
#![expect(
    dead_code,
    reason = "each integration test binary uses a subset of this helper module"
)]

use psiv_core::battle::{StatPair, StatTriple, Stats};
use psiv_core::{
    Cell, CollisionGrid, Direction, Effect, FieldMap, FieldState, GameState, Input, MapId, Npc,
    NpcId, SceneEffect, SceneInput, SceneOp, SceneRunner, ScriptedActor, StepFrames, SubCellOffset,
    Topology, Warp,
};

/// ASCII legend for the 4-bit collision types.
///
/// ```text
/// .  0x0 normal        D  0x1 map change     +  0x2 recovery
/// #  0x8 solid         ~  0x9 water          s  0xA sand
/// i  0xB ice           $  0xC shop           3..7,d,e,f  unnamed values
/// ```
pub fn collision_value(symbol: char) -> u8 {
    match symbol {
        '.' => 0x0,
        'D' => 0x1,
        '+' => 0x2,
        '#' => 0x8,
        '~' => 0x9,
        's' => 0xA,
        'i' => 0xB,
        '$' => 0xC,
        '3'..='7' => symbol as u8 - b'0',
        'd' => 0xD,
        'e' => 0xE,
        'f' => 0xF,
        other => panic!("unknown collision symbol {other:?}"),
    }
}

/// Builds a grid from ASCII rows. All rows must be the same length.
pub fn grid(rows: &[&str]) -> CollisionGrid {
    let height = u16::try_from(rows.len()).expect("test grid height");
    let width = u16::try_from(rows[0].chars().count()).expect("test grid width");
    let mut cells = Vec::with_capacity(usize::from(width) * usize::from(height));
    for row in rows {
        assert_eq!(
            row.chars().count(),
            usize::from(width),
            "ragged test grid row {row:?}"
        );
        cells.extend(row.chars().map(collision_value));
    }
    CollisionGrid::new(width, height, cells).expect("valid test grid")
}

/// A map with no warps and no NPCs.
pub fn map(rows: &[&str]) -> FieldMap {
    FieldMap::new(MapId(0), grid(rows), vec![], vec![]).expect("valid test map")
}

/// A map with warps and NPCs.
pub fn map_with(rows: &[&str], warps: Vec<Warp>, npcs: Vec<Npc>) -> FieldMap {
    FieldMap::new(MapId(0), grid(rows), warps, npcs).expect("valid test map")
}

/// A wrapping (overworld-style) map with warps and NPCs.
pub fn torus_with(rows: &[&str], warps: Vec<Warp>, npcs: Vec<Npc>) -> FieldMap {
    FieldMap::with_topology(MapId(0), grid(rows), warps, npcs, Topology::Torus)
        .expect("valid test map")
}

/// A wrapping map with no warps and no NPCs.
pub fn torus(rows: &[&str]) -> FieldMap {
    torus_with(rows, vec![], vec![])
}

/// An NPC facing down, for tests that only care that it blocks.
pub fn npc(id: u16, x: u16, y: u16) -> Npc {
    Npc::new(NpcId(id), Cell::new(x, y), Direction::Down)
}

/// A party standing at `(x, y)` facing down, stepping at the default rate.
pub fn party(map: &FieldMap, x: u16, y: u16) -> FieldState {
    FieldState::new(map, Cell::new(x, y), Direction::Down, StepFrames::default())
        .expect("valid party placement")
}

/// A party standing at `(x, y)` facing down with a custom step duration.
pub fn party_at_rate(map: &FieldMap, x: u16, y: u16, frames: u8) -> FieldState {
    FieldState::new(
        map,
        Cell::new(x, y),
        Direction::Down,
        StepFrames::new(frames).expect("non-zero step duration"),
    )
    .expect("valid party placement")
}

/// Runs `ticks` ticks of the same input and returns every effect, in order.
pub fn run(state: &mut FieldState, map: &FieldMap, input: Input, ticks: usize) -> Vec<Effect> {
    let mut effects = Vec::new();
    for _ in 0..ticks {
        effects.extend(state.tick(map, input));
    }
    effects
}

/// Holds `dir` for exactly one full step at the default rate.
pub fn walk_one_step(state: &mut FieldState, map: &FieldMap, dir: Direction) -> Vec<Effect> {
    let frames = usize::from(state.step_frames().get());
    run(state, map, Input::Direction(dir), frames)
}

/// A solid but silent object — a basement monster.
pub fn monster(id: u16, x: u16, y: u16) -> Npc {
    npc(id, x, y).with_interactable(false)
}

/// An NPC standing part-way into its cell, for the talk-range tests.
pub fn npc_offset(id: u16, x: u16, y: u16, ox: u8, oy: u8) -> Npc {
    Npc::with_offset(
        NpcId(id),
        Cell::new(x, y),
        SubCellOffset::new(ox, oy),
        Direction::Down,
    )
}

/// Presses confirm for one tick and returns the effects.
pub fn press_action(state: &mut FieldState, map: &FieldMap) -> Vec<Effect> {
    state.tick(map, Input::Action)
}

/// A party standing at `(x, y)` already facing `dir`.
///
/// Placement is the only way to face a *walkable* direction without moving:
/// at rest, a direction input turns and immediately begins the step. That is
/// the engine's rule, not a fixture limitation, so range tests position the
/// party rather than trying to pivot it.
pub fn party_facing(map: &FieldMap, x: u16, y: u16, dir: Direction) -> FieldState {
    let mut state = party(map, x, y);
    state
        .enter_map(map, Cell::new(x, y), dir)
        .expect("valid party placement");
    state
}

/// Turns to face `dir`, walking out any step that starts, then presses confirm.
///
/// Only safe when the faced cell is blocked or occupied; use [`party_facing`]
/// otherwise.
pub fn face_then_act(state: &mut FieldState, map: &FieldMap, dir: Direction) -> Vec<Effect> {
    state.tick(map, Input::Direction(dir));
    while state.is_stepping() {
        state.tick(map, Input::Neutral);
    }
    press_action(state, map)
}

/// An open `width`-by-`height` room with no warps and no NPCs.
pub fn open_map(width: usize, height: usize) -> FieldMap {
    let row = ".".repeat(width);
    let rows: Vec<&str> = vec![row.as_str(); height];
    map(&rows)
}

/// Extracts every opened dialogue id from a scene effect log in order.
pub fn dialogues(log: &[SceneEffect]) -> Vec<u16> {
    log.iter()
        .filter_map(|e| match e {
            SceneEffect::DialogueOpen(id) => Some(id.0),
            _ => None,
        })
        .collect()
}

/// Extracts every opened dialogue id from a tick-stamped scene effect log in order.
pub fn timed_dialogues(log: &[(usize, SceneEffect)]) -> Vec<u16> {
    log.iter()
        .filter_map(|(_, e)| match e {
            SceneEffect::DialogueOpen(id) => Some(id.0),
            _ => None,
        })
        .collect()
}

/// A roster record with `curr_hp` and `status` overridden for scene tests.
pub fn member_stats(curr_hp: u16, status: u8) -> Stats {
    Stats {
        curr_hp,
        status,
        ..stats()
    }
}

/// Drives `ops` with `cast` to completion, answering camera waits, choices,
/// dialogue opens/resumes, and map load requests immediately.
pub fn play_ops(
    ops: &'static [SceneOp],
    cast: Vec<ScriptedActor>,
    map: &FieldMap,
    state: &mut GameState,
    max_ticks: usize,
    yes: bool,
    last_byte: Option<u8>,
) -> Vec<SceneEffect> {
    let mut runner = SceneRunner::new(ops, cast, StepFrames::new(8).unwrap());
    let mut log = Vec::new();
    let mut input = SceneInput::None;
    for _ in 0..max_ticks {
        if runner.awaits_palette() {
            runner.release_palette(1);
        }
        let effects = runner.tick(map, state, input);
        input = if runner.is_waiting_for_camera() {
            SceneInput::CameraArrived
        } else if effects
            .iter()
            .any(|e| matches!(e, SceneEffect::ChoiceRequested))
        {
            SceneInput::Choice(yes)
        } else if effects.iter().any(|e| {
            matches!(
                e,
                SceneEffect::DialogueOpen(_)
                    | SceneEffect::DialogueOpenFromNpc { .. }
                    | SceneEffect::DialogueResume
            )
        }) {
            runner.set_dialogue_last_byte(last_byte);
            SceneInput::DialogueClosed
        } else if effects
            .iter()
            .any(|e| matches!(e, SceneEffect::MapRequested { .. }))
        {
            SceneInput::MapLoaded
        } else {
            SceneInput::None
        };
        log.extend(effects);
        if runner.is_finished() {
            assert!(
                !log.iter().any(|e| matches!(e, SceneEffect::Faulted(_))),
                "{log:?}"
            );
            return log;
        }
    }
    panic!("scene did not finish in {max_ticks} ticks: {log:?}");
}
pub fn stats() -> Stats {
    Stats {
        name_bytes: [0; 6],
        profession: 0,
        level: 1,
        experience: 0,
        curr_hp: 20,
        max_hp: 25,
        curr_tp: 10,
        max_tp: 10,
        status: 0,
        strength: StatTriple::uniform(8),
        mental: StatTriple::uniform(6),
        agility: StatTriple::uniform(7),
        dexterity: StatTriple::uniform(5),
        attack: StatPair::default(),
        defence: StatPair::default(),
        mental_defence: StatPair::default(),
        element_props: [0; 14],
        element_shadow: [0; 14],
        equipment: [0; 4],
        techniques: [0; 16],
        skills: [1, 2, 3, 4, 0, 0, 0, 0],
        curr_skill_uses: [0; 8],
        max_skill_uses: [0; 8],
        enemy_id: 0,
        gain_exp_flag: false,
        weapon_elements: Default::default(),
        physical_prop_save: 0,
    }
}
