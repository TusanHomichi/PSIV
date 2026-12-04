use super::*;
use crate::battle::{Battle, Command, Outcome, PartyMember, RoundOrders, SliceRolls, fixtures};

fn id(n: u8) -> FighterId {
    FighterId::new(n).unwrap()
}

fn data() -> BattleData {
    let records = [
        (1, "FOI", 1, 3, 0x11, 24, 7, 3),
        (10, "ZAN", 1, 8, 0x12, 16, 7, 1),
        (17, "BROSE", 2, 16, 0x12, 48, 1, 9),
        (18, "VOL", 2, 8, 0x11, 48, 2, 10),
        (19, "SAVOL", 2, 18, 0x12, 48, 2, 10),
        (20, "GELUN", 3, 5, 0x12, 32, 2, 10),
        (23, "RIMIT", 7, 10, 0x12, 48, 2, 11),
        (24, "RES", 18, 3, 0x34, 16, 0, 0),
        (27, "SAR", 18, 12, 0x35, 0, 0, 0),
        (30, "SHIFT", 9, 7, 0x14, 0, 0, 0),
        (31, "SANER", 12, 6, 0x19, 0, 0, 0),
        (33, "FEEVE", 13, 5, 0x19, 11, 0, 0),
        (34, "ANTI", 19, 2, 0x34, 0, 0, 0),
        (35, "RIMPA", 20, 5, 0x34, 0, 0, 0),
        (36, "REVER", 21, 12, 0x34, 0, 0, 0),
        (37, "REGEN", 22, 36, 0x34, 0, 0, 0),
    ];
    fixtures::data().with_techniques(records.into_iter().map(
        |(id, name, effect, cost, targeting, power, resistance, element)| Technique {
            id,
            name: name.into(),
            effect,
            cost,
            targeting,
            power,
            resistance,
            element,
        },
    ))
}

fn roster(data: &BattleData) -> Roster {
    let mut roster = Roster::new();
    for record in [fixtures::chaz(), fixtures::alys(), fixtures::hahn()] {
        let member = PartyMember::seat(&record, data).unwrap();
        roster.add_party_member(member.character, member.name, member.stats);
    }
    roster.add_enemy(1, &fixtures::zoran_bult());
    roster.add_enemy(2, &fixtures::zoran_bult());
    roster
}

#[test]
fn res_pays_once_heals_with_sixteen_draws_and_caps_at_maximum() {
    let data = data();
    let mut roster = roster(&data);
    roster.get_mut(id(1)).unwrap().stats.curr_hp = 1;
    let mut rolls = SliceRolls::new(&[0]);
    let mut events = Vec::new();
    resolve_technique(
        &mut roster,
        id(1),
        24,
        (Some(id(1)), AimSource::Commanded),
        &data,
        &mut rolls,
        &mut events,
    );
    assert_eq!(roster.get(id(1)).unwrap().stats.curr_tp, 7);
    // MEN 6, power 16, sixteen zero draws: (0 + 6 + 32) / 2 = 19.
    assert_eq!(roster.get(id(1)).unwrap().stats.curr_hp, 20);
    assert_eq!(rolls.drawn(), 16);
    resolve_technique(
        &mut roster,
        id(1),
        24,
        (Some(id(1)), AimSource::Commanded),
        &data,
        &mut rolls,
        &mut events,
    );
    assert_eq!(roster.get(id(1)).unwrap().stats.curr_hp, 25);
    assert!(events.iter().any(|e| matches!(
        e,
        BattleEvent::Healed {
            amount: 5,
            remaining_hp: 25,
            ..
        }
    )));
    assert_eq!(rolls.drawn(), 32);
}

#[test]
fn foi_uses_mental_element_and_magic_defense_without_a_hit_roll() {
    let data = data();
    let mut roster = roster(&data);
    roster.get_mut(id(7)).unwrap().stats.mental_defence.battle = 8;
    let mut rolls = SliceRolls::new(&[0]);
    let mut events = Vec::new();
    resolve_technique(
        &mut roster,
        id(2),
        1,
        (Some(id(7)), AimSource::Commanded),
        &data,
        &mut rolls,
        &mut events,
    );
    // ((8*12 >> 6) + 12 + 48) * 2 >> 2, minus 8 = 22.
    assert_eq!(roster.get(id(7)).unwrap().stats.curr_hp, 3);
    assert_eq!(roster.get(id(6)).unwrap().stats.curr_hp, 25);
    assert_eq!(roster.get(id(2)).unwrap().stats.curr_tp, 37);
    assert_eq!(rolls.drawn(), 16);
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, BattleEvent::Attacked { .. }))
    );
    // `loc_27D4` (`ps4.asm:3989`) and `loc_281E` (`ps4.asm:4025`): the damaged
    // enemy is marked magic and technique; a named target sets no multi-target
    // bit.
    use crate::battle::fighters::reaction;
    assert_eq!(
        roster.get(id(7)).unwrap().reaction_flags,
        reaction::MAGIC | reaction::TECHNIQUE
    );
    assert_eq!(roster.get(id(6)).unwrap().reaction_flags, 0);
}

