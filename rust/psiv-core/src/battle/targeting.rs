//! Shared targeting-byte and field-recovery rules owned by `psiv-core`.
//!
//! Cartridge records for techniques, skills, and items encode usability in the
//! high nibble of byte 2 (`$20` = usable in field/camp, `$10` = usable in
//! battle) and target range in the low nibble (`0..=9`, `Ability_ProcessRange`
//! / `Battle_TechWindow` / `Win_LoadTechList` / `Win_ItemUsedMsg`). Field
//! recovery status-keep masks come from `HealingEffectData` (`GetHealingEffect`,
//! `ps4.asm:138831-138875`).

use super::stats::status;

/// Byte 2 usability bit 5: record is usable from the field/camp menu
/// (`Win_LoadTechList` / `Win_SkillList`).
pub const TARGETING_FIELD_USABLE: u8 = 0x20;

/// Byte 2 usability bit 4: record is usable in battle (`Battle_TechWindow` /
/// the battle skill and item windows).
pub const TARGETING_BATTLE_USABLE: u8 = 0x10;

/// Byte 2 low-nibble mask selecting the `0..=9` target range class.
pub const TARGETING_RANGE_MASK: u8 = 0x0F;

/// Recovery effect ids from `AbilityEffectsOffs` / `HealingEffectData`
/// (`ps4.asm:138848-138875`).
pub mod recovery_effect {
    /// Effect `$12`: HP healing.
    pub const HEAL: u8 = 0x12;
    /// Effect `$13`: cure poison.
    pub const CURE_POISON: u8 = 0x13;
    /// Effect `$14`: cure paralysis.
    pub const CURE_PARALYSIS: u8 = 0x14;
    /// Effect `$15`: revive downed ally.
    pub const REVIVE: u8 = 0x15;
    /// Effect `$16`: full heal / revive.
    pub const FULL_HEAL: u8 = 0x16;
    /// Effect `$17`: Medic Pw (heal + clear ailments / revive humans).
    pub const MEDIC_PW: u8 = 0x17;
}

/// Low-nibble target range selector (`0..=9`) from byte 2 of a technique,
/// skill, or item record.
#[must_use]
pub const fn target_range(targeting: u8) -> u8 {
    targeting & TARGETING_RANGE_MASK
}

/// Whether a record's byte 2 allows use in battle (bit 4).
#[must_use]
pub const fn is_battle_usable(targeting: u8) -> bool {
    targeting & TARGETING_BATTLE_USABLE != 0
}

/// Whether a record's byte 2 allows use from the field/camp menu (bit 5).
#[must_use]
pub const fn is_field_usable(targeting: u8) -> bool {
    targeting & TARGETING_FIELD_USABLE != 0
}

/// Whether selecting this ability or item in battle requires a single-target
/// cursor (range 1 enemy, 4 human ally, 6 android ally, or 8 any ally).
#[must_use]
pub const fn is_single_target(targeting: u8) -> bool {
    matches!(target_range(targeting), 1 | 4 | 6 | 8)
}

/// Whether confirming this ability or item in camp requires choosing one party
/// member (range 4 human ally, 6 android ally, or 8 any ally).
#[must_use]
pub const fn is_single_ally_target(targeting: u8) -> bool {
    matches!(target_range(targeting), 4 | 6 | 8)
}

/// Whether this ability or item targets the whole ally side (range 5 humans,
/// 7 androids, or 9 all allies).
#[must_use]
pub const fn is_ally_group_target(targeting: u8) -> bool {
    matches!(target_range(targeting), 5 | 7 | 9)
}

/// Whether this record's range restricts ally targets to non-androids (ranges
/// 4 and 5).
#[must_use]
pub const fn is_human_only_target(targeting: u8) -> bool {
    matches!(target_range(targeting), 4 | 5)
}

/// Whether this record's range restricts ally targets to androids (ranges 6
/// and 7; e.g. Repair Kit).
#[must_use]
pub const fn is_android_only_target(targeting: u8) -> bool {
    matches!(target_range(targeting), 6 | 7)
}

/// Field status-keep mask from `HealingEffectData` (`GetHealingEffect`,
/// `ps4.asm:138831-138875`): ANDed onto the target's status byte in camp.
///
/// Returns `None` for non-recovery effects.
#[must_use]
pub const fn field_recovery_status_mask(effect: u8) -> Option<u8> {
    match effect {
        recovery_effect::HEAL => Some(0x0F),
        recovery_effect::CURE_POISON => Some(0x0F & !status::POISONED),
        recovery_effect::CURE_PARALYSIS => Some(0x0F & !status::PARALYZED),
        recovery_effect::REVIVE | recovery_effect::FULL_HEAL | recovery_effect::MEDIC_PW => {
            Some(0x00)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn field_recovery_status_masks_match_healing_effect_data() {
        assert_eq!(
            field_recovery_status_mask(recovery_effect::HEAL),
            Some(0x0F)
        );
        assert_eq!(
            field_recovery_status_mask(recovery_effect::CURE_POISON),
            Some(0x0E)
        );
        assert_eq!(
            field_recovery_status_mask(recovery_effect::CURE_PARALYSIS),
            Some(0x0D)
        );
        assert_eq!(
            field_recovery_status_mask(recovery_effect::REVIVE),
            Some(0x00)
        );
        assert_eq!(
            field_recovery_status_mask(recovery_effect::FULL_HEAL),
            Some(0x00)
        );
        assert_eq!(
            field_recovery_status_mask(recovery_effect::MEDIC_PW),
            Some(0x00)
        );
        assert_eq!(field_recovery_status_mask(1), None);
        assert_eq!(field_recovery_status_mask(0xFF), None);
    }

    #[test]
    fn targeting_nibble_helpers_match_cartridge_range_classes() {
        for high in [0x00u8, 0x10, 0x20, 0x30] {
            assert_eq!(is_field_usable(high | 4), high & 0x20 != 0);
            for range in 0..=15u8 {
                let byte = high | range;
                assert_eq!(target_range(byte), range);
                assert_eq!(is_single_target(byte), matches!(range, 1 | 4 | 6 | 8));
                assert_eq!(is_single_ally_target(byte), matches!(range, 4 | 6 | 8));
                assert_eq!(is_ally_group_target(byte), matches!(range, 5 | 7 | 9));
                assert_eq!(is_human_only_target(byte), matches!(range, 4 | 5));
                assert_eq!(is_android_only_target(byte), matches!(range, 6 | 7));
            }
        }
    }
}
