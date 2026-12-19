//! Damage capture evidence predicate tests.

use std::collections::BTreeSet;

use psiv_oracle::sweep::capture_checks::{observed_rounds, out_of_lane};
use serde_json::json;

#[test]
fn observation_is_a_used_ability_in_a_captured_round() {
    let mut fixture = json!({
        "rounds": [
            { "round": 1, "actions": [{ "kind": "attack", "ability": 0x5A, "targets": [] }] },
            { "round": 2, "actions": [{ "kind": "ability", "ability": 0x5A, "targets": [{ "damage": 10 }] }] }
        ]
    });
    assert_eq!(observed_rounds(&fixture, 0x5A), vec![2]);
    fixture["rounds"].as_array_mut().unwrap().pop();
    assert!(observed_rounds(&fixture, 0x5A).is_empty());
}

#[test]
fn an_animation_only_or_wasted_turn_is_not_damage_evidence() {
    let fixture = json!({
        "rounds": [
            { "round": 1, "actions": [
                { "kind": "ability", "ability": 0x5A, "targets": [] },
                { "kind": "no_effect", "ability": 0x5A, "targets": [] }
            ]}
        ]
    });
    assert!(observed_rounds(&fixture, 0x5A).is_empty());
}

#[test]
fn status_turn_cannot_be_smuggled_into_a_damage_only_receipt() {
    let fixture = json!({
        "rounds": [
            { "round": 1, "actions": [
                { "kind": "ability", "ability": 0x5A },
                { "kind": "ability", "ability": 0x4B }
            ]}
        ]
    });
    assert_eq!(out_of_lane(&fixture, &BTreeSet::from([0x5A])), vec![0x4B]);
    assert!(out_of_lane(&fixture, &BTreeSet::from([0x5A, 0x4B])).is_empty());
}
