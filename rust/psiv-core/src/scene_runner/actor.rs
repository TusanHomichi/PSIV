//! The scene cast's walking actor.
//!
//! Split from `scene.rs` (the 1,000-line rule) when the vocabulary grew; the
//! type is re-exported from there, so `psiv_core::ScriptedActor` is unchanged.
//!
//! # Actor motion is the same movement model as everything else
//!
//! A scripted walk is not a special animation: the cartridge's
//! `Event_MoveSingleObject` / `Event_MoveCharacters` set an object's
//! `dest_x_pos`/`dest_y_pos` and then call the ordinary object update until
//! `curr == dest`. The object's direction comes from `FieldObj_GetAutoInput`
//! (`ps4.asm:93232`), which compares current against destination one axis at a
//! time — X first unless `Char_Move_Flags` bit 1 is set. So a scene actor
//! walks in whole cell-steps at the same rate as the party, and turns to face
//! the way it walks. [`ScriptedActor`] is exactly that.

use std::borrow::Cow;

use crate::field::StepFrames;
use crate::geom::{CELL_PIXELS, Cell, Direction};
use crate::map::FieldMap;
use crate::scene::ActorRef;

/// A field object's explicit `FieldObj_Animate2` sequence state.
/// `DriftNpcs` advances it after each position update. Camera/map-only waits
/// leave it alone. A subsequent `Face` write replaces it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActorAnimation {
    /// Byte offset in `mappings_addr` (the word at object `$6`).
    pub word: u16,
    /// Current `mappings_idx`.
    pub index: u8,
    /// Current `mappings_duration`, before the next decrement.
    pub duration: u8,
    /// Duration bytes from the selected ROM sequence.
    pub durations: Cow<'static, [u8]>,
}
impl ActorAnimation {
    pub(crate) fn tick(&mut self) {
        self.duration = self.duration.wrapping_sub(1);
        if self.duration as i8 >= 0 {
            return;
        }
        self.index = (usize::from(self.index) + 1).rem_euclid(self.durations.len()) as u8;
        self.duration = self.durations[usize::from(self.index)];
    }
}

/// A scene actor: a cell position, a facing, and a walk in progress.
///
/// Movement is the auto-input model: close the X gap first, then the Y gap,
/// one whole cell-step at a time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptedActor {
    /// Who this is.
    pub actor: ActorRef,
    /// Current cell.
    pub cell: Cell,
    /// Current facing.
    pub facing: Direction,
    /// Explicit sequence selected by the scene, until the next facing write.
    pub animation: Option<ActorAnimation>,
    /// Where it is walking, if anywhere.
    pub target: Option<Cell>,
    pub(crate) step: Option<(Direction, Cell, u8)>,
    /// Frames per cell this actor walks at, when a scene op fixes its own
    /// speed (the conveyor belts run at `FieldObj_Step_Offset` 0, not the
    /// party's walk). `None` is the runner's ordinary step timing.
    pub(crate) pace: Option<StepFrames>,
    /// Whole-pixel displacement from [`ScriptedActor::cell`], in the sixteenths
    /// [`ScriptedActor::render_offset_16ths`] reports: what a platform ride
    /// adds to the object's position between cell boundaries.
    pub(crate) slide: (i32, i32),
}

impl ScriptedActor {
    /// A stationary actor.
    #[must_use]
    pub const fn new(actor: ActorRef, cell: Cell, facing: Direction) -> ScriptedActor {
        Self::with_offset(
            actor,
            cell,
            facing,
            crate::map::SubCellOffset { x: 0, y: 0 },
        )
    }

    /// A stationary actor at `cell` with sub-cell pixel offset `offset` (for
    /// map NPCs whose retail coordinates carry an 8-pixel half-cell offset).
    #[must_use]
    pub const fn with_offset(
        actor: ActorRef,
        cell: Cell,
        facing: Direction,
        offset: crate::map::SubCellOffset,
    ) -> ScriptedActor {
        ScriptedActor {
            actor,
            cell,
            facing,
            animation: None,
            target: None,
            step: None,
            pace: None,
            slide: (offset.x as i32, offset.y as i32),
        }
    }

    /// Whether it is mid-step.
    #[must_use]
    pub const fn is_stepping(&self) -> bool {
        self.step.is_some()
    }

    /// Parks the actor at a cell, cancelling any walk in progress.
    pub(crate) fn park(&mut self, cell: Cell, facing: Direction) {
        self.cell = cell;
        self.facing = facing;
        self.target = None;
        self.step = None;
        self.slide = (0, 0);
    }

