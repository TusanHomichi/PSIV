//! The cell planner on hand-built maps: no pack needed, so these always run.

use psiv_campaign::{CellPlanError, Flood, Goal, Mover, held_by_npc, plan_cells, plan_cells_for};
use psiv_core::{
    Cell, CellRect, CollisionGrid, Direction, FieldMap, MapId, Npc, NpcId, Warp, WarpTrigger,
};

fn grid(width: u16, rows: &[&str]) -> CollisionGrid {
    let cells: Vec<u8> = rows
        .iter()
        .flat_map(|r| r.chars().map(|c| c.to_digit(16).unwrap() as u8))
        .collect();
    CollisionGrid::new(width, u16::try_from(rows.len()).unwrap(), cells).unwrap()
}

fn ground_warp(rect: CellRect, to: u16) -> Warp {
    Warp {
        source: rect,
        trigger: WarpTrigger::NormalGround,
        target_map: MapId(to),
        target_cell: Cell::new(0, 0),
        facing: Direction::Down,
        alignment: None,
    }
}

fn door_warp(rect: CellRect, to: u16) -> Warp {
    Warp {
        trigger: WarpTrigger::MapChange,
        ..ground_warp(rect, to)
    }
}

fn map(rows: &[&str], warps: Vec<Warp>, npcs: Vec<Npc>) -> FieldMap {
    let width = u16::try_from(rows[0].len()).unwrap();
    FieldMap::new(MapId(7), grid(width, rows), warps, npcs).unwrap()
}

#[test]
fn ties_break_up_down_left_right_and_are_repeatable() {
    let open = map(&["000", "000", "000"], vec![], vec![]);
    let plan = plan_cells(&open, Cell::new(0, 0), Goal::Cell(Cell::new(2, 2))).unwrap();
    // Neighbours expand Up, Down, Left, Right; the first parent to reach a
    // cell keeps it, so the equally short paths resolve to Down, Down, Right,
    // Right.
    assert_eq!(
        plan.steps,
        [
            Direction::Down,
            Direction::Down,
            Direction::Right,
            Direction::Right
        ]
    );
    for _ in 0..3 {
        assert_eq!(
            plan_cells(&open, Cell::new(0, 0), Goal::Cell(Cell::new(2, 2))).unwrap(),
            plan
        );
    }
    let empty = plan_cells(&open, Cell::new(1, 1), Goal::Cell(Cell::new(1, 1))).unwrap();
    assert!(empty.steps.is_empty());
}

#[test]
fn walls_and_npcs_block_and_the_goal_must_be_walkable() {
    let rows = ["0800", "0800", "0000"];
    let m = map(&rows, vec![], vec![]);
    let plan = plan_cells(&m, Cell::new(0, 0), Goal::Cell(Cell::new(2, 0))).unwrap();
    assert_eq!(plan.steps.len(), 6, "down, down, right x2, up, up");
    assert_eq!(
        plan_cells(&m, Cell::new(0, 0), Goal::Cell(Cell::new(1, 0))),
        Err(CellPlanError::GoalNotWalkable(Cell::new(1, 0)))
    );
    // An NPC standing in the corridor closes it.
    let blocker = Npc::new(NpcId(1), Cell::new(1, 2), Direction::Down);
    let shut = map(&rows, vec![], vec![blocker]);
    assert_eq!(
        plan_cells(&shut, Cell::new(0, 0), Goal::Cell(Cell::new(2, 0))),
        Err(CellPlanError::Unreachable)
    );
}

