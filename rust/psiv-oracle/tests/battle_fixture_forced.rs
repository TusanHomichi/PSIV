//! Integration tests for forced-capture readings in `psiv_oracle::fixture`.
//!
//! Ported from the retired Python forced-capture battle fixture suite.
#![forbid(unsafe_code)]

#[path = "fixture_support/mod.rs"]
mod support;

use std::collections::BTreeSet;

use psiv_oracle::fixture::{
    Fixture, FixtureError, RamMapField, VEHICLE_FIGHTER_ID, action_effects, action_windows,
    build_fixture, command_entry, hp_columns, pass_frame, vehicle_of,
};
use support::{
    LogBuilder, RowBuilder, build_trace, default_meta, fields_to_ram_map, forced_map_fields,
    load_log_via_disk, log_from_rows, make_row,
};

fn build_forced(
    label: &str,
    rows: &[RowBuilder],
    frames: &[(i64, usize)],
    first: i64,
    last: i64,
    max_rounds: usize,
    hp_patch: Option<i64>,
) -> Result<Fixture, FixtureError> {
    let fields = forced_map_fields();
    let log = load_log_via_disk(label, rows, &fields);
    build_fixture(
        &build_trace(frames),
        &log,
        &fields_to_ram_map(&fields),
        first,
        last,
        default_meta(),
        max_rounds,
        hp_patch,
    )
}

fn vehicle_rows(overrides: &[(&str, &str)]) -> Vec<RowBuilder> {
    let mut b = LogBuilder::forced();
    b.frame(20, &[("enemy_count", "0")]);
    b.frame(
        21,
        &[
            ("enemy_count", "1"),
            ("e1_id", "81"),
            ("e1_hp", "1040"),
            ("e1_maxhp", "1040"),
        ],
    );
    b.frame(22, &[("turn_00", "6"), ("turn_01", "20")]);
    b.frame(
        23,
        &[
            ("battle_actor", "6"),
            ("hit_00", "00"),
            ("dmg_00", "57"),
            ("alys_hp", "683"),
            ("e1_hp", "1040"),
        ],
    );
    b.rows
        .into_iter()
        .map(|row| row.set_many(overrides))
        .collect()
}

fn enemy_ability_rows(ability: &str) -> Vec<RowBuilder> {
    let mut b = LogBuilder::forced();
    b.frame(
        20,
        &[
            ("enemy_count", "1"),
            ("e1_id", "0"),
            ("e1_hp", "90"),
            ("e1_maxhp", "90"),
        ],
    );
    b.frame(
        21,
        &[
            ("turn_00", "6"),
            ("turn_01", "20"),
            ("turn_02", "1"),
            ("turn_03", "9"),
        ],
    );
    b.frame(
        22,
        &[
            ("battle_actor", "6"),
            ("e1_ability", ability),
            ("hit_00", "00"),
            ("dmg_00", "78"),
            ("alys_hp", "0"),
        ],
    );
    b.frame(23, &[]);
    b.rows
}

fn cleared_ability_rows(e1_id: &str, current_target: &str) -> Vec<RowBuilder> {
    let mut b = LogBuilder::forced();
    b.frame(
        20,
        &[
            ("enemy_count", "1"),
            ("e1_id", e1_id),
            ("e1_hp", "100"),
            ("e1_maxhp", "100"),
        ],
    );
    b.frame(21, &[("turn_00", "6"), ("turn_01", "20")]);
    b.frame(
        22,
        &[
            ("battle_actor", "6"),
            ("battle_routine", "0016"),
            ("current_target", current_target),
            ("hit_00", "FF"),
            ("hit_01", "FF"),
            ("hit_02", "FF"),
            ("hit_03", "FF"),
            ("hit_04", "FF"),
            ("hit_05", "FF"),
            ("hit_06", "FF"),
            ("hit_07", "FF"),
            ("hit_08", "FF"),
        ],
    );
    b.frame(23, &[]);
    b.rows
}

