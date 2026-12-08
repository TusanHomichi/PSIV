//! Which resolver owns an `(enemy, ability)` pair.
//!
//! [`super::Battle`]'s enemy turn (`engine_enemy.rs`) hands the rolled ability
//! to a chain of resolvers, each gated on its own table of traced arms. A pair
//! no resolver owns takes the explicit [`super::BattleEvent::UnsupportedAbility`]
//! fallback. [`owner`] asks the same gates without a battle, so a census can
//! hold every pair a record can roll - its eight regular ids and its four
//! conditional ones - against the dispatch: the per-carrier gaps an
//! ability-level ledger cannot see (one carrier of an ability routed, another
//! not) show up here by name.

use super::BattleData;

/// The resolver that runs a pair.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Owner {
    /// A routine that never dispatches the roll: the Zio family's phase arms
    /// (`zio.rs`) and Profound Darkness's form logic.
    Scripted,
    /// `enemy_fusion`: Fusion and COMBINE reload the side from an inline record.
    Reload,
    /// `enemy_skill::resolve_fission`: the refill behind `EnemyAI_EmptySpace`.
    Refill,
    /// `enemy_damage`: a traced damage request.
    Damage,
    /// `enemy_effect`: a traced status or stat handler.
    Effect,
    /// `enemy_skill::resolve_res`: TechUser's heals.
    Heal,
    /// `enemy_skill::resolve_no_effect_turn`: a roll the routine has no arm for.
    Wasted,
}

/// The resolver that runs `ability` for `enemy`, or `None` when the turn would
/// take the unsupported fallback. Ability 0 is the ordinary attack and has no
/// owner here.
#[must_use]
pub fn owner(data: &BattleData, enemy: u16, ability: u8) -> Option<Owner> {
    if ability == 0 {
        return None;
    }
    let skill = data.enemy_skill(ability)?;
    if super::zio::ignores_roll(enemy) {
        return Some(Owner::Scripted);
    }
    if super::enemy_form::owns(enemy, skill) {
        return Some(Owner::Scripted);
    }
    if super::enemy_fusion::owns(enemy, skill) {
        return Some(Owner::Reload);
    }
    if super::enemy_skill::owns_refill(skill) {
        return Some(Owner::Refill);
    }
    if super::enemy_damage::owns(enemy, skill) {
        return Some(Owner::Damage);
    }
    if super::enemy_effect::owns(enemy, skill) {
        return Some(Owner::Effect);
    }
    if super::enemy_skill::owns_heal(enemy, skill) {
        return Some(Owner::Heal);
    }
    if super::enemy_skill::owns_wasted(enemy, skill) {
        return Some(Owner::Wasted);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::battle::{BattleData, EnemySkill};

    fn make_skill(id: u8, effect: u8, power_stat: u8, target: u8, power: u8) -> EnemySkill {
        EnemySkill {
            id,
            name: format!("test_{id:#04x}"),
            effect,
            power_stat,
            target,
            power,
            resistance: 0,
            element: 0,
        }
    }

    /// Evaluates every non-Zio resolver predicate independently so overlapping
    /// claims cannot hide behind early-return precedence.
    fn claimers(enemy: u16, skill: &EnemySkill) -> Vec<Owner> {
        let mut owners = Vec::new();
        if super::super::enemy_form::owns(enemy, skill) {
            owners.push(Owner::Scripted);
        }
        if super::super::enemy_fusion::owns(enemy, skill) {
            owners.push(Owner::Reload);
        }
        if super::super::enemy_skill::owns_refill(skill) {
            owners.push(Owner::Refill);
        }
        if super::super::enemy_damage::owns(enemy, skill) {
            owners.push(Owner::Damage);
        }
        if super::super::enemy_effect::owns(enemy, skill) {
            owners.push(Owner::Effect);
        }
        if super::super::enemy_skill::owns_heal(enemy, skill) {
            owners.push(Owner::Heal);
        }
        if super::super::enemy_skill::owns_wasted(enemy, skill) {
            owners.push(Owner::Wasted);
        }
        owners
    }

    fn assert_pair(enemy: u16, skill: EnemySkill) {
        let found = claimers(enemy, &skill);
        let float_mine_fission = super::super::enemy_skill::float_mine_carriers().contains(&enemy)
            && matches!(skill.id, 6 | 7);
        if float_mine_fission {
            assert_eq!(
                found,
                vec![Owner::Refill, Owner::Wasted],
                "expected documented Refill/Wasted overlap for enemy {enemy} skill {:#04x}",
                skill.id
            );
        } else {
            assert_eq!(
                found.len(),
                1,
                "enemy {enemy} skill {:#04x} claimed by multiple resolvers: {found:?}",
                skill.id
            );
        }
        if !super::super::zio::ignores_roll(enemy) {
            let id = skill.id;
            let data = BattleData::new().with_enemy_skills([skill]);
            assert_eq!(
                owner(&data, enemy, id),
                Some(found[0]),
                "owner() disagrees with claimers() for enemy {enemy} skill {id:#04x}"
            );
        }
    }

    #[test]
    fn all_routed_pairs_have_unique_resolver_except_float_mine_fission() {
        for &(enemy, ability, next) in super::super::enemy_form::form_specs() {
            assert_pair(enemy, make_skill(ability, 0x1F, 0, 0, next as u8));
        }
        for (enemy, ability, effect) in super::super::enemy_fusion::reload_specs() {
            assert_pair(enemy, make_skill(ability, effect, 0, 0, 0));
        }
        for (enemy, ability) in super::super::enemy_damage::route_pairs() {
            for effect in [0x01, 0x20, 0x23, 0x24] {
                assert_pair(enemy, make_skill(ability, effect, 0, 8, 0));
            }
        }
        for (enemy, ability, effect, range) in super::super::enemy_effect::routed_specs() {
            assert_pair(enemy, make_skill(ability, effect, 0, range, 0));
        }
        for (enemy, ability) in super::super::enemy_skill::heal_specs() {
            let (target, power) = match ability {
                0x3E => (1, 64),
                0x45 => (1, 16),
                0x46 | 0x49 => (2, 16),
                other => panic!("unexpected heal ability {other:#04x}"),
            };
            assert_pair(enemy, make_skill(ability, 18, 130, target, power));
        }

        // Refill and wasted records checked across all 153 retail enemies.
        let special = [
            make_skill(6, 30, 0, 9, 0),   // Fission
            make_skill(7, 30, 0, 10, 0),  // Fission2
            make_skill(20, 30, 0, 44, 0), // WARNING
            make_skill(23, 34, 0, 0, 0),  // WAITING
        ];
        for enemy in 0..153u16 {
            for skill in &special {
                let found = claimers(enemy, skill);
                assert!(
                    found.len() <= 1
                        || (found == vec![Owner::Refill, Owner::Wasted]
                            && super::super::enemy_skill::float_mine_carriers().contains(&enemy)
                            && matches!(skill.id, 6 | 7)),
                    "unexpected multi-claim for enemy {enemy} skill {:#04x}: {found:?}",
                    skill.id
                );
            }
        }
    }

    #[test]
    fn claimers_reports_multi_ownership_without_short_circuiting() {
        // Negative control: FloatMine2 (50) with Fission2 triggers both Refill and Wasted.
        let fission2 = make_skill(7, 30, 0, 10, 0);
        assert_eq!(claimers(50, &fission2), vec![Owner::Refill, Owner::Wasted]);
        // Only the documented overlap short-circuits to Refill in owner().
        let data = BattleData::new().with_enemy_skills([fission2]);
        assert_eq!(owner(&data, 50, 7), Some(Owner::Refill));
    }
}
