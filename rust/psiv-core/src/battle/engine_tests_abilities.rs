//! Ability dispatch: the enemy abilities the engine cannot run yet, and
//! the vehicle skill that goes through the retail dispatcher.
//!
//! Split out of `engine_tests.rs` under the repo's 1,000-line rule. A
//! child module of those tests, so the parent's harness — `id`,
//! `member`, `basement_party`, `start`, `play_out`, `rewarded` — and the
//! engine's private items stay in scope.

use super::*;

#[test]
fn an_unimplemented_ability_is_announced_rather_than_faked() {
    let mut record = fixtures::zoran_bult();
    record.regular_abilities = [7; 8];
    let data = fixtures::data().with_enemies([record]);

    let mut rolls = SliceRolls::new(&[20]);
    let mut battle = start(
        &fixtures::formation_two_zoran_bults(),
        basement_party(&data),
        &data,
        &mut rolls,
    );
    let draws: Vec<u16> = std::iter::repeat_n(0u16, FIGHTER_SLOTS + ENEMY_SLOTS)
        .chain(std::iter::repeat_n(30u16, 200))
        .collect();
    let mut rolls = SliceRolls::new(&draws);
    let events = battle
        .round(&RoundOrders::attack_all(), &data, &mut rolls)
        .expect("resolves");
    assert!(
        events
            .iter()
            .any(|e| matches!(e, BattleEvent::UnsupportedAbility { ability: 7, .. }))
    );
}

#[test]
fn a_battle_starts_with_the_ability_reroll_word_at_zero() {
    // `$FFFFEEA8` is zero when a battle begins: `GameMode_LoadBattle` clears the
    // page the word lives in (`ps4.asm:9992-9994`) and the boot's own clears
    // leave the same zero (`ps4.asm:376-402`). No caller hands a battle a word,
    // so this is where the rule's starting value is pinned - and it is
    // load-bearing: a first ability draw of zero costs a second call because of
    // it (tape 07's f29789, `docs/oracle/BATTLE_ORACLE_REPLAY.md`).
    let data = fixtures::data();
    let mut rolls = SliceRolls::new(&[0]);
    let (battle, _) = Battle::start(
        &fixtures::formation_two_zoran_bults(),
        basement_party(&data),
        &data,
        false,
        &mut rolls,
    )
    .expect("the fixture resolves");
    assert_eq!(battle.last_ability_index(), 0);
}

#[test]
fn a_vehicle_skill_consumes_a_use_and_runs_its_retail_dispatcher() {
    let data = fixtures::data();
    let vehicle = crate::vehicle::battle_member_with_hp(
        1,
        VehicleRecord {
            current_hp: 500,
            max_hp: 500,
            skill_mask: 0x03,
            current_skill_uses: [1, 0, 0, 0, 0, 0, 0, 0],
            max_skill_uses: [1, 0, 0, 0, 0, 0, 0, 0],
            ..VehicleRecord::default()
        },
    )
    .expect("Land Rover battle member");
    let mut setup_rolls = SliceRolls::new(&[20]);
    let (mut battle, _) = Battle::start_vehicle(
        &fixtures::formation_two_zoran_bults(),
        vec![vehicle],
        &data,
        &mut setup_rolls,
    )
    .expect("vehicle battle starts");
    let draws: Vec<u16> = std::iter::repeat_n(0u16, FIGHTER_SLOTS + ENEMY_SLOTS)
        .chain(std::iter::repeat_n(30u16, 200))
        .collect();
    let mut rolls = SliceRolls::new(&draws);
    let events = battle
        .round(
            &RoundOrders::Commands(vec![Command::VehicleSkill(1)]),
            &data,
            &mut rolls,
        )
        .expect("vehicle round resolves");

    assert!(events.contains(&BattleEvent::VehicleSkillUsed {
        actor: id(1),
        skill: 1,
        remaining: 0,
    }));
    assert!(events.iter().any(|event| matches!(
        event,
        BattleEvent::VehicleSkillEffect {
            actor,
            skill: 1,
            effect: crate::battle::VehicleSkillEffectKind::Damage,
            ..
        } if *actor == id(1)
    )));
    assert!(!events.iter().any(|event| matches!(
        event,
        BattleEvent::VehicleSkillEffectUnavailable { actor, skill: 1 } if *actor == id(1)
    )));
    assert!(events.iter().any(|event| matches!(
        event,
        BattleEvent::Attacked { actor, .. } if *actor == id(1)
    )));
    assert!(events.iter().any(|event| matches!(
        event,
        BattleEvent::Resolved { actor, .. } if *actor == id(1)
    )));
    assert_eq!(
        battle
            .party_stats()
            .next()
            .expect("vehicle stats")
            .1
            .curr_skill_uses[0],
        0
    );
}

#[test]
fn a_vehicle_battle_refuses_a_technique_like_an_item_or_skill() {
    // The vehicle command window (`loc_6898` / `loc_68C0`, `ps4.asm:9871-9906`)
    // offers ATTACK and the vehicle skills only: no technique command exists.
    let data = fixtures::data().with_techniques([crate::battle::Technique {
        id: 1,
        name: "FOI".into(),
        effect: 1,
        cost: 3,
        targeting: 0x11,
        power: 24,
        resistance: 7,
        element: 3,
    }]);
    let mut vehicle = crate::vehicle::battle_member_with_hp(
        1,
        VehicleRecord {
            current_hp: 500,
            max_hp: 500,
            ..VehicleRecord::default()
        },
    )
    .expect("Land Rover battle member");
    vehicle.stats.techniques[0] = 1;
    vehicle.stats.curr_tp = 99;
    let (mut battle, _) = Battle::start_vehicle(
        &fixtures::formation_two_zoran_bults(),
        vec![vehicle],
        &data,
        &mut SliceRolls::new(&[20]),
    )
    .expect("vehicle battle starts");
    let draws: Vec<u16> = std::iter::repeat_n(0u16, FIGHTER_SLOTS + ENEMY_SLOTS)
        .chain(std::iter::repeat_n(30u16, 200))
        .collect();
    let events = battle
        .round(
            &RoundOrders::Commands(vec![Command::Technique {
                technique: 1,
                target: Some(id(6)),
            }]),
            &data,
            &mut SliceRolls::new(&draws),
        )
        .expect("vehicle round resolves");
    assert!(events.contains(&BattleEvent::TechniqueRejected {
        actor: id(1),
        technique: 1,
        reason: crate::battle::TechniqueRejection::Unavailable,
    }));
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, BattleEvent::TechniqueUsed { .. }))
    );
}
