//! Small state seams the shell and replay drivers use directly, outside
//! gameplay rules: object position, facing and wander restoration, the window
//! suspension gate, the shared RNG seed and an immediate dialogue event-flag
//! write.

use psiv_core::battle::Lcg41;
use psiv_core::{Cell, Direction};

use crate::Runtime;

impl Runtime {
    /// Restores one object's position, facing and wander state — the
    /// object-side twin of [`Runtime::set_rng_seed`].
    ///
    /// A replay picking a tape up mid-run inherits objects that have been
    /// wandering since the opening scene: off their spawn cells, leashes no
    /// longer centred, several mid-step. Without this they start from the
    /// pack's spawn state and every object column diverges on frame one.
    ///
    /// A mid-step object's `cell` is its **destination**, because the engine
    /// commits that the moment a step starts.
    ///
    /// # Errors
    ///
    /// Whatever [`FieldMap`] or [`psiv_core::WanderSet`] rejects.
    pub(crate) fn restore_object(
        &mut self,
        npc_index: usize,
        cell: Cell,
        facing: Direction,
        state: psiv_core::WanderState,
    ) -> Result<(), psiv_core::MapError> {
        // Validate wander animation bounds before mutating map state so a
        // rejected restore leaves both map and wanderer untouched.
        self.wander.validate_animation(npc_index, state.animation)?;
        self.map.set_npc_cell(npc_index, cell)?;
        self.map.set_npc_facing(npc_index, facing)?;
        // Objects that do not wander (Alys on the academy floor) have position
        // and facing but no wander state; a missing wanderer is not an error.
        if self.wander.get(npc_index).is_some() {
            self.wander.restore(npc_index, state)?;
        } else {
            // External placements do not provide a bespoke routine's phase.
            self.bespoke.invalidate_motion(npc_index);
        }
        Ok(())
    }

    /// Turns an object to face a direction — the cartridge's default when
    /// spoken to (`$F3` exists to suppress it). Out-of-range indices are the
    /// renderer's bug to log, not the engine's to crash on.
    ///
    /// Clears any tracked wanderer animation phase so turning outside
    /// `Interaction_UpdateObj` (e.g. across a shop counter) does not pair a
    /// stale mid-walk mapping with the new facing.
    pub(crate) fn face_npc(&mut self, index: usize, facing: Direction) {
        let _ = self.map.set_npc_facing(index, facing);
        self.clear_object_animation(index);
    }

    /// Places a field object at a cartridge pixel position.
    ///
    /// This is the position-side twin of [`Runtime::face_npc`]. It is used by
    /// receipt-backed replay/debug fixtures whose object has already wandered
    /// off its packed spawn point; normal gameplay reaches the same map seam
    /// through the field-object walker.
    ///
    /// # Errors
    ///
    /// [`psiv_core::MapError`] when the object index or pixel position is not
    /// valid for the loaded map.
    pub(crate) fn set_npc_pixel_position(
        &mut self,
        index: usize,
        x: i32,
        y: i32,
    ) -> Result<(), psiv_core::MapError> {
        self.map.set_npc_pixel_position(index, x, y)?;
        self.invalidate_object_motion(index);
        Ok(())
    }

    /// Mirrors the cartridge's window-up suspension of field-object updates.
    /// The renderer sets this while a dialogue window is open.
    pub(crate) fn set_field_suspended(&mut self, suspended: bool) {
        self.field_suspended = suspended;
    }

    /// Whether field-object updates are suspended: a window or a menu is up.
    #[must_use]
    pub fn field_suspended(&self) -> bool {
        self.field_suspended
    }

    /// Seeds the shared RNG word — for replays that align to an oracle log.
    pub(crate) fn set_rng_seed(&mut self, seed: u32) {
        self.rng = Lcg41::new(seed);
    }

    /// Selects the opt-in dialogue reveal speed (`Retail`, `Fast`, or `Instant`).
    pub(crate) fn set_text_speed(&mut self, speed: psiv_data::TextSpeed) {
        self.dialogue.set_text_speed(speed);
    }

    /// Applies a retail dialogue `$F2` event-flag write immediately. The
    /// renderer uses this narrow mutator instead of reaching into save state.
    ///
    /// The dialogue's own `$F2` handling writes game state where it runs
    /// (`dialogue/mod.rs`), so no product path calls this today; a test
    /// fixture does.
    #[cfg(test)]
    pub(crate) fn set_event_flag(&mut self, flag: u8) -> Result<(), psiv_core::MapError> {
        self.game.set(psiv_core::Flag::event(u16::from(flag)))
    }
}