#[test]
fn a_goal_an_npc_stands_on_is_held_not_walled() {
    // `go_to` waits for a wanderer standing on its goal and halts on a wall:
    // the plan error is the same, `held_by_npc` tells them apart.
    let rows = ["0800", "0000"];
    let on_ground = Npc::new(NpcId(1), Cell::new(2, 0), Direction::Down);
    let on_wall = Npc::new(NpcId(2), Cell::new(1, 0), Direction::Down);
    let m = map(&rows, vec![], vec![on_ground, on_wall]);
    assert_eq!(
        plan_cells(&m, Cell::new(0, 0), Goal::Cell(Cell::new(2, 0))),
        Err(CellPlanError::GoalNotWalkable(Cell::new(2, 0)))
    );
    assert!(held_by_npc(&m, Cell::new(2, 0)), "open ground under an NPC");
    assert!(!held_by_npc(&m, Cell::new(1, 0)), "a wall, NPC or not");
    assert!(!held_by_npc(&m, Cell::new(3, 1)), "open ground with no NPC");
    assert!(!held_by_npc(&m, Cell::new(9, 9)), "off the map");
}

#[test]
fn off_map_starts_and_missing_warps_are_errors() {
    let m = map(&["00", "00"], vec![], vec![]);
    assert_eq!(
        plan_cells(&m, Cell::new(5, 5), Goal::Cell(Cell::new(0, 0))),
        Err(CellPlanError::StartOffMap(Cell::new(5, 5)))
    );
    assert_eq!(
        plan_cells(&m, Cell::new(0, 0), Goal::Warp(3)),
        Err(CellPlanError::NoSuchWarp(3))
    );
}

/// A warp that must not be crossed mid-leg is avoided: with room to go round,
/// the leg detours; with no room, the target is unreachable.
#[test]
fn another_warp_is_never_crossed_during_a_leg() {
    let warp = ground_warp(CellRect::single(Cell::new(2, 0)), 9);
    // Three rows: the straight line along row 0 crosses the warp at (2,0).
    let wide = map(&["00000", "00000", "00000"], vec![warp], vec![]);
    let plan = plan_cells(&wide, Cell::new(0, 0), Goal::Cell(Cell::new(4, 0))).unwrap();
    assert_eq!(
        plan.steps.len(),
        6,
        "a detour round the warp, not the 4-step line"
    );
    let mut at = Cell::new(0, 0);
    for step in &plan.steps {
        at = wide.neighbor(at, *step).unwrap();
        assert_ne!(at, Cell::new(2, 0), "stepped on the other warp");
    }
    // One row: no way round.
    let corridor = map(&["00000"], vec![warp], vec![]);
    assert_eq!(
        plan_cells(&corridor, Cell::new(0, 0), Goal::Cell(Cell::new(4, 0))),
        Err(CellPlanError::Unreachable)
    );
    // Asking for that warp takes the straight line and fires it last.
    let take = plan_cells(&corridor, Cell::new(0, 0), Goal::Warp(0)).unwrap();
    assert_eq!(take.steps, [Direction::Right, Direction::Right]);
    assert_eq!(take.fires, Some(0));
    assert_eq!(take.end, Cell::new(2, 0));
}

/// The intended warp is the only one a warp leg may take.
#[test]
fn a_warp_leg_fires_only_its_own_warp() {
    let near = ground_warp(CellRect::single(Cell::new(1, 0)), 8);
    let far = ground_warp(CellRect::single(Cell::new(3, 0)), 9);
    let m = map(&["00000"], vec![near, far], vec![]);
    let flood = Flood::new(&m, Cell::new(0, 0)).unwrap();
    assert_eq!(flood.warps().collect::<Vec<_>>(), [0], "far is behind near");
    assert!(flood.warp_plan(1).is_none());
    assert_eq!(
        plan_cells(&m, Cell::new(0, 0), Goal::Warp(1)),
        Err(CellPlanError::Unreachable)
    );
}

