//! Integration tests for `psiv_oracle::fixture`.
//!
//! Ported from the retired Python battle fixture suite, plus a read-only
//! layout/schema check against a tracked replay fixture.
#![forbid(unsafe_code)]

#[path = "fixture_support/mod.rs"]
mod support;

use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;

use psiv_oracle::fixture::{
    Fixture, FixtureError, action_record, action_windows, build_fixture, compact_leaf_arrays,
    enemies_loaded, enemy_slots, group_by_frame, roll_column_report, roll_high_word, roll_low_word,
    rolls_in_window, round_frames,
};
use psiv_oracle::paths::join_rel;
use support::{
    FRAME_COUNT, HV, M16, RowBuilder, SEED, base_map_fields, cartridge_roll, default_meta,
    fields_to_ram_map, load_log_via_disk, trace_low_word_roll, trace_row,
};

fn build_hand_built_battle(
    trace_roll: Option<u16>,
    use_low_word: bool,
) -> Result<Fixture, FixtureError> {
    let mut trace = Vec::new();
    for (frame, count) in [(10, 1), (11, 1), (12, 13), (13, 2)] {
        for index in 0..count {
            let mut row = trace_row(
                frame,
                index,
                HV + frame as u32,
                FRAME_COUNT,
                SEED,
                cartridge_roll(HV + frame as u32, FRAME_COUNT, SEED),
            );
            if let Some(forced) = trace_roll {
                row.insert("roll".to_owned(), format!("{forced:04X}"));
            } else if use_low_word {
                let low = trace_low_word_roll(HV + frame as u32, FRAME_COUNT, SEED);
                row.insert("roll".to_owned(), format!("{low:04X}"));
            }
            trace.push(row);
        }
    }
    let rows = vec![
        RowBuilder::base().set("frame", 9),
        RowBuilder::base().set_many(&[
            ("frame", "10"),
            ("e1_id", "7963"),
            ("e1_hp", "12063"),
            ("e1_maxhp", "46"),
        ]),
        RowBuilder::base().set_many(&[
            ("frame", "11"),
            ("e1_id", "000A"),
            ("e1_hp", "25"),
            ("e1_maxhp", "25"),
            ("e2_id", "000A"),
            ("e2_hp", "25"),
            ("e2_maxhp", "25"),
            ("enemy_count", "2"),
            ("enemy_ambush_chance", "15"),
            ("enemy_run_chance", "5"),
            ("item_drop_rate", "0"),
            ("battle_priority", "00"),
        ]),
        RowBuilder::base().set_many(&[
            ("frame", "12"),
            ("turn_00", "0001"),
            ("turn_01", "0014"),
            ("turn_02", "0002"),
            ("turn_03", "000B"),
        ]),
        RowBuilder::base().set_many(&[
            ("frame", "13"),
            ("battle_actor", "1"),
            ("hit_05", "00"),
            ("dmg_05", "12"),
            ("e1_hp", "13"),
            ("turn_00", "0001"),
            ("turn_01", "0014"),
            ("turn_02", "0002"),
            ("turn_03", "000B"),
            ("battle_exp_total", "12"),
            ("battle_meseta_total", "3"),
        ]),
    ];
    let fields = base_map_fields();
    let log = load_log_via_disk("psiv-bf-assembly", &rows, &fields);
    build_fixture(
        &trace,
        &log,
        &fields_to_ram_map(&fields),
        9,
        13,
        default_meta(),
        0,
        None,
    )
}

