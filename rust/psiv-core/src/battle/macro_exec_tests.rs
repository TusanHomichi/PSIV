use super::*;
use crate::battle::combo::ComboRecord;
use crate::battle::engine::{Battle, PartyMember, RoundOrders};
use crate::battle::event::BattleEvent;
use crate::battle::fixtures;
use crate::battle::item::BattleItem;
use crate::battle::records::{BattleData, FormationEnemy, FormationRecord};
use crate::battle::rng::SliceRolls;
use crate::battle::skill::Skill;
use crate::battle::stats::{PROFESSION_ANDROID, Stats, status};
use crate::battle::technique::Technique;
use crate::{Inventory, MacroCommand, MacroRecord};

fn id(v: u8) -> FighterId {
    FighterId::new(v).expect("valid fighter id")
}

fn macro_from(cmds: &[(u8, u8, u8)]) -> MacroRecord {
    let mut rec = MacroRecord::default();
    for (i, &(character_id, command_index, ability_id)) in cmds.iter().enumerate() {
        rec.commands[i] = MacroCommand {
            character_id,
            command_index,
            ability_id,
            reserved: 0,
        };
    }
    rec
}

fn member(
    character: u8,
    agility: u8,
    hp: u16,
    max_hp: u16,
    techs: &[u8],
    skills: &[u8],
) -> PartyMember {
    let mut rec = fixtures::alys();
    rec.id = character;
    rec.name = format!("P{}", character + 1);
    rec.agility = agility;
    rec.mental = 25;
    rec.hp = max_hp;
    rec.tp = 40;
    rec.equipment = [3, 0, 0, 0];
    rec.techniques = [0; 16];
    for (i, &t) in techs.iter().enumerate() {
        rec.techniques[i] = t;
    }
    rec.skills = [0; 8];
    rec.skill_uses = [0; 8];
    for (i, &s) in skills.iter().enumerate() {
        rec.skills[i] = s;
        rec.skill_uses[i] = 3;
    }
    let items = fixtures::items();
    let mut stats = Stats::from_character(&rec, |item_id| {
        items.iter().find(|i| i.id == item_id).cloned()
    });
    stats.curr_hp = hp;
    PartyMember {
        character,
        name: rec.name,
        stats,
    }
}

fn test_data() -> BattleData {
    let mut enemy = fixtures::zoran_bult();
    enemy.hp = 400;
    enemy.agility = 1;
    enemy.mental_defence = 5;
    enemy.properties = [2; 14];

    BattleData::new()
        .with_enemies([enemy])
        .with_items(fixtures::items())
        .with_techniques([
            Technique {
                id: 4,
                name: "T_WAT".into(),
                effect: 1,
                cost: 3,
                targeting: 0x11,
                power: 12,
                resistance: 7,
                element: 5,
            },
            Technique {
                id: 24,
                name: "T_RES".into(),
                effect: 18,
                cost: 3,
                targeting: 0x34,
                power: 30,
                resistance: 0,
                element: 0,
            },
            Technique {
                id: 34,
                name: "T_ANTI".into(),
                effect: 19,
                cost: 2,
                targeting: 0x34,
                power: 0,
                resistance: 0,
                element: 0,
            },
            Technique {
                id: 36,
                name: "T_REVER".into(),
                effect: 21,
                cost: 10,
                targeting: 0x34,
                power: 0,
                resistance: 0,
                element: 0,
            },
        ])
        .with_skills([Skill {
            id: 11,
            name: "S_TANDLE".into(),
            effect: 1,
            power_stat: 2,
            requires_weapon: false,
            targeting: 0x12,
            power: 22,
            resistance: 7,
            element: 7,
        }])
        .with_battle_items([BattleItem {
            id: 144,
            name: "I_REPAIR".into(),
            effect: 22,
            actor_power: 10,
            targeting: 6,
            power: 50,
            resistance: 0,
            element: 0,
            object: 23,
            consumable: true,
        }])
        .with_combos([ComboRecord {
            id: 4,
            name: "SYNTH_ORD".into(),
            effect: 1,
            range: 2,
            power: 0,
            resistance: 7,
            element: 7,
            participants: 2,
            ordered: true,
            setups: vec![vec![4, 0x80 | 11]],
        }])
}