#[test]
fn an_aim_at_an_emptied_enemy_slot_re_aims_instead_of_refusing() {
    // Fusion or COMBINE can empty a slot between command and turn. `loc_5A98`
    // sends an empty slot to the re-aim scan (`tst.w (a0)` / `beq.s loc_5ACE`,
    // `ps4.asm:8330-8340`), so FOI still spends its TP and lands on a survivor.
    let data = data();
    let mut roster = roster(&data);
    assert!(roster.get(id(8)).is_none(), "slot 3 was never seated");
    let mut rolls = SliceRolls::new(&[0]);
    let mut events = Vec::new();
    resolve_technique(
        &mut roster,
        id(2),
        1,
        (Some(id(8)), AimSource::Commanded),
        &data,
        &mut rolls,
        &mut events,
    );
    assert_eq!(roster.get(id(2)).unwrap().stats.curr_tp, 37, "TP is spent");
    // One tie draw between the two unhurt enemies (even keeps slot 1), then
    // sixteen damage draws.
    assert_eq!(rolls.drawn(), 17);
    assert!(roster.get(id(6)).unwrap().stats.curr_hp < 25);
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, BattleEvent::TechniqueRejected { .. }))
    );
}

#[test]
fn a_macro_scanned_aim_is_not_scanned_a_second_time() {
    // Under `Battle_Macro_Flag`, `loc_5A98` goes straight to the scan
    // (`ps4.asm:8328-8329`): the AUTO battle's scan is the turn's only one, so
    // a transient enemy it chose is struck without a second tie draw.
    let data = data();
    for (source, draws) in [(AimSource::Commanded, 17), (AimSource::Scanned, 16)] {
        let mut roster = roster(&data);
        roster.get_mut(id(7)).unwrap().transient = true;
        let mut rolls = SliceRolls::new(&[0]);
        let mut events = Vec::new();
        resolve_technique(
            &mut roster,
            id(2),
            1,
            (Some(id(7)), source),
            &data,
            &mut rolls,
            &mut events,
        );
        assert_eq!(rolls.drawn(), draws, "{source:?}");
        let struck = if source == AimSource::Scanned { 7 } else { 6 };
        assert!(
            roster.get(id(struck)).unwrap().stats.curr_hp < 25,
            "{source:?}"
        );
    }
}

#[test]
fn invalid_commands_do_not_spend_tp_or_roll_or_become_attacks() {
    for (tech, target, reason) in [
        (99, Some(id(1)), TechniqueRejection::Unavailable),
        (33, None, TechniqueRejection::NotLearned),
        (1, Some(id(6)), TechniqueRejection::NotLearned),
        (24, Some(id(6)), TechniqueRejection::InvalidTarget),
    ] {
        let data = data();
        let mut roster = roster(&data);
        let before = roster.clone();
        let mut rolls = SliceRolls::new(&[0]);
        let mut events = Vec::new();
        resolve_technique(
            &mut roster,
            id(1),
            tech,
            (target, AimSource::Commanded),
            &data,
            &mut rolls,
            &mut events,
        );
        assert_eq!(roster, before);
        assert_eq!(rolls.drawn(), 0);
        assert_eq!(
            events,
            vec![BattleEvent::TechniqueRejected {
                actor: id(1),
                technique: tech,
                reason
            }]
        );
    }
    let data = data();
    let mut roster = roster(&data);
    roster.get_mut(id(1)).unwrap().stats.curr_tp = 2;
    let mut rolls = SliceRolls::new(&[0]);
    let mut events = Vec::new();
    resolve_technique(
        &mut roster,
        id(1),
        24,
        (Some(id(1)), AimSource::Commanded),
        &data,
        &mut rolls,
        &mut events,
    );
    assert_eq!(roster.get(id(1)).unwrap().stats.curr_tp, 2);
    assert_eq!(rolls.drawn(), 0);
    assert!(matches!(
        events[0],
        BattleEvent::TechniqueRejected {
            reason: TechniqueRejection::InsufficientTp,
            ..
        }
    ));
}

