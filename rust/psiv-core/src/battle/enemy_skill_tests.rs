use super::*;
use crate::battle::{
    Battle, Command, FormationEnemy, FormationRecord, Outcome, PartyMember, RoundOrders, Skipped,
    SliceRolls, fixtures, status,
};

fn id(n: u8) -> FighterId {
    FighterId::new(n).unwrap()
}
fn data() -> BattleData {
    let mut boss = fixtures::zoran_bult();
    boss.id = 12;
    boss.name = "IGGLANOVA".into();
    boss.hp = 300;
    boss.agility = 100;
    boss.condition_ids = [1; 4];
    boss.conditional_abilities = [6; 4];
    let mut guil = boss.clone();
    guil.id = 13;
    guil.conditional_abilities = [7; 4];
    let mut minion = fixtures::zoran_bult();
    minion.id = 11;
    minion.name = "GICEFALGUE".into();
    minion.hp = 40;
    fixtures::data()
        .with_enemies([boss, guil, minion])
        .with_enemy_skills([6, 7].map(|id| EnemySkill {
            id,
            name: "FISSION".into(),
            effect: 30,
            power_stat: 0,
            target: id + 3,
            power: 0,
            resistance: 0,
            element: 0,
        }))
}
fn roster(data: &BattleData, boss: u16) -> Roster {
    let mut r = Roster::new();
    for (slot, enemy) in [(1, 11), (2, boss), (3, 11)] {
        r.add_enemy(slot, data.enemy(enemy).unwrap());
    }
    r
}
fn kill(r: &mut Roster, n: u8) {
    let f = r.get_mut(id(n)).unwrap();
    f.stats.curr_hp = 0;
    f.stats.status = status::DEAD;
}

#[test]
fn refill_uses_cached_neighbor_identity_and_resets_all_enemy_stats() {
    let data = data();
    let mut r = roster(&data, 13);
    kill(&mut r, 8);
    let old = r.get_mut(id(8)).unwrap();
    old.stats.agility.battle = 1;
    old.stats.element_props = [0; 14];
    old.ability = 99;
    let mut events = Vec::new();
    assert!(resolve_fission(&mut r, id(7), 7, id(8), &data, &mut events).unwrap());
    assert_eq!(
        r.get(id(8)).unwrap().stats,
        Stats::from_enemy(data.enemy(11).unwrap())
    );
    assert_eq!(r.get(id(8)).unwrap().ability, 0);
    assert!(events.contains(&BattleEvent::EnemyReplenished {
        actor: id(7),
        fighter: id(8),
        enemy_id: 11,
        name: "GICEFALGUE".into(),
        hp: 40
    }));
    assert!(
        !resolve_fission(&mut r, id(7), 7, id(8), &data, &mut events).unwrap(),
        "never replace a living neighbor"
    );
}

#[test]
fn an_unsupported_fission_definition_cannot_mutate_the_roster() {
    let data = data();
    let mut r = roster(&data, 12);
    kill(&mut r, 6);
    let mut skill = data.enemy_skill(6).unwrap().clone();
    skill.effect = 37;
    let data = data.with_enemy_skills([skill]);
    let before = r.clone();
    assert!(!resolve_fission(&mut r, id(7), 6, id(6), &data, &mut Vec::new()).unwrap());
    assert_eq!(r, before);
}