fn formation(count: usize) -> FormationRecord {
    FormationRecord {
        id: 1,
        ambush_chance: 0,
        run_chance: 0,
        drop_rate: 0,
        drop_item: None,
        enemies: (0..count)
            .map(|i| FormationEnemy {
                slot: (i + 1) as u8,
                enemy_id: 10,
                position: 0,
            })
            .collect(),
    }
}

#[test]
fn macro_reorders_faster_second_actor_so_ordered_combo_fires() {
    let data = test_data();
    // Character 0 (WAT) is SLOWER (agi 10) than Character 1 (TANDLE, agi 40).
    // Under COMD, Character 1 would go first and ordered combo 4 (WAT -> TANDLE) would NOT fire.
    // Under MACR [char 0 WAT, char 1 TANDLE], `loc_55DE` rotates char 1 after char 0 so combo 4 fires!
    let party = vec![
        member(0, 10, 100, 100, &[4], &[]),
        member(1, 40, 100, 100, &[], &[11]),
    ];
    let mut rolls = SliceRolls::new(&[0; 256]);
    let (mut battle, _) = Battle::start(&formation(2), party, &data, true, &mut rolls).unwrap();
    let rec = macro_from(&[(0, 2, 4), (1, 3, 11)]);
    let events = battle
        .round(&RoundOrders::Macro(rec), &data, &mut rolls)
        .unwrap();

    // Queue order placed fighter 1 (char 0) immediately before fighter 2 (char 1).
    let order = events
        .iter()
        .find_map(|e| match e {
            BattleEvent::RoundBegan { order, .. } => Some(order.clone()),
            _ => None,
        })
        .unwrap();
    let pos1 = order.iter().position(|&f| f == id(1)).unwrap();
    let pos2 = order.iter().position(|&f| f == id(2)).unwrap();
    assert!(
        pos1 < pos2,
        "macro must order char 0 before char 1: {order:?}"
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, BattleEvent::ComboUsed { combo: 4, .. })),
        "macro ordering must trigger ordered combo 4: {events:?}"
    );
}

#[test]
fn macro_special_targeting_heals_most_injured_human_cures_poison_revives_dead_and_repairs_android()
{
    let data = test_data();

    // 1. RES targets living human with largest HP deficit (skipping full-HP and android).
    let mut p0 = member(0, 40, 100, 100, &[24], &[]);
    let p1 = member(1, 30, 40, 100, &[], &[]); // deficit 60
    let mut p2 = member(2, 20, 10, 100, &[], &[]); // deficit 90, but android!
    p2.stats.profession = PROFESSION_ANDROID;
    p0.stats.curr_hp = 90; // deficit 10
    let mut rolls = SliceRolls::new(&[0; 256]);
    let (mut b1, _) =
        Battle::start(&formation(1), vec![p0, p1, p2], &data, true, &mut rolls).unwrap();
    let ev1 = b1
        .round(
            &RoundOrders::Macro(macro_from(&[(0, 2, 24), (1, 5, 0), (2, 5, 0)])),
            &data,
            &mut rolls,
        )
        .unwrap();
    assert!(
        ev1.iter()
            .any(|e| matches!(e, BattleEvent::Healed { target, .. } if *target == id(2))),
        "RES must heal most-injured living human (slot 2), not android: {ev1:?}"
    );

    // 2. ANTI targets poisoned ally; REVER targets dead ally; RepairKit (144) targets injured android.
    let c0 = member(0, 50, 100, 100, &[34], &[]);
    let mut c1 = member(1, 40, 100, 100, &[36], &[]);
    c1.stats.status |= status::POISONED;
    let mut c2 = member(2, 30, 0, 100, &[], &[]);
    c2.stats.status |= status::DEAD;
    let mut c3 = member(3, 20, 20, 100, &[], &[]);
    c3.stats.profession = PROFESSION_ANDROID;
    let mut inv = Inventory::new();
    inv.add(144).expect("inventory space");
    let mut rolls2 = SliceRolls::new(&[0; 256]);
    let (mut b2, _) = Battle::start(
        &formation(1),
        vec![c0, c1, c2, c3],
        &data,
        true,
        &mut rolls2,
    )
    .unwrap();
    let ev2 = b2
        .round_with_inventory(
            &RoundOrders::Macro(macro_from(&[
                (0, 2, 34),
                (1, 2, 36),
                (2, 5, 0),
                (3, 4, 144),
            ])),
            &data,
            &mut inv,
            &mut rolls2,
        )
        .unwrap();
    assert!(
        ev2.iter().any(|e| matches!(
            e,
            BattleEvent::StatusRestored { target, removed, .. }
                if *target == id(2) && (*removed & status::POISONED != 0)
        )),
        "ANTI must cure poisoned fighter 2: {ev2:?}"
    );
    assert!(
        ev2.iter()
            .any(|e| matches!(e, BattleEvent::Revived { target, .. } if *target == id(3))),
        "REVER must revive dead fighter 3: {ev2:?}"
    );
    assert!(
        ev2.iter()
            .any(|e| matches!(e, BattleEvent::Healed { target, .. } if *target == id(4))),
        "RepairKit must heal injured android fighter 4: {ev2:?}"
    );
}