fn build_swing(frames: &[(i64, usize, &str)]) -> Fixture {
    let mut trace = Vec::new();
    for (frame, calls) in [(10, 1), (11, 1), (12, 13)] {
        for index in 0..calls {
            trace.push(trace_row(
                frame,
                index,
                HV + frame as u32,
                FRAME_COUNT,
                SEED,
                cartridge_roll(HV + frame as u32, FRAME_COUNT, SEED),
            ));
        }
    }
    for &(frame, calls, _) in frames {
        for index in 0..calls {
            trace.push(trace_row(
                frame,
                index,
                HV + frame as u32,
                FRAME_COUNT,
                SEED,
                cartridge_roll(HV + frame as u32, FRAME_COUNT, SEED),
            ));
        }
    }
    let mut rows = vec![
        RowBuilder::base().set("frame", 9),
        RowBuilder::base().set_many(&[
            ("frame", "10"),
            ("e1_id", "7963"),
            ("e1_hp", "12063"),
            ("e1_maxhp", "46"),
        ]),
        RowBuilder::base().set_many(&[
            ("frame", "11"),
            ("e1_id", "000A"),
            ("e1_hp", "25"),
            ("e1_maxhp", "25"),
            ("e2_id", "000A"),
            ("e2_hp", "25"),
            ("e2_maxhp", "25"),
            ("enemy_count", "2"),
            ("enemy_ambush_chance", "15"),
            ("enemy_run_chance", "5"),
            ("item_drop_rate", "0"),
            ("battle_priority", "00"),
        ]),
        RowBuilder::base().set_many(&[
            ("frame", "12"),
            ("turn_00", "0001"),
            ("turn_01", "0014"),
            ("turn_02", "0002"),
            ("turn_03", "000B"),
            ("battle_actor", "0"),
        ]),
    ];
    for (index, &(frame, _, flag)) in frames.iter().enumerate() {
        rows.push(RowBuilder::base().set_many(&[
            ("frame", &frame.to_string()),
            ("battle_actor", "1"),
            ("hit_05", flag),
            ("turn_00", "0001"),
            ("turn_01", "0014"),
            ("turn_02", "0002"),
            ("turn_03", "000B"),
            ("e1_hp", "13"),
            ("battle_exp_total", if index > 0 { "12" } else { "0" }),
            ("battle_meseta_total", if index > 0 { "3" } else { "0" }),
        ]));
    }
    let fields = base_map_fields();
    let log = load_log_via_disk("psiv-bf-swing", &rows, &fields);
    let last = frames.last().unwrap().0;
    build_fixture(
        &trace,
        &log,
        &fields_to_ram_map(&fields),
        9,
        last,
        default_meta(),
        0,
        None,
    )
    .unwrap()
}

fn hit_passes(fixture: &Fixture) -> Vec<u32> {
    fixture
        .rolls
        .rows
        .iter()
        .filter(|row| row.role == "hit")
        .map(|row| row.pass)
        .collect()
}

#[test]
fn the_cartridge_roll_subtracts_the_seed_longwords_high_half() {
    let hv = 0x2292;
    let frame_count = 0x708F;
    let seed = 0x21E8_17F3;
    let row = trace_row(29711, 0, hv, frame_count, seed, 0);
    assert_eq!(
        roll_high_word(&row).unwrap(),
        ((0x2292 + 0x708F - 0x21E8) & M16) as u16
    );
    assert_eq!(roll_low_word(&row).unwrap(), 0x7B2E);
    assert_ne!(roll_high_word(&row).unwrap(), 0x7B2E);
}

#[test]
fn the_roll_column_report_counts_the_rows_that_agree() {
    let seed = 0x21E8_17F3;
    let high: Vec<_> = (0..2)
        .map(|index| {
            trace_row(
                10,
                index,
                0x2292,
                0x708F,
                seed,
                cartridge_roll(0x2292, 0x708F, seed),
            )
        })
        .collect();
    let report = roll_column_report(&high).unwrap();
    assert_eq!(report.agrees, 2);
    assert_eq!(report.subtracts_low_word, 0);
    assert_eq!(report.neither, 0);
}

#[test]
fn a_low_word_roll_column_is_rejected_with_its_frame_and_call() {
    let seed = 0x21E8_17F3;
    let low: Vec<_> = (0..3)
        .map(|index| {
            trace_row(
                10,
                index,
                0x2292,
                0x708F,
                seed,
                trace_low_word_roll(0x2292, 0x708F, seed),
            )
        })
        .collect();
    let err = roll_column_report(&low).unwrap_err();
    assert!(err.0.contains("f10 call 0"), "{}", err.0);
    assert!(err.0.contains("low-half subtraction"), "{}", err.0);
}

#[test]
fn a_roll_column_that_is_neither_derivation_is_rejected() {
    let row = trace_row(10, 0, 0x2292, 0x708F, 0x21E8_17F3, 0x0000);
    let err = roll_column_report(&[row]).unwrap_err();
    assert!(err.0.contains("f10 call 0"), "{}", err.0);
    assert!(err.0.contains("neither"), "{}", err.0);
}

