//! Command identity and no-RNG turn tests.
//!
//! Ported from the retired Python party battle fixture suite.
#![forbid(unsafe_code)]

#[path = "fixture_support/mod.rs"]
mod support;

use std::collections::{BTreeSet, HashMap};

use psiv_oracle::fixture::{
    ItemSource, action_windows, command_entry, inventory_at, round_end_frame, round_tail_frames,
};
use support::{log_from_rows, make_row};

fn item_row() -> HashMap<String, String> {
    let mut row = make_row(&[
        ("frame", "1"),
        ("cmd0_index", "4"),
        ("cmd0_id", "57"),
        ("cmd0_target", "65535"),
        ("menu_item_source_0", "1"),
        ("menu_party_0", "1"),
        ("menu_item_cursor_0", "1"),
    ]);
    for i in 0..4 {
        row.insert(
            format!("menu_equipment_1_{i}"),
            if i == 0 { "11" } else { "0" }.to_owned(),
        );
    }
    for i in 0..40 {
        row.insert(
            format!("menu_inventory_{i}"),
            if i == 3 { "57" } else { "0" }.to_owned(),
        );
    }
    row
}

fn turn_rows(status: &str, menu: &str) -> Vec<HashMap<String, String>> {
    let mut values: Vec<HashMap<String, String>> = (1..=4)
        .map(|frame| {
            make_row(&[
                ("frame", &frame.to_string()),
                ("battle_actor", "0000"),
                ("current_command", "0000"),
                ("battle_routine_2", menu),
                ("alys_status", status),
                ("chaz_status", "0"),
                ("hahn_status", "0"),
            ])
        })
        .collect();
    values[1].insert("battle_actor".to_owned(), "0001".to_owned());
    values[1].insert("current_command".to_owned(), "0500".to_owned());
    values[2].insert("battle_actor".to_owned(), "0002".to_owned());
    values[2].insert("current_command".to_owned(), "0500".to_owned());
    values[3].insert("battle_actor".to_owned(), "0002".to_owned());
    values[3].insert("current_command".to_owned(), "0500".to_owned());
    values
}

#[test]
fn round_inventory_retains_command_consumption_but_excludes_later_loot() {
    let mut rows = Vec::new();
    for (frame, routine, item) in [(1, "0000", "57"), (2, "0018", "0"), (3, "0018", "128")] {
        let mut r = item_row();
        r.insert("frame".to_owned(), frame.to_string());
        r.insert("battle_routine".to_owned(), routine.to_owned());
        r.insert("menu_inventory_0".to_owned(), item.to_owned());
        rows.push(r);
    }
    let observed = log_from_rows(rows.clone(), &["battle_routine"]);
    let frame = round_end_frame(&observed, 1, 3).unwrap();
    assert_eq!(frame, 2);
    assert_eq!(inventory_at(&observed, frame).unwrap().unwrap()[0], 0);

    for r in &mut rows {
        r.insert("battle_routine".to_owned(), "0000".to_owned());
    }
    let observed = log_from_rows(rows, &["battle_routine"]);
    assert_eq!(round_end_frame(&observed, 1, 3).unwrap(), 3);
    assert_eq!(inventory_at(&observed, 3).unwrap().unwrap()[0], 128);
}

#[test]
fn every_command_byte_is_preserved_and_unknown_is_rejected() {
    for (index, name) in [(1, "attack"), (2, "technique"), (3, "skill"), (5, "defend")] {
        let row = make_row(&[
            ("frame", "1"),
            ("cmd0_index", &index.to_string()),
            ("cmd0_id", "7"),
            ("cmd0_target", "65535"),
        ]);
        let entry = command_entry(&log_from_rows(vec![row], &[]), 1, 1).unwrap();
        assert_eq!(entry.command, name);
        assert_eq!(entry.target, Some(-1));
        if matches!(name, "technique" | "skill") {
            assert_eq!(entry.ability, Some(7));
        }
    }
    let bad = make_row(&[
        ("frame", "1"),
        ("cmd0_index", "0"),
        ("cmd0_id", "7"),
        ("cmd0_target", "65535"),
    ]);
    let err = command_entry(&log_from_rows(vec![bad], &[]), 1, 1).unwrap_err();
    assert!(err.0.contains("unknown command"), "{}", err.0);
}

