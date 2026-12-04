//! Cell-level planner: the pad directions that walk the party across one map.
//!
//! Everything here asks `psiv_core::FieldMap` and re-implements nothing:
//! walkability is [`FieldMap::is_walkable`], adjacency is
//! [`FieldMap::neighbor`] (so an overworld torus wraps), and whether a step
//! fires a warp is the field engine's own rule, read through
//! [`FieldMap::warp_at`] and [`FieldMap::collision_at`].
//!
//! # The firing rule
//!
//! A step from `at` into `next` fires a warp exactly when the field tick would
//! (`psiv-core/src/field.rs`, the landing branch of `FieldState::tick`):
//!
//! * `next` is collision type 1 (map change) and `at` is not: the first
//!   [`WarpTrigger::MapChange`] warp covering `next` fires. Walking along a
//!   doorway several cells wide fires once, not per cell.
//! * `next` is any other walkable cell: the first [`WarpTrigger::NormalGround`]
//!   warp covering `next` fires (map edges, cave mouths, doormats).
//!
//! A step that fires a warp leaves the map, so it is never traversed *through*.
//! It is a terminal. During a leg only the intended terminal may be taken;
//! every other firing step is simply not an edge (the generalised rule of the
//! single-map `first_step` of the runtime's retired route examples (commit
//! 2c936ed^), which
//! avoided every cell of another warp's rectangle).
//!
//! # Mounted
//!
//! A party in a vehicle (the Land Rover from the Machine Center on) moves on a
//! 32-pixel grid: one press is a step of two cells, allowed when the whole
//! four-cell footprint ahead is a terrain the vehicle crosses
//! (`psiv_core::can_enter`), and the warp rule reads the footprint's
//! collision (`psiv_core::standing_collision`), exactly as
//! `VehicleState::tick` does. [`Mover::Vehicle`] plans with those rules, so the
//! sand a Land Rover crosses and a person cannot is part of the graph.
//!
//! # Determinism
//!
//! Breadth-first search, a FIFO frontier, and neighbours expanded in
//! [`Direction::ALL`] order (Up, Down, Left, Right). The first time a cell or
//! a warp is reached fixes its parent, so ties between equally short paths
//! always resolve the same way: the path found first by that search order.

use std::collections::{BTreeMap, VecDeque};
use std::fmt;

use psiv_core::{
    Cell, CellRect, CollisionType, Direction, FieldMap, WarpTrigger, can_enter, standing_collision,
};

/// How the party moves across a map.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Mover {
    /// On foot: one cell a step, over walkable collision.
    Foot,
    /// Mounted: the vehicle with this `Vehicle_Index`, two cells a step.
    Vehicle(u16),
}

impl Mover {
    /// The cell a press of `direction` lands on from `at`, when the engine
    /// would move that way (the landing is not yet checked for a warp).
    #[must_use]
    pub fn landing(self, map: &FieldMap, at: Cell, direction: Direction) -> Option<Cell> {
        self.lands(&mut &*map, at, direction)
    }

    /// The warp, if any, that landing on `next` from `at` fires.
    #[must_use]
    pub fn firing_warp(self, map: &FieldMap, at: Cell, next: Cell) -> Option<usize> {
        self.fires(&mut &*map, at, next)
    }

    /// Whether landing on `next` from `at` enters a map-change cell that no
    /// map-change warp covers: the engine's `WarpUnmapped`
    /// (`FieldState::tick`, `VehicleState::tick`), which the runner halts on
    /// unless the cell is a doorway row ([`borders_warp`]).
    #[must_use]
    pub fn enters_unmapped(self, map: &FieldMap, at: Cell, next: Cell) -> bool {
        self.unmapped(&mut &*map, at, next)
    }

    fn lands(self, ground: &mut impl Ground, at: Cell, direction: Direction) -> Option<Cell> {
        let map = ground.map();
        match self {
            Mover::Foot => map
                .neighbor(at, direction)
                .filter(|next| ground.walkable(*next)),
            Mover::Vehicle(index) => {
                let anchor = map.neighbor(at, direction)?;
                let next = map.neighbor(anchor, direction)?;
                can_enter(index, map, at, direction).then_some(next)
            }
        }
    }

    fn fires(self, ground: &mut impl Ground, at: Cell, next: Cell) -> Option<usize> {
        match self {
            Mover::Foot => foot_fires(ground, at, next),
            Mover::Vehicle(_) => vehicle_fires(ground, at, next),
        }
    }

