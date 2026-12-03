//! The endgame stretch at the engine: Profound Darkness's latch and form changes, the
//! trees' first action, the new heal targets, the reloads and the draw counts
//! of the new damage chains. Constructed records only.
use super::*;
use crate::battle::{EnemyRecord, EnemySkill, FirstZioAction, FormationEnemy};

fn record(
    enemy: u16,
    abilities: [u8; 8],
    conditions: [u8; 4],
    conditional: [u8; 4],
) -> EnemyRecord {
    let mut record = fixtures::zoran_bult();
    record.id = enemy;
    record.hp = 999;
    record.mental = 40;
    record.regular_abilities = abilities;
    record.condition_ids = conditions;
    record.conditional_abilities = conditional;
    record
}

fn skill(ability: u8, effect: u8, target: u8, power: u8) -> EnemySkill {
    EnemySkill {
        id: ability,
        name: format!("constructed {ability:#04X}"),
        effect,
        power_stat: 0x82,
        target,
        power,
        resistance: 0,
        element: 1,
    }
}

fn start(data: &BattleData, enemies: &[u16]) -> Battle {
    let formation = FormationRecord {
        id: 999,
        ambush_chance: 0,
        run_chance: 0,
        drop_rate: 0,
        drop_item: None,
        enemies: enemies
            .iter()
            .enumerate()
            .map(|(i, enemy_id)| FormationEnemy {
                slot: i as u8 + 1,
                enemy_id: *enemy_id,
                position: 0,
            })
            .collect(),
    };
    Battle::start(
        &formation,
        basement_party(data),
        data,
        false,
        &mut SliceRolls::new(&[20]),
    )
    .unwrap()
    .0
}

fn turn(
    battle: &mut Battle,
    data: &BattleData,
    actor: u8,
    draws: &[u16],
) -> (Vec<BattleEvent>, usize) {
    let mut rolls = SliceRolls::new(draws);
    let mut events = Vec::new();
    battle
        .roll_enemy_ability(id(actor), Some(id(2)), data, &mut rolls, &mut events)
        .unwrap();
    (events, rolls.drawn())
}

#[test]
fn profound_darkness_rises_then_changes_form_twice_keeping_its_ambush_bit() {
    let data = fixtures::data()
        .with_enemies([
            record(133, [0x21; 8], [2; 4], [0x67; 4]),
            record(134, [0x30; 8], [2; 4], [0x68; 4]),
            record(135, [0x4C; 8], [11; 4], [0x5E; 4]),
        ])
        .with_enemy_skills([
            skill(0x21, 1, 8, 32),
            skill(0x30, 1, 9, 128),
            skill(0x4C, 7, 8, 64),
            skill(0x5E, 1, 9, 112),
            skill(0x67, 0x1F, 0, 134),
            skill(0x68, 0x1F, 0, 135),
        ]);
    let mut battle = start(&data, &[133]);
    // `EnemyInit_ProfoundDarkness1` raised the latch: an enemy ambush that
    // set the Ambush reaction bit.
    assert!(battle.scripted_latch);
    let (events, drawn) = turn(&mut battle, &data, 6, &[1]);
    assert_eq!(drawn, 1, "the roll, nothing else");
    assert_eq!(
        events,
        [BattleEvent::FirstZioAction {
            actor: id(6),
            action: FirstZioAction::ProfoundDarknessRise,
            target: None,
        }]
    );
    // At half HP its condition writes `$67`: the form change, no draw.
    battle.roster.get_mut(id(6)).unwrap().stats.curr_hp = 400;
    let (events, drawn) = turn(&mut battle, &data, 6, &[2]);
    assert_eq!(drawn, 1);
    assert!(matches!(
        events[..],
        [BattleEvent::EnemyStatsReloaded {
            enemy_id: 134,
            hp: 999,
            ..
        }]
    ));
    let pd = battle.roster.get(id(6)).unwrap();
    assert_eq!(
        (pd.stats.enemy_id, pd.stats.curr_hp, pd.ability),
        (134, 999, 0)
    );
    battle.roster.get_mut(id(6)).unwrap().stats.curr_hp = 400;
    let (events, _) = turn(&mut battle, &data, 6, &[3]);
    assert!(matches!(
        events[..],
        [BattleEvent::EnemyStatsReloaded { enemy_id: 135, .. }]
    ));
    // The third form's first turn: arm `$0B` still sees the battle's Ambush
    // bit and writes MEGID.
    let (events, _) = turn(&mut battle, &data, 6, &[4]);
    assert!(matches!(
        events[0],
        BattleEvent::EnemySkillUsed { skill: 0x5E, .. }
    ));
    // The arm cleared the reaction byte: the next turn rolls EVIL EYE.
    assert_eq!(battle.roster.get(id(6)).unwrap().reaction_flags, 0);
}