    /// Moves the actor by whole pixels outside a walk: the displacement
    /// accumulates in [`ScriptedActor::slide`] and rolls over into the cell
    /// whenever it crosses a cell boundary, so `cell` stays the cell the
    /// object stands in and the slide its offset into it.
    pub(crate) fn slide_by(&mut self, dx: i32, dy: i32) {
        let x = self.slide.0 + dx;
        let y = self.slide.1 + dy;
        self.slide = (x.rem_euclid(CELL_PIXELS), y.rem_euclid(CELL_PIXELS));
        let column = i32::from(self.cell.x) + x.div_euclid(CELL_PIXELS);
        let row = i32::from(self.cell.y) + y.div_euclid(CELL_PIXELS);
        let clamp = |v: i32| v.clamp(0, i32::from(u16::MAX)) as u16;
        self.cell = Cell::new(clamp(column), clamp(row));
    }

    /// Stands the actor at whole pixel `at` (`curr_x_pos`/`curr_y_pos`'s
    /// integer words): the cell it falls in, and its offset into that cell
    /// as the slide, as [`ScriptedActor::slide_by`] leaves a stepped object.
    /// A drift reports its objects this way every frame, so they glide a
    /// pixel at a time rather than jumping a cell (#163).
    pub(crate) fn place_at_pixel(&mut self, at: (i32, i32)) {
        let cell = super::pixel_cell(at.0, at.1);
        let origin = crate::trigger::PixelPos::from_cell(cell);
        self.cell = cell;
        self.slide = (at.0 - origin.x, at.1 - origin.y);
    }

    /// Current whole-pixel position (`$30`/`$34`), including any sub-cell slide.
    #[must_use]
    pub fn pixel_pos(&self) -> crate::trigger::PixelPos {
        let origin = crate::trigger::PixelPos::from_cell(self.cell);
        crate::trigger::PixelPos {
            x: origin.x + self.slide.0,
            y: origin.y + self.slide.1,
        }
    }

    /// Whether it still has walking to do.
    #[must_use]
    pub const fn is_walking(&self) -> bool {
        self.target.is_some() || self.step.is_some()
    }

    /// Sub-cell displacement in sixteenths, as [`crate::FieldState`] reports it.
    #[must_use]
    pub fn render_offset_16ths(&self, frames: StepFrames) -> (i32, i32) {
        let Some((dir, _, progress)) = self.step else {
            return self.slide;
        };
        let frames = self.pace.unwrap_or(frames);
        let travelled = i32::from(progress) * crate::field::SUBCELL_UNITS / i32::from(frames.get());
        let (dx, dy) = dir.delta();
        (self.slide.0 + dx * travelled, self.slide.1 + dy * travelled)
    }

    /// The direction that closes the gap to `target`.
    ///
    /// `FieldObj_GetAutoInput` (`ps4.asm:93232`) closes the X gap first
    /// unless `Char_Move_Flags` bit 1 is set — the oracle's house-exit walk
    /// (tape 27, frames 1820..1900) confirms it: left along the wall-top
    /// walkway, then down through the arch.
    fn direction_toward(&self, target: Cell, y_first: bool) -> Option<Direction> {
        let dx = (target.x != self.cell.x).then_some({
            if target.x > self.cell.x {
                Direction::Right
            } else {
                Direction::Left
            }
        });
        let dy = (target.y != self.cell.y).then_some({
            if target.y > self.cell.y {
                Direction::Down
            } else {
                Direction::Up
            }
        });
        if y_first { dy.or(dx) } else { dx.or(dy) }
    }

    /// Advances one tick. Returns the cell arrived at when a walk finishes.
    ///
    /// Crate-internal: the runner drives this, callers read the actor instead.
    pub(crate) fn tick(
        &mut self,
        map: &FieldMap,
        frames: StepFrames,
        y_first: bool,
    ) -> Option<Cell> {
        let frames = self.pace.unwrap_or(frames);
        if self.step.is_none() {
            let target = self.target?;
            match self.direction_toward(target, y_first) {
                Some(dir) => {
                    self.facing = dir;
                    // Scene actors walk where the script says. Collision is not
                    // consulted: the cartridge's scripted moves write dest and
                    // drive the object there, and several scenes deliberately
                    // walk actors across cells the player could not.
                    //
                    // A target off the edge of a bounded map is the one thing
                    // that cannot be walked to. Abandoning the walk there is
                    // what keeps a `WaitForActor` from blocking forever; the
                    // arrival is still reported, at the cell actually reached.
                    let Some(to) = map.neighbor(self.cell, dir) else {
                        self.target = None;
                        return Some(self.cell);
                    };
                    self.step = Some((dir, to, 0));
                }
                None => {
                    self.target = None;
                    return Some(self.cell);
                }
            }
        }

        let (dir, to, progress) = self.step?;
        let progress = progress.saturating_add(1);
        if progress < frames.get() {
            self.step = Some((dir, to, progress));
            return None;
        }
        self.step = None;
        self.cell = to;
        if self.target == Some(self.cell) {
            self.target = None;
            return Some(self.cell);
        }
        None
    }
}

