//! The control-flow primitives every op family shares: checked jumps and
//! skips, a scripted walk's start, and a dialogue line's open.
//!
//! Split from `ops.rs` (the 1,000-line rule) so `mechanics.rs`, `fifth.rs`,
//! `guild.rs`, `get_off.rs`, `rocky.rs` and `wreckage.rs` move the program
//! counter through one bounds check instead of each writing its own.

use super::{Blocked, SceneRunner};
use crate::geom::Cell;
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

    /// `Event_GetAndRunDialogue` on `entry` in the standard window, then the
    /// scene waits for it to close.
    pub(super) fn open_line(&mut self, entry: u16, effects: &mut Vec<SceneEffect>) {
        effects.push(SceneEffect::DialogueOpen(DialogueId(entry)));
        self.dialogue_window = crate::scene::DialogueWindow::Standard;
        self.blocked = Blocked::Dialogue;
        self.pc += 1;
    }
}