fn object_removal_rows(routine: &str) -> Vec<RowBuilder> {
    let mut b = LogBuilder::forced();
    b.frame(
        20,
        &[
            ("enemy_count", "1"),
            ("e1_id", "2C"),
            ("e1_hp", "100"),
            ("e1_maxhp", "100"),
        ],
    );
    b.frame(21, &[("turn_00", "6"), ("turn_01", "20")]);
    b.frame(22, &[("battle_actor", "6"), ("e1_ability", "18")]);
    b.frame(23, &[("hit_00", "00"), ("dmg_00", "5"), ("alys_hp", "48")]);
    b.frame(24, &[("battle_routine", routine)]);
    b.frame(25, &[("battle_routine", "0000")]);
    b.rows
}

fn defeat_rows(extra: &[i64]) -> Vec<RowBuilder> {
    let mut b = LogBuilder::forced();
    b.frame(
        20,
        &[
            ("enemy_count", "2"),
            ("e1_id", "0"),
            ("e1_hp", "90"),
            ("e1_maxhp", "90"),
            ("e2_id", "0"),
            ("e2_hp", "90"),
            ("e2_maxhp", "90"),
        ],
    );
    b.frame(
        21,
        &[
            ("turn_00", "1"),
            ("turn_01", "20"),
            ("turn_02", "6"),
            ("turn_03", "9"),
        ],
    );
    b.frame(
        22,
        &[
            ("battle_actor", "1"),
            ("hit_05", "00"),
            ("dmg_05", "30"),
            ("e1_hp", "60"),
        ],
    );
    b.frame(
        23,
        &[
            ("battle_actor", "6"),
            ("hit_00", "00"),
            ("dmg_00", "53"),
            ("alys_hp", "0"),
            ("hit_01", "00"),
            ("dmg_01", "25"),
            ("chaz_hp", "0"),
        ],
    );
    b.frame(24, &[("hit_02", "00"), ("dmg_02", "21"), ("hahn_hp", "0")]);
    for &frame in extra {
        b.frame(frame, &[("battle_actor", "0")]);
    }
    b.rows
}

fn truncated_rows(rounds: usize, party: &[(&str, &str)]) -> (Vec<RowBuilder>, i64) {
    let mut b = LogBuilder::forced();
    b.frame(20, &[("enemy_count", "0")]);
    b.frame(
        21,
        &[
            ("enemy_count", "2"),
            ("e1_id", "10"),
            ("e1_hp", "25"),
            ("e1_maxhp", "25"),
            ("e2_id", "10"),
            ("e2_hp", "25"),
            ("e2_maxhp", "25"),
        ],
    );
    let mut frame = 22;
    for number in 1..=rounds {
        let turn_00 = number.to_string();
        let e1_hp = (25 - number).to_string();
        b.frame(
            frame,
            &[
                ("turn_00", &turn_00),
                ("turn_01", "20"),
                ("turn_02", "1"),
                ("turn_03", "9"),
            ],
        );
        b.frame(
            frame + 1,
            &[
                ("battle_actor", "1"),
                ("hit_05", "00"),
                ("dmg_05", "3"),
                ("e1_hp", &e1_hp),
            ],
        );
        b.frame(
            frame + 2,
            &[("battle_actor", "6"), ("hit_00", "00"), ("dmg_00", "2")],
        );
        frame += 3;
    }
    let rows = b.rows.into_iter().map(|r| r.set_many(party)).collect();
    (rows, frame)
}

fn truncated_frames(rounds: usize) -> Vec<(i64, usize)> {
    let mut frames = vec![(20, 1), (21, 1)];
    let mut frame = 22;
    for _ in 0..rounds {
        frames.push((frame, 13));
        frames.push((frame + 1, 17));
        frames.push((frame + 2, 17));
        frame += 3;
    }
    frames
}