#[test]
fn macro_single_target_combo_resolves_lead_macro_target_and_tie_draws() {
    // 1. Single-target combo (range 1) triggered by a macro must target the
    // wounded enemy in slot 7 via `loc_5A98` / `loc_5AE6`, not default slot 6.
    let single_data = test_data().with_combos([ComboRecord {
        id: 1,
        name: "SYNTH_ONE".into(),
        effect: 1,
        range: 1,
        power: 0,
        resistance: 7,
        element: 7,
        participants: 2,
        ordered: true,
        setups: vec![vec![4, 0x80 | 11]],
    }]);
    let p0 = member(0, 30, 100, 100, &[4], &[]);
    let p1 = member(1, 20, 100, 100, &[], &[11]);
    let mut rolls = SliceRolls::new(&[0; 256]);
    let (mut b, _) = Battle::start(
        &formation(2),
        vec![p0.clone(), p1.clone()],
        &single_data,
        true,
        &mut rolls,
    )
    .unwrap();
    // Round 1: wound enemy slot 7 with single-target WAT while slot 6 stays untouched.
    b.round(
        &RoundOrders::Commands(vec![
            Command::Technique {
                technique: 4,
                target: Some(id(7)),
            },
            Command::Defend,
        ]),
        &single_data,
        &mut rolls,
    )
    .unwrap();
    assert_eq!(b.roster().get(id(6)).unwrap().stats.curr_hp, 400);
    assert!(b.roster().get(id(7)).unwrap().stats.curr_hp < 400);

    // Round 2: macro triggers single-target combo -> must hit wounded slot 7.
    let ev = b
        .round(
            &RoundOrders::Macro(macro_from(&[(0, 2, 4), (1, 3, 11)])),
            &single_data,
            &mut rolls,
        )
        .unwrap();
    assert!(
        ev.iter()
            .any(|e| matches!(e, BattleEvent::ComboUsed { combo: 1, .. }))
    );
    let hits: Vec<FighterId> = ev
        .iter()
        .filter_map(|e| match e {
            BattleEvent::Resolved {
                actor,
                target,
                damage: Some(_),
                ..
            } if *actor == id(1) => Some(*target),
            _ => None,
        })
        .collect();
    assert_eq!(
        hits,
        vec![id(7)],
        "macro single-target combo must target wounded slot 7 via loc_5AE6"
    );

    // 2. All-enemy combo (range 2) with single-enemy lead (WAT) against two
    // equal-deficit enemies consumes 1 tie-break draw before combo damage rolls,
    // unlike when one enemy is wounded (0 tie-break draws).
    let aoe_data = test_data();
    let mut r_tied = SliceRolls::new(&[0; 256]);
    let (mut b_tied, _) = Battle::start(
        &formation(2),
        vec![p0.clone(), p1.clone()],
        &aoe_data,
        true,
        &mut r_tied,
    )
    .unwrap();
    let before_tied = r_tied.drawn();
    b_tied
        .round(
            &RoundOrders::Macro(macro_from(&[(0, 2, 4), (1, 3, 11)])),
            &aoe_data,
            &mut r_tied,
        )
        .unwrap();
    let draws_tied = r_tied.drawn() - before_tied;

    let mut r_unequal = SliceRolls::new(&[0; 256]);
    let (mut b_unequal, _) =
        Battle::start(&formation(2), vec![p0, p1], &aoe_data, true, &mut r_unequal).unwrap();
    // Wound slot 7 first so slot 6 (deficit 0) and slot 7 (deficit > 0) do not tie.
    b_unequal
        .round(
            &RoundOrders::Commands(vec![
                Command::Technique {
                    technique: 4,
                    target: Some(id(7)),
                },
                Command::Defend,
            ]),
            &aoe_data,
            &mut r_unequal,
        )
        .unwrap();
    let before_unequal = r_unequal.drawn();
    b_unequal
        .round(
            &RoundOrders::Macro(macro_from(&[(0, 2, 4), (1, 3, 11)])),
            &aoe_data,
            &mut r_unequal,
        )
        .unwrap();
    let draws_unequal = r_unequal.drawn() - before_unequal;
    assert_eq!(
        draws_tied,
        draws_unequal + 1,
        "equal-deficit macro lead must consume 1 tie-break draw before all-enemy combo"
    );
}