#[test]
fn the_report_names_the_first_row_that_is_not_the_cartridges() {
    let seed = 0x21E8_17F3;
    let rows = vec![
        trace_row(
            10,
            0,
            0x2292,
            0x708F,
            seed,
            cartridge_roll(0x2292, 0x708F, seed),
        ),
        trace_row(
            10,
            1,
            0x23F3,
            0x708F,
            seed,
            trace_low_word_roll(0x23F3, 0x708F, seed),
        ),
    ];
    let err = roll_column_report(&rows).unwrap_err();
    assert!(err.0.contains("f10 call 1"), "{}", err.0);
}

#[test]
fn rolls_are_kept_in_frame_order_and_grouped_by_frame() {
    let seed = 0x21E8_17F3;
    let rows = vec![
        trace_row(
            10,
            0,
            0x2292,
            0x708F,
            seed,
            cartridge_roll(0x2292, 0x708F, seed),
        ),
        trace_row(
            10,
            1,
            0x23F3,
            0x708F,
            seed,
            cartridge_roll(0x23F3, 0x708F, seed),
        ),
        trace_row(
            12,
            0,
            0x1000,
            0x7091,
            seed,
            cartridge_roll(0x1000, 0x7091, seed),
        ),
    ];
    let rolls = rolls_in_window(&rows, 9, 11).unwrap();
    let frames: Vec<i64> = rolls.iter().map(|&(f, _)| f).collect();
    assert_eq!(frames, vec![10, 10]);
    let expected_vals: Vec<u16> = rolls.iter().map(|&(_, r)| r).collect();
    assert_eq!(group_by_frame(&rolls), vec![(10, expected_vals)]);
}

#[test]
fn an_action_opens_on_a_fighter_id_and_ignores_menu_state() {
    let rows = vec![
        RowBuilder::base().set_many(&[("frame", "1"), ("battle_actor", "12037")]),
        RowBuilder::base().set_many(&[("frame", "2"), ("battle_actor", "1")]),
        RowBuilder::base().set_many(&[("frame", "3"), ("battle_actor", "1")]),
        RowBuilder::base().set_many(&[("frame", "4"), ("battle_actor", "0")]),
        RowBuilder::base().set_many(&[("frame", "5"), ("battle_actor", "7")]),
        RowBuilder::base().set_many(&[("frame", "6"), ("battle_actor", "9")]),
    ];
    let log = load_log_via_disk("psiv-bf-seg-action", &rows, &base_map_fields());
    assert_eq!(
        action_windows(&log, 1, 6, &[], &[3, 6]).unwrap(),
        vec![(1, 3, 5), (9, 6, 6)]
    );
}

#[test]
fn a_round_opens_where_the_turn_order_is_filled() {
    let rows = vec![
        RowBuilder::base().set("frame", 1),
        RowBuilder::base().set_many(&[("frame", "2"), ("turn_00", "0001")]),
        RowBuilder::base().set_many(&[("frame", "3"), ("turn_00", "0001")]),
        RowBuilder::base().set_many(&[("frame", "4"), ("turn_00", "0002")]),
    ];
    let log = load_log_via_disk("psiv-bf-seg-round", &rows, &base_map_fields());
    assert_eq!(round_frames(&log, 1, 4), vec![2, 4]);
}

#[test]
fn the_formation_check_needs_a_whole_enemy_record() {
    let rows = vec![
        RowBuilder::base().set_many(&[
            ("frame", "1"),
            ("e1_id", "7963"),
            ("e1_hp", "12063"),
            ("e1_maxhp", "46"),
        ]),
        RowBuilder::base().set_many(&[
            ("frame", "2"),
            ("e1_id", "7963"),
            ("e1_hp", "12063"),
            ("e1_maxhp", "46"),
        ]),
        RowBuilder::base().set_many(&[
            ("frame", "3"),
            ("e1_id", "000A"),
            ("e1_hp", "25"),
            ("e1_maxhp", "25"),
            ("enemy_count", "2"),
        ]),
    ];
    let log = load_log_via_disk("psiv-bf-seg-form", &rows, &base_map_fields());
    assert_eq!(enemy_slots(&log, 3).unwrap(), vec![6]);
    assert!(enemies_loaded(&log, 1, 3).is_err());
}