#[test]
fn a_vehicle_battle_is_read_from_the_index_and_the_saved_record() {
    let rows = vehicle_rows(&[
        ("vehicle_index", "1"),
        ("vehicle_fighter_hp", "740"),
        ("vehicle_land_hp", "740"),
        ("vehicle_land_max_hp", "740"),
        ("vehicle_land_skill_mask", "3"),
        ("vehicle_land_skill1_current", "8"),
        ("vehicle_land_skill1_max", "8"),
    ]);
    let fixture = build_forced(
        "psiv-bff-veh",
        &rows,
        &[(20, 1), (21, 1), (22, 13), (23, 17)],
        20,
        23,
        0,
        None,
    )
    .unwrap();
    let vehicle = fixture.vehicle.as_ref().unwrap();
    assert_eq!(vehicle.index, 1);
    assert_eq!(vehicle.name, "Land Rover");
    assert_eq!(vehicle.hp, 740);
    assert_eq!(vehicle.max_hp, Some(740));
    assert_eq!(vehicle.saved_record.skill_mask, Some(3));
    assert_eq!(vehicle.saved_record.skill1_current, Some(8));
    assert_eq!(vehicle.fighter_id, VEHICLE_FIGHTER_ID);
    assert!(fixture.party.is_empty());
    assert!(fixture.provenance.vehicle_battle);
    assert_eq!(fixture.provenance.priority_frame, Some(21));
}

#[test]
fn the_fighters_hp_column_is_the_vehicles_own() {
    let rows = vehicle_rows(&[("vehicle_index", "1")]);
    let log = load_log_via_disk("psiv-bff-veh-col", &rows, &forced_map_fields());
    let vehicle = vehicle_of(&log, 21).unwrap().unwrap();
    let columns = hp_columns(Some(&vehicle));
    assert_eq!(columns[&1], "vehicle_fighter_hp");
    assert_eq!(hp_columns(None)[&1], "alys_hp");
}

#[test]
fn a_battle_on_foot_carries_no_vehicle_section() {
    let rows = vehicle_rows(&[("vehicle_index", "0")]);
    let fixture = build_forced(
        "psiv-bff-foot",
        &rows,
        &[(20, 1), (21, 1), (22, 13), (23, 17)],
        20,
        23,
        0,
        None,
    )
    .unwrap();
    assert!(fixture.vehicle.is_none());
    assert!(!fixture.provenance.vehicle_battle);
    let ids: Vec<u16> = fixture.party.iter().map(|e| e.id).collect();
    assert_eq!(ids, vec![1, 2, 3]);
}

#[test]
fn a_vehicle_battle_draws_no_opening_roll() {
    let rows = vehicle_rows(&[("vehicle_index", "1")]);
    let fixture = build_forced(
        "psiv-bff-veh-no-open",
        &rows,
        &[(20, 1), (22, 13), (23, 17)],
        20,
        23,
        0,
        None,
    )
    .unwrap();
    assert_eq!(fixture.provenance.priority_frame, None);
    assert_eq!(fixture.formation.priority, 0);
}

#[test]
fn an_ability_action_is_the_byte_the_enemy_wrote() {
    let fixture = build_forced(
        "psiv-bff-ab-written",
        &enemy_ability_rows("02"),
        &[(20, 1), (21, 14), (22, 1), (23, 16)],
        20,
        23,
        0,
        None,
    )
    .unwrap();
    let action = &fixture.rounds[0].actions[0];
    assert_eq!(action.kind, "ability");
    assert_eq!(action.ability, 2);
    assert_eq!(action.ability_frame, Some(22));
    assert!(action.ability_written);
    let roles: Vec<&str> = fixture
        .rolls
        .rows
        .iter()
        .filter(|r| r.action == 6)
        .map(|r| r.role)
        .collect();
    let mut expected = vec!["ability"];
    expected.extend(std::iter::repeat_n("damage", 16));
    assert_eq!(roles, expected);
}