#[test]
fn a_macro_swing_keeps_its_scanned_aim_on_a_transient_enemy() {
    // `loc_5A98` under `Battle_Macro_Flag` (`ps4.asm:8328-8329`) scans once;
    // `resolve_macro_command` made that scan, so the swing does not re-aim.
    use crate::battle::action::{Reach, aimed_targets};
    use crate::battle::retarget::AimSource;
    let data = fixtures::data();
    let mut roster = Roster::new();
    let chaz = PartyMember::seat(&fixtures::chaz(), &data).unwrap();
    roster.add_party_member(chaz.character, chaz.name, chaz.stats);
    roster.add_enemy(1, &fixtures::zoran_bult());
    roster.add_enemy(2, &fixtures::zoran_bult());
    roster.get_mut(id(7)).unwrap().transient = true;
    let mut rolls = SliceRolls::new(&[0]);
    let commanded = aimed_targets(
        &roster,
        id(1),
        Some(id(7)),
        Reach::Single,
        AimSource::Commanded,
        &mut rolls,
    );
    assert_eq!((commanded, rolls.drawn()), (vec![id(6)], 1));
    let mut rolls = SliceRolls::new(&[0]);
    let scanned = aimed_targets(
        &roster,
        id(1),
        Some(id(7)),
        Reach::Single,
        AimSource::Scanned,
        &mut rolls,
    );
    assert_eq!((scanned, rolls.drawn()), (vec![id(7)], 0));
}

#[test]
fn a_member_the_macro_omits_swings_at_the_largest_deficit() {
    // A member a full macro lacks takes the plain attack `Event_AddMacro`
    // (`ps4.asm:133467`) would have written, and under `Battle_Macro_Flag`
    // a swing goes straight to `loc_5A98`'s scan (`ps4.asm:8328-8329`): the
    // largest deficit wins and an equal one costs one draw.
    let data = test_data();
    let party = || {
        // Item 2 is Chaz's single-target weapon; `member`'s item 3 hits all.
        let mut swordsman = member(1, 30, 100, 100, &[], &[]);
        swordsman.stats.equipment[0] = 2;
        vec![member(0, 40, 100, 100, &[], &[]), swordsman]
    };
    // Character 0 defends; character 1 has no command in the macro.
    let rec = macro_from(&[(0, 5, 0)]);
    let swing = |events: &[BattleEvent]| {
        events.iter().find_map(|e| match e {
            BattleEvent::Attacked { actor, targets } if *actor == id(2) => Some(targets.clone()),
            _ => None,
        })
    };

    // Equal deficits: the tie draw's low bit picks the slot.
    for (roll, expected) in [(0, id(6)), (1, id(7))] {
        let stream = [roll];
        let mut rolls = SliceRolls::new(&stream);
        let (mut battle, _) =
            Battle::start(&formation(2), party(), &data, true, &mut rolls).unwrap();
        let events = battle
            .round(&RoundOrders::Macro(rec), &data, &mut rolls)
            .unwrap();
        assert_eq!(
            swing(&events),
            Some(vec![expected]),
            "tie draw {roll}: {events:?}"
        );
    }

    // Slot 7 wounded: the scan takes it over the first living enemy, slot 6.
    let mut rolls = SliceRolls::new(&[0]);
    let (mut battle, _) = Battle::start(&formation(2), party(), &data, true, &mut rolls).unwrap();
    battle
        .round(
            &RoundOrders::Commands(vec![Command::Defend, Command::AttackTarget(id(7))]),
            &data,
            &mut rolls,
        )
        .unwrap();
    let hp = |slot| battle.roster().get(id(slot)).unwrap().stats.curr_hp;
    assert!(hp(6) == 400 && hp(7) < 400);
    let events = battle
        .round(&RoundOrders::Macro(rec), &data, &mut rolls)
        .unwrap();
    assert_eq!(swing(&events), Some(vec![id(7)]), "{events:?}");
}