#[test]
fn a_half_written_formation_is_not_the_start_frame() {
    let rows = vec![
        RowBuilder::base().set_many(&[
            ("frame", "1"),
            ("e1_id", "0038"),
            ("e1_hp", "41"),
            ("e1_maxhp", "41"),
            ("enemy_count", "2"),
        ]),
        RowBuilder::base().set_many(&[
            ("frame", "2"),
            ("e1_id", "0038"),
            ("e1_hp", "41"),
            ("e1_maxhp", "41"),
            ("e2_id", "0038"),
            ("e2_hp", "41"),
            ("e2_maxhp", "41"),
            ("enemy_count", "2"),
        ]),
    ];
    let log = load_log_via_disk("psiv-bf-seg-half", &rows, &base_map_fields());
    assert_eq!(enemy_slots(&log, 1).unwrap(), vec![6]);
    assert_eq!(enemy_slots(&log, 2).unwrap(), vec![6, 7]);
    assert_eq!(enemies_loaded(&log, 1, 2).unwrap(), 2);
}

#[test]
fn a_battle_with_no_formation_is_rejected() {
    let log = load_log_via_disk(
        "psiv-bf-seg-none",
        &[RowBuilder::base().set("frame", 1)],
        &base_map_fields(),
    );
    assert!(enemies_loaded(&log, 1, 1).is_err());
}

fn observe_action(rows: &[RowBuilder], label: &str) -> psiv_oracle::fixture::RawActionRecord {
    let log = load_log_via_disk(label, rows, &base_map_fields());
    let occupied: BTreeSet<u16> = [1, 2, 3, 6, 7].into_iter().collect();
    action_record(
        &log,
        1,
        30207,
        30208,
        &[(30207, 16), (30207, 32)],
        &occupied,
        None,
        &[],
    )
    .unwrap()
}

#[test]
fn a_slot_is_a_target_when_the_pass_resolved_it() {
    let record = observe_action(
        &[
            RowBuilder::base().set_many(&[
                ("frame", "30206"),
                ("e1_hp", "25"),
                ("e2_hp", "25"),
                ("dmg_05", "0"),
                ("dmg_06", "0"),
            ]),
            RowBuilder::base().set_many(&[
                ("frame", "30207"),
                ("battle_actor", "1"),
                ("hit_05", "00"),
                ("hit_06", "00"),
                ("dmg_05", "12"),
                ("dmg_06", "10"),
                ("e1_hp", "25"),
                ("e2_hp", "25"),
            ]),
            RowBuilder::base().set_many(&[
                ("frame", "30208"),
                ("battle_actor", "1"),
                ("hit_05", "00"),
                ("hit_06", "00"),
                ("e1_hp", "13"),
                ("e2_hp", "15"),
            ]),
        ],
        "psiv-bf-obs-target",
    );
    let ids: Vec<u16> = record.targets.iter().map(|t| t.id).collect();
    let hits: Vec<&str> = record.targets.iter().map(|t| t.hit.as_str()).collect();
    let damages: Vec<Option<i64>> = record.targets.iter().map(|t| t.damage).collect();
    let hps: Vec<i64> = record.targets.iter().map(|t| t.hp_after).collect();
    let died: Vec<bool> = record.targets.iter().map(|t| t.died).collect();
    assert_eq!(ids, vec![6, 7]);
    assert_eq!(hits, vec!["00", "00"]);
    assert_eq!(damages, vec![Some(12), Some(10)]);
    assert_eq!(hps, vec![13, 15]);
    assert_eq!(died, vec![false, false]);
    assert_eq!(record.roll_count, 48);
}

#[test]
fn a_slot_the_pass_left_at_ff_is_not_a_target() {
    let record = observe_action(
        &[
            RowBuilder::base().set_many(&[("frame", "30206"), ("e1_hp", "25"), ("e2_hp", "25")]),
            RowBuilder::base().set_many(&[
                ("frame", "30207"),
                ("battle_actor", "1"),
                ("hit_05", "00"),
                ("dmg_05", "12"),
                ("e1_hp", "25"),
                ("e2_hp", "25"),
            ]),
            RowBuilder::base().set_many(&[
                ("frame", "30208"),
                ("battle_actor", "1541"),
                ("hit_02", "03"),
                ("hit_03", "06"),
                ("hit_05", "FF"),
                ("e1_hp", "13"),
                ("e2_hp", "25"),
            ]),
        ],
        "psiv-bf-obs-ff",
    );
    let ids: Vec<u16> = record.targets.iter().map(|t| t.id).collect();
    assert_eq!(ids, vec![6]);
    assert_eq!(record.targets[0].hit, "00");
    assert_eq!(record.verdict_frame, 30207);
}