#[test]
fn the_ability_roll_that_must_re_roll_is_labelled_as_one() {
    let fixture = build_forced(
        "psiv-bff-ab-reroll",
        &enemy_ability_rows("02"),
        &[(20, 1), (21, 14), (22, 2), (23, 16)],
        20,
        23,
        0,
        None,
    )
    .unwrap();
    let roles: Vec<&str> = fixture
        .rolls
        .rows
        .iter()
        .filter(|r| r.action == 6)
        .map(|r| r.role)
        .collect();
    assert_eq!(&roles[..2], &["ability", "ability_reroll"]);
}

#[test]
fn an_ability_that_leaves_nothing_behind_is_a_wasted_turn() {
    let mut b = LogBuilder::forced();
    b.frame(
        20,
        &[
            ("enemy_count", "1"),
            ("e1_id", "50"),
            ("e1_hp", "60"),
            ("e1_maxhp", "60"),
        ],
    );
    b.frame(
        21,
        &[
            ("turn_00", "6"),
            ("turn_01", "20"),
            ("turn_02", "1"),
            ("turn_03", "9"),
        ],
    );
    b.frame(22, &[("battle_actor", "6"), ("e1_ability", "07")]);
    b.frame(23, &[]);
    let fixture = build_forced(
        "psiv-bff-ab-wasted",
        &b.rows,
        &[(20, 1), (21, 14), (22, 1), (23, 1)],
        20,
        23,
        0,
        None,
    )
    .unwrap();
    let action = &fixture.rounds[0].actions[0];
    assert_eq!(action.kind, "wasted");
    assert_eq!(action.ability, 7);
    assert!(action.targets.is_empty());
    let len = fixture.rolls.rows.len();
    assert_eq!(fixture.rolls.rows[len - 2].role, "ability");
}

#[test]
fn a_basic_attack_carries_no_ability() {
    let fixture = build_forced(
        "psiv-bff-ab-basic",
        &enemy_ability_rows("00"),
        &[(20, 1), (21, 14), (22, 2), (23, 16)],
        20,
        23,
        0,
        None,
    )
    .unwrap();
    let action = &fixture.rounds[0].actions[0];
    assert_eq!(action.kind, "attack");
    assert_eq!(action.ability, 0);
}

#[test]
fn clear_and_return_keeps_zero_and_labels_every_draw_as_an_ability_roll() {
    let fixture = build_forced(
        "psiv-bff-cleared",
        &cleared_ability_rows("2A", "0000"),
        &[(20, 1), (21, 13), (22, 2)],
        20,
        23,
        0,
        None,
    )
    .unwrap();
    let action = &fixture.rounds[0].actions[0];
    assert_eq!((action.kind, action.ability), ("wasted", 0));
    assert_eq!(action.ability_cleared, Some(true));
    assert!(action.targets.is_empty());
    let roles: Vec<&str> = fixture
        .rolls
        .rows
        .iter()
        .filter(|r| r.action == 6)
        .map(|r| r.role)
        .collect();
    assert_eq!(roles, vec!["ability", "ability_reroll"]);
}

#[test]
fn a_physical_miss_with_a_live_target_is_not_a_cleared_ability() {
    let fixture = build_forced(
        "psiv-bff-miss",
        &cleared_ability_rows("2A", "0001"),
        &[(20, 1), (21, 13), (22, 2)],
        20,
        23,
        0,
        None,
    )
    .unwrap();
    let action = &fixture.rounds[0].actions[0];
    assert_eq!(action.kind, "attack");
    assert_eq!(action.ability_cleared, None);
}

#[test]
fn an_unread_carrier_is_not_classified_by_the_signature_alone() {
    let fixture = build_forced(
        "psiv-bff-unread",
        &cleared_ability_rows("100", "0000"),
        &[(20, 1), (21, 13), (22, 2)],
        20,
        23,
        0,
        None,
    )
    .unwrap();
    let action = &fixture.rounds[0].actions[0];
    assert_eq!(action.kind, "attack");
    assert_eq!(action.ability_cleared, None);
}