#[test]
fn sealing_after_selection_costs_tp_but_produces_no_effect() {
    let data = data();
    let mut roster = roster(&data);
    roster.get_mut(id(1)).unwrap().stats.status |= status::TECH_SEALED;
    let mut rolls = SliceRolls::new(&[0]);
    let mut events = Vec::new();
    resolve_technique(
        &mut roster,
        id(1),
        24,
        (Some(id(1)), AimSource::Commanded),
        &data,
        &mut rolls,
        &mut events,
    );
    assert_eq!(roster.get(id(1)).unwrap().stats.curr_tp, 7);
    assert_eq!(rolls.drawn(), 0);
    assert!(matches!(
        events[1],
        BattleEvent::TechniqueRejected {
            reason: TechniqueRejection::Sealed,
            ..
        }
    ));
}

#[test]
fn dead_healing_target_is_not_replaced_and_android_is_not_eligible() {
    let data = data();
    let mut roster = roster(&data);
    roster.get_mut(id(2)).unwrap().stats.status = status::DEAD;
    roster.get_mut(id(2)).unwrap().stats.curr_hp = 0;
    roster.get_mut(id(3)).unwrap().stats.profession = super::super::PROFESSION_ANDROID;
    assert_eq!(
        technique_targets(&roster, id(1), data.technique(24).unwrap()),
        vec![id(1)]
    );
    let mut rolls = SliceRolls::new(&[0]);
    let mut events = Vec::new();
    resolve_technique(
        &mut roster,
        id(1),
        24,
        (Some(id(2)), AimSource::Commanded),
        &data,
        &mut rolls,
        &mut events,
    );
    assert_eq!(roster.get(id(2)).unwrap().stats.curr_hp, 0);
    assert_eq!(roster.get(id(1)).unwrap().stats.curr_tp, 7);
    assert_eq!(rolls.drawn(), 0);
    assert_eq!(events.len(), 1);
}

#[test]
fn a_dead_enemy_target_retargets_and_kills_with_rewards() {
    let data = data();
    let mut roster = roster(&data);
    roster.get_mut(id(6)).unwrap().stats.status = status::DEAD;
    let mut rolls = SliceRolls::new(&[0]);
    let mut events = Vec::new();
    assert_eq!(
        resolve_technique(
            &mut roster,
            id(2),
            1,
            (Some(id(6)), AimSource::Commanded),
            &data,
            &mut rolls,
            &mut events
        ),
        vec![id(7)]
    );
    let mut party = vec![PartyMember::seat(&fixtures::alys(), &data).unwrap()];
    party[0].stats.techniques[3] = 10;
    // ZAN with zero draws does 22 to each. Pre-injure the formation to 20.
    let mut enemy = fixtures::zoran_bult();
    enemy.hp = 20;
    let data = data.with_enemies([enemy]);
    let (mut battle, _) = Battle::start(
        &fixtures::formation_two_zoran_bults(),
        party,
        &data,
        false,
        &mut SliceRolls::new(&[63]),
    )
    .unwrap();
    let events = battle
        .round(
            &RoundOrders::Commands(vec![Command::Technique {
                technique: 10,
                target: None,
            }]),
            &data,
            &mut SliceRolls::new(&[0]),
        )
        .unwrap();
    assert!(events.iter().any(|e| matches!(
        e,
        BattleEvent::Rewarded {
            meseta: 6,
            experience_total: 24,
            ..
        }
    )));
    assert!(events.contains(&BattleEvent::Ended {
        outcome: Outcome::Victory
    }));
}

#[test]
fn support_uses_caster_mental_and_replaces_previous_buff() {
    let data = data();
    let mut roster = roster(&data);
    let mut rolls = SliceRolls::new(&[0]);
    let mut events = Vec::new();
    for _ in 0..2 {
        resolve_technique(
            &mut roster,
            id(2),
            30,
            (Some(id(1)), AimSource::Commanded),
            &data,
            &mut rolls,
            &mut events,
        );
    }
    assert_eq!(roster.get(id(1)).unwrap().stats.attack.battle, 30); // base 18 + Alys MEN 12
    resolve_technique(
        &mut roster,
        id(2),
        31,
        (None, AimSource::Commanded),
        &data,
        &mut rolls,
        &mut events,
    );
    assert_eq!(roster.get(id(1)).unwrap().stats.agility.battle, 19);
    assert_eq!(roster.get(id(2)).unwrap().stats.agility.battle, 27);
    assert_eq!(roster.get(id(3)).unwrap().stats.agility.battle, 16);
    assert_eq!(rolls.drawn(), 0);
}

