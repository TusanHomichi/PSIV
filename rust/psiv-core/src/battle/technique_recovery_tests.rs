//! Recovery techniques (effects 18-22) and their meeting with enemy
//! statuses.

use super::*;

fn recovery_roster(data: &BattleData) -> Roster {
    let mut roster = roster(data);
    let caster = &mut roster.get_mut(id(1)).unwrap().stats;
    caster.techniques[..4].copy_from_slice(&[34, 35, 36, 37]);
    caster.curr_tp = 100;
    roster
}

#[test]
fn anti_and_rimpa_remove_only_their_ailment_and_reset_agi_dex_without_rng() {
    let data = data();
    for (tech, cleared, cost) in [(34, status::POISONED, 2), (35, status::PARALYZED, 5)] {
        let mut roster = recovery_roster(&data);
        let stats = &mut roster.get_mut(id(2)).unwrap().stats;
        stats.status = status::POISONED | status::PARALYZED | status::ASLEEP | status::TECH_SEALED;
        stats.curr_hp = 7;
        stats.curr_tp = 9;
        stats.curr_skill_uses[0] = 1;
        stats.agility.battle = 200;
        stats.dexterity.battle = 180;
        stats.attack.battle = 190;
        let mut expected = stats.clone();
        expected.status &= !cleared;
        expected.agility.battle = expected.agility.modified;
        expected.dexterity.battle = expected.dexterity.modified;
        let mut rolls = SliceRolls::new(&[63]);
        let mut events = Vec::new();
        resolve_technique(
            &mut roster,
            id(1),
            tech,
            (Some(id(2)), AimSource::Commanded),
            &data,
            &mut rolls,
            &mut events,
        );
        assert_eq!(roster.get(id(2)).unwrap().stats, expected);
        assert_eq!(roster.get(id(1)).unwrap().stats.curr_tp, 100 - cost);
        assert_eq!(rolls.drawn(), 0);
        assert!(events.contains(&BattleEvent::StatusRestored {
            actor: id(1),
            target: id(2),
            removed: cleared
        }));
    }
}

#[test]
fn a_paid_cure_on_healthy_target_still_resets_agility_and_dexterity() {
    let data = data();
    let mut roster = recovery_roster(&data);
    roster.get_mut(id(2)).unwrap().stats.agility.battle = 200;
    let mut events = Vec::new();
    resolve_technique(
        &mut roster,
        id(1),
        34,
        (Some(id(2)), AimSource::Commanded),
        &data,
        &mut SliceRolls::new(&[0]),
        &mut events,
    );
    let stats = &roster.get(id(2)).unwrap().stats;
    assert_eq!(stats.agility.battle, stats.agility.modified);
    assert!(events.contains(&BattleEvent::StatsRestored {
        actor: id(1),
        target: id(2)
    }));
    events.clear();
    resolve_technique(
        &mut roster,
        id(1),
        34,
        (Some(id(2)), AimSource::Commanded),
        &data,
        &mut SliceRolls::new(&[0]),
        &mut events,
    );
    assert_eq!(roster.get(id(1)).unwrap().stats.curr_tp, 96);
    assert!(events.contains(&BattleEvent::TechniqueIneffective {
        actor: id(1),
        target: id(2)
    }));
}