    fn unmapped(self, ground: &mut impl Ground, at: Cell, next: Cell) -> bool {
        let mut map_change = |cell: Cell| match self {
            Mover::Foot => ground.map_change(cell),
            Mover::Vehicle(_) => ground.standing(cell) == 1,
        };
        map_change(next)
            && !map_change(at)
            && ground.first_warp(next, WarpTrigger::MapChange).is_none()
    }
}

/// What the firing rule reads of a map. A [`FieldMap`] answers each question
/// directly; a flood asks through [`Memo`], which reads each cell once.
trait Ground {
    fn map(&self) -> &FieldMap;
    /// [`FieldMap::is_walkable`].
    fn walkable(&mut self, cell: Cell) -> bool;
    /// Whether [`FieldMap::collision_at`] is a map change (type 1).
    fn map_change(&mut self, cell: Cell) -> bool;
    /// [`standing_collision`].
    fn standing(&mut self, cell: Cell) -> u8;
    /// The index of [`FieldMap::warp_at`] in [`FieldMap::warps`].
    fn first_warp(&mut self, cell: Cell, trigger: WarpTrigger) -> Option<usize>;
    /// Whether any warp's footprint covers `cell` ([`FieldMap::rect_contains`]).
    fn covered(&mut self, cell: Cell) -> bool;
}

impl Ground for &FieldMap {
    fn map(&self) -> &FieldMap {
        self
    }

    fn walkable(&mut self, cell: Cell) -> bool {
        self.is_walkable(cell)
    }

    fn map_change(&mut self, cell: Cell) -> bool {
        self.collision_at(cell)
            .is_some_and(CollisionType::is_map_change)
    }

    fn standing(&mut self, cell: Cell) -> u8 {
        standing_collision(self, cell)
    }

    fn first_warp(&mut self, cell: Cell, trigger: WarpTrigger) -> Option<usize> {
        let found = self.warp_at(cell, trigger)?;
        self.warps().iter().position(|w| std::ptr::eq(w, found))
    }

    fn covered(&mut self, cell: Cell) -> bool {
        self.warps()
            .iter()
            .any(|warp| self.rect_contains(warp.source, cell))
    }
}

/// No warp stamped on a cell.
const UNSET: u32 = u32::MAX;
/// A cell not read yet.
const UNREAD: u8 = u8::MAX;

/// One map read for one flood: every warp footprint stamped onto its cells up
/// front (the first warp of each trigger wins, and a footprint wraps a torus
/// seam, as [`FieldMap::warp_at`] reads them), and each cell's walkability and
/// collision read once, the first time a step asks. A cell off the grid is
/// answered by the map itself.
struct Memo<'m> {
    map: &'m FieldMap,
    width: usize,
    height: usize,
    /// First warp index by cell, per trigger.
    change: Vec<u32>,
    ground: Vec<u32>,
    walkable: Vec<u8>,
    map_change: Vec<u8>,
    standing: Vec<u8>,
}

impl<'m> Memo<'m> {
    fn new(map: &'m FieldMap) -> Memo<'m> {
        let (width, height) = (usize::from(map.width()), usize::from(map.height()));
        let cells = width * height;
        let mut memo = Memo {
            map,
            width,
            height,
            change: vec![UNSET; cells],
            ground: vec![UNSET; cells],
            walkable: vec![UNREAD; cells],
            map_change: vec![UNREAD; cells],
            standing: vec![UNREAD; cells],
        };
        for (index, warp) in map.warps().iter().enumerate() {
            let layer = match warp.trigger {
                WarpTrigger::MapChange => &mut memo.change,
                WarpTrigger::NormalGround => &mut memo.ground,
            };
            let rect = warp.source;
            for dy in 0..usize::from(rect.height) {
                for dx in 0..usize::from(rect.width) {
                    let (mut x, mut y) = (usize::from(rect.x) + dx, usize::from(rect.y) + dy);
                    if map.wraps() {
                        (x, y) = (x % width, y % height);
                    } else if x >= width || y >= height {
                        continue;
                    }
                    let slot = &mut layer[y * width + x];
                    if *slot == UNSET {
                        // A map's warps are a short table: no index nears UNSET.
                        *slot = index as u32;
                    }
                }
            }
        }
        memo
    }

    fn slot(&self, cell: Cell) -> Option<usize> {
        let (x, y) = (usize::from(cell.x), usize::from(cell.y));
        (x < self.width && y < self.height).then_some(y * self.width + x)
    }

    /// The slot of `cell` as [`FieldMap::normalize`] places it (a grid cell
    /// is its own normal form).
    fn normalized_slot(&self, cell: Cell) -> Option<usize> {
        self.slot(cell)
            .or_else(|| self.map.normalize(cell).and_then(|c| self.slot(c)))
    }

    /// `read(cell)` once per grid cell, kept in `layer` (a `u8` other than
    /// [`UNREAD`]); a cell off the grid is read every time.
    fn once(
        &mut self,
        cell: Cell,
        layer: for<'a> fn(&'a mut Memo<'m>) -> &'a mut Vec<u8>,
        read: impl FnOnce(&FieldMap, Cell) -> u8,
    ) -> u8 {
        let Some(slot) = self.slot(cell) else {
            return read(self.map, cell);
        };
        let map = self.map;
        let value = &mut layer(self)[slot];
        if *value == UNREAD {
            *value = read(map, cell);
        }
        *value
    }
}

impl Ground for Memo<'_> {
    fn map(&self) -> &FieldMap {
        self.map
    }