#[test]
fn the_actors_own_side_is_never_a_target() {
    let record = observe_action(
        &[
            RowBuilder::base().set_many(&[
                ("frame", "30206"),
                ("hit_05", "FF"),
                ("hit_06", "FF"),
                ("dmg_05", "65535"),
                ("dmg_06", "0"),
            ]),
            RowBuilder::base().set_many(&[
                ("frame", "30207"),
                ("battle_actor", "1"),
                ("dmg_05", "65535"),
                ("dmg_06", "10"),
            ]),
            RowBuilder::base().set_many(&[
                ("frame", "30208"),
                ("battle_actor", "1"),
                ("e2_hp", "15"),
            ]),
        ],
        "psiv-bf-obs-side",
    );
    let ids: Vec<u16> = record.targets.iter().map(|t| t.id).collect();
    assert_eq!(ids, vec![7]);
}

#[test]
fn a_negative_hp_is_reported_as_the_cartridge_stores_it() {
    let record = observe_action(
        &[
            RowBuilder::base().set_many(&[("frame", "30206"), ("dmg_06", "0")]),
            RowBuilder::base().set_many(&[
                ("frame", "30207"),
                ("battle_actor", "1"),
                ("hit_06", "00"),
                ("dmg_06", "15"),
            ]),
            RowBuilder::base().set_many(&[
                ("frame", "30208"),
                ("battle_actor", "1"),
                ("e2_hp", "65535"),
            ]),
        ],
        "psiv-bf-obs-neg",
    );
    let target = &record.targets[0];
    assert_eq!(target.damage, Some(15));
    assert_eq!(target.hp_after, -1);
    assert!(target.died);
}

#[test]
fn the_battle_stream_starts_at_the_priority_draw() {
    let fixture = build_hand_built_battle(None, false).unwrap();
    assert_eq!(fixture.rolls.rows[0].role, "priority");
    assert_eq!(fixture.rolls.rows[0].frame, 11);
    assert_eq!(
        fixture.rolls.columns,
        ["frame", "roll", "role", "target", "pass", "round", "action"]
    );
    let outside_frames: Vec<i64> = fixture.outside_rolls.rows.iter().map(|r| r.frame).collect();
    let outside_roles: Vec<&str> = fixture.outside_rolls.rows.iter().map(|r| r.role).collect();
    assert_eq!(outside_frames, vec![10]);
    assert_eq!(outside_roles, vec!["formation"]);
    assert_eq!(fixture.provenance.roll_column.agrees, 17);
    assert_eq!(fixture.provenance.roll_column.subtracts_low_word, 0);
    assert_eq!(fixture.provenance.roll_column.neither, 0);
    assert_eq!(fixture.provenance.battle_roll_count, 16);
    assert_eq!(fixture.provenance.outside_roll_count, 1);
    assert_eq!(fixture.provenance.roll_count, 17);
}

#[test]
fn the_start_state_is_the_frame_the_formation_was_written() {
    let fixture = build_hand_built_battle(None, false).unwrap();
    assert_eq!(fixture.provenance.start_frame, 11);
    assert_eq!(fixture.provenance.round_frames, vec![12]);
    assert_eq!(fixture.formation.enemies[0].id, 6);
    assert_eq!(fixture.formation.enemies[1].id, 7);
    assert_eq!(fixture.formation.enemies[0].hp, 25);
    assert_eq!(fixture.formation.priority, 0);
    assert_eq!(fixture.party[0].id, 1);
    assert_eq!(fixture.party[0].hp, 53);
}

#[test]
fn the_round_carries_its_order_commands_and_action() {
    let fixture = build_hand_built_battle(None, false).unwrap();
    let round = &fixture.rounds[0];
    assert_eq!(round.order, vec![1, 2]);
    assert_eq!(round.ordering, vec![20, 11]);
    assert_eq!(round.order_frame, 12);
    let cmds: Vec<&str> = round.commands.iter().map(|c| c.command.as_str()).collect();
    assert_eq!(cmds, vec!["attack", "attack"]);
    let action = &round.actions[0];
    assert_eq!(action.actor, 1);
    assert_eq!(action.hit_frame, Some(13));
    assert_eq!(action.roll_count, 2);
    let target_ids: Vec<u16> = action.targets.iter().map(|t| t.id).collect();
    assert_eq!(target_ids, vec![6]);
    assert_eq!(action.targets[0].damage, Some(12));
    assert_eq!(action.targets[0].hp_after, 13);
}