#[test]
fn the_first_tree_to_act_roots_all_three_and_the_rest_swing() {
    let data = fixtures::data().with_enemies([record(129, [0; 8], [0; 4], [0; 4])]);
    let mut battle = start(&data, &[129, 129, 129]);
    assert!(battle.scripted_latch);
    let (events, drawn) = turn(&mut battle, &data, 7, &[1]);
    assert_eq!(drawn, 1);
    assert!(matches!(
        events[0],
        BattleEvent::FirstZioAction {
            action: FirstZioAction::TreesTakeRoot,
            ..
        }
    ));
    for slot in 6..=8 {
        assert_ne!(
            battle.roster.get(id(slot)).unwrap().stats.status & status::PARALYZED,
            0
        );
    }
    assert!(!battle.scripted_latch);
    // Negative control: with the latch down the next tree swings.
    let mut rolls = SliceRolls::new(&[1]);
    let mut events = Vec::new();
    assert!(
        !battle
            .roll_enemy_ability(id(8), Some(id(2)), &data, &mut rolls, &mut events)
            .unwrap()
    );
}

#[test]
fn gisar_heals_every_living_enemy_and_soldrfiends_gires_heals_itself() {
    let gisar = EnemySkill {
        id: 0x49,
        name: "GISAR".into(),
        effect: 0x12,
        power_stat: 0x82,
        target: 2,
        power: 16,
        resistance: 0,
        element: 0,
    };
    let gires = EnemySkill {
        id: 0x3E,
        target: 1,
        power: 64,
        name: "GIRES".into(),
        ..gisar.clone()
    };
    let data = fixtures::data()
        .with_enemies([
            record(116, [0x49; 8], [0; 4], [0; 4]),
            record(88, [0x3E; 8], [0; 4], [0; 4]),
        ])
        .with_enemy_skills([gisar, gires]);
    let mut battle = start(&data, &[116, 116, 88]);
    for slot in 6..=8 {
        battle.roster.get_mut(id(slot)).unwrap().stats.curr_hp = 10;
    }
    let (events, drawn) = turn(&mut battle, &data, 6, &[1]);
    let healed: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            BattleEvent::Healed { target, .. } => Some(target.get()),
            _ => None,
        })
        .collect();
    assert_eq!(healed, [6, 7, 8]);
    assert_eq!(drawn, 1 + 3 * 16);
    let (events, drawn) = turn(&mut battle, &data, 8, &[2]);
    let healed: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            BattleEvent::Healed { target, .. } => Some(target.get()),
            _ => None,
        })
        .collect();
    assert_eq!((healed.as_slice(), drawn), (&[8u8][..], 1 + 16));
}

#[test]
fn the_new_damage_chains_take_their_objects_calls_before_the_requests() {
    // (enemy, ability, the chain's own calls, requests on a three-member party)
    for (enemy, ability, calls, requests) in [
        (18u16, 0x09u8, 1usize, 3usize),
        (26, 0x0E, 8, 3),
        (135, 0x5E, 112, 3),
        (134, 0x61, 236, 3),
        (8, 0x05, 0, 1),
        (87, 0x3D, 0, 1),
    ] {
        let data = fixtures::data()
            .with_enemies([record(enemy, [ability; 8], [0; 4], [0; 4])])
            .with_enemy_skills([skill(ability, 1, 9, 10)]);
        let mut battle = start(&data, &[enemy]);
        battle.scripted_latch = false;
        let (events, drawn) = turn(&mut battle, &data, 6, &[1]);
        let hits = events
            .iter()
            .filter(|e| matches!(e, BattleEvent::Resolved { .. }))
            .count();
        assert_eq!(
            (hits, drawn),
            (requests, 1 + calls + 16 * requests),
            "{enemy}"
        );
    }
}

#[test]
fn the_new_reloads_seat_their_inline_records() {
    use crate::battle::InlineFormation;
    let seat = |slot: u8, enemy_id: u16| FormationEnemy {
        slot,
        enemy_id,
        position: 8 * slot,
    };
    for (carrier, ability, effect, label, seated) in [
        (23u16, 0x0Cu8, 0x1Fu8, "loc_1308C", vec![26u16]),
        (38, 0x1B, 0x25, "loc_1987E", vec![35, 35, 35, 35]),
        (94, 0x41, 0x1F, "loc_224E8", vec![80]),
    ] {
        let data = fixtures::data()
            .with_enemies([
                record(carrier, [ability; 8], [0; 4], [0; 4]),
                record(seated[0], [0; 8], [0; 4], [0; 4]),
            ])
            .with_enemy_skills([skill(ability, effect, 0, 0)])
            .with_inline_formations([InlineFormation {
                label: label.into(),
                run_chance: 0,
                enemies: seated
                    .iter()
                    .enumerate()
                    .map(|(i, e)| seat(i as u8 + 1, *e))
                    .collect(),
            }]);
        let mut battle = start(&data, &[carrier, carrier]);
        let (events, drawn) = turn(&mut battle, &data, 6, &[1]);
        assert_eq!(drawn, 1, "{carrier}");
        let fused = events
            .iter()
            .filter(|e| matches!(e, BattleEvent::EnemiesFused { .. }))
            .count();
        assert_eq!(fused, seated.len(), "{carrier}");
        let side: Vec<u16> = battle
            .roster
            .side(Side::Enemy)
            .map(|f| f.stats.enemy_id)
            .collect();
        assert_eq!(side, seated, "{carrier}");
    }
}

