//! The control-flow primitives every op family shares: checked jumps and
//! skips, a scripted walk's start, and a dialogue line's open.
//!
//! Split from `ops.rs` (the 1,000-line rule) so `mechanics.rs`, `fifth.rs`,
//! `guild.rs`, `get_off.rs`, `rocky.rs` and `wreckage.rs` move the program
//! counter through one bounds check instead of each writing its own.

use super::{Blocked, SceneRunner, StaticMoveStage};
use crate::geom::Cell;
use crate::map::FieldMap;
use crate::scene::{ActorRef, DialogueId, SceneEffect, SceneFault};

impl SceneRunner {
    /// Moves the program counter to op `target`. One past the last op is the
    /// implicit end the run loop finishes on; anything further is a fault.
    pub(super) fn jump_to(&mut self, target: usize) -> Option<SceneFault> {
        if target > self.scene.len() {
            return Some(SceneFault::BadJump { target });
        }
        self.pc = target;
        None
    }

    /// Steps past the current op and `count` more, through [`Self::jump_to`].
    pub(super) fn skip_by(&mut self, count: usize) -> Option<SceneFault> {
        let target = self.pc.saturating_add(1).saturating_add(count);
        self.jump_to(target)
    }

    /// Sets `actor` walking to `to` and advances; with `wait`, the scene
    /// blocks until the walk ends (no block when it is already there).
    pub(super) fn start_actor_move(
        &mut self,
        actor: ActorRef,
        to: Cell,
        wait: bool,
        effects: &mut Vec<SceneEffect>,
    ) -> Option<SceneFault> {
        let Some(walker) = self.actor_mut(actor) else {
            return Some(SceneFault::UnknownActor { actor });
        };
        walker.target = Some(to);
        let walking = walker.is_walking();
        effects.push(SceneEffect::ActorMoveStarted { actor, to });
        self.pc += 1;
        if wait && walking {
            self.blocked = Blocked::Actor(actor);
        }
        None
    }

    /// `Event_MoveObjectStatic` (`$05AA46`): writes `actor`'s destination and
    /// blocks in a do-while motion loop (`Field_UpdateObjects`, `RunMapUpdates`,
    /// `VInt_Prepare`, without camera updates) until `actor` reaches `to`.
    /// When an earlier actor walk already advanced on this frame (e.g.
    /// `Event_MoveCharacter`'s arrival frame), preserves that frame via
    /// [`StaticMoveStage::Pending`] and starts pass 1 on the next tick.
    pub(super) fn start_static_object_move(
        &mut self,
        map: &FieldMap,
        actor: ActorRef,
        to: Cell,
        effects: &mut Vec<SceneEffect>,
    ) -> Option<SceneFault> {
        let Some(target_idx) = self.actor_index(actor) else {
            return Some(SceneFault::UnknownActor { actor });
        };
        self.actors[target_idx].target = Some(to);
        effects.push(SceneEffect::ActorMoveStarted { actor, to });
        self.pc += 1;
        if self.actor_ticked_this_frame {
            self.blocked = Blocked::StaticObject {
                actor,
                stage: StaticMoveStage::Pending,
            };
            return None;
        }
        self.actor_ticked_this_frame = true;
        for index in 0..self.actors.len() {
            if self.actor_index(self.actors[index].actor) != Some(index) {
                continue;
            }
            if self.actors[index].is_walking()
                && let Some(at) = self.actors[index].tick(map, self.step_frames, self.y_first)
            {
                effects.push(SceneEffect::ActorArrived {
                    actor: self.actors[index].actor,
                    at,
                });
            }
        }
        self.tick_follow_chain();
        let stage = if self.actors[target_idx].is_walking() {
            StaticMoveStage::Moving
        } else {
            StaticMoveStage::Arrived
        };
        self.blocked = Blocked::StaticObject { actor, stage };
        None
    }

    /// `Event_GetAndRunDialogue` on `entry` in the standard window, then the
    /// scene waits for it to close.
    pub(super) fn open_line(&mut self, entry: u16, effects: &mut Vec<SceneEffect>) {
        effects.push(SceneEffect::DialogueOpen(DialogueId(entry)));
        self.dialogue_window = crate::scene::DialogueWindow::Standard;
        self.blocked = Blocked::Dialogue;
        self.pc += 1;
    }
}