#[test]
fn declared_victory_ends_battle_without_zeroing_cached_enemy_hp() {
    let fixture = build_forced(
        "psiv-bff-vic",
        &object_removal_rows("0018"),
        &[(20, 1), (21, 13), (22, 1), (23, 16), (25, 1)],
        20,
        25,
        0,
        None,
    )
    .unwrap();
    assert!(fixture.outcome.victory);
    assert_eq!(fixture.outcome.end_frame, 24);
    assert!(fixture.outcome.dead_enemy_ids.is_empty());
    let last_outside = fixture.outside_rolls.rows.last().unwrap();
    assert_eq!((last_outside.frame, last_outside.role), (25, "item_drop"));
    assert_eq!(fixture.rounds[0].roll_count, 13 + 1 + 16);
}

#[test]
fn an_ordinary_continuation_is_not_a_victory_declaration() {
    let fixture = build_forced(
        "psiv-bff-cont",
        &object_removal_rows("0010"),
        &[(20, 1), (21, 13), (22, 1), (23, 16), (25, 1)],
        20,
        25,
        0,
        None,
    )
    .unwrap();
    assert!(!fixture.outcome.victory);
    assert_eq!(fixture.provenance.decided_frame, None);
    assert!(
        !fixture
            .outside_rolls
            .rows
            .iter()
            .any(|row| row.role == "item_drop")
    );
}

#[test]
fn a_round_boundary_splits_an_actor_that_acts_on_both_sides() {
    let mut b = LogBuilder::forced();
    for frame in 1..=6 {
        b.frame(frame, &[("battle_actor", "1")]);
    }
    let log = load_log_via_disk("psiv-bff-win-cut", &b.rows, &forced_map_fields());
    assert_eq!(
        action_windows(&log, 1, 6, &[3], &[1, 5]).unwrap(),
        vec![(1, 1, 2), (1, 5, 6)]
    );
}

#[test]
fn a_frame_the_queue_wrote_and_nothing_drew_is_no_window() {
    let mut b = LogBuilder::forced();
    b.frame(1, &[("battle_actor", "1")]);
    b.frame(2, &[("battle_actor", "7")]);
    b.frame(3, &[("battle_actor", "7")]);
    b.frame(4, &[("battle_actor", "7")]);
    let log = load_log_via_disk("psiv-bff-win-skip", &b.rows, &forced_map_fields());
    assert_eq!(
        action_windows(&log, 1, 4, &[], &[1]).unwrap(),
        vec![(1, 1, 4)]
    );
}

#[test]
fn a_stale_actor_id_opens_no_window_without_calls_of_its_own() {
    let mut b = LogBuilder::forced();
    for frame in 1..=5 {
        b.frame(frame, &[("battle_actor", "6")]);
    }
    b.frame(6, &[("battle_actor", "1")]);
    let log = load_log_via_disk("psiv-bff-win-stale", &b.rows, &forced_map_fields());
    assert_eq!(
        action_windows(&log, 1, 6, &[3], &[1, 6]).unwrap(),
        vec![(6, 1, 2), (1, 6, 6)]
    );
}

#[test]
fn a_party_wipe_is_a_defeat_with_its_own_frame() {
    let fixture = build_forced(
        "psiv-bff-defeat",
        &defeat_rows(&[]),
        &[(20, 1), (21, 13), (22, 1), (23, 1), (24, 17)],
        20,
        24,
        0,
        None,
    )
    .unwrap();
    let outcome = &fixture.outcome;
    assert!(!outcome.victory);
    assert!(outcome.defeat);
    assert_eq!(outcome.dead_party_ids, vec![1, 2, 3]);
    assert_eq!(outcome.end_frame, 24);
    assert_eq!(outcome.experience_total, 0);
}