    fn walkable(&mut self, cell: Cell) -> bool {
        self.once(
            cell,
            |m| &mut m.walkable,
            |map, cell| u8::from(map.is_walkable(cell)),
        ) == 1
    }

    fn map_change(&mut self, cell: Cell) -> bool {
        self.once(
            cell,
            |m| &mut m.map_change,
            |mut map, cell| u8::from(map.map_change(cell)),
        ) == 1
    }

    fn standing(&mut self, cell: Cell) -> u8 {
        // Raw collision is four bits: UNREAD is never a reading.
        self.once(cell, |m| &mut m.standing, standing_collision)
    }

    fn first_warp(&mut self, cell: Cell, trigger: WarpTrigger) -> Option<usize> {
        let slot = self.normalized_slot(cell)?;
        let index = match trigger {
            WarpTrigger::MapChange => self.change[slot],
            WarpTrigger::NormalGround => self.ground[slot],
        };
        (index != UNSET).then_some(index as usize)
    }

    fn covered(&mut self, cell: Cell) -> bool {
        self.normalized_slot(cell)
            .is_some_and(|slot| self.change[slot] != UNSET || self.ground[slot] != UNSET)
    }
}

/// Whether `cell` borders a warp footprint of `map`: a doorway row (type 1)
/// whose warp the cartridge keeps in the normal-ground table one row on (the
/// Air Castle's `AirCastle_F1` warp 0, rows 43 and 44). `RunMapTransitions`
/// reads only the map-change table on the type-1 cell, finds nothing and the
/// walk goes on to the row that fires, so an unmapped landing there is not a
/// fault. The runner's halt rule and the planner's edges both ask this.
#[must_use]
pub fn borders_warp(map: &FieldMap, cell: Cell) -> bool {
    borders(&mut &*map, cell)
}

fn borders(ground: &mut impl Ground, cell: Cell) -> bool {
    for (dx, dy) in [(0, -1), (0, 1), (-1, 0), (1, 0)] {
        let beside = ground
            .map()
            .normalize_signed(i32::from(cell.x) + dx, i32::from(cell.y) + dy);
        // A footprint may run past a torus seam and wrap.
        if beside.is_some_and(|beside| ground.covered(beside)) {
            return true;
        }
    }
    false
}

/// Where a leg ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Goal {
    /// Stand on this cell without firing any warp.
    Cell(Cell),
    /// Stand on the nearest cell of this rectangle without firing any warp.
    Rect(CellRect),
    /// Take the warp at this index in [`FieldMap::warps`]: the leg's last step
    /// is the one that fires it.
    Warp(usize),
}

/// A planned walk across one map.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CellPlan {
    /// One pad direction per step, in order.
    pub steps: Vec<Direction>,
    /// Where the party stands after the last step. For a [`Goal::Warp`] leg
    /// this is the cell the last step moves onto, which fires the warp.
    pub end: Cell,
    /// The warp the last step fires, for a [`Goal::Warp`] leg.
    pub fires: Option<usize>,
}

/// Why a cell plan could not be made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CellPlanError {
    /// The start cell is not on the map.
    StartOffMap(Cell),
    /// The goal cell is not walkable or not on the map.
    GoalNotWalkable(Cell),
    /// A warp goal named an index the map does not have.
    NoSuchWarp(usize),
    /// No walk reaches the goal without firing a different warp.
    Unreachable,
}

