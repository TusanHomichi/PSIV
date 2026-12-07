//! Unit tests for the physical attack resolver in `action.rs`.

use super::*;
use crate::battle::PartyMember;
use crate::battle::damage::DAMAGE_DRAWS;
use crate::battle::fixtures::{self, RosterBuilder, id};
use crate::battle::rng::SliceRolls;

fn party_and_enemies() -> (Roster, BattleData) {
    let data = fixtures::data();
    let items = fixtures::items();
    let lookup = |id: u8| items.iter().find(|i| i.id == id).cloned();
    // Seated under the record's own `Character_Stats` index, which is the
    // identity the second-pass rule reads: Alys is 1, and a test that
    // seated her anywhere else would model an attacker the cartridge has
    // no attack animation for.
    let mut builder = RosterBuilder::new();
    for record in [fixtures::alys(), fixtures::chaz(), fixtures::hahn()] {
        builder = builder.party_member(PartyMember {
            character: record.id,
            name: record.name.clone(),
            stats: Stats::from_character(&record, lookup),
        });
    }
    let roster = builder
        .enemy(1, &fixtures::zoran_bult())
        .enemy(2, &fixtures::zoran_bult())
        .build();
    (roster, data)
}

#[test]
fn the_boomerang_reaches_everyone_and_the_hunt_knives_do_not() {
    let (roster, data) = party_and_enemies();
    let alys = &roster.get(id(1)).expect("Alys").stats;
    let chaz = &roster.get(id(2)).expect("Chaz").stats;
    assert_eq!(weapon_reach(alys, &data), Ok(Some(Reach::All)));
    assert_eq!(weapon_reach(chaz, &data), Ok(Some(Reach::Single)));
}

#[test]
fn a_shield_in_the_off_hand_does_not_decide_the_reach() {
    // Hahn holds a Dagger and a Leather Shield. The right hand is a weapon,
    // so it decides; the shield never gets a say.
    let (roster, data) = party_and_enemies();
    let hahn = &roster.get(id(3)).expect("Hahn").stats;
    assert_eq!(hahn.equipment[1], 10, "a shield in the left hand");
    assert_eq!(weapon_reach(hahn, &data), Ok(Some(Reach::Single)));
}

#[test]
fn shields_only_means_no_attack_command() {
    let (mut roster, data) = party_and_enemies();
    let hahn = roster.get_mut(id(3)).expect("Hahn");
    hahn.stats.equipment[0] = 10; // both hands shields
    assert_eq!(weapon_reach(&hahn.stats, &data), Ok(None));

    let mut rolls = SliceRolls::new(&[0]);
    let mut events = Vec::new();
    let died = resolve_attack(&mut roster, id(3), None, &data, &mut rolls, &mut events);
    assert_eq!(died, Ok(Vec::new()));
    assert_eq!(
        events,
        vec![BattleEvent::TurnSkipped {
            actor: id(3),
            reason: Skipped::Unarmed
        }]
    );
    assert_eq!(rolls.drawn(), 0, "an unarmed turn costs no rolls");
}

#[test]
fn the_left_hand_decides_when_the_right_is_not_a_weapon() {
    let (mut roster, data) = party_and_enemies();
    let alys = roster.get_mut(id(1)).expect("Alys");
    alys.stats.equipment = [10, 3, 6, 4]; // shield right, Boomerang left
    assert_eq!(weapon_reach(&alys.stats, &data), Ok(Some(Reach::All)));
}

#[test]
fn a_multi_target_swing_rolls_both_hit_passes_then_damages_each() {
    let (mut roster, data) = party_and_enemies();
    // Roll 40: (40 + 13 - 6) * 2 = 94, a normal hit for Alys against both,
    // and she rolls the pass twice — once from Character_Attack and once
    // from AlysKyraAttack_Init. Then two sixteen-draw damage rolls.
    let hits = [40u16; 4];
    let holds = [7u16; 2 * DAMAGE_DRAWS];
    let draws: Vec<u16> = hits.iter().chain(holds.iter()).copied().collect();
    let mut rolls = SliceRolls::new(&draws);
    let mut events = Vec::new();
    let died =
        resolve_attack(&mut roster, id(1), None, &data, &mut rolls, &mut events).expect("resolves");
    assert!(died.is_empty());
    assert_eq!(
        rolls.drawn(),
        4 + 2 * DAMAGE_DRAWS,
        "two hits and two more hits, then two damages"
    );

    let attacked = events
        .iter()
        .find_map(|e| match e {
            BattleEvent::Attacked { targets, .. } => Some(targets.clone()),
            _ => None,
        })
        .expect("an Attacked event");
    assert_eq!(attacked, vec![id(6), id(7)], "both enemies, in id order");

    let resolutions: Vec<_> = events
        .iter()
        .filter(|e| matches!(e, BattleEvent::Resolved { .. }))
        .collect();
    assert_eq!(resolutions.len(), 2);
}

