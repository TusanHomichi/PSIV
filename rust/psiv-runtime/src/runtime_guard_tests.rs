//! The runtime's edge cases against the real pack: an object rewritten twice,
//! a scene that faults, a load whose map is missing, an edge-line counter left
//! by another map, and a vehicle battle that ends unmounted.

use std::path::Path;

use psiv_core::battle::Outcome;
use psiv_core::{Cell, Direction, Flag, Input, MapId, SceneEffect, StepFrames};
use psiv_data::{BattleFiles, GameData, UpdateProgram};

use crate::{EffectOutcome, Runtime, RuntimeEvent, field_map_patched};

const PACK: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../runtime-pack");

fn data() -> Option<GameData> {
    let pack = Path::new(PACK);
    if !pack.join("manifest.json").is_file() {
        eprintln!("runtime pack not present; skipping");
        return None;
    }
    Some(GameData::load(pack).expect("decoded runtime pack"))
}

/// Map 0's boarding scene (event 9), running.
fn scene_runtime(data: GameData) -> Runtime {
    let mut runtime = Runtime::new(
        data,
        0,
        Cell::new(114, 177),
        Direction::Down,
        StepFrames::default(),
    )
    .expect("field runtime");
    assert!(runtime.start_event(9));
    runtime.tick(Input::Neutral);
    assert!(runtime.scene_active());
    runtime
}

/// Scene-scoped state a running scene could have left behind.
fn dirty_scene_state(runtime: &mut Runtime) {
    runtime.scene_panel_sprites = true;
    runtime.garuberk_eye_frames = 4;
    runtime.quake = Some(crate::quake::Quake::new(30, false));
    runtime.scene_choice_pending = true;
    runtime.scene_camera_locked = true;
    runtime.scene_tree_address = Some(0x53F00);
    runtime.destination_world = Some(1);
}

fn assert_scene_state_cleared(runtime: &Runtime, what: &str) {
    assert!(!runtime.scene_active(), "{what}: the scene still runs");
    assert!(!runtime.scene_panel_sprites, "{what}: panel sprites");
    assert_eq!(runtime.garuberk_eye_frames, 0, "{what}: eye frames");
    assert!(runtime.quake.is_none(), "{what}: quake");
    assert!(!runtime.scene_choice_pending, "{what}: choice");
    assert!(!runtime.scene_camera_locked, "{what}: camera lock");
    assert!(runtime.scene_tree_address.is_none(), "{what}: tree");
    assert!(runtime.destination_world.is_none(), "{what}: destination");
}

#[test]
fn the_last_rewrite_of_an_object_wins() {
    let Some(data) = data() else { return };
    let (_, record) = data
        .maps()
        .find(|(_, record)| !record.npcs.is_empty())
        .expect("a map with objects");
    let outcome = EffectOutcome {
        rewrites: vec![(0, 0x11), (0, 0x22)],
        ..EffectOutcome::default()
    };
    let map = field_map_patched(record, Some(&outcome)).expect("map builds");
    assert_eq!(
        map.npcs()[0].id.0,
        0x22,
        "MapDataManager's writes run in order"
    );
}

#[test]
fn a_vehicle_fault_ends_the_scene_and_its_state() {
    let Some(data) = data() else { return };
    let mut runtime = scene_runtime(data);
    dirty_scene_state(&mut runtime);
    let mut events = Vec::new();
    runtime.translate_scene_effect(
        SceneEffect::VehicleChanged {
            index: psiv_core::VEHICLE_INDEX_MAX + 1,
        },
        &mut events,
    );
    assert!(
        events
            .iter()
            .any(|event| matches!(event, RuntimeEvent::SceneFaulted { .. })),
        "{events:?}"
    );
    assert_scene_state_cleared(&runtime, "vehicle fault");
}

#[test]
fn a_scene_map_transition_without_a_warp_clears_the_scene_state() {
    let Some(data) = data() else { return };
    let mut runtime = scene_runtime(data);
    dirty_scene_state(&mut runtime);
    let mut events = Vec::new();
    runtime.take_scene_map_transition(&mut events);
    assert!(
        events
            .iter()
            .any(|event| matches!(event, RuntimeEvent::SceneFaulted { .. })),
        "{events:?}"
    );
    assert_scene_state_cleared(&runtime, "map transition fault");
}

#[test]
fn a_load_of_a_missing_map_keeps_the_load_flags() {
    let Some(data) = data() else { return };
    let mut runtime = Runtime::new(
        data,
        0x13,
        Cell::new(48, 19),
        Direction::Down,
        StepFrames::default(),
    )
    .expect("field runtime");
    runtime.map_load_flags = 0b0000_0101;
    let result = runtime.change_map(MapId(0x7FFF), Cell::new(1, 1), Direction::Down);
    assert!(result.is_err());
    assert_eq!(
        runtime.map_load_flags, 0b0000_0101,
        "a refused load consumed the next load's flags"
    );
}

#[test]
fn an_edge_line_counter_from_a_longer_table_wraps_instead_of_panicking() {
    let Some(data) = data() else { return };
    let record = data.map(psiv_data::MapId(256)).expect("map 256");
    let updates = record.map_updates.as_ref().expect("map updates");
    let Some(frames) = updates.iter().find_map(|entry| match &entry.program {
        UpdateProgram::EdgeLine { frames, .. } => Some(frames.len()),
        _ => None,
    }) else {
        panic!("map 256 runs an edge line");
    };
    let at = (1..record.dimensions.height_cells)
        .find_map(|y| {
            (0..record.dimensions.width_cells).find_map(|x| {
                let pos = psiv_data::CellPos::new(x, y);
                (record.collision_at(pos) == Some(psiv_data::CollisionType::Normal)
                    && record.warps_at(pos).next().is_none())
                .then_some(Cell::new(x as u16, y as u16))
            })
        })
        .expect("a walkable cell");
    let mut runtime = Runtime::new(
        data.clone(),
        256,
        at,
        Direction::Down,
        StepFrames::default(),
    )
    .expect("map 256 runtime");
    runtime.effects.updates.counters[1] = u8::try_from(frames + 3).expect("small table");
    runtime.frames = 0;
    runtime.run_map_updates();
    assert!(usize::from(runtime.effects.updates.counters[1]) < frames);
}

#[test]
fn an_unmounted_vehicle_battle_writes_no_vehicle_record() {
    let Some(data) = data() else { return };
    let pack = Path::new(PACK);
    let mut runtime = Runtime::new(
        data,
        1,
        Cell::new(146, 50),
        Direction::Up,
        StepFrames::default(),
    )
    .expect("field runtime");
    runtime
        .enable_battles(&BattleFiles::load(pack).expect("battle pack"))
        .expect("battles enable");
    runtime.game.set(Flag::event(0x80)).expect("flag");
    runtime.set_vehicle_index(2).expect("Ice Digger");
    runtime.game.vehicles_mut()[0].current_skill_uses = [9; 8];
    let party = runtime.battle_party();
    runtime.start_battle(132, party).expect("vehicle battle");
    // `Vehicle_Index` is zero by the battle's end: no record is the vehicle's.
    runtime.vehicle = None;
    runtime.finish_battle_for_outcome(Outcome::Escaped, 0);
    assert_eq!(
        runtime.game.vehicles_mut()[0].current_skill_uses,
        [9; 8],
        "the Land Rover's record took another machine's uses"
    );
}
