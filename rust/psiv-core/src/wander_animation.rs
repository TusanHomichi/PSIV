//! `FieldObj_Animate2` phase tracking for wandering field objects (`$10/$11`,
//! `ps4.asm:88830-88855`).

use crate::error::MapError;
use crate::wander::WanderKind;

impl WanderKind {
    /// `(entry_count, reload_duration)` from the routine's `FieldObj_Animate2`
    /// sequence table (`ps4.asm:97752-97820`, `100187-100425`).
    #[must_use]
    pub const fn animation_timing(self) -> (u8, u8) {
        match self {
            WanderKind::Type2
            | WanderKind::Type4
            | WanderKind::Type28
            | WanderKind::StoreWoman
            | WanderKind::ClinicWoman => (4, 7),
            WanderKind::Type3 => (4, 14),
            WanderKind::Xanafalgue => (2, 6),
            WanderKind::Penguin => (4, 4),
            WanderKind::Butterfly => (8, 4),
            WanderKind::MuskCat => (4, 10),
        }
    }

    /// Whether the routine calls `FieldObj_Animate2` unconditionally without
    /// testing the off-screen flag (`$12(a4)`): `Xanafalgue` (`ps4.asm:98590`),
    /// `Butterfly` (`99135`), and `MuskCat` (`99435`).
    #[must_use]
    pub const fn animates_offscreen(self) -> bool {
        matches!(
            self,
            WanderKind::Xanafalgue | WanderKind::Butterfly | WanderKind::MuskCat
        )
    }
}

/// A wandering object's `FieldObj_Animate2` state (`$10(a4)` `mappings_idx` and
/// `$11(a4)` `mappings_duration`, `ps4.asm:88830-88855`).
///
/// Every random-wander init routine loads `$11(a4) = 4` (`ps4.asm:95087`,
/// `95119`, `95148`, `95655`, `95970`, `96403`, `98570`, `98827`, `99120`,
/// `99419`). Each idle/blocked frame in `FieldObj_NPCMove` resets `index = 0`
/// and `duration = 1`, which `FieldObj_Animate2` decrements to `0` (`97279-
/// 97280`, `97308-97309`, `88837-88838`). Stepping frames leave both untouched
/// before `FieldObj_Animate2` decrements `duration` and advances `index` on
/// signed underflow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WanderAnimation {
    /// Current `mappings_idx` (`$10(a4)`).
    pub index: u8,
    /// Current `mappings_duration` (`$11(a4)`), before the next decrement.
    pub duration: u8,
}

impl WanderAnimation {
    /// Spawn-time state written by every random-wander init routine (`$11 = 4`).
    pub const SPAWN: WanderAnimation = WanderAnimation {
        index: 0,
        duration: 4,
    };

    /// Validates `self` against `kind`'s `FieldObj_Animate2` table bounds.
    ///
    /// # Errors
    ///
    /// [`MapError::WanderAnimationOutOfRange`] when `index >= count` or
    /// `duration > reload`.
    pub fn validate(self, npc_index: usize, kind: WanderKind) -> Result<(), MapError> {
        let (count, reload) = kind.animation_timing();
        if self.index >= count || self.duration > reload {
            return Err(MapError::WanderAnimationOutOfRange {
                npc_index,
                index: self.index,
                count,
                duration: self.duration,
                max_duration: reload,
            });
        }
        Ok(())
    }

    /// One `FieldObj_Animate2` pass (`ps4.asm:88837-88849`).
    pub(crate) fn tick(&mut self, kind: WanderKind) {
        self.tick_sequence(kind.animation_timing());
    }

    /// The common byte counter also drives routines with their own tables.
    pub(crate) fn tick_sequence(&mut self, (count, reload): (u8, u8)) {
        self.duration = self.duration.wrapping_sub(1);
        if (self.duration as i8) < 0 {
            self.duration = reload;
            self.index = self.index.wrapping_add(1);
        }
        // `cmp.b (a1), d0 / bcs.s + / clr.b mappings_idx(a4)` (`ps4.asm:88845-88848`).
        if self.index >= count {
            self.index = 0;
        }
    }

    /// `FieldObj_NPCMove` resets the idle or blocked NPC to index 0 and
    /// duration 1 (`ps4.asm:97279-97280`, `ps4.asm:97308-97309`).
    /// `FieldObj_Animate2` then decrements the duration (`ps4.asm:88837`).
    pub(crate) const AFTER_IDLE: Self = Self {
        index: 0,
        duration: 0,
    };

    /// `Interaction_UpdateObj` (`ps4.asm:118677-118686`): writes
    /// `mappings_duration = 0, mappings_idx = -1` and calls `FieldObj_Animate2`,
    /// underflowing `duration` to `reload` and wrapping `index` to `0`.
    #[must_use]
    pub(crate) fn after_interaction(kind: WanderKind) -> WanderAnimation {
        let mut animation = WanderAnimation {
            index: u8::MAX,
            duration: 0,
        };
        animation.tick(kind);
        animation
    }
}