#[test]
fn a_killed_and_replaced_queued_enemy_waits_until_the_next_round() {
    let data = data();
    let mut member = PartyMember::seat(&fixtures::chaz(), &data).unwrap();
    member.stats.agility.battle = 255;
    member.stats.dexterity.battle = 255;
    member.stats.attack.battle = 999;
    member.stats.curr_hp = 999;
    member.stats.max_hp = 999;
    let formation = FormationRecord {
        id: 0,
        ambush_chance: 0,
        run_chance: 254,
        drop_rate: 0,
        drop_item: None,
        enemies: [(1, 11), (2, 12), (3, 11)]
            .map(|(slot, enemy_id)| FormationEnemy {
                slot,
                enemy_id,
                position: 20,
            })
            .to_vec(),
    };
    let mut rolls = SliceRolls::new(&[0, 1, 2, 3, 4, 5, 6, 7]);
    let (mut battle, _) = Battle::start(&formation, vec![member], &data, true, &mut rolls).unwrap();
    assert_eq!(
        battle
            .roster()
            .living(Side::Enemy)
            .map(|f| f.id)
            .collect::<Vec<_>>(),
        vec![id(7)]
    );
    for _ in 0..2 {
        battle
            .round(
                &RoundOrders::Commands(vec![Command::Defend]),
                &data,
                &mut rolls,
            )
            .unwrap();
    }
    let events = battle
        .round(
            &RoundOrders::Commands(vec![Command::AttackTarget(id(6))]),
            &data,
            &mut rolls,
        )
        .unwrap();
    assert!(events.contains(&BattleEvent::Died { fighter: id(6) }));
    assert!(
        events.iter().any(
            |e| matches!(e, BattleEvent::EnemyReplenished { fighter, .. } if *fighter == id(6))
        )
    );
    assert!(events.contains(&BattleEvent::TurnSkipped {
        actor: id(6),
        reason: Skipped::JustRevived
    }));
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, BattleEvent::Attacked { actor, .. } if *actor == id(7))),
        "Fission consumes Igglanova's turn"
    );
    let next = battle
        .round(
            &RoundOrders::Commands(vec![Command::Defend]),
            &data,
            &mut rolls,
        )
        .unwrap();
    assert!(
        next.iter()
            .any(|e| matches!(e, BattleEvent::Attacked { actor, .. } if *actor == id(6)))
    );
    battle
        .round(
            &RoundOrders::Commands(vec![Command::AttackTarget(id(7))]),
            &data,
            &mut rolls,
        )
        .unwrap();
    battle
        .round(
            &RoundOrders::Commands(vec![Command::AttackTarget(id(6))]),
            &data,
            &mut rolls,
        )
        .unwrap();
    let won = battle
        .round(
            &RoundOrders::Commands(vec![Command::AttackTarget(id(8))]),
            &data,
            &mut rolls,
        )
        .unwrap();
    assert_eq!(battle.outcome(), Some(Outcome::Victory));
    assert!(
        won.iter().any(|e| matches!(
            e,
            BattleEvent::Rewarded {
                experience_total: 48,
                meseta: 12,
                ..
            }
        )),
        "each killed incarnation contributes its reward"
    );
}

#[test]
fn dormant_neighbors_keep_stats_but_are_absent_from_targets_and_turns() {
    let data = data();
    let mut r = roster(&data, 12);
    initialize_enemies(&mut r);
    assert_eq!(
        r.living(Side::Enemy).map(|f| f.id).collect::<Vec<_>>(),
        vec![id(7)]
    );
    let neighbor = r.get(id(6)).unwrap();
    assert!(!neighbor.active);
    assert_eq!((neighbor.stats.curr_hp, neighbor.stats.status), (40, 0));
    let member = PartyMember::seat(&fixtures::alys(), &data).unwrap();
    r.add_party_member(member.character, member.name, member.stats);
    let mut rolls = SliceRolls::new(&[0]);
    let queue = crate::battle::build_queue(&r, crate::battle::Priority::Normal, &mut rolls);
    assert!(!queue.iter().any(|e| [id(6), id(8)].contains(&e.fighter)));
    let mut events = Vec::new();
    crate::battle::resolve_attack(&mut r, id(1), None, &data, &mut rolls, &mut events).unwrap();
    assert!(events.contains(&BattleEvent::Attacked {
        actor: id(1),
        targets: vec![id(7)]
    }));
}

#[test]
fn an_ambush_marks_only_the_enemy_objects_that_exist() {
    // `loc_B62A`'s tail tests each enemy object before `bset #3, $2A(a0)`
    // (`ps4.asm:17456-17460`); Igglanova's init leaves its neighbours empty.
    let data = data();
    let member = PartyMember::seat(&fixtures::alys(), &data).unwrap();
    let formation = FormationRecord {
        id: 0,
        ambush_chance: 0xF0,
        run_chance: 254,
        drop_rate: 0,
        drop_item: None,
        enemies: [(1, 11), (2, 12), (3, 11)]
            .map(|(slot, enemy_id)| FormationEnemy {
                slot,
                enemy_id,
                position: 20,
            })
            .to_vec(),
    };
    let (battle, _) = Battle::start(
        &formation,
        vec![member],
        &data,
        false,
        &mut SliceRolls::new(&[0]),
    )
    .unwrap();
    assert_eq!(battle.pending_priority(), crate::battle::Priority::Ambush);
    let flags = |n| battle.roster().get(id(n)).unwrap().reaction_flags;
    assert_eq!(flags(7), crate::battle::fighters::reaction::AMBUSH);
    assert_eq!(flags(6), 0, "a dormant neighbour is not an object");
    assert_eq!(flags(8), 0, "a dormant neighbour is not an object");
}

