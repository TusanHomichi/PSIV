//! A mounted battle spends a vehicle skill's use from its **use slot**, not
//! from its mask bit (#856).
//!
//! A new game seeds every machine's uses in use slots 0 and 1, whichever bits
//! its mask sets (`ps4.asm:88707-88730`): the Ice Digger's mask `$50` names
//! NAPALM (5) and N-SPHER (7) with 8 and 4 uses, the Hydrofoil's `$0C`
//! TH.GRID (3) and X-BURST (4) with 8 and 2. `loc_68C0` (`ps4.asm:9889`)
//! orders the id of the skill window's row, the row-th set bit, and
//! `loc_B20A` (`ps4.asm:17037`) spends that row's use, `$6A + 2*row`.
//! Reading the uses at the bit positions instead finds the Ice Digger's
//! `[4]` and `[6]`, both zero, and refuses both of its skills.
//!
//! Pack-free: the records are the game's own new-game state and the enemy is
//! a synthetic one that outlives any skill.

use psiv_core::battle::{
    Battle, BattleData, BattleEvent, Command, ELEMENT_SLOTS, EnemyRecord, FighterId,
    FormationEnemy, FormationRecord, PartyMember, RoundOrders, SliceRolls,
};
use psiv_core::{GameState, VehicleRecord, battle_member};

/// An enemy no skill kills in one round, and whose own swing barely scratches.
fn target() -> EnemyRecord {
    EnemyRecord {
        id: 1,
        name: "TARGET".into(),
        hp: 60_000,
        strength: 1,
        mental: 255,
        agility: 1,
        dexterity: 1,
        attack: 1,
        defence: 0,
        mental_defence: 0,
        attack_element: 1,
        attack_status: 0,
        properties: [2; ELEMENT_SLOTS],
        regular_abilities: [0; 8],
        condition_ids: [0; 4],
        conditional_abilities: [0; 4],
        experience: 0,
        meseta: 0,
    }
}

fn formation() -> FormationRecord {
    FormationRecord {
        id: 0,
        ambush_chance: 0,
        run_chance: 0,
        drop_rate: 0,
        drop_item: None,
        enemies: vec![FormationEnemy {
            slot: 1,
            enemy_id: 1,
            position: 14,
        }],
    }
}

/// A new game's saved record for `Vehicle_Index` `index`.
fn new_game_record(index: u16) -> VehicleRecord {
    GameState::new().vehicles()[usize::from(index) - 1]
}

/// One round of `member` ordering `skill`: the round's events and the
/// battle copy's current uses after it.
fn one_round(member: PartyMember, skill: u8) -> (Vec<BattleEvent>, [u8; 8]) {
    let data = BattleData::new().with_enemies([target()]);
    let draws = [30_u16; 64];
    let (mut battle, _) = Battle::start_vehicle(
        &formation(),
        vec![member],
        &data,
        &mut SliceRolls::new(&draws),
    )
    .expect("the formation resolves");
    let events = battle
        .round(
            &RoundOrders::Commands(vec![Command::VehicleSkill(skill)]),
            &data,
            &mut SliceRolls::new(&draws),
        )
        .expect("the round resolves");
    let (_, stats) = battle.party_stats().next().expect("the vehicle fighter");
    (events, stats.curr_skill_uses)
}

fn actor() -> FighterId {
    FighterId::new(1).expect("party slot 1")
}

/// Every machine's two skills spend use slots 0 and 1 of a new game's
/// record, leaving the other slot alone.
#[test]
fn a_new_game_machine_spends_each_skill_from_its_own_use_slot() {
    // (Vehicle_Index, skill, the use slot it spends, the uses after one cast).
    let cases = [
        (1, 1, 0, [7, 8]),
        (1, 2, 1, [8, 7]),
        (2, 5, 0, [7, 4]),
        (2, 7, 1, [8, 3]),
        (3, 3, 0, [7, 2]),
        (3, 4, 1, [8, 1]),
    ];
    for (index, skill, slot, after) in cases {
        let member = battle_member(index, new_game_record(index)).expect("a retail vehicle");
        let (events, uses) = one_round(member, skill);
        assert!(
            events.contains(&BattleEvent::VehicleSkillUsed {
                actor: actor(),
                skill,
                remaining: after[slot],
            }),
            "Vehicle_Index {index}, skill {skill}: {events:?}"
        );
        assert_eq!(uses[..2], after, "Vehicle_Index {index}, skill {skill}");
        assert_eq!(uses[2..], [0; 6], "Vehicle_Index {index}, skill {skill}");
    }
}

/// A skill the mask does not name, and one whose use slot is spent, are
/// refused without spending anything. Negative for the bit-position reading:
/// the Ice Digger's skill 7 with an empty slot `[6]` and a full slot 1 is
/// spent, because slot 1 is the one it reads.
#[test]
fn a_skill_outside_the_mask_or_with_its_slot_spent_is_refused() {
    let digger = new_game_record(2);
    for (record, skill) in [
        (digger, 1),
        (digger, 6),
        (digger, 0),
        (
            VehicleRecord {
                current_skill_uses: [8, 0, 0, 0, 0, 0, 4, 0],
                ..digger
            },
            7,
        ),
    ] {
        let member = battle_member(2, record).expect("the Ice Digger");
        let (events, uses) = one_round(member, skill);
        assert!(
            events.contains(&BattleEvent::VehicleSkillRejected {
                actor: actor(),
                skill,
            }),
            "skill {skill} with uses {:?}: {events:?}",
            record.current_skill_uses
        );
        assert_eq!(uses, record.current_skill_uses, "nothing is spent");
    }
}
