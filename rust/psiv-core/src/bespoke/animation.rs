//! Routine-owned mapping state for objects outside the ordinary wander set.
use super::{BespokeActor, BespokeKind, BespokeRandom, BespokeSet, WanderAnimation, WanderSpeed};

impl BespokeKind {
    pub(super) const fn is_mouse(self) -> bool {
        // FieldObj_Mouse (ps4.asm:99091-99112) and NPCType12 (95379-95402)
        // share loc_49DCA. Only Mouse uses d7 = 0 and table loc_4C2B8.
        matches!(
            self,
            Self::Random {
                kind: BespokeRandom::Mouse,
                speed: WanderSpeed::Selector0,
                ..
            }
        )
    }
}

impl BespokeActor {
    /// The observed motion mapping, absent for untracked routines or when
    /// another writer has replaced the actor's pose without its phase.
    #[must_use]
    pub fn motion_mapping(&self) -> Option<u8> {
        self.motion_animation.map(|phase| phase.index)
    }

    pub(super) fn animate_motion(&mut self, reset: bool) {
        if !self.kind.is_mouse() {
            return;
        }
        if reset {
            self.motion_animation = Some(WanderAnimation::AFTER_IDLE);
        } else if let Some(phase) = &mut self.motion_animation {
            // All four facing lists at loc_4C540..loc_4C55E have two
            // mappings and reload 4 (ps4.asm:100055-100059,100330-100348).
            phase.tick_sequence((2, 4));
        }
    }
}

impl BespokeSet {
    /// FieldObj_Mouse skips movement off screen but still jumps to
    /// FieldObj_Animate2 (ps4.asm:99102-99112). No idle reset or RNG draw.
    pub fn tick_offscreen(&mut self, npc_index: usize) {
        if let Some(index) = self.index_of(npc_index) {
            self.actors[index].animate_motion(false);
        }
    }

    /// An external placement or despawn ends any interpolation belonging
    /// to the previous position. Its mapping phase is no longer known.
    pub fn invalidate_motion(&mut self, npc_index: usize) {
        if let Some(index) = self.index_of(npc_index) {
            let actor = &mut self.actors[index];
            actor.step = None;
            actor.motion_animation = None;
        }
    }

    /// An external facing change supplies no mapping counters.
    pub fn clear_motion_animation(&mut self, npc_index: usize) {
        if let Some(index) = self.index_of(npc_index) {
            self.actors[index].motion_animation = None;
        }
    }
}
