//! Round-end state tests for `psiv_oracle::fixture::round_state`.
//!
//! Ported from the retired Python oracle round-state suite.
#![forbid(unsafe_code)]

#[path = "fixture_support/mod.rs"]
mod support;

use std::collections::{BTreeSet, HashMap};

use psiv_oracle::fixture::round_state;
use support::{log_from_rows, make_row};

fn row(obj6: &str, obj7: &str) -> HashMap<String, String> {
    make_row(&[
        ("frame", "1"),
        ("menu_party_0", "1"),
        ("alys_hp", "50"),
        ("alys_status", "0"),
        ("alys_tp", "4"),
        ("e1_hp", "400"),
        ("e1_status", "128"),
        ("e1_id", "87"),
        ("e1_mdfs_bat", "10"),
        ("e2_hp", "232"),
        ("e2_status", "0"),
        ("e2_id", "84"),
        ("e2_mdfs_bat", "15"),
        ("menu_object_6", obj6),
        ("menu_object_7", obj7),
    ])
}

#[test]
fn an_emptied_enemy_slot_is_not_reported() {
    let occupied: BTreeSet<u16> = [1, 6, 7].into_iter().collect();
    let state = round_state(&log_from_rows(vec![row("8", "0")], &[]), 1, &occupied)
        .unwrap()
        .unwrap();
    let ids: Vec<u16> = state.iter().map(|entry| entry.id).collect();
    assert_eq!(ids, vec![1, 6]);
    assert_eq!(state[1].enemy_id, Some(87));
    assert_eq!(state[1].status, 0, "bit 7 is masked");
}

#[test]
fn an_occupied_slot_is_reported_and_a_log_without_the_words_keeps_all() {
    let occupied: BTreeSet<u16> = [1, 6, 7].into_iter().collect();
    let state = round_state(&log_from_rows(vec![row("8", "9")], &[]), 1, &occupied)
        .unwrap()
        .unwrap();
    let ids: Vec<u16> = state.iter().map(|entry| entry.id).collect();
    assert_eq!(ids, vec![1, 6, 7]);

    let mut bare = row("8", "0");
    bare.remove("menu_object_6");
    bare.remove("menu_object_7");
    let state = round_state(&log_from_rows(vec![bare], &[]), 1, &occupied)
        .unwrap()
        .unwrap();
    let ids: Vec<u16> = state.iter().map(|entry| entry.id).collect();
    assert_eq!(ids, vec![1, 6, 7]);
}