/// `$14` WARNING on 45 CommndBall is the refill family's third record: the same
/// effect byte, the same `loc_14CBE`, a different alarm in front of it.
#[test]
fn warning_refills_the_named_neighbour_and_commndball_starts_with_dormant_ones() {
    let mut ball = fixtures::zoran_bult();
    ball.id = 45;
    ball.name = "COMMNDBALL".into();
    let mut mine = fixtures::zoran_bult();
    mine.id = 50;
    mine.name = "FLOATMINE2".into();
    mine.hp = 150;
    let warning = EnemySkill {
        id: 20,
        name: "WARNING".into(),
        effect: 30,
        power_stat: 0,
        target: 44,
        power: 0,
        resistance: 0,
        element: 0,
    };
    let data = fixtures::data()
        .with_enemies([ball, mine])
        .with_enemy_skills([warning]);
    let mut r = Roster::new();
    for (slot, enemy) in [(1, 50), (2, 45), (3, 50)] {
        r.add_enemy(slot, data.enemy(enemy).unwrap());
    }
    initialize_enemies(&mut r);
    assert!(
        !r.get(id(6)).unwrap().active && !r.get(id(8)).unwrap().active,
        "EnemyInit_Tower clears both neighbours"
    );
    assert!(r.get(id(7)).unwrap().active);
    kill(&mut r, 8);
    let mut events = Vec::new();
    assert!(resolve_fission(&mut r, id(7), 20, id(8), &data, &mut events).unwrap());
    assert!(r.get(id(8)).unwrap().active);
    assert!(events.contains(&BattleEvent::EnemySkillUsed {
        actor: id(7),
        skill: 20,
        name: "WARNING".into(),
    }));
    assert!(events.contains(&BattleEvent::EnemyReplenished {
        actor: id(7),
        fighter: id(8),
        enemy_id: 50,
        name: "FLOATMINE2".into(),
        hp: 150,
    }));
    // A record that is not the traced `$14` is not a refill.
    let mut moved = data.enemy_skill(20).unwrap().clone();
    moved.target = 9;
    let data = data.with_enemy_skills([moved]);
    kill(&mut r, 6);
    let before = r.clone();
    assert!(!resolve_fission(&mut r, id(7), 20, id(6), &data, &mut Vec::new()).unwrap());
    assert_eq!(r, before);
}

/// `EnemyInit_Tower`'s opening guard (`ps4.asm:18244-18246`): `$52(a4)` is the
/// next fighter object's `fighter_id`, and `$2C` is 44 FloatMine. A CommndBall
/// or Tower with a FloatMine to its right clears nothing - the captured
/// formation `$125` queues all three; with any other enemy to its right
/// (`$124`'s FloatMine2) it clears both sides. The guard reads the right-hand
/// neighbor only, which the third arm pins.
#[test]
fn tower_init_keeps_its_neighbours_when_a_float_mine_stands_to_its_right() {
    let mut ball = fixtures::zoran_bult();
    ball.id = 45;
    let mut mine = fixtures::zoran_bult();
    mine.id = 44;
    let mut mine2 = fixtures::zoran_bult();
    mine2.id = 50;
    let data = fixtures::data().with_enemies([ball, mine, mine2]);
    for (carrier, line_up, cleared) in [
        (45, [44, 45, 44], false),
        (39, [44, 39, 44], false),
        (45, [50, 45, 50], true),
        (45, [44, 45, 50], true),
        (45, [50, 45, 44], false),
    ] {
        let mut data = data.clone();
        if carrier == 39 {
            let mut tower = fixtures::zoran_bult();
            tower.id = 39;
            data = data.with_enemies([tower]);
        }
        let mut r = Roster::new();
        for (slot, enemy) in line_up.into_iter().enumerate() {
            r.add_enemy(u8::try_from(slot + 1).unwrap(), data.enemy(enemy).unwrap());
        }
        initialize_enemies(&mut r);
        assert_eq!(
            [id(6), id(8)].map(|who| r.get(who).unwrap().active),
            [!cleared; 2],
            "{line_up:?}"
        );
        assert!(r.get(id(7)).unwrap().active, "{line_up:?}");
    }
}