#[test]
fn a_trace_whose_roll_column_is_neither_derivation_is_rejected() {
    assert!(build_hand_built_battle(Some(0x1234), false).is_err());
}

#[test]
fn a_trace_with_the_pre_fix_low_word_column_is_rejected() {
    let err = build_hand_built_battle(None, true).unwrap_err();
    assert!(err.0.contains("f10 call 0"), "{}", err.0);
    assert!(err.0.contains("low-half subtraction"), "{}", err.0);
}

#[test]
fn a_log_with_a_hole_is_rejected() {
    let fields = base_map_fields();
    let log = load_log_via_disk(
        "psiv-bf-hole",
        &[
            RowBuilder::base().set("frame", 1),
            RowBuilder::base().set("frame", 3),
        ],
        &fields,
    );
    let err = build_fixture(
        &[trace_row(1, 0, 0x1000, 1, 0x21E8_17F3, 0)],
        &log,
        &fields_to_ram_map(&fields),
        1,
        3,
        default_meta(),
        0,
        None,
    )
    .unwrap_err();
    assert!(err.0.contains("missing"), "{}", err.0);
}

#[test]
fn a_single_frame_swing_reads_the_byte_where_the_flags_moved() {
    let fixture = build_swing(&[(13, 2, "01")]);
    let action = &fixture.rounds[0].actions[0];
    let target = &action.targets[0];
    assert_eq!(action.hit_frame, Some(13));
    assert_eq!(target.hit, "01");
    assert_eq!(hit_passes(&fixture), vec![1, 2]);
}

#[test]
fn a_swing_whose_passes_span_frames_reads_the_last_passs_byte() {
    let fixture = build_swing(&[(13, 1, "01"), (14, 1, "00"), (15, 1, "00")]);
    let action = &fixture.rounds[0].actions[0];
    let target = &action.targets[0];
    assert_eq!(action.hit_frame, Some(13));
    assert_eq!(target.hit, "00");
    assert_eq!(hit_passes(&fixture), vec![1, 2, 3]);
}

#[test]
fn a_swing_whose_last_pass_missed_resolves_nothing() {
    let fixture = build_swing(&[(13, 1, "00"), (14, 1, "FF")]);
    let action = &fixture.rounds[0].actions[0];
    assert_eq!(action.hit_frame, Some(13));
    assert_eq!(action.verdict_frame, 14);
    assert!(action.targets.is_empty());
    assert_eq!(hit_passes(&fixture), vec![1, 2]);
}

#[test]
fn compact_leaf_arrays_preserves_tracked_fixture_data_and_key_order() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let repo_root = manifest_dir.parent().unwrap().parent().unwrap();
    let fixture_path = join_rel(
        repo_root,
        "rust/psiv-core/src/battle/replay_fixtures/tape07_first_battle.json",
    );
    let original_text = fs::read_to_string(&fixture_path).unwrap();
    let original_json: serde_json::Value = serde_json::from_str(&original_text).unwrap();
    let expanded = serde_json::to_string_pretty(&original_json).unwrap();
    let recompacted = compact_leaf_arrays(&expanded);
    let reparsed: serde_json::Value = serde_json::from_str(&recompacted).unwrap();
    assert_eq!(reparsed, original_json);
    assert!(original_text.contains("\"trace_header\": [ \"# PSIV rolls"));

    // Verify our serializer preserves exact Python top-level key order.
    let synthetic = build_hand_built_battle(None, false).unwrap();
    let pretty = synthetic.to_json_pretty().unwrap();
    let pretty_keys: Vec<&str> = pretty
        .lines()
        .filter_map(|line| {
            line.strip_prefix(" \"")
                .and_then(|rest| rest.split_once("\":").map(|(k, _)| k))
        })
        .collect();
    assert_eq!(
        pretty_keys,
        vec![
            "format_version",
            "provenance",
            "formation",
            "party",
            "animation_hit_pass_ids",
            "rolls",
            "outside_rolls",
            "rounds",
            "outcome",
        ]
    );
    let minified = synthetic.to_json_minified().unwrap();
    assert_eq!(minified.lines().count(), 1);
    let v_pretty: serde_json::Value = serde_json::from_str(&pretty).unwrap();
    let v_min: serde_json::Value = serde_json::from_str(&minified).unwrap();
    assert_eq!(v_pretty, v_min);
}
