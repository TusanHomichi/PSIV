//! Endgame forced-capture recipe and observation predicate tests.

use std::collections::{BTreeMap, BTreeSet};

use psiv_oracle::sweep::endgame;
use psiv_oracle::sweep::forced_cases::{Case, observed};
use serde_json::json;

#[test]
fn every_case_is_a_formation_or_an_event_with_distinct_names() {
    let list = endgame::cases();
    let names: BTreeSet<&str> = list.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names.len(), list.len());
    for case in &list {
        assert_ne!(
            case.formation.is_some(),
            case.event.is_some(),
            "{}",
            case.name
        );
        assert!(case.kept() <= case.rounds, "{}", case.name);
        for ability in case.required() {
            assert!(ability > 0 && ability < 0x71, "{}", case.name);
        }
    }
}

#[test]
fn every_script_names_each_party_slot_every_round() {
    for case in endgame::cases() {
        let Some(ref script) = case.script else {
            continue;
        };
        for commands in script["rounds"].as_array().unwrap() {
            let mut keys: Vec<&str> = commands
                .as_object()
                .unwrap()
                .keys()
                .map(String::as_str)
                .collect();
            keys.sort();
            assert_eq!(keys, vec!["1", "2", "3"], "{}", case.name);
        }
    }
}

fn sample_fixture() -> serde_json::Value {
    json!({
        "formation": { "enemies": [{ "id": 6, "enemy_id": 23 }] },
        "rounds": [
            { "round": 1, "actions": [
                { "actor": 6, "ability": 0x0C },
                { "actor": 2, "ability": 0x0C }
            ]},
            { "round": 2, "actions": [{ "actor": 7, "ability": 0x0D }],
              "state_after": [{ "id": 6, "enemy_id": 26 }] }
        ]
    })
}

#[test]
fn every_required_ability_must_be_in_an_enemy_action() {
    let fixture = sample_fixture();
    let mut both = Case::new("c", "n", Some(0x0C), 2);
    both.formation = Some(1);
    both.also = vec![0x0D];
    let mut expected = BTreeMap::new();
    expected.insert(0x0C, vec![1]);
    expected.insert(0x0D, vec![2]);
    assert_eq!(observed(&both, &fixture), Some(expected));

    let mut absent = Case::new("c", "n", Some(0x0C), 2);
    absent.formation = Some(1);
    absent.also = vec![0x3A];
    assert_eq!(observed(&absent, &fixture), None);
}

#[test]
fn a_seated_or_ability_free_case_requires_no_ability() {
    let fixture = sample_fixture();
    let mut seated = Case::new("c", "n", Some(0x0C), 2);
    seated.formation = Some(1);
    seated.seated = Some(26);
    assert!(seated.required().is_empty());
    let mut expected = BTreeMap::new();
    expected.insert(26, vec![2]);
    assert_eq!(observed(&seated, &fixture), Some(expected));

    let mut latch = Case::new("c", "n", None, 2);
    latch.event = Some(10);
    assert!(latch.required().is_empty());
    assert_eq!(observed(&latch, &fixture), Some(BTreeMap::new()));
}