#[test]
fn gelun_rolls_once_per_enemy_and_preserves_stats_on_a_miss() {
    let data = data();
    let mut roster = roster(&data);
    let mut rolls = SliceRolls::new(&[0, 63]);
    let mut events = Vec::new();
    resolve_technique(
        &mut roster,
        id(3),
        20,
        (None, AimSource::Commanded),
        &data,
        &mut rolls,
        &mut events,
    );
    assert_eq!(roster.get(id(6)).unwrap().stats.attack.battle, 16);
    assert_eq!(roster.get(id(7)).unwrap().stats.attack.battle, 8);
    assert_eq!(rolls.drawn(), 2);
    assert_eq!(roster.get(id(3)).unwrap().stats.curr_tp, 20);
}

#[test]
fn battle_exit_removes_support_buffs_but_keeps_tp_spent() {
    let data = data();
    let party = vec![PartyMember::seat(&fixtures::alys(), &data).unwrap()];
    let (mut battle, _) = Battle::start(
        &fixtures::formation_two_zoran_bults(),
        party,
        &data,
        false,
        &mut SliceRolls::new(&[63]),
    )
    .unwrap();
    battle
        .round(
            &RoundOrders::Commands(vec![Command::Technique {
                technique: 30,
                target: Some(id(1)),
            }]),
            &data,
            &mut SliceRolls::new(&[0]),
        )
        .unwrap();
    assert_eq!(battle.roster().get(id(1)).unwrap().stats.attack.battle, 25);
    let party = battle.into_party();
    assert_eq!(party[0].stats.attack.battle, 13);
    assert_eq!(party[0].stats.curr_tp, 33);
}

#[test]
fn brose_uses_one_chance_per_enemy_in_order_and_spends_tp_once() {
    let data = data();
    let mut roster = roster(&data);
    let caster = &mut roster.get_mut(id(1)).unwrap().stats;
    caster.techniques[0] = 17;
    caster.curr_tp = 40;
    caster.mental.battle = 20;
    caster.strength.battle = 0; // BROSE uses MEN, despite STR resistance.
    for target in [6, 7] {
        let stats = &mut roster.get_mut(id(target)).unwrap().stats;
        stats.strength.battle = 20;
        stats.element_props[8] = 2;
    }
    let mut rolls = SliceRolls::new(&[24, 25]);
    let mut events = Vec::new();
    assert_eq!(
        resolve_technique(
            &mut roster,
            id(1),
            17,
            (None, AimSource::Commanded),
            &data,
            &mut rolls,
            &mut events
        ),
        vec![id(7)]
    );
    assert_eq!(rolls.drawn(), 2);
    assert_eq!(roster.get(id(1)).unwrap().stats.curr_tp, 24);
    assert_eq!(
        roster.get(id(6)).unwrap().stats.curr_hp,
        25,
        "equality misses"
    );
    assert_eq!(roster.get(id(7)).unwrap().stats.curr_hp, 0);
    assert_ne!(roster.get(id(7)).unwrap().stats.status & status::DEAD, 0);
    assert!(events.iter().any(|e| matches!(e, BattleEvent::Resolved { target, verdict: Verdict::Miss, damage: None, .. } if *target == id(6))));
    assert!(!events.iter().any(|e| matches!(
        e,
        BattleEvent::Resolved {
            damage: Some(_),
            ..
        }
    )));
}

#[test]
fn vol_retargets_a_dead_enemy_but_respects_biological_immunity() {
    let data = data();
    let mut roster = roster(&data);
    let caster = &mut roster.get_mut(id(1)).unwrap().stats;
    caster.techniques[0] = 18;
    caster.curr_tp = 40;
    caster.mental.battle = 255;
    let dead = &mut roster.get_mut(id(6)).unwrap().stats;
    dead.curr_hp = 0;
    dead.status |= status::DEAD;
    roster.get_mut(id(7)).unwrap().stats.element_props[9] = 0;
    let mut rolls = SliceRolls::new(&[63]);
    let mut events = Vec::new();
    assert!(
        resolve_technique(
            &mut roster,
            id(1),
            18,
            (Some(id(6)), AimSource::Commanded),
            &data,
            &mut rolls,
            &mut events
        )
        .is_empty()
    );
    assert_eq!(
        rolls.drawn(),
        1,
        "dead target takes no draw, immune living target does"
    );
    assert_eq!(roster.get(id(1)).unwrap().stats.curr_tp, 32);
    assert_eq!(roster.get(id(7)).unwrap().stats.curr_hp, 25);
    assert!(events.iter().any(|e| matches!(e, BattleEvent::Resolved { target, verdict: Verdict::Miss, .. } if *target == id(7))));
}