#[test]
fn item_copy_uses_equipment_first_list_and_preserves_inventory_holes() {
    let mut row = item_row();
    let entry = command_entry(&log_from_rows(vec![row.clone()], &[]), 1, 1).unwrap();
    assert_eq!(entry.source, Some(ItemSource::Inventory(3)));

    row.insert("menu_item_cursor_0".to_owned(), "0".to_owned());
    row.insert("cmd0_id".to_owned(), "11".to_owned());
    row.insert("menu_item_source_0".to_owned(), "0".to_owned());
    let entry = command_entry(&log_from_rows(vec![row.clone()], &[]), 1, 1).unwrap();
    assert_eq!(entry.source, Some(ItemSource::Equipment(0)));

    row.insert("menu_item_cursor_0".to_owned(), "2".to_owned());
    let err = command_entry(&log_from_rows(vec![row], &[]), 1, 1).unwrap_err();
    assert!(err.0.contains("outside the live item list"), "{}", err.0);
}

#[test]
fn consecutive_defends_open_without_rng_but_list_scratch_and_skips_do_not() {
    let hex = ["battle_actor", "current_command", "battle_routine_2"];
    assert_eq!(
        action_windows(
            &log_from_rows(turn_rows("0", "0000"), &hex),
            1,
            4,
            &[1],
            &[]
        )
        .unwrap(),
        vec![(1, 2, 2), (2, 3, 4)]
    );
    assert_eq!(
        action_windows(
            &log_from_rows(turn_rows("8", "0000"), &hex),
            1,
            4,
            &[1],
            &[]
        )
        .unwrap(),
        vec![(2, 3, 4)]
    );
    assert_eq!(
        action_windows(
            &log_from_rows(turn_rows("0", "0011"), &hex),
            1,
            4,
            &[1],
            &[]
        )
        .unwrap(),
        vec![]
    );
}

#[test]
fn optional_party_slots_require_observed_status_and_idle_menus() {
    let fields = ["battle_actor", "current_command", "battle_routine_2"];
    for actor in [4u16, 5u16] {
        for menu in ["0000", "0011"] {
            let mut rows = turn_rows("0", menu);
            for row in &mut rows[1..] {
                row.insert("battle_actor".to_owned(), format!("{actor:04x}"));
                row.insert("current_command".to_owned(), "0500".to_owned());
            }
            assert_eq!(
                action_windows(&log_from_rows(rows.clone(), &fields), 1, 4, &[1], &[]).unwrap(),
                vec![]
            );
            for row in &mut rows {
                row.insert(format!("party{actor}_status"), "0".to_owned());
            }
            let expected = if menu == "0000" {
                vec![(actor, 2, 4)]
            } else {
                vec![]
            };
            assert_eq!(
                action_windows(&log_from_rows(rows.clone(), &fields), 1, 4, &[1], &[]).unwrap(),
                expected
            );
            if menu == "0000" {
                rows[1].insert("current_command".to_owned(), "0100".to_owned());
                assert_eq!(
                    action_windows(&log_from_rows(rows, &fields), 1, 4, &[1], &[2]).unwrap(),
                    vec![(actor, 2, 4)]
                );
            }
        }
    }
}

#[test]
fn wake_draws_close_the_last_action_and_never_open_a_phantom_attack() {
    let mut rows = turn_rows("0", "0000");
    for (row, routine) in rows.iter_mut().zip([0, 0, 0x1C, 6]) {
        row.insert("battle_routine".to_owned(), routine.to_string());
    }
    rows[2].insert("battle_actor".to_owned(), "0007".to_owned());
    rows[2].insert("e2_status".to_owned(), "24".to_owned());
    rows[3].insert("battle_actor".to_owned(), "0007".to_owned());
    rows[3].insert("e2_status".to_owned(), "16".to_owned());
    let fields = ["battle_actor", "current_command", "battle_routine_2"];
    let observed = log_from_rows(rows.clone(), &fields);
    assert_eq!(
        round_tail_frames(&observed, 1, 4).unwrap(),
        BTreeSet::from([4])
    );
    assert_eq!(
        action_windows(&observed, 1, 4, &[1], &[4]).unwrap(),
        vec![(1, 2, 3)]
    );
    rows[2].insert("battle_routine".to_owned(), "0".to_owned());
    assert_eq!(
        action_windows(&log_from_rows(rows, &fields), 1, 4, &[1], &[4]).unwrap(),
        vec![(1, 2, 3), (7, 4, 4)]
    );
}