#[test]
fn only_a_swing_that_lands_marks_the_enemy_as_physically_attacked() {
    // `Fighter_TakeDamage` skips a slot whose hit byte is negative
    // (`ps4.asm:3571-3572`), so `Character_DamageEnemy`'s `bset #0, $2A(a4)`
    // (`ps4.asm:3946`) is reached by a hit and never by a miss.
    use crate::battle::fighters::reaction;
    let (mut roster, data) = party_and_enemies();
    // Chaz (DEX 5 against AGI 6): `v = (r - 1) * 2`, a miss up to r = 5.
    let mut rolls = SliceRolls::new(&[0]);
    let mut events = Vec::new();
    resolve_attack(
        &mut roster,
        id(2),
        Some(id(6)),
        &data,
        &mut rolls,
        &mut events,
    )
    .expect("resolves");
    assert!(
        events.iter().any(|e| matches!(
            e,
            BattleEvent::Resolved {
                verdict: Verdict::Miss,
                ..
            }
        )),
        "{events:?}"
    );
    assert_eq!(roster.get(id(6)).expect("enemy 1").reaction_flags, 0);

    let hit = [40u16; 1 + DAMAGE_DRAWS];
    let mut rolls = SliceRolls::new(&hit);
    resolve_attack(
        &mut roster,
        id(2),
        Some(id(6)),
        &data,
        &mut rolls,
        &mut Vec::new(),
    )
    .expect("resolves");
    assert_eq!(
        roster.get(id(6)).expect("enemy 1").reaction_flags,
        reaction::PHYSICAL
    );
    assert_eq!(roster.get(id(7)).expect("enemy 2").reaction_flags, 0);
}

#[test]
fn a_multi_target_swing_can_never_crit() {
    // Alys dexterity 13 against agility 6 is a margin of +7: roll 63 gives
    // (63 + 7) * 2 = 140, well past $74, so single-target would crit.
    let (mut roster, data) = party_and_enemies();
    let single = roll_hits(&roster, id(1), &[id(6)], false, &mut SliceRolls::new(&[63]));
    assert_eq!(single.verdicts, vec![(id(6), Verdict::Critical)]);

    let multi = roll_hits(
        &roster,
        id(1),
        &[id(6), id(7)],
        true,
        &mut SliceRolls::new(&[63]),
    );
    assert_eq!(
        multi.verdicts,
        vec![(id(6), Verdict::Normal), (id(7), Verdict::Normal)],
        "the demotion in loc_B754"
    );

    // And it shows in the damage: no critical bonus. Four hit rolls,
    // because her animation runs the pass twice, then two damage runs.
    let hits = [63u16; 4];
    let holds = [3u16; 2 * DAMAGE_DRAWS];
    let draws: Vec<u16> = hits.iter().chain(holds.iter()).copied().collect();
    let mut rolls = SliceRolls::new(&draws);
    let mut events = Vec::new();
    resolve_attack(&mut roster, id(1), None, &data, &mut rolls, &mut events).expect("resolves");
    assert_eq!(rolls.drawn(), 4 + 2 * DAMAGE_DRAWS);
    assert!(events.iter().all(|e| !matches!(
        e,
        BattleEvent::Resolved {
            verdict: Verdict::Critical,
            ..
        }
    )));
}