impl fmt::Display for CellPlanError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CellPlanError::StartOffMap(c) => {
                write!(f, "start cell ({},{}) is off the map", c.x, c.y)
            }
            CellPlanError::GoalNotWalkable(c) => write!(
                f,
                "goal cell ({},{}) is off the map or not walkable",
                c.x, c.y
            ),
            CellPlanError::NoSuchWarp(i) => write!(f, "the map has no warp index {i}"),
            CellPlanError::Unreachable => {
                write!(f, "no walk reaches the goal without firing another warp")
            }
        }
    }
}

impl std::error::Error for CellPlanError {}

/// The warp, if any, that stepping `at` -> `next` fires. `next` must already be
/// walkable. Returns the index into [`FieldMap::warps`].
#[must_use]
pub fn firing_warp(map: &FieldMap, at: Cell, next: Cell) -> Option<usize> {
    foot_fires(&mut &*map, at, next)
}

fn foot_fires(ground: &mut impl Ground, at: Cell, next: Cell) -> Option<usize> {
    let trigger = if ground.map_change(next) {
        // A doorway fires once on entering type 1, never when already on it.
        if ground.map_change(at) {
            return None;
        }
        WarpTrigger::MapChange
    } else {
        WarpTrigger::NormalGround
    };
    ground.first_warp(next, trigger)
}

/// `VehicleState::transition_effect`: a landing whose footprint reads collision
/// 1 fires the map-change warp unless the footprint already read 1 at the last
/// stop; any other landing that does not block fires the ground warp.
#[must_use]
pub fn vehicle_firing_warp(map: &FieldMap, at: Cell, next: Cell) -> Option<usize> {
    vehicle_fires(&mut &*map, at, next)
}

fn vehicle_fires(ground: &mut impl Ground, at: Cell, next: Cell) -> Option<usize> {
    let raw = ground.standing(next);
    let trigger = if raw == 1 {
        if ground.standing(at) == 1 {
            return None;
        }
        WarpTrigger::MapChange
    } else if CollisionType::from_raw(raw).is_blocking() {
        return None;
    } else {
        WarpTrigger::NormalGround
    };
    ground.first_warp(next, trigger)
}

/// One breadth-first flood from a start cell: the shortest walk to every
/// reachable cell and to every warp it can fire, never passing through a
/// firing step.
#[derive(Debug, Clone)]
pub struct Flood {
    start: Cell,
    width: usize,
    height: usize,
    /// By grid cell (`y * width + x`): the cell it was stepped onto from and
    /// the step. The start, and every cell not reached, has none.
    parent: Vec<Option<(Cell, Direction)>>,
    /// Cells in discovery order (start first).
    order: Vec<Cell>,
    /// Warp index -> the first (shortest) firing step found.
    terminals: BTreeMap<usize, Terminal>,
}

/// The step that fires a warp: from `from`, `direction`, onto `onto`, the
/// last of `steps` from the start.
#[derive(Debug, Clone, Copy)]
struct Terminal {
    from: Cell,
    direction: Direction,
    onto: Cell,
    steps: usize,
}

/// What a flood has just found, for a search that stops at its goal.
enum Found {
    Cell(Cell),
    Warp(usize),
}

impl Flood {
    /// Floods `map` from `start`.
    ///
    /// # Errors
    ///
    /// [`CellPlanError::StartOffMap`] when `start` is not a cell of `map`.
    pub fn new(map: &FieldMap, start: Cell) -> Result<Flood, CellPlanError> {
        Flood::for_mover(map, start, Mover::Foot)
    }

    /// Floods `map` from `start` for a party that moves as `mover`.
    ///
    /// # Errors
    ///
    /// [`CellPlanError::StartOffMap`] when `start` is not a cell of `map`.
    pub fn for_mover(map: &FieldMap, start: Cell, mover: Mover) -> Result<Flood, CellPlanError> {
        let start = map
            .normalize(start)
            .ok_or(CellPlanError::StartOffMap(start))?;
        Ok(Flood::until(map, start, mover, |_| false))
    }