#[test]
fn a_battle_that_was_not_won_may_not_draw_after_it_ends() {
    let err = build_forced(
        "psiv-bff-defeat-after",
        &defeat_rows(&[25]),
        &[(20, 1), (21, 13), (22, 1), (23, 1), (24, 17), (25, 16)],
        20,
        25,
        0,
        None,
    )
    .unwrap_err();
    assert!(err.0.contains("after the battle was decided"), "{}", err.0);
}

#[test]
fn a_capped_capture_holds_the_rounds_it_reached_and_says_so() {
    let (rows, last) = truncated_rows(3, &[]);
    let fixture = build_forced(
        "psiv-bff-trunc-cap",
        &rows,
        &truncated_frames(3),
        20,
        last - 1,
        1,
        None,
    )
    .unwrap();
    let outcome = &fixture.outcome;
    assert!(outcome.truncated);
    assert_eq!(outcome.rounds_captured, 1);
    assert!(!outcome.victory);
    assert!(!outcome.defeat);
    let round_nums: Vec<usize> = fixture.rounds.iter().map(|r| r.round).collect();
    assert_eq!(round_nums, vec![1]);
    assert_eq!(fixture.provenance.battle_frames, [20, 24]);
    assert_eq!(fixture.provenance.round_frames, vec![22]);
    let roll_frames: BTreeSet<i64> = fixture.rolls.rows.iter().map(|r| r.frame).collect();
    assert_eq!(roll_frames, [21, 22, 23, 24].into_iter().collect());
}

#[test]
fn a_cap_the_log_never_reaches_captures_every_round() {
    let (rows, last) = truncated_rows(2, &[]);
    let fixture = build_forced(
        "psiv-bff-trunc-full",
        &rows,
        &truncated_frames(2),
        20,
        last - 1,
        5,
        None,
    )
    .unwrap();
    assert!(!fixture.outcome.truncated);
    assert_eq!(fixture.outcome.rounds_captured, 2);
    assert_eq!(fixture.rounds.len(), 2);
}

#[test]
fn the_patch_records_which_fighters_read_it() {
    let (rows, last) = truncated_rows(
        1,
        &[
            ("alys_hp", "999"),
            ("alys_maxhp", "999"),
            ("chaz_hp", "999"),
            ("chaz_maxhp", "999"),
            ("hahn_hp", "999"),
            ("hahn_maxhp", "999"),
        ],
    );
    let fixture = build_forced(
        "psiv-bff-patch-all",
        &rows,
        &truncated_frames(1),
        20,
        last - 1,
        0,
        Some(999),
    )
    .unwrap();
    let note = fixture.provenance.hp_patch.as_ref().unwrap();
    assert_eq!(note.hp, 999);
    assert_eq!(note.members, vec!["alys", "chaz", "hahn"]);
    assert!(!note.vehicle);
}

#[test]
fn a_member_the_tape_left_down_is_not_in_the_patch() {
    let (rows, last) = truncated_rows(
        1,
        &[
            ("alys_hp", "999"),
            ("alys_maxhp", "999"),
            ("chaz_hp", "999"),
            ("chaz_maxhp", "999"),
            ("hahn_hp", "0"),
            ("hahn_maxhp", "21"),
        ],
    );
    let fixture = build_forced(
        "psiv-bff-patch-down",
        &rows,
        &truncated_frames(1),
        20,
        last - 1,
        0,
        Some(999),
    )
    .unwrap();
    let note = fixture.provenance.hp_patch.as_ref().unwrap();
    assert_eq!(note.members, vec!["alys", "chaz"]);
}

#[test]
fn a_capture_without_the_patch_says_nothing_about_one() {
    let (rows, last) = truncated_rows(1, &[]);
    let fixture = build_forced(
        "psiv-bff-patch-none",
        &rows,
        &truncated_frames(1),
        20,
        last - 1,
        0,
        None,
    )
    .unwrap();
    assert!(fixture.provenance.hp_patch.is_none());
}