#[test]
fn a_dead_slot_costs_neither_a_roll_nor_a_verdict() {
    let (mut roster, data) = party_and_enemies();
    roster.get_mut(id(6)).expect("enemy 1").stats.status = crate::battle::stats::status::DEAD;
    let mut rolls = SliceRolls::new(&[40]);
    let pass = roll_hits(&roster, id(1), &[id(6), id(7)], true, &mut rolls);
    assert_eq!(pass.verdicts.len(), 1, "only the survivor rolls");
    assert_eq!(rolls.drawn(), 1);

    // And the target set skips it in the first place. A whole-side swing
    // never scans, so the stream is untouched.
    let mut target_rolls = SliceRolls::new(&[40]);
    assert_eq!(
        candidate_targets(&roster, id(1), None, Reach::All, &mut target_rolls),
        vec![id(7)]
    );
    assert_eq!(target_rolls.drawn(), 0, "a whole-side swing draws nothing");
    let _ = data;
}

#[test]
fn a_single_target_swing_falls_through_to_a_survivor() {
    let (mut roster, data) = party_and_enemies();
    roster.get_mut(id(6)).expect("enemy 1").stats.status = crate::battle::stats::status::DEAD;
    // The cursor still points at the corpse; the scan moves the swing to
    // the only slot still standing, and a lone candidate needs no draw.
    let mut target_rolls = SliceRolls::new(&[0]);
    assert_eq!(
        candidate_targets(
            &roster,
            id(2),
            Some(id(6)),
            Reach::Single,
            &mut target_rolls
        ),
        vec![id(7)]
    );
    assert_eq!(target_rolls.drawn(), 0);
    // With nobody left it reaches nothing at all.
    roster.get_mut(id(7)).expect("enemy 2").stats.status = crate::battle::stats::status::DEAD;
    assert!(
        candidate_targets(
            &roster,
            id(2),
            Some(id(6)),
            Reach::Single,
            &mut target_rolls
        )
        .is_empty()
    );
    assert_eq!(target_rolls.drawn(), 0, "no living slot draws nothing");

    let mut events = Vec::new();
    resolve_attack(
        &mut roster,
        id(2),
        Some(id(6)),
        &data,
        &mut SliceRolls::new(&[0]),
        &mut events,
    )
    .expect("resolves");
    assert_eq!(
        events,
        vec![BattleEvent::TurnSkipped {
            actor: id(2),
            reason: Skipped::NoTarget
        }]
    );
}

#[test]
fn an_attack_cannot_reach_its_own_side() {
    let (roster, _) = party_and_enemies();
    let mut rolls = SliceRolls::new(&[0]);
    for target in candidate_targets(&roster, id(1), None, Reach::All, &mut rolls) {
        assert_eq!(target.side(), Side::Enemy);
    }
    for target in candidate_targets(&roster, id(6), None, Reach::All, &mut rolls) {
        assert_eq!(target.side(), Side::Party);
    }
    // A cursor pointing at a friend is not an aim an attack resolves
    // against, and it is not this function's to move either: `loc_5A98`
    // keeps a character-side aim (`retarget`'s party-slot arm), so the
    // swing's own reach - living enemies - leaves it with no target, and
    // the reach filter is not a scan, so nothing is drawn. The native enemy
    // picker cannot produce such a cursor (`rust/psiv-runtime/src/session/battle/menu/`
    // offers enemy slots only), and the port's own default is
    // `Command::Attack`'s `None`, asserted above.
    assert!(
        candidate_targets(&roster, id(1), Some(id(2)), Reach::Single, &mut rolls).is_empty(),
        "a friend is not a swing's target"
    );
    assert_eq!(rolls.drawn(), 0, "a discarded aim draws nothing");
}

#[test]
fn a_shields_element_is_not_read_as_a_weapons() {
    // The ratified fix. Hahn's Dagger is element 1 (physical) and his
    // shield is element 0; retail would fold the shield in.
    let (roster, data) = party_and_enemies();
    let hahn = &roster.get(id(3)).expect("Hahn").stats;
    let target = &roster.get(id(6)).expect("enemy").stats;
    assert_eq!(
        character_element_factor(hahn, target, &data),
        Ok(2),
        "the Dagger's physical element against a normal resistance"
    );

    // Making the shield's element one the target is immune to must not
    // change the answer.
    let mut shielded = data.clone();
    let mut shield = data.item(10).expect("the shield").clone();
    shield.element = 3;
    shielded = shielded.with_items([shield]);
    assert_eq!(character_element_factor(hahn, target, &shielded), Ok(2));
}