/// A doorway fires once on entering type 1 from open ground, never while
/// moving from one type-1 cell to the next, and fires again when re-entered.
#[test]
fn a_doorway_fires_on_entry_from_open_ground_only() {
    // Two type-1 cells at (1,0) and (1,1) inside a 3x2 map.
    let rows = ["010", "010"];
    let door = door_warp(CellRect::new(1, 0, 1, 2), 5);
    let m = map(&rows, vec![door], vec![]);
    // From open ground it fires on the first step in.
    let from_ground = plan_cells(&m, Cell::new(0, 0), Goal::Warp(0)).unwrap();
    assert_eq!(from_ground.steps, [Direction::Right]);
    // Landing inside the doorway (as a party does after arriving by one):
    // moving along the doorway does not fire; stepping off and back does.
    let from_inside = plan_cells(&m, Cell::new(1, 0), Goal::Warp(0)).unwrap();
    assert_eq!(from_inside.steps.len(), 2, "off the doorway and back on");
    assert_eq!(
        from_inside.steps[0],
        Direction::Left,
        "Up, Down, Left, Right order: Left comes before Right"
    );
    assert_eq!(from_inside.steps[1], Direction::Right);
    // Walking along the doorway is a plain walk to the other type-1 cell.
    let along = plan_cells(&m, Cell::new(1, 0), Goal::Cell(Cell::new(1, 1))).unwrap();
    assert_eq!(along.steps, [Direction::Down]);
}

#[test]
fn a_rect_goal_stops_on_its_nearest_cell() {
    let m = map(&["00000", "00000"], vec![], vec![]);
    let plan = plan_cells(&m, Cell::new(0, 0), Goal::Rect(CellRect::new(3, 0, 2, 2))).unwrap();
    assert_eq!(plan.steps.len(), 3);
    assert_eq!(plan.end, Cell::new(3, 0));
}

/// A mounted party moves two cells a press and crosses the sand (`$A`) a walker
/// cannot; the standing cells it reaches are on one lattice.
#[test]
fn a_land_rover_crosses_sand_in_two_cell_steps() {
    let rows = ["AAAAAAAAAA", "AAAAAAAAAA", "AAAAAAAAAA", "AAAAAAAAAA"];
    let m = map(&rows, vec![], vec![]);
    let on_foot = Flood::for_mover(&m, Cell::new(2, 1), Mover::Foot).unwrap();
    assert_eq!(on_foot.cells().len(), 1, "sand blocks a walker");
    let mounted = Flood::for_mover(&m, Cell::new(2, 1), Mover::Vehicle(1)).unwrap();
    assert!(mounted.reaches(Cell::new(4, 1)));
    assert!(mounted.reaches(Cell::new(6, 1)));
    assert!(!mounted.reaches(Cell::new(3, 1)), "the other lattice");
    let plan = plan_cells_for(
        &m,
        Mover::Vehicle(1),
        Cell::new(2, 1),
        Goal::Cell(Cell::new(6, 1)),
    )
    .unwrap();
    assert_eq!(plan.steps, [Direction::Right, Direction::Right]);
}

/// The vehicle samples a 2x2 footprint, so a one-cell gap a walker passes is
/// closed to it.
#[test]
fn a_land_rover_cannot_pass_a_one_cell_gap() {
    let rows = ["0000800000", "0000800000", "0000000000", "0000800000"];
    let m = map(&rows, vec![], vec![]);
    let walker = plan_cells(&m, Cell::new(2, 2), Goal::Cell(Cell::new(6, 2))).unwrap();
    assert_eq!(walker.steps.len(), 4);
    assert_eq!(
        plan_cells_for(
            &m,
            Mover::Vehicle(1),
            Cell::new(2, 2),
            Goal::Cell(Cell::new(6, 2)),
        ),
        Err(CellPlanError::Unreachable)
    );
}

/// `VehicleState::transition_effect`: landing with a type-1 cell under the
/// footprint fires the map-change warp covering the landing cell.
#[test]
fn a_mounted_landing_on_a_doorway_footprint_fires_its_warp() {
    let rows = ["0000000000", "0000110000", "0000000000", "0000000000"];
    let door = door_warp(CellRect::new(4, 1, 2, 1), 5);
    let m = map(&rows, vec![door], vec![]);
    let plan = plan_cells_for(&m, Mover::Vehicle(1), Cell::new(2, 1), Goal::Warp(0)).unwrap();
    assert_eq!(plan.steps, [Direction::Right]);
    assert_eq!(plan.end, Cell::new(4, 1));
    assert_eq!(plan.fires, Some(0));
}