#[test]
fn non_attack_kills_of_profound_darkness_3_skip_rewards_via_mark_defeated() {
    use crate::Inventory;
    use crate::battle::{
        BattleItem, ComboRecord, Command, ItemSource, RoundOrders, Skill, Technique,
        resolve_vehicle_skill,
    };

    let pd3 = EnemyRecord {
        id: 0x87,
        name: "DARKNESS3".into(),
        hp: 1,
        experience: 9999,
        meseta: 8888,
        ..fixtures::zoran_bult()
    };
    let paying = EnemyRecord {
        id: 0x86,
        name: "DARKNESS2".into(),
        hp: 1,
        experience: 1200,
        meseta: 600,
        ..fixtures::zoran_bult()
    };
    let dmg_tech = Technique {
        id: 1,
        name: "FOI".into(),
        effect: 1,
        cost: 2,
        targeting: 0x11,
        power: 32,
        resistance: 0,
        element: 1,
    };
    let death_tech = Technique {
        id: 2,
        name: "VOL".into(),
        effect: 2,
        cost: 4,
        targeting: 0x11,
        power: 0,
        resistance: 0,
        element: 1,
    };
    let dmg_skill = Skill {
        id: 1,
        name: "CROSSCUT".into(),
        effect: 1,
        power_stat: 1,
        requires_weapon: false,
        targeting: 0x11,
        power: 32,
        resistance: 0,
        element: 1,
    };
    let death_skill = Skill {
        id: 20,
        name: "EXPLODE".into(),
        effect: 2,
        power_stat: 2,
        requires_weapon: false,
        targeting: 0x11,
        power: 0,
        resistance: 0,
        element: 1,
    };
    let dmg_item = BattleItem {
        id: 125,
        name: "FLAME".into(),
        effect: 1,
        actor_power: 40,
        targeting: 1,
        power: 32,
        resistance: 0,
        element: 1,
        object: 3,
        consumable: true,
    };
    let dmg_combo = ComboRecord {
        id: 1,
        name: "FIRESTORM".into(),
        effect: 1,
        range: 2,
        power: 0,
        resistance: 0,
        element: 1,
        participants: 2,
        ordered: false,
        setups: vec![vec![1, 0x80 | 1]],
    };
    let death_combo = ComboRecord {
        id: 2,
        name: "BLACKHOLE".into(),
        effect: 2,
        range: 2,
        power: 0,
        resistance: 0,
        element: 1,
        participants: 2,
        ordered: false,
        setups: vec![vec![2, 0x80 | 20]],
    };
    let data = fixtures::data()
        .with_enemies([pd3.clone(), paying])
        .with_techniques([dmg_tech, death_tech])
        .with_skills([dmg_skill, death_skill])
        .with_battle_items([dmg_item])
        .with_combos([dmg_combo, death_combo]);

    enum KillPath {
        DamageTech,
        DeathTech,
        DamageSkill,
        DeathSkill,
        DamageItem,
        DamageCombo,
        DeathCombo,
    }

    let run = |enemy_id: u16, path: KillPath| -> (u16, u16, u8, bool) {
        let mut battle = start(&data, &[enemy_id]);
        battle.scripted_latch = false;
        for slot in [1u8, 2] {
            let actor = battle.roster.get_mut(id(slot)).unwrap();
            actor.stats.curr_tp = 99;
            actor.stats.techniques[0] = 1;
            actor.stats.techniques[1] = 2;
            actor.stats.skills[0] = 1;
            actor.stats.skills[1] = 20;
            actor.stats.curr_skill_uses = [9; 8];
            actor.stats.mental.battle = 99;
            actor.stats.strength.battle = 99;
            actor.stats.agility.battle = 120 - slot * 10;
        }
        let mut inventory = Inventory::new();
        inventory.add(125).unwrap();
        let orders = match path {
            KillPath::DamageTech => RoundOrders::Commands(vec![
                Command::Technique {
                    technique: 1,
                    target: Some(id(6)),
                },
                Command::Defend,
                Command::Defend,
            ]),
            KillPath::DeathTech => RoundOrders::Commands(vec![
                Command::Technique {
                    technique: 2,
                    target: Some(id(6)),
                },
                Command::Defend,
                Command::Defend,
            ]),
            KillPath::DamageSkill => RoundOrders::Commands(vec![
                Command::Skill {
                    skill: 1,
                    target: Some(id(6)),
                },
                Command::Defend,
                Command::Defend,
            ]),
            KillPath::DeathSkill => RoundOrders::Commands(vec![
                Command::Skill {
                    skill: 20,
                    target: Some(id(6)),
                },
                Command::Defend,
                Command::Defend,
            ]),
            KillPath::DamageItem => RoundOrders::Commands(vec![
                Command::Item {
                    item: 125,
                    source: ItemSource::Inventory(0),
                    target: Some(id(6)),
                },
                Command::Defend,
                Command::Defend,
            ]),
            KillPath::DamageCombo => RoundOrders::Commands(vec![
                Command::Technique {
                    technique: 1,
                    target: Some(id(6)),
                },
                Command::Skill {
                    skill: 1,
                    target: Some(id(6)),
                },
                Command::Defend,
            ]),
            KillPath::DeathCombo => RoundOrders::Commands(vec![
                Command::Technique {
                    technique: 2,
                    target: Some(id(6)),
                },
                Command::Skill {
                    skill: 20,
                    target: Some(id(6)),
                },
                Command::Defend,
            ]),
        };
        let draws = vec![63u16; 256];
        let mut rolls = SliceRolls::new(&draws);
        let events = battle
            .round_with_inventory(&orders, &data, &mut inventory, &mut rolls)
            .unwrap();
        assert!(
            events.iter().any(|e| matches!(
                e,
                BattleEvent::Ended {
                    outcome: Outcome::Victory
                }
            )),
            "enemy {enemy_id:#x} must be defeated"
        );
        let enemy = battle.roster.get(id(6)).unwrap();
        let (xp, meseta) = events
            .iter()
            .find_map(|e| match e {
                BattleEvent::Rewarded {
                    experience_total,
                    meseta,
                    ..
                } => Some((*experience_total, *meseta)),
                _ => None,
            })
            .unwrap_or((0, 0));
        (xp, meseta, enemy.stats.status, enemy.is_alive())
    };

    for path in [
        KillPath::DamageTech,
        KillPath::DeathTech,
        KillPath::DamageSkill,
        KillPath::DeathSkill,
        KillPath::DamageItem,
        KillPath::DamageCombo,
        KillPath::DeathCombo,
    ] {
        let (xp, meseta, enemy_status, alive) = run(0x87, path);
        assert_eq!(
            (xp, meseta),
            (0, 0),
            "ProfoundDarkness3 must pay no rewards"
        );
        assert_eq!(
            enemy_status & status::DEAD,
            0,
            "death_object_pays(0x87) is false"
        );
        assert!(!alive, "ProfoundDarkness3 must still be inactive/not alive");
    }

    // Vehicle skill (damage & death effect) also routes through mark_defeated.
    for (skill_id, hp) in [(1u8, 1u16), (7u8, 999u16)] {
        let mut roster = Roster::new();
        let vehicle = crate::vehicle::battle_member_with_hp(
            1,
            crate::VehicleRecord {
                current_hp: 500,
                max_hp: 500,
                skill_mask: 0xFF,
                current_skill_uses: [1; 8],
                max_skill_uses: [1; 8],
                ..crate::VehicleRecord::default()
            },
        )
        .expect("Land Rover");
        roster.add_party_member(vehicle.character, vehicle.name, vehicle.stats);
        let mut target = pd3.clone();
        target.hp = hp;
        roster.add_enemy(1, &target);
        let draws = vec![63u16; 64];
        let mut rolls = SliceRolls::new(&draws);
        let mut events = Vec::new();
        let died = resolve_vehicle_skill(&mut roster, id(1), skill_id, &mut rolls, &mut events);
        assert_eq!(died, vec![id(6)]);
        let enemy = roster.get(id(6)).unwrap();
        assert_eq!(enemy.stats.curr_hp, 0);
        assert_eq!(enemy.stats.status & status::DEAD, 0);
        assert!(!enemy.is_alive());
    }

    // Negative control: a paying enemy (0x86) sets DEAD and pays rewards.
    let (xp, meseta, enemy_status, alive) = run(0x86, KillPath::DamageTech);
    assert_eq!((xp, meseta), (1200, 600));
    assert_ne!(enemy_status & status::DEAD, 0);
    assert!(!alive);
}