#[test]
fn dual_wielding_keeps_the_better_element() {
    let (mut roster, data) = party_and_enemies();
    // Give the enemy a weakness to fire and Chaz one fire knife.
    roster.get_mut(id(6)).expect("enemy").stats.element_props[2] = 4;
    let mut data = data;
    let mut fire_knife = data.item(2).expect("Hunt-Knife").clone();
    fire_knife.id = 20;
    fire_knife.element = 3; // fire
    data = data.with_items([fire_knife]);
    roster.get_mut(id(2)).expect("Chaz").stats.equipment[1] = 20;

    let chaz = &roster.get(id(2)).expect("Chaz").stats;
    let target = &roster.get(id(6)).expect("enemy").stats;
    assert_eq!(
        character_element_factor(chaz, target, &data),
        Ok(4),
        "physical 2 against fire 4 — the larger wins"
    );
}

#[test]
fn an_enemy_swings_with_the_element_in_its_tp_slot() {
    let (roster, _) = party_and_enemies();
    let enemy = &roster.get(id(6)).expect("enemy").stats;
    let chaz = &roster.get(id(2)).expect("Chaz").stats;
    assert_eq!(enemy.curr_tp, 1, "physical");
    assert_eq!(enemy_element_factor(enemy, chaz), 2);

    // Chaz is immune to holyword; an enemy that swung with it would be
    // reduced to the 1-damage floor.
    let mut holy = enemy.clone();
    holy.curr_tp = 8;
    assert_eq!(enemy_element_factor(&holy, chaz), 0);
}

#[test]
fn a_critical_bonus_is_a_quarter_of_the_attack_power() {
    assert_eq!(critical_bonus(18), 4, "Chaz");
    assert_eq!(critical_bonus(13), 3, "Alys");
    assert_eq!(critical_bonus(8), 2, "Hahn");
    assert_eq!(critical_bonus(16), 4, "ZoranBult");
    assert_eq!(critical_bonus(3), 0, "rounded down, and it can vanish");
}

#[test]
fn a_critical_bonus_quarters_the_attack_powers_low_byte() {
    // `formation_3B` f25003: attack 279, and the cartridge's damage is the
    // one `(279 & $FF) >> 2 = 5` gives, not `279 >> 2 = 69`.
    assert_eq!(critical_bonus(279), 5, "279 & $FF = 23, >> 2 = 5");
    assert_eq!(critical_bonus(255), 63, "the widest byte still quarters");
    assert_eq!(critical_bonus(256), 0, "the high byte is dropped, not kept");
    assert_eq!(critical_bonus(511), 63, "511 & $FF = 255, >> 2 = 63");
}

#[test]
fn a_kill_marks_the_target_dead_and_reports_it_once() {
    let (mut roster, data) = party_and_enemies();
    roster.get_mut(id(6)).expect("enemy").stats.curr_hp = 1;
    let draws = [40u16, 7];
    let mut rolls = SliceRolls::new(&draws);
    let mut events = Vec::new();
    let died = resolve_attack(
        &mut roster,
        id(2),
        Some(id(6)),
        &data,
        &mut rolls,
        &mut events,
    )
    .expect("resolves");
    assert_eq!(died, vec![id(6)]);
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, BattleEvent::Died { .. }))
            .count(),
        1
    );
    let enemy = roster.get(id(6)).expect("enemy");
    assert!(!enemy.is_alive());
    assert_eq!(enemy.stats.curr_hp, 0, "reported floored, not negative");
}

#[test]
fn a_miss_reports_no_damage_and_leaves_hp_alone() {
    let (mut roster, data) = party_and_enemies();
    // Chaz dexterity 5 against agility 6: v = (r - 1) * 2, miss for r <= 5.
    let draws = [0u16];
    let mut rolls = SliceRolls::new(&draws);
    let mut events = Vec::new();
    resolve_attack(
        &mut roster,
        id(2),
        Some(id(6)),
        &data,
        &mut rolls,
        &mut events,
    )
    .expect("resolves");
    assert_eq!(rolls.drawn(), 1, "a miss costs no damage draws");
    assert_eq!(roster.get(id(6)).expect("enemy").stats.curr_hp, 25);
    assert!(events.iter().any(|e| matches!(
        e,
        BattleEvent::Resolved {
            verdict: Verdict::Miss,
            damage: None,
            ..
        }
    )));
}