/// A map-change cell no warp covers (`1` below, no record) is the engine's
/// `WarpUnmapped`, which the runner halts on: a walk goes around it, so a
/// goal beyond it takes the long way, and only a `step_onto` ends on it.
#[test]
fn an_unmapped_map_change_cell_is_walked_around_and_only_stepped_onto() {
    // Row 1, column 1 is collision 1 with no warp; the direct path from (1,0)
    // to (1,2) crosses it.
    let rows = ["000", "010", "000"];
    let m = map(&rows, vec![], vec![]);
    let start = Cell::new(1, 0);
    let plan = plan_cells(&m, start, Goal::Cell(Cell::new(1, 2))).unwrap();
    assert_eq!(
        plan.steps.len(),
        4,
        "around the cell, not through it: {plan:?}"
    );
    let flood = Flood::new(&m, start).unwrap();
    assert!(!flood.reaches(Cell::new(1, 1)), "never walked onto");
    let onto = flood
        .onto_plan(&m, Mover::Foot, Cell::new(1, 1))
        .expect("a step_onto may end on it");
    assert_eq!(onto.steps, [Direction::Down]);
    assert_eq!(onto.fires, None);
}

/// The exception both the runner and the planner make: an unmapped doorway
/// cell beside a warp footprint (the `AirCastle_F1` row the cartridge keeps
/// in the normal table one row on) is walked as before.
#[test]
fn an_unmapped_doorway_row_beside_a_warp_is_walked_through() {
    let rows = ["000", "010", "000"];
    let warp = ground_warp(CellRect::new(1, 2, 1, 1), 9);
    let m = map(&rows, vec![warp], vec![]);
    let flood = Flood::new(&m, Cell::new(1, 0)).unwrap();
    assert!(
        flood.reaches(Cell::new(1, 1)),
        "beside the footprint at (1,2)"
    );
    assert!(psiv_campaign::cell_plan::borders_warp(&m, Cell::new(1, 1)));
    assert!(!psiv_campaign::cell_plan::borders_warp(&m, Cell::new(0, 0)));
}

/// On a torus a warp footprint may run past the seam: a cell beside the part
/// that wrapped to the other edge borders the warp as much as one beside the
/// part that did not.
#[test]
fn a_cell_beside_a_wrapped_warp_footprint_borders_it() {
    let rows = ["0000", "0000", "0000"];
    let width = u16::try_from(rows[0].len()).unwrap();
    // Columns 3 and (wrapped) 0 of row 0.
    let warp = ground_warp(CellRect::new(3, 0, 2, 1), 9);
    let globe = FieldMap::with_topology(
        MapId(7),
        grid(width, &rows),
        vec![warp],
        vec![],
        psiv_core::Topology::Torus,
    )
    .unwrap();
    assert!(globe.rect_contains(warp.source, Cell::new(0, 0)));
    // (0,1) and (1,0) touch only the wrapped cell (0,0).
    assert!(psiv_campaign::cell_plan::borders_warp(
        &globe,
        Cell::new(0, 1)
    ));
    assert!(psiv_campaign::cell_plan::borders_warp(
        &globe,
        Cell::new(1, 0)
    ));
    // (3,1) touches the unwrapped cell (3,0); (1,1) and (2,1) touch neither.
    assert!(psiv_campaign::cell_plan::borders_warp(
        &globe,
        Cell::new(3, 1)
    ));
    assert!(!psiv_campaign::cell_plan::borders_warp(
        &globe,
        Cell::new(1, 1)
    ));
    assert!(!psiv_campaign::cell_plan::borders_warp(
        &globe,
        Cell::new(2, 1)
    ));
}