#[test]
fn rever_revives_a_human_to_one_quarter_and_regen_to_full_preserving_seal_and_tp() {
    let data = data();
    for (tech, hp, cost) in [(36, 20, 12), (37, 83, 36)] {
        let mut roster = recovery_roster(&data);
        let stats = &mut roster.get_mut(id(2)).unwrap().stats;
        stats.status = status::DEAD
            | status::POISONED
            | status::PARALYZED
            | status::ASLEEP
            | status::TECH_SEALED;
        stats.curr_hp = 0;
        stats.max_hp = 83;
        stats.curr_tp = 7;
        stats.curr_skill_uses[0] = 1;
        let before_tp = stats.max_tp;
        assert!(technique_targets(&roster, id(1), data.technique(tech).unwrap()).contains(&id(2)));
        let mut rolls = SliceRolls::new(&[63]);
        let mut events = Vec::new();
        resolve_technique(
            &mut roster,
            id(1),
            tech,
            (Some(id(2)), AimSource::Commanded),
            &data,
            &mut rolls,
            &mut events,
        );
        let stats = &roster.get(id(2)).unwrap().stats;
        assert_eq!(
            (
                stats.curr_hp,
                stats.status,
                stats.curr_tp,
                stats.max_tp,
                stats.curr_skill_uses[0]
            ),
            (hp, status::TECH_SEALED, 7, before_tp, 1)
        );
        assert_eq!(roster.get(id(1)).unwrap().stats.curr_tp, 100 - cost);
        assert_eq!(rolls.drawn(), 0);
        assert!(events.contains(&BattleEvent::Revived {
            actor: id(1),
            target: id(2),
            remaining_hp: hp
        }));
    }
}

#[test]
fn regen_heals_and_cures_a_living_human_but_rever_is_a_paid_no_effect() {
    let data = data();
    let mut roster = recovery_roster(&data);
    let stats = &mut roster.get_mut(id(2)).unwrap().stats;
    stats.curr_hp = 7;
    stats.status = status::POISONED | status::PARALYZED | status::ASLEEP | status::TECH_SEALED;
    stats.agility.battle = 200;
    let before = stats.clone();
    let mut events = Vec::new();
    resolve_technique(
        &mut roster,
        id(1),
        36,
        (Some(id(2)), AimSource::Commanded),
        &data,
        &mut SliceRolls::new(&[0]),
        &mut events,
    );
    assert_eq!(roster.get(id(2)).unwrap().stats, before);
    assert_eq!(roster.get(id(1)).unwrap().stats.curr_tp, 88);
    assert!(events.contains(&BattleEvent::TechniqueIneffective {
        actor: id(1),
        target: id(2)
    }));
    events.clear();
    resolve_technique(
        &mut roster,
        id(1),
        37,
        (Some(id(2)), AimSource::Commanded),
        &data,
        &mut SliceRolls::new(&[0]),
        &mut events,
    );
    let stats = &roster.get(id(2)).unwrap().stats;
    assert_eq!(
        (stats.curr_hp, stats.status),
        (stats.max_hp, status::TECH_SEALED)
    );
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, BattleEvent::Revived { .. }))
    );
}

#[test]
fn recovery_techniques_refuse_androids_before_payment_and_skip_dead_cure_targets() {
    let data = data();
    let mut roster = recovery_roster(&data);
    roster.get_mut(id(3)).unwrap().stats.profession = super::super::super::PROFESSION_ANDROID;
    for tech in 34..=37 {
        assert!(!technique_targets(&roster, id(1), data.technique(tech).unwrap()).contains(&id(3)));
        let before = roster.clone();
        let mut events = Vec::new();
        resolve_technique(
            &mut roster,
            id(1),
            tech,
            (Some(id(3)), AimSource::Commanded),
            &data,
            &mut SliceRolls::new(&[0]),
            &mut events,
        );
        assert_eq!(roster, before);
        assert!(matches!(
            events[0],
            BattleEvent::TechniqueRejected {
                reason: TechniqueRejection::InvalidTarget,
                ..
            }
        ));
    }
    let stats = &mut roster.get_mut(id(2)).unwrap().stats;
    stats.curr_hp = 0;
    stats.status = status::DEAD | status::POISONED;
    let before = stats.clone();
    let mut events = Vec::new();
    resolve_technique(
        &mut roster,
        id(1),
        34,
        (Some(id(2)), AimSource::Commanded),
        &data,
        &mut SliceRolls::new(&[0]),
        &mut events,
    );
    assert_eq!(roster.get(id(2)).unwrap().stats, before);
    assert_eq!(roster.get(id(1)).unwrap().stats.curr_tp, 98);
    assert_eq!(events.len(), 1);
}