    /// The flood from the normalized `start`, stopped as soon as `done`
    /// accepts a find. Whatever it found by then is exactly what the whole
    /// flood has for it: a cell's parent and a warp's firing step are fixed
    /// when first found, and so is every step on the walk back to the start.
    fn until(
        map: &FieldMap,
        start: Cell,
        mover: Mover,
        mut done: impl FnMut(Found) -> bool,
    ) -> Flood {
        let (width, height) = (usize::from(map.width()), usize::from(map.height()));
        let mut flood = Flood {
            start,
            width,
            height,
            parent: vec![None; width * height],
            order: vec![start],
            terminals: BTreeMap::new(),
        };
        if done(Found::Cell(start)) {
            return flood;
        }
        let mut ground = Memo::new(map);
        let mut queue = VecDeque::from([(start, 0_usize)]);
        while let Some((at, depth)) = queue.pop_front() {
            for direction in Direction::ALL {
                let Some(next) = mover.lands(&mut ground, at, direction) else {
                    continue;
                };
                // Firing depends on where the step comes from, not only on the
                // cell, so a cell already reached (the start included) is
                // still checked: a doorway entered from a doorway does not
                // fire, but the same doorway entered from open ground does.
                if let Some(warp) = mover.fires(&mut ground, at, next) {
                    if let std::collections::btree_map::Entry::Vacant(entry) =
                        flood.terminals.entry(warp)
                    {
                        entry.insert(Terminal {
                            from: at,
                            direction,
                            onto: next,
                            steps: depth + 1,
                        });
                        if done(Found::Warp(warp)) {
                            return flood;
                        }
                    }
                    continue;
                }
                // A map-change cell no warp covers is a halt for the runner
                // (`WarpUnmapped`), so the walk goes around it; a doorway row
                // is the exception both share.
                if mover.unmapped(&mut ground, at, next) && !borders(&mut ground, next) {
                    continue;
                }
                let Some(slot) = flood.slot(next) else {
                    continue;
                };
                if next == start || flood.parent[slot].is_some() {
                    continue;
                }
                flood.parent[slot] = Some((at, direction));
                flood.order.push(next);
                if done(Found::Cell(next)) {
                    return flood;
                }
                queue.push_back((next, depth + 1));
            }
        }
        flood
    }

    /// The grid slot of `cell`; none for a cell off the grid, which no flood
    /// reaches.
    fn slot(&self, cell: Cell) -> Option<usize> {
        let (x, y) = (usize::from(cell.x), usize::from(cell.y));
        (x < self.width && y < self.height).then_some(y * self.width + x)
    }

    /// The flood's start cell.
    #[must_use]
    pub const fn start(&self) -> Cell {
        self.start
    }

    /// Whether `cell` is reachable without firing a warp (the start counts).
    #[must_use]
    pub fn reaches(&self, cell: Cell) -> bool {
        cell == self.start
            || self
                .slot(cell)
                .is_some_and(|slot| self.parent[slot].is_some())
    }

    /// Cells reachable without firing a warp, in discovery order.
    #[must_use]
    pub fn cells(&self) -> &[Cell] {
        &self.order
    }