#[test]
fn savol_kills_award_the_whole_formation_once_and_skip_enemy_turns() {
    let data = data();
    let mut member = PartyMember::seat(&fixtures::alys(), &data).unwrap();
    member.stats.techniques[3] = 19;
    let (mut battle, _) = Battle::start(
        &fixtures::formation_two_zoran_bults(),
        vec![member],
        &data,
        false,
        &mut SliceRolls::new(&[63]),
    )
    .unwrap();
    let events = battle
        .round(
            &RoundOrders::Commands(vec![Command::Technique {
                technique: 19,
                target: None,
            }]),
            &data,
            &mut SliceRolls::new(&[63]),
        )
        .unwrap();
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, BattleEvent::Died { .. }))
            .count(),
        2
    );
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(
                e,
                BattleEvent::Rewarded {
                    meseta: 6,
                    experience_total: 24,
                    ..
                }
            ))
            .count(),
        1
    );
    assert!(events.contains(&BattleEvent::Ended {
        outcome: Outcome::Victory
    }));
    assert!(
        !events.iter().any(
            |e| matches!(e, BattleEvent::Attacked { actor, .. } if actor.side() == Side::Enemy)
        )
    );
    assert_eq!(battle.into_party()[0].stats.curr_tp, 22);
}

#[test]
fn rimit_uses_psychic_chances_in_order_without_damage_or_agility_reduction() {
    let data = data();
    let mut roster = roster(&data);
    let caster = &mut roster.get_mut(id(1)).unwrap().stats;
    caster.techniques[0] = 23;
    caster.curr_tp = 30;
    caster.mental.battle = 20;
    for target in [6, 7] {
        let stats = &mut roster.get_mut(id(target)).unwrap().stats;
        stats.mental.battle = 20;
        stats.agility.battle = 77;
        stats.element_props[10] = 2;
    }
    let mut rolls = SliceRolls::new(&[24, 25]);
    let mut events = Vec::new();
    assert!(
        resolve_technique(
            &mut roster,
            id(1),
            23,
            (None, AimSource::Commanded),
            &data,
            &mut rolls,
            &mut events
        )
        .is_empty()
    );
    assert_eq!(rolls.drawn(), 2);
    assert_eq!(roster.get(id(1)).unwrap().stats.curr_tp, 20);
    assert_eq!(
        roster.get(id(6)).unwrap().stats.status,
        0,
        "equality misses"
    );
    assert_eq!(roster.get(id(7)).unwrap().stats.status, status::ASLEEP);
    for target in [6, 7] {
        let stats = &roster.get(id(target)).unwrap().stats;
        assert_eq!((stats.curr_hp, stats.agility.battle), (25, 77));
    }
    assert!(events.contains(&BattleEvent::FellAsleep {
        actor: id(1),
        target: id(7)
    }));
    // A non-damage technique never reaches `Character_DamageEnemy`, so the
    // `$2A` bits `loc_27D4` sets (`ps4.asm:3988-3992`) stay clear.
    for target in [6, 7] {
        assert_eq!(roster.get(id(target)).unwrap().reaction_flags, 0);
    }
}

#[test]
fn rimit_skips_existing_sleep_or_paralysis_without_rolling_but_rolls_for_immunity() {
    for condition in [status::ASLEEP, status::PARALYZED] {
        let data = data();
        let mut roster = roster(&data);
        let caster = &mut roster.get_mut(id(1)).unwrap().stats;
        caster.techniques[0] = 23;
        caster.curr_tp = 30;
        caster.mental.battle = 100;
        roster.get_mut(id(6)).unwrap().stats.status = condition;
        roster.get_mut(id(7)).unwrap().stats.element_props[10] = 0;
        let mut rolls = SliceRolls::new(&[63]);
        let mut events = Vec::new();
        resolve_technique(
            &mut roster,
            id(1),
            23,
            (None, AimSource::Commanded),
            &data,
            &mut rolls,
            &mut events,
        );
        assert_eq!(rolls.drawn(), 1);
        assert_eq!(roster.get(id(6)).unwrap().stats.status, condition);
        assert_eq!(roster.get(id(7)).unwrap().stats.status, 0);
        assert_eq!(roster.get(id(1)).unwrap().stats.curr_tp, 20);
    }
}

#[path = "technique_recovery_tests.rs"]
mod recovery;