#[test]
fn the_commanded_target_is_recorded_when_the_log_carries_it() {
    let mut fields = forced_map_fields();
    fields.push(RamMapField {
        name: "cmd0_target".to_owned(),
        hex: false,
    });
    let rows = vec![
        RowBuilder::forced().set_many(&[("frame", "1"), ("cmd0_target", "6")]),
        RowBuilder::forced().set_many(&[("frame", "2"), ("cmd0_target", "65535")]),
    ];
    let log = load_log_via_disk("psiv-bff-cmd-target", &rows, &fields);
    let e1 = command_entry(&log, 1, 1).unwrap();
    assert_eq!(e1.id, 1);
    assert_eq!(e1.command, "attack");
    assert_eq!(e1.target, Some(6));
    let e2 = command_entry(&log, 1, 2).unwrap();
    assert_eq!(e2.id, 1);
    assert_eq!(e2.command, "attack");
    assert_eq!(e2.target, Some(-1));
}

#[test]
fn a_log_without_the_command_cells_names_no_target() {
    let log = load_log_via_disk(
        "psiv-bff-cmd-none",
        &[RowBuilder::forced().set("frame", 1)],
        &forced_map_fields(),
    );
    let entry = command_entry(&log, 1, 1).unwrap();
    assert_eq!(entry.id, 1);
    assert_eq!(entry.command, "attack");
    assert_eq!(entry.target, None);
}

#[test]
fn a_self_heal_is_an_ability_and_shows_on_the_casters_own_cell() {
    let mut b = LogBuilder::forced();
    b.frame(
        20,
        &[
            ("enemy_count", "1"),
            ("e1_id", "99"),
            ("e1_hp", "38"),
            ("e1_maxhp", "80"),
        ],
    );
    b.frame(
        21,
        &[
            ("turn_00", "6"),
            ("turn_01", "20"),
            ("turn_02", "1"),
            ("turn_03", "9"),
        ],
    );
    b.frame(22, &[("battle_actor", "6"), ("e1_ability", "45")]);
    b.frame(23, &[("e1_hp", "75")]);
    let fixture = build_forced(
        "psiv-bff-self-heal",
        &b.rows,
        &[(20, 1), (21, 14), (22, 1), (23, 16)],
        20,
        23,
        0,
        None,
    )
    .unwrap();
    let action = &fixture.rounds[0].actions[0];
    assert_eq!(action.kind, "ability");
    assert_eq!(action.ability, 0x45);
    assert!(action.targets.is_empty());
    assert_eq!(action.effect.hp, vec![[6, 38, 75]]);
}

#[test]
fn a_status_that_moves_is_an_ability() {
    let mut b = LogBuilder::forced();
    b.frame(
        20,
        &[
            ("enemy_count", "1"),
            ("e1_id", "32"),
            ("e1_hp", "195"),
            ("e1_maxhp", "195"),
        ],
    );
    b.frame(
        21,
        &[
            ("turn_00", "7"),
            ("turn_01", "20"),
            ("turn_02", "1"),
            ("turn_03", "9"),
        ],
    );
    b.frame(
        22,
        &[
            ("battle_actor", "7"),
            ("e2_ability", "11"),
            ("hahn_status", "0"),
            ("hit_02", "00"),
        ],
    );
    b.frame(23, &[("hahn_status", "1"), ("hit_02", "00")]);
    let fixture = build_forced(
        "psiv-bff-status",
        &b.rows,
        &[(20, 1), (21, 14), (22, 1), (23, 1)],
        20,
        23,
        0,
        None,
    )
    .unwrap();
    let action = &fixture.rounds[0].actions[0];
    assert_eq!(action.kind, "ability");
    assert_eq!(action.effect.status, vec![[3, 0, 1]]);
}