impl super::SceneRunner {
    /// Retail `FieldObj_Step_Offset` (`$FFFFECE0`) into `FieldObj_MovementsTbl`
    /// (`$047AA8`, `ps4.asm:93387,93500,93675`): 0 = 16 frames/cell (`$0100`),
    /// 1 = 8 frames/cell (`$0200`), 2 = 4 frames/cell (`$0400`).
    pub(super) fn set_step_offset(&mut self, value: u8) {
        let frames = match value {
            0 => 16,
            1 => 8,
            2 => 4,
            _ => return,
        };
        self.party_step_pace = StepFrames::new(frames).ok();
        self.apply_party_step_pace();
    }

    pub(super) fn apply_party_step_pace(&mut self) {
        let Some(pace) = self.party_step_pace else {
            return;
        };
        for actor in &mut self.actors {
            if matches!(
                actor.actor,
                ActorRef::PartyMember(_) | ActorRef::Character(_)
            ) {
                actor.pace = Some(pace);
            }
        }
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "carries slot, char, tile, facing, state, and effect buffer"
    )]
    pub(super) fn promote_npc_to_char(
        &mut self,
        npc: usize,
        char_id: crate::CharId,
        slot: usize,
        art_tile: u16,
        facing: Direction,
        state: &mut crate::GameState,
        effects: &mut Vec<crate::SceneEffect>,
    ) -> Option<crate::SceneFault> {
        let Ok(displaced) = state.join_party(slot, char_id) else {
            return Some(crate::SceneFault::BadWrite);
        };
        if let Some(prev) = displaced
            && prev != char_id
        {
            state.remove_from_macros(prev);
        }
        state.add_to_macros(char_id);
        let seat = self.actor(ActorRef::Npc(npc)).map(|a| a.cell);
        if let Some(cell) = seat {
            match self.actor_mut(ActorRef::PartyMember(slot)) {
                Some(member) => member.park(cell, facing),
                None => {
                    let mut actor = ScriptedActor::new(ActorRef::PartyMember(slot), cell, facing);
                    actor.pace = self.party_step_pace;
                    self.actors.push(actor);
                }
            }
        }
        effects.push(crate::SceneEffect::NpcPromoted {
            npc,
            char_id,
            slot,
            art_tile,
            facing,
        });
        effects.push(crate::SceneEffect::PartyChanged);
        None
    }

    /// `FieldObj_NPCMove` (`$04A168`, `ps4.asm:97257`) with speed selector 1
    /// (`16` frames per cell, matching `FieldObj_NPCAlysPiata` at `ps4.asm:92140`
    /// and `FieldObj_NPCHahnNearBasement` at `ps4.asm:92241`). Decodes the
    /// 11-entry command table (`npc_commands.json`), checks terrain and object
    /// collision before queuing a step (turning in place when blocked, matching
    /// `loc_4A188`), and blocks on `wait: true` (#564).
    pub(super) fn move_actor_command(
        &mut self,
        map: &FieldMap,
        actor: ActorRef,
        command: u8,
        wait: bool,
        op: crate::SceneOp,
        effects: &mut Vec<crate::SceneEffect>,
    ) -> Option<crate::SceneFault> {
        const NPC_CMD_SPEED1_FRAMES: u8 = 16;
        let dir = match command {
            1 => Some(Direction::Up),
            2 => Some(Direction::Down),
            4..=6 => Some(Direction::Left),
            8..=10 => Some(Direction::Right),
            _ => None,
        };
        let Some(from) = self.actor(actor).map(|w| w.cell) else {
            return Some(crate::SceneFault::UnknownActor { actor });
        };
        let mut walking = false;
        if let Some(dir) = dir {
            let target = map.neighbor(from, dir).filter(|&to| {
                !map.grid().is_blocking(to)
                    && !map.npc_at(to).is_some_and(|npc| npc.cell != from)
                    && !self
                        .actors
                        .iter()
                        .any(|other| other.actor != actor && other.cell == to)
            });
            let Some(walker) = self.actor_mut(actor) else {
                return Some(crate::SceneFault::UnknownActor { actor });
            };
            walker.facing = dir;
            if let Some(to) = target {
                walker.pace = StepFrames::new(NPC_CMD_SPEED1_FRAMES).ok();
                walker.target = Some(to);
                walking = walker.is_walking();
                effects.push(crate::SceneEffect::ActorMoveStarted { actor, to });
            }
        }
        effects.push(crate::SceneEffect::Presentation { op });
        self.pc += 1;
        if wait && walking {
            self.blocked = super::Blocked::Actor(actor);
        }
        None
    }

    pub(super) fn select_actor_animation(
        &mut self,
        actor: ActorRef,
        animation: ActorAnimation,
    ) -> Option<crate::SceneFault> {
        if animation.durations.is_empty()
            || animation.durations.len() > 256
            || usize::from(animation.index) >= animation.durations.len()
        {
            return Some(crate::SceneFault::BadWrite);
        }
        let Some(walker) = self.actor_mut(actor) else {
            return Some(crate::SceneFault::UnknownActor { actor });
        };
        walker.animation = Some(animation);
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CollisionGrid, GameState, MapId, SceneEffect, SceneInput, SceneOp, SceneRunner};

    #[test]
    fn set_step_offset_paces_party_walks_at_16_8_and_4_frames() {
        static OPS: &[SceneOp] = &[
            SceneOp::SetStepOffset(0),
            SceneOp::MoveActorTo {
                actor: ActorRef::PartyMember(0),
                x: 3 * 16,
                y: 16,
                wait: true,
            },
            SceneOp::SetStepOffset(1),
            SceneOp::MoveActorTo {
                actor: ActorRef::PartyMember(0),
                x: 4 * 16,
                y: 16,
                wait: true,
            },
            SceneOp::SetStepOffset(2),
            SceneOp::MoveActorTo {
                actor: ActorRef::PartyMember(0),
                x: 5 * 16,
                y: 16,
                wait: true,
            },
        ];

        let grid = CollisionGrid::new(8, 8, vec![0; 64]).unwrap();
        let map = FieldMap::new(MapId(1), grid, vec![], vec![]).unwrap();
        let mut state = GameState::new();
        let cast = vec![
            ScriptedActor::new(ActorRef::PartyMember(0), Cell::new(2, 2), Direction::Right),
            ScriptedActor::new(ActorRef::Npc(0), Cell::new(2, 4), Direction::Right),
        ];
        let mut runner = SceneRunner::new(OPS, cast, StepFrames::new(8).unwrap());
        let mut arrivals = Vec::new();
        for tick in 0..100 {
            let effects = runner.tick(&map, &mut state, SceneInput::None);
            if effects
                .iter()
                .any(|e| matches!(e, SceneEffect::ActorArrived { .. }))
            {
                arrivals.push(tick);
            }
            if runner.is_finished() {
                break;
            }
        }
        assert!(runner.is_finished());
        assert_eq!(arrivals, vec![16, 16 + 8, 16 + 8 + 4]);
        assert_eq!(
            runner.actor(ActorRef::Npc(0)).unwrap().pace,
            None,
            "NPCs keep their own pace"
        );
    }

    #[test]
    fn move_actor_command_moves_by_table_direction_and_blocks_on_wait() {
        static OPS: &[SceneOp] = &[
            // Standing-still command (0) does not move or block.
            SceneOp::MoveActorCommand {
                actor: ActorRef::Npc(0),
                command: 0,
                wait: true,
            },
            // Command 2 = one cell down, 16 frames (speed selector 1).
            SceneOp::MoveActorCommand {
                actor: ActorRef::Npc(0),
                command: 2,
                wait: true,
            },
            // Command 8 = one cell right, 16 frames.
            SceneOp::MoveActorCommand {
                actor: ActorRef::Npc(0),
                command: 8,
                wait: true,
            },
        ];

        let grid = CollisionGrid::new(8, 8, vec![0; 64]).unwrap();
        let map = FieldMap::new(MapId(1), grid, vec![], vec![]).unwrap();
        let mut state = GameState::new();
        let cast = vec![ScriptedActor::new(
            ActorRef::Npc(0),
            Cell::new(3, 3),
            Direction::Up,
        )];
        let mut runner = SceneRunner::new(OPS, cast, StepFrames::new(8).unwrap());
        let mut arrivals = Vec::new();
        for tick in 0..80 {
            let effects = runner.tick(&map, &mut state, SceneInput::None);
            if effects
                .iter()
                .any(|e| matches!(e, SceneEffect::ActorArrived { .. }))
            {
                arrivals.push((tick, runner.actor(ActorRef::Npc(0)).unwrap().cell));
            }
            if runner.is_finished() {
                break;
            }
        }
        assert!(runner.is_finished());
        assert_eq!(
            arrivals,
            vec![(16, Cell::new(3, 4)), (32, Cell::new(4, 4))],
            "command 0 is a no-op; commands 2 and 8 each take 16 frames and block"
        );
        assert_eq!(
            runner.actor(ActorRef::Npc(0)).unwrap().facing,
            Direction::Right
        );
    }

    #[test]
    fn meeting_hahn_steps_toward_leader_from_either_side() {
        let grid = CollisionGrid::new(8, 4, vec![0; 32]).unwrap();
        let map = FieldMap::new(MapId(0x12), grid, vec![], vec![]).unwrap();
        for (leader_x, hahn_x) in [(4u16, 3u16), (3u16, 3u16), (2u16, 3u16)] {
            let mut state = GameState::new();
            state.set_party([
                Some(crate::CharId(1)),
                Some(crate::CharId(0)),
                None,
                None,
                None,
            ]);
            let mut runner = SceneRunner::new(
                crate::scenes::opening::MEETING_HAHN.ops,
                vec![
                    ScriptedActor::new(
                        ActorRef::PartyMember(0),
                        Cell::new(leader_x, 2),
                        Direction::Up,
                    ),
                    ScriptedActor::new(ActorRef::Npc(0), Cell::new(hahn_x, 1), Direction::Down),
                ],
                StepFrames::default(),
            );
            // Tick to the hiring line, past every walk the branches start:
            // stopping at the first arrival would miss a second, wrong step.
            let mut talking = false;
            for _ in 0..64 {
                let effects = runner.tick(&map, &mut state, SceneInput::None);
                if effects
                    .iter()
                    .any(|e| matches!(e, SceneEffect::DialogueOpen(_)))
                {
                    talking = true;
                    break;
                }
            }
            assert!(talking, "the hiring line must open");
            assert_eq!(
                runner.actor(ActorRef::Npc(0)).unwrap().cell.x,
                leader_x,
                "Hahn at x={hahn_x} must step onto leader's column x={leader_x}"
            );
        }
    }

    #[test]
    fn move_actor_command_turns_in_place_without_blocking_when_obstructed() {
        static OPS: &[SceneOp] = &[
            // Command 8 = Right into a blocking terrain cell (4, 2).
            SceneOp::MoveActorCommand {
                actor: ActorRef::Npc(0),
                command: 8,
                wait: true,
            },
            // Command 2 = Down into a solid map NPC at (3, 3).
            SceneOp::MoveActorCommand {
                actor: ActorRef::Npc(0),
                command: 2,
                wait: true,
            },
        ];
        let mut cells = vec![0u8; 64];
        cells[2 * 8 + 4] = 0x08; // solid terrain at (4, 2)
        let grid = CollisionGrid::new(8, 8, cells).unwrap();
        let solid_npc = crate::Npc {
            id: crate::NpcId(1),
            cell: Cell::new(3, 3),
            offset: crate::SubCellOffset::ALIGNED,
            facing: Direction::Up,
            active: true,
            camera_bypass: false,
            interactable: true,
            talkable: true,
        };
        let map = FieldMap::new(MapId(1), grid, vec![], vec![solid_npc]).unwrap();
        let mut state = GameState::new();
        let cast = vec![ScriptedActor::new(
            ActorRef::Npc(0),
            Cell::new(3, 2),
            Direction::Up,
        )];
        let mut runner = SceneRunner::new(OPS, cast, StepFrames::default());
        let effects = runner.tick(&map, &mut state, SceneInput::None);

        assert!(
            runner.is_finished(),
            "blocked MoveActorCommand must not stall wait: true"
        );
        assert!(
            !effects
                .iter()
                .any(|e| matches!(e, SceneEffect::ActorMoveStarted { .. })),
            "blocked MoveActorCommand must not queue a walk"
        );
        assert_eq!(
            runner.actor(ActorRef::Npc(0)).unwrap().cell,
            Cell::new(3, 2)
        );
        assert_eq!(
            runner.actor(ActorRef::Npc(0)).unwrap().facing,
            Direction::Down,
            "blocked MoveActorCommand still updates facing in place"
        );
    }
}