    /// The warps the flood can fire, ascending by index.
    pub fn warps(&self) -> impl Iterator<Item = usize> + '_ {
        self.terminals.keys().copied()
    }

    fn path_to(&self, cell: Cell) -> Option<Vec<Direction>> {
        if !self.reaches(cell) {
            return None;
        }
        let mut steps = Vec::new();
        let mut at = cell;
        while at != self.start {
            let (from, direction) = self.slot(at).and_then(|slot| self.parent[slot])?;
            steps.push(direction);
            at = from;
        }
        steps.reverse();
        Some(steps)
    }

    /// The plan that ends standing on `cell`.
    #[must_use]
    pub fn cell_plan(&self, cell: Cell) -> Option<CellPlan> {
        Some(CellPlan {
            steps: self.path_to(cell)?,
            end: cell,
            fires: None,
        })
    }

    /// The plan whose last step fires `warp`.
    #[must_use]
    pub fn warp_plan(&self, warp: usize) -> Option<CellPlan> {
        let terminal = self.terminals.get(&warp)?;
        let mut steps = self.path_to(terminal.from)?;
        steps.push(terminal.direction);
        Some(CellPlan {
            steps,
            end: terminal.onto,
            fires: Some(warp),
        })
    }

    /// How many steps [`Flood::warp_plan`] takes for `warp`, without walking
    /// it back.
    #[must_use]
    pub fn warp_steps(&self, warp: usize) -> Option<usize> {
        self.terminals.get(&warp).map(|terminal| terminal.steps)
    }

    /// The plan whose last step lands on `cell` and starts the scene there.
    ///
    /// A warp footprint is the first kind: the step fires a warp, and a map
    /// trigger on it wins because `RunEvents` runs before `RunMapTransitions`
    /// (`ps4.asm:116768-116773`). Any other cell a trigger list names (the
    /// carnivorous trees' corridor, `RunEvent_CarnivorousTrees`,
    /// `ps4.asm:115977`) is the second: the ordinary walk that ends on it. A
    /// map-change cell no warp covers is the third (`RunEvent_ProfoundDarkness`
    /// on `TheEdge_Part9`'s type-1 row 23): the flood never crosses one, and
    /// only a step onto one that a scene answers ends here. A cell the party
    /// already stands on has no step onto it.
    #[must_use]
    pub fn onto_plan(&self, map: &FieldMap, mover: Mover, cell: Cell) -> Option<CellPlan> {
        let cell = map.normalize(cell)?;
        for &at in &self.order {
            for direction in Direction::ALL {
                if mover.landing(map, at, direction) != Some(cell) {
                    continue;
                }
                let fires = mover.firing_warp(map, at, cell);
                // A trigger on a map-change cell no warp covers (the Profound
                // Darkness row of `TheEdge_Part9`): the flood never walks onto
                // it, and the step that does is the one a scene answers.
                if fires.is_none() && !mover.enters_unmapped(map, at, cell) {
                    continue;
                }
                let mut steps = self.path_to(at)?;
                steps.push(direction);
                return Some(CellPlan {
                    steps,
                    end: cell,
                    fires,
                });
            }
        }
        if cell == self.start {
            return None;
        }
        self.cell_plan(cell)
    }

    /// The plan to the first-discovered cell of `rect`.
    #[must_use]
    pub fn rect_plan(&self, map: &FieldMap, rect: CellRect) -> Option<CellPlan> {
        let cell = self
            .order
            .iter()
            .copied()
            .find(|c| map.rect_contains(rect, *c))?;
        self.cell_plan(cell)
    }
}

/// Whether `cell` is open terrain that an NPC occupies right now: a goal the
/// party can reach once a wanderer moves on, unlike a wall or the map's edge.
/// [`plan_cells`] refuses such a goal as [`CellPlanError::GoalNotWalkable`]
/// because the live map is blocked there this frame; the caller decides
/// whether to wait.
#[must_use]
pub fn held_by_npc(map: &FieldMap, cell: Cell) -> bool {
    map.npc_at(cell).is_some()
        && !map
            .collision_at(cell)
            .is_none_or(CollisionType::is_blocking)
}

/// Plans a walk on `map` from `start` to `goal`.
///
/// # Errors
///
/// [`CellPlanError`]: the start is off the map, the goal is not a walkable
/// cell (or names a warp the map lacks), or no walk reaches it without firing
/// another warp.
pub fn plan_cells(map: &FieldMap, start: Cell, goal: Goal) -> Result<CellPlan, CellPlanError> {
    plan_cells_for(map, Mover::Foot, start, goal)
}

/// [`plan_cells`] for a party that moves as `mover`.
///
/// # Errors
///
/// As [`plan_cells`]; a mounted party's goal cell must be one its flood
/// reaches, which a cell off the vehicle's two-cell grid is not.
pub fn plan_cells_for(
    map: &FieldMap,
    mover: Mover,
    start: Cell,
    goal: Goal,
) -> Result<CellPlan, CellPlanError> {
    let start = map
        .normalize(start)
        .ok_or(CellPlanError::StartOffMap(start))?;
    // One goal: the flood stops once it has found it.
    match goal {
        Goal::Cell(cell) => {
            let cell = map
                .normalize(cell)
                .filter(|c| mover != Mover::Foot || map.is_walkable(*c))
                .ok_or(CellPlanError::GoalNotWalkable(cell))?;
            Flood::until(
                map,
                start,
                mover,
                |found| matches!(found, Found::Cell(c) if c == cell),
            )
            .cell_plan(cell)
            .ok_or(CellPlanError::Unreachable)
        }
        Goal::Rect(rect) => Flood::until(
            map,
            start,
            mover,
            |found| matches!(found, Found::Cell(c) if map.rect_contains(rect, c)),
        )
        .rect_plan(map, rect)
        .ok_or(CellPlanError::Unreachable),
        Goal::Warp(index) => {
            if index >= map.warps().len() {
                return Err(CellPlanError::NoSuchWarp(index));
            }
            Flood::until(
                map,
                start,
                mover,
                |found| matches!(found, Found::Warp(w) if w == index),
            )
            .warp_plan(index)
            .ok_or(CellPlanError::Unreachable)
        }
    }
}