#[test]
fn the_death_bit_is_a_death_and_not_a_status_effect() {
    let mut b = LogBuilder::forced();
    b.frame(
        20,
        &[
            ("enemy_count", "1"),
            ("e1_id", "15"),
            ("e1_hp", "261"),
            ("e1_maxhp", "261"),
        ],
    );
    b.frame(
        21,
        &[
            ("turn_00", "6"),
            ("turn_01", "20"),
            ("turn_02", "1"),
            ("turn_03", "9"),
        ],
    );
    b.frame(
        22,
        &[
            ("battle_actor", "6"),
            ("alys_hp", "900"),
            ("alys_status", "0"),
        ],
    );
    b.frame(23, &[("alys_hp", "0"), ("alys_status", "04")]);
    let fixture = build_forced(
        "psiv-bff-death-bit",
        &b.rows,
        &[(20, 1), (21, 14), (22, 2), (23, 16)],
        20,
        23,
        0,
        None,
    )
    .unwrap();
    let action = &fixture.rounds[0].actions[0];
    assert!(action.effect.status.is_empty());
    assert_eq!(action.effect.hp, vec![[1, 900, 0]]);
}

#[test]
fn the_pass_frame_follows_the_last_pass_a_swing_drew() {
    let rows = vec![
        RowBuilder::forced().set_many(&[("frame", "1"), ("battle_actor", "1"), ("hit_05", "01")]),
        RowBuilder::forced().set_many(&[("frame", "2"), ("battle_actor", "1"), ("hit_05", "00")]),
        RowBuilder::forced().set_many(&[("frame", "3"), ("battle_actor", "1"), ("hit_05", "00")]),
    ];
    let log = load_log_via_disk("psiv-bff-pass-last", &rows, &forced_map_fields());
    assert_eq!(pass_frame(&log, 1, 3, &[1, 2]).unwrap(), 2);
}

#[test]
fn a_frame_that_drew_nothing_is_not_a_pass() {
    let rows = vec![
        RowBuilder::forced().set_many(&[("frame", "1"), ("battle_actor", "1"), ("hit_05", "00")]),
        RowBuilder::forced().set_many(&[
            ("frame", "2"),
            ("battle_actor", "1541"),
            ("hit_02", "03"),
            ("hit_03", "06"),
            ("hit_05", "FF"),
        ]),
        RowBuilder::forced().set_many(&[
            ("frame", "3"),
            ("battle_actor", "1541"),
            ("hit_02", "03"),
            ("hit_03", "06"),
            ("hit_05", "FF"),
        ]),
    ];
    let log = load_log_via_disk("psiv-bff-pass-none", &rows, &forced_map_fields());
    assert_eq!(pass_frame(&log, 1, 3, &[1]).unwrap(), 1);
}

#[test]
fn debans_defence_cell_is_read_directly() {
    let log = log_from_rows(
        vec![
            make_row(&[
                ("frame", "1"),
                ("e1_hp", "232"),
                ("e1_dfs_bat", "22"),
                ("e1_atk_bat", "226"),
            ]),
            make_row(&[
                ("frame", "2"),
                ("e1_hp", "232"),
                ("e1_dfs_bat", "76"),
                ("e1_atk_bat", "226"),
            ]),
        ],
        &[],
    );
    let occupied: BTreeSet<u16> = [6].into_iter().collect();
    let effects = action_effects(&log, 1, 2, &occupied, None).unwrap();
    assert_eq!(effects.stats.len(), 1);
    assert_eq!(effects.stats[0].id, 6);
    assert_eq!(effects.stats[0].field, "dfs_bat");
    assert_eq!(effects.stats[0].before, 22);
    assert_eq!(effects.stats[0].after, 76);
}

#[test]
fn a_log_without_the_cells_reads_nothing_from_them() {
    let log = log_from_rows(
        vec![
            make_row(&[("frame", "1"), ("e1_hp", "232")]),
            make_row(&[("frame", "2"), ("e1_hp", "232")]),
        ],
        &[],
    );
    let occupied: BTreeSet<u16> = [6].into_iter().collect();
    let effects = action_effects(&log, 1, 2, &occupied, None).unwrap();
    assert!(effects.stats.is_empty());
}