#[test]
fn enemy_stasis_ball_doran_and_seals_meet_the_party_recovery_techniques() {
    // The enemy abilities write the same cells the recovery techniques put back:
    // RIMPA clears paralysis and restores agility *and* dexterity from the
    // modified values (`AbilityEffect_RestoreAgiAndDex`), a second DORAN does not
    // stack on the first, and nothing the party casts removes a seal.
    use crate::battle::EnemySkill;
    use crate::battle::enemy_effect::{EffectTurn, resolve_effect_skill};
    let skill =
        |id, name: &str, effect, power_stat, target, power, resistance, element| EnemySkill {
            id,
            name: name.into(),
            effect,
            power_stat,
            target,
            power,
            resistance,
            element,
        };
    let mut blauzen = fixtures::zoran_bult();
    blauzen.id = 19;
    blauzen.strength = 60;
    let mut greneris = fixtures::zoran_bult();
    greneris.id = 115;
    greneris.mental = 31;
    let data = data().with_enemies([blauzen, greneris]).with_enemy_skills([
        skill(11, "STASISBALL", 0x1C, 1, 8, 64, 1, 13),
        skill(40, "DORAN", 0x06, 0x82, 9, 80, 2, 11),
        skill(41, "SEALS", 0x08, 0x82, 9, 80, 2, 11),
    ]);
    let mut roster = recovery_roster(&data);
    roster.add_enemy(3, data.enemy(19).unwrap());
    roster.add_enemy(4, data.enemy(115).unwrap());
    let modified = |roster: &Roster, who: u8| {
        let stats = &roster.get(id(who)).unwrap().stats;
        (stats.agility.modified, stats.dexterity.modified)
    };
    let mut rolls = SliceRolls::new(&[63]);
    let mut events = Vec::new();
    assert_eq!(
        resolve_effect_skill(
            &mut roster,
            id(8),
            11,
            Some(id(2)),
            &data,
            &mut rolls,
            &mut events
        ),
        EffectTurn::Resolved
    );
    let stats = &roster.get(id(2)).unwrap().stats;
    assert_eq!(stats.status & status::PARALYZED, status::PARALYZED);
    assert_eq!((stats.agility.battle, stats.dexterity.battle), (1, 1));

    // DORAN on the same member: from the modified agility, not the 1.
    resolve_effect_skill(&mut roster, id(9), 40, None, &data, &mut rolls, &mut events);

    // RIMPA (35) from the caster on the paralyzed member.
    let mut cure = Vec::new();
    resolve_technique(
        &mut roster,
        id(1),
        35,
        (Some(id(2)), AimSource::Commanded),
        &data,
        &mut rolls,
        &mut cure,
    );
    let stats = &roster.get(id(2)).unwrap().stats;
    assert_eq!(stats.status & status::PARALYZED, 0, "paralysis is gone");
    let (agility, dexterity) = modified(&roster, 2);
    assert_eq!(
        (stats.agility.battle, stats.dexterity.battle),
        (agility, dexterity),
        "the cure puts agility and dexterity back from the modified values"
    );

    // SEALS visits every party slot - the caster too - and no technique removes
    // a seal. A sealed caster pays for a technique and gets no effect.
    resolve_effect_skill(&mut roster, id(9), 41, None, &data, &mut rolls, &mut events);
    for who in [1, 2, 3] {
        assert_eq!(
            roster.get(id(who)).unwrap().stats.status & status::TECH_SEALED,
            status::TECH_SEALED
        );
    }
    resolve_effect_skill(
        &mut roster,
        id(8),
        11,
        Some(id(2)),
        &data,
        &mut rolls,
        &mut events,
    );
    assert_ne!(
        roster.get(id(2)).unwrap().stats.status & status::PARALYZED,
        0
    );
    let mut sealed = Vec::new();
    resolve_technique(
        &mut roster,
        id(1),
        35,
        (Some(id(2)), AimSource::Commanded),
        &data,
        &mut rolls,
        &mut sealed,
    );
    let stats = &roster.get(id(2)).unwrap().stats;
    assert_ne!(
        stats.status & status::PARALYZED,
        0,
        "the sealed caster's RIMPA does nothing"
    );
    assert_eq!(stats.status & status::TECH_SEALED, status::TECH_SEALED);
}
