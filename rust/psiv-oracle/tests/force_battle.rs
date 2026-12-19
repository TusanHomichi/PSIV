//! Tests for the forced-battle capture harness (`psiv_oracle::force`).
//!
//! Direct port of the retired Python force-battle and durable-calibration
//! test suites, plus CLI binary tests.

mod force_support;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::process::Command;

use force_support::{
    BASE_TAPE, PackFixture, PanicOracleRunner, cartridge_seed, default_encounters, default_scout,
    empty_encounters, log_row, trace_row,
};
use psiv_oracle::checks::Row;
use psiv_oracle::force::{
    Draw, Durable, EnemySlotSummary, FieldLayout, FieldMeta, GROUPS, Selector, ability_uses,
    align_to_capture, battle_window, check_vehicle, choose_selector, classify, compose, emit_tape,
    enemy_slots, expand_tape, find_draw, hp_of, parse_formation, patch_specs, policy_steps,
    run_cli_with, tape_frames, trim_tape,
};
use psiv_oracle::host_binary::repo_root;
use psiv_oracle::paths::join_rel;
use psiv_oracle::tape::Step;

fn single_group(group: i64, ids: Vec<i64>) -> BTreeMap<i64, Vec<i64>> {
    let mut map = BTreeMap::new();
    map.insert(group, ids);
    map
}

// ---- TapeComposition (9 tests) ----

#[test]
fn repeat_block_expands_to_steps_in_order() {
    let steps = expand_tape("2 R\nrepeat 3\n4 C\n12 .\nend\n6 . done\n").unwrap();
    let pairs: Vec<(i64, &str)> = steps
        .iter()
        .map(|s| (s.frames, s.buttons.as_str()))
        .collect();
    assert_eq!(
        pairs,
        vec![
            (2, "R"),
            (4, "C"),
            (12, "."),
            (4, "C"),
            (12, "."),
            (4, "C"),
            (12, "."),
            (6, "."),
        ]
    );
    assert_eq!(steps.last().unwrap().mark, "done");
    assert_eq!(tape_frames(&steps), 2 + 3 * 16 + 6);
}

#[test]
fn unterminated_repeat_and_stray_end_are_rejected() {
    assert!(expand_tape("repeat 2\n4 C\n").is_err());
    assert!(expand_tape("4 C\nend\n").is_err());
}

#[test]
fn trimming_cuts_inside_step_and_keeps_frame_count() {
    let steps = expand_tape(BASE_TAPE).unwrap();
    let cut = trim_tape(&steps, 30);
    assert_eq!(tape_frames(&cut), 30);
    let tuples: Vec<(i64, &str, &str)> = cut
        .iter()
        .map(|s| (s.frames, s.buttons.as_str(), s.mark.as_str()))
        .collect();
    assert_eq!(tuples, vec![(20, "R", "walk"), (10, "R", "encounter")]);
    assert_eq!(tape_frames(&trim_tape(&steps, 41)), 41);
}

#[test]
fn emitting_merges_markless_runs_and_keeps_marks() {
    let text = emit_tape(
        &[
            Step::new(4, "C", ""),
            Step::new(12, ".", ""),
            Step::new(4, "C", ""),
            Step::new(12, ".", ""),
            Step::new(3, ".", "done"),
        ],
        "",
    );
    assert_eq!(text, "4 C\n12 .\n4 C\n12 .\n3 . done\n");
}

#[test]
fn attack_policy_is_tapes_07_and_09_press() {
    let steps = policy_steps("attack", 3).unwrap();
    let pairs: Vec<(i64, &str)> = steps
        .iter()
        .map(|s| (s.frames, s.buttons.as_str()))
        .collect();
    assert_eq!(
        pairs,
        vec![
            (4, "C"),
            (12, "."),
            (4, "C"),
            (12, "."),
            (4, "C"),
            (12, ".")
        ]
    );
}

#[test]
fn defend_policy_walks_right_to_defend_as_tape_14_does() {
    let steps = policy_steps("defend", 1).unwrap();
    let buttons: Vec<&str> = steps.iter().map(|s| s.buttons.as_str()).collect();
    assert_eq!(buttons.iter().filter(|&&b| b == "R").count(), 4);
    assert_eq!(buttons[0], "C");
    assert_eq!(&buttons[buttons.len() - 2..], &["C", "."]);
}

#[test]
fn unknown_policy_is_rejected() {
    assert!(policy_steps("sing", 1).is_err());
}

#[test]
fn composed_tape_keeps_prefix_delay_and_policy() {
    let steps = compose(&expand_tape(BASE_TAPE).unwrap(), 40, 5, 2, "attack").unwrap();
    let mut started = Vec::new();
    let mut frame = 1;
    for step in &steps {
        started.push((
            frame,
            step.frames,
            step.buttons.as_str(),
            step.mark.as_str(),
        ));
        frame += step.frames;
    }
    assert_eq!(started[0], (1, 20, "R", "walk"));
    assert_eq!(started[2], (41, 5, ".", "delay"));
    assert_eq!(started[3], (46, 4, "C", ""));
    assert_eq!(tape_frames(&steps), 40 + 5 + 2 * 16 + 600);
}

#[test]
fn delay_does_not_touch_frames_before_seam() {
    let base = expand_tape(BASE_TAPE).unwrap();
    let plain: Vec<(i64, String)> = trim_tape(&compose(&base, 40, 0, 1, "attack").unwrap(), 40)
        .into_iter()
        .map(|s| (s.frames, s.buttons))
        .collect();
    let delayed: Vec<(i64, String)> = trim_tape(&compose(&base, 40, 7, 1, "attack").unwrap(), 40)
        .into_iter()
        .map(|s| (s.frames, s.buttons))
        .collect();
    assert_eq!(plain, delayed);
}

// ---- Selectors (5 tests) ----

#[test]
fn formation_a_map_draws_is_forced_by_that_map() {
    let f = PackFixture::new("force-sel-map");
    let selector = choose_selector(&f.pack, 5, None).unwrap();
    assert_eq!((selector.kind.as_str(), selector.group), ("map", 0));
    assert_eq!(selector.cells, vec![("map_index".to_owned(), 7)]);
    assert_eq!(selector.restore, vec!["map_index".to_owned()]);
}

#[test]
fn grid_only_formation_is_forced_by_world_map_and_cell() {
    let f = PackFixture::new("force-sel-grid");
    let selector = choose_selector(&f.pack, 6, None).unwrap();
    assert_eq!((selector.kind.as_str(), selector.group), ("grid", 1));
    assert_eq!(
        selector.cells,
        vec![
            ("map_index".to_owned(), 0),
            ("c1_x_px".to_owned(), 3 * 64),
            ("c1_y_px".to_owned(), 0),
        ]
    );
    assert_eq!(
        selector.restore,
        vec![
            "map_index".to_owned(),
            "c1_x_px".to_owned(),
            "c1_y_px".to_owned(),
        ]
    );
}

#[test]
fn map_selector_wins_over_grid_for_same_formation() {
    let mut f = PackFixture::new("force-sel-priority");
    let mut groups = BTreeMap::new();
    groups.insert(0, vec![5; 32]);
    groups.insert(1, vec![5; 32]);
    let pack = f.pack_from(&groups, &default_encounters());
    assert_eq!(choose_selector(&pack, 5, None).unwrap().kind, "map");
}

#[test]
fn vehicle_group_is_last_resort_and_says_so() {
    let mut f = PackFixture::new("force-sel-veh");
    let mut ids = vec![5; 24];
    ids.extend(vec![6; 8]);
    let pack = f.pack_from(&single_group(8, ids), &empty_encounters());
    let selector = choose_selector(&pack, 5, None).unwrap();
    assert_eq!((selector.kind.as_str(), selector.group), ("vehicle", 8));
    assert_eq!(selector.cells[1], ("vehicle_index".to_owned(), 1));
    assert_eq!(selector.cells[2], ("mota_battle_bg_index".to_owned(), 0));
    assert!(!selector.restore.contains(&"vehicle_index".to_owned()));
}

#[test]
fn formation_in_no_reachable_group_names_the_groups() {
    let mut f = PackFixture::new("force-sel-unreach");
    let pack = f.pack_from(&single_group(3, vec![5; 32]), &empty_encounters());
    let err = choose_selector(&pack, 5, None).unwrap_err();
    assert!(err.0.contains("group(s) [3]"), "got: {err}");
}

// ---- VehicleChoice (8 tests) ----

fn sample_draw() -> Draw {
    Draw {
        frame: 48,
        hv: 0x293E,
        frame_count: 23931,
        seed_before: 0x6EA5_6A13,
        roll: 0x1805,
        index: 5,
        k: 25,
        rows_in_frame: 1,
    }
}

#[test]
fn motavia_table_defaults_to_land_rover() {
    let mut f = PackFixture::new("force-veh-mota");
    let pack = f.pack_from(&single_group(8, vec![5; 32]), &empty_encounters());
    let selector = choose_selector(&pack, 5, None).unwrap();
    assert_eq!(
        (selector.kind.as_str(), selector.group, selector.vehicle),
        ("vehicle", 8, 1)
    );
    assert_eq!(selector.vehicle_name(), "Land Rover");
    assert!(selector.cells.contains(&("vehicle_index".to_owned(), 1)));
    assert!(selector.label.contains("Land Rover"));
}

#[test]
fn dezolis_table_defaults_to_ice_digger() {
    let mut f = PackFixture::new("force-veh-dezo");
    let pack = f.pack_from(&single_group(13, vec![5; 32]), &empty_encounters());
    let selector = choose_selector(&pack, 5, None).unwrap();
    assert_eq!(selector.vehicle, 2);
    assert!(selector.cells.contains(&("map_index".to_owned(), 1)));
}

#[test]
fn requested_vehicle_is_the_one_patched() {
    let mut f = PackFixture::new("force-veh-patch");
    let pack = f.pack_from(&single_group(8, vec![5; 32]), &empty_encounters());
    let selector = choose_selector(&pack, 5, Some(2)).unwrap();
    assert_eq!(selector.vehicle, 2);
    assert_eq!(selector.cells[1], ("vehicle_index".to_owned(), 2));
    assert_eq!(selector.cells[2], ("mota_battle_bg_index".to_owned(), 0));
    assert!(!selector.restore.contains(&"vehicle_index".to_owned()));
    let scout = default_scout("BASE");
    let specs = patch_specs(
        &selector,
        scout.battle_first,
        &scout.cells,
        &f.layout,
        Some(&sample_draw()),
        Some(0),
    )
    .unwrap();
    assert_eq!(specs[1], "41:FFFFF43C:0002");
    let veh_specs: Vec<&String> = specs.iter().filter(|s| s.contains("FFFFF43C")).collect();
    assert_eq!(veh_specs, vec!["41:FFFFF43C:0002"]);
}

#[test]
fn hydrofoil_is_a_motavia_machine_too() {
    let mut f = PackFixture::new("force-veh-hydro");
    let pack = f.pack_from(&single_group(9, vec![5; 32]), &empty_encounters());
    let selector = choose_selector(&pack, 5, Some(3)).unwrap();
    assert_eq!(selector.vehicle, 3);
    assert!(
        selector
            .cells
            .contains(&("mota_battle_bg_index".to_owned(), 1))
    );
}

#[test]
fn value_without_vehicle_data_record_is_rejected() {
    let mut f = PackFixture::new("force-veh-bad");
    let pack = f.pack_from(&single_group(8, vec![5; 32]), &empty_encounters());
    for value in [0, 4, 5, 0x100] {
        let err = choose_selector(&pack, 5, Some(value)).unwrap_err();
        assert!(err.0.contains(&format!("--vehicle {value}")), "got: {err}");
        assert!(err.0.contains("VehicleData record"), "got: {err}");
    }
    assert!(check_vehicle(0).unwrap_err().0.contains("on-foot"));
    assert!(check_vehicle(4).unwrap_err().0.contains("no bounds check"));
}

#[test]
fn dezolis_table_refuses_motavia_machines() {
    let mut f = PackFixture::new("force-veh-dezo-refuse");
    let pack = f.pack_from(&single_group(13, vec![5; 32]), &empty_encounters());
    for value in [1, 3] {
        let err = choose_selector(&pack, 5, Some(value)).unwrap_err();
        assert!(err.0.contains(&format!("--vehicle {value}")), "got: {err}");
        assert!(err.0.contains("Dezolis"), "got: {err}");
        assert!(err.0.contains("Ice Digger"), "got: {err}");
    }
    assert_eq!(choose_selector(&pack, 5, Some(2)).unwrap().vehicle, 2);
    assert_eq!(choose_selector(&pack, 5, None).unwrap().vehicle, 2);
}

#[test]
fn formation_outside_vehicle_tables_has_no_vehicle() {
    let f = PackFixture::new("force-veh-outside");
    let err = choose_selector(&f.pack, 5, Some(2)).unwrap_err();
    assert!(err.0.contains("--vehicle 2"), "got: {err}");
    assert!(err.0.contains("vehicle-table formation"), "got: {err}");
    assert!(err.0.contains("[0, 2]"), "got: {err}");
}

#[test]
fn refused_vehicle_returns_exit_2() {
    let f = PackFixture::new("force-veh-exit2");
    let args: Vec<String> = [
        "--formation",
        "5",
        "--out",
        &f.dir.path().join("o").to_string_lossy(),
        "--data-dir",
        &f.pack_dir.to_string_lossy(),
        "--ram-map",
        &f.ram_map.to_string_lossy(),
        "--base-tape",
        &f.dir.path().join("missing.tape").to_string_lossy(),
        "--vehicle",
        "4",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    assert_eq!(run_cli_with(&args, &PanicOracleRunner), 2);
}

// ---- DrawAndPatches (7 tests) ----

fn probe_inputs(frame: i64, hv: u16, count: i64, seed: u32, roll: u16) -> (Vec<Row>, Vec<Row>) {
    let seed_s = format!("{seed:08X}");
    let count_s = count.to_string();
    let trace = vec![trace_row(frame, 0, hv, count, seed, roll)];
    let rows = vec![
        log_row(40, &[("game_mode", "0014")]),
        log_row(
            frame - 1,
            &[
                ("game_mode", "0014"),
                ("rng_seed", &seed_s),
                ("main_frame_count", &count_s),
            ],
        ),
    ];
    (trace, rows)
}

#[test]
fn draw_is_first_roll_after_battle_and_its_low_bits() {
    let (trace, rows) = probe_inputs(48, 0x293E, 23931, 0x6EA5_6A13, 0x1850);
    let draw = find_draw(&trace, &rows, 40).unwrap();
    assert_eq!(draw.frame, 48);
    assert_eq!(draw.index, 0x10);
    assert_eq!(draw.k, (0x293E + 23931) & 31);
    assert_eq!(draw.frame_before(), 47);
    assert_eq!(draw.rows_in_frame, 1);
}

#[test]
fn roll_before_battle_is_not_the_draw() {
    let (mut trace, rows) = probe_inputs(48, 0x293E, 23931, 0x6EA5_6A13, 0x1814);
    trace.insert(0, trace_row(30, 0, 0x1000, 5, 0x1122_3344, 0x0000));
    assert_eq!(find_draw(&trace, &rows, 40).unwrap().frame, 48);
}

#[test]
fn battle_with_no_roll_is_reported() {
    let (trace, rows) = probe_inputs(30, 0x293E, 23931, 0x6EA5_6A13, 0x1814);
    assert!(find_draw(&trace, &rows, 40).is_err());
}

#[test]
fn seed_that_forces_an_index_is_k_minus_index() {
    let (trace, rows) = probe_inputs(48, 0x293E, 23931, 0x6EA5_6A13, 0x1814);
    let draw = find_draw(&trace, &rows, 40).unwrap();
    for index in 0..32 {
        assert_eq!((draw.k - draw.seed_for(index)).rem_euclid(32), index);
        assert_eq!(cartridge_seed(draw.k, index), draw.seed_for(index));
    }
}

#[test]
fn map_selector_patches_cell_then_seed_then_write_back() {
    let f = PackFixture::new("force-patch-map");
    let (trace, rows) = probe_inputs(48, 0x293E, 23931, 0x6EA5_6A13, 0x1814);
    let draw = find_draw(&trace, &rows, 40).unwrap();
    let scout = default_scout("BASE");
    let sel = choose_selector(&f.pack, 5, None).unwrap();
    let specs = patch_specs(
        &sel,
        scout.battle_first,
        &scout.cells,
        &f.layout,
        Some(&draw),
        Some(5),
    )
    .unwrap();
    assert_eq!(
        specs,
        vec![
            "41:FFFFEC28:0007".to_owned(),
            format!(
                "{}:FFFFEF0C:{:04X}",
                draw.frame_before(),
                cartridge_seed(draw.k, 5)
            ),
            format!("{}:FFFFEC28:0015", draw.frame + 1),
        ]
    );
}

#[test]
fn grid_selector_patches_three_cells_and_writes_all_three_back() {
    let f = PackFixture::new("force-patch-grid");
    let (trace, rows) = probe_inputs(48, 0x293E, 23931, 0x6EA5_6A13, 0x1814);
    let draw = find_draw(&trace, &rows, 40).unwrap();
    let scout = default_scout("BASE");
    let sel = choose_selector(&f.pack, 6, None).unwrap();
    let specs = patch_specs(
        &sel,
        scout.battle_first,
        &scout.cells,
        &f.layout,
        Some(&draw),
        Some(1),
    )
    .unwrap();
    assert_eq!(
        &specs[..3],
        &["41:FFFFEC28:0000", "41:FFFFC030:00C0", "41:FFFFC034:0000"]
    );
    assert_eq!(specs.len(), 7);
    assert_eq!(specs[6], format!("{}:FFFFC034:00C8", draw.frame + 1));
    assert_eq!(
        specs[3],
        format!(
            "{}:FFFFEF0C:{:04X}",
            draw.frame_before(),
            cartridge_seed(draw.k, 1)
        )
    );
}

#[test]
fn value_too_wide_for_cell_is_rejected() {
    let f = PackFixture::new("force-patch-wide");
    let selector = Selector {
        group: 0,
        kind: "map".to_owned(),
        label: "test".to_owned(),
        cells: vec![("mota_battle_bg_index".to_owned(), 256)],
        restore: Vec::new(),
        vehicle: 0,
    };
    let scout = default_scout("BASE");
    assert!(
        patch_specs(
            &selector,
            scout.battle_first,
            &scout.cells,
            &f.layout,
            None,
            None
        )
        .is_err()
    );
}

// ---- LogReading (10 tests) ----

fn capture_rows(
    enemy_hp: (i64, i64),
    party_hp: (i64, i64, i64),
    vehicle_hp: i64,
    ended: bool,
) -> Vec<Row> {
    let e1 = enemy_hp.0.to_string();
    let e2 = enemy_hp.1.to_string();
    let ch = party_hp.0.to_string();
    let al = party_hp.1.to_string();
    let ha = party_hp.2.to_string();
    let vh = vehicle_hp.to_string();
    let mut rows = vec![
        log_row(40, &[("game_mode", "0010"), ("enemy_count", "0")]),
        log_row(
            48,
            &[
                ("game_mode", "0014"),
                ("enemy_count", "2"),
                ("e1_id", "10"),
                ("e1_hp", &e1),
                ("e1_maxhp", "25"),
                ("e2_id", "10"),
                ("e2_hp", &e2),
                ("e2_maxhp", "25"),
                ("chaz_hp", &ch),
                ("alys_hp", &al),
                ("hahn_hp", &ha),
                ("vehicle_fighter_hp", &vh),
            ],
        ),
        log_row(
            60,
            &[
                ("game_mode", "0014"),
                ("enemy_count", "2"),
                ("e1_id", "10"),
                ("e1_hp", &e1),
                ("e1_maxhp", "25"),
                ("e2_id", "10"),
                ("e2_hp", &e2),
                ("e2_maxhp", "25"),
                ("chaz_hp", &ch),
                ("alys_hp", &al),
                ("hahn_hp", &ha),
                ("vehicle_fighter_hp", &vh),
                ("battle_exp_total", "24"),
                ("battle_meseta_total", "6"),
            ],
        ),
    ];
    if ended {
        rows.push(log_row(
            70,
            &[
                ("game_mode", "000C"),
                ("enemy_count", "2"),
                ("e1_id", "10"),
                ("e1_hp", &e1),
                ("e1_maxhp", "25"),
                ("e2_id", "10"),
                ("e2_hp", &e2),
                ("e2_maxhp", "25"),
                ("chaz_hp", &ch),
                ("alys_hp", &al),
                ("hahn_hp", &ha),
                ("vehicle_fighter_hp", &vh),
                ("battle_exp_total", "24"),
                ("battle_meseta_total", "6"),
            ],
        ));
    }
    rows
}

#[test]
fn negative_hp_reads_as_cartridge_stores_it() {
    let mut r1 = Row::new();
    r1.insert("hp".to_owned(), "65485".to_owned());
    assert_eq!(hp_of(&r1, "hp").unwrap(), -51);
    let mut r2 = Row::new();
    r2.insert("hp".to_owned(), "53".to_owned());
    assert_eq!(hp_of(&r2, "hp").unwrap(), 53);
}

#[test]
fn every_enemy_out_is_victory() {
    let rows = capture_rows((65511, 65485), (10, 5, 3), 0, true);
    assert_eq!(classify(&rows, (40, 60), false).unwrap(), "victory");
}

#[test]
fn party_wipe_is_defeat() {
    let rows = capture_rows((25, 25), (0, 0, 0), 0, true);
    assert_eq!(classify(&rows, (40, 60), false).unwrap(), "defeat");
}

#[test]
fn five_member_wipe_needs_every_observed_member() {
    let mut rows = capture_rows((25, 25), (0, 0, 0), 0, true);
    for row in &mut rows {
        row.insert("party4_hp".to_owned(), "0".to_owned());
        row.insert("party5_hp".to_owned(), "37".to_owned());
    }
    assert_eq!(classify(&rows, (40, 60), false).unwrap(), "withdrawal");
    for row in &mut rows {
        row.insert("party5_hp".to_owned(), "65511".to_owned());
    }
    assert_eq!(classify(&rows, (40, 60), false).unwrap(), "defeat");
}

#[test]
fn wrecked_vehicle_is_defeat_even_with_party_untouched() {
    let rows = capture_rows((25, 25), (53, 25, 21), 0, true);
    assert_eq!(classify(&rows, (40, 60), true).unwrap(), "defeat");
    assert_eq!(classify(&rows, (40, 60), false).unwrap(), "withdrawal");
}

#[test]
fn second_encounter_is_not_part_of_battles_window() {
    let rows = vec![
        log_row(40, &[("game_mode", "0010")]),
        log_row(41, &[("game_mode", "0014")]),
        log_row(42, &[("game_mode", "0014")]),
        log_row(43, &[("game_mode", "000C")]),
        log_row(44, &[("game_mode", "000C")]),
        log_row(45, &[("game_mode", "0014")]),
        log_row(46, &[("game_mode", "0014")]),
    ];
    assert_eq!(battle_window(&rows), Some((40, 42)));
}

#[test]
fn battle_still_running_at_tape_end_is_unfinished() {
    let rows = capture_rows((25, 25), (53, 25, 21), 0, false);
    assert_eq!(classify(&rows, (40, 60), false).unwrap(), "unfinished");
}

#[test]
fn positive_cached_hp_wins_only_with_in_window_victory_declaration() {
    let mut rows = capture_rows((100, 100), (10, 5, 3), 0, true);
    for row in &mut rows {
        row.insert("battle_routine".to_owned(), "0000".to_owned());
    }
    let len = rows.len();
    rows[len - 2].insert("battle_routine".to_owned(), "0018".to_owned());
    assert_eq!(classify(&rows, (40, 60), false).unwrap(), "victory");
    rows[len - 2].insert("battle_routine".to_owned(), "0010".to_owned());
    assert_eq!(classify(&rows, (40, 60), false).unwrap(), "withdrawal");
    rows[len - 1].insert("battle_routine".to_owned(), "0018".to_owned());
    assert_eq!(classify(&rows, (40, 60), false).unwrap(), "withdrawal");
}

#[test]
fn ability_uses_are_nonzero_ids_from_draw_onward() {
    let rows = vec![
        log_row(
            40,
            &[
                ("e1_ability", "00"),
                ("e2_ability", "FC"),
                ("e3_ability", "00"),
                ("e4_ability", "00"),
            ],
        ),
        log_row(
            48,
            &[
                ("e1_ability", "00"),
                ("e2_ability", "02"),
                ("e3_ability", "00"),
                ("e4_ability", "00"),
            ],
        ),
        log_row(
            52,
            &[
                ("e1_ability", "00"),
                ("e2_ability", "02"),
                ("e3_ability", "00"),
                ("e4_ability", "00"),
            ],
        ),
        log_row(
            60,
            &[
                ("e1_ability", "37"),
                ("e2_ability", "02"),
                ("e3_ability", "00"),
                ("e4_ability", "00"),
            ],
        ),
    ];
    let mut expected = BTreeMap::new();
    expected.insert("e2=0x02".to_owned(), 48);
    expected.insert("e1=0x37".to_owned(), 60);
    assert_eq!(ability_uses(&rows, (40, 60), 48).unwrap(), expected);
}

#[test]
fn reported_enemies_are_slots_battle_built() {
    let rows = capture_rows((65511, 65485), (53, 25, 21), 0, true);
    assert_eq!(
        enemy_slots(&rows, (40, 60)).unwrap(),
        vec![
            EnemySlotSummary {
                slot: 1,
                id: 10,
                maxhp: 25
            },
            EnemySlotSummary {
                slot: 2,
                id: 10,
                maxhp: 25
            },
        ]
    );
}

// ---- Arguments (6 tests) ----

fn base_argv(f: &PackFixture, extra: &[&str]) -> Vec<String> {
    let mut args = vec![
        "--formation".to_owned(),
        "5".to_owned(),
        "--out".to_owned(),
        f.dir.path().join("o").to_string_lossy().into_owned(),
        "--base-tape".to_owned(),
        f.dir
            .path()
            .join("missing.tape")
            .to_string_lossy()
            .into_owned(),
        "--data-dir".to_owned(),
        f.data.to_string_lossy().into_owned(),
        "--ram-map".to_owned(),
        f.ram_map.to_string_lossy().into_owned(),
    ];
    args.extend(extra.iter().map(|&s| s.to_owned()));
    args
}

#[test]
fn unknown_formation_id_is_rejected_with_range() {
    let f = PackFixture::new("force-arg-unknown");
    assert_eq!(
        run_cli_with(&base_argv(&f, &["--formation", "0x7F"]), &PanicOracleRunner),
        2
    );
}

#[test]
fn formation_not_a_number_is_rejected() {
    let f = PackFixture::new("force-arg-nan");
    assert_eq!(
        run_cli_with(&base_argv(&f, &["--formation", "five"]), &PanicOracleRunner),
        2
    );
}

#[test]
fn negative_delay_or_no_repeats_is_rejected() {
    let f = PackFixture::new("force-arg-bounds");
    assert_eq!(
        run_cli_with(&base_argv(&f, &["--delay", "-1"]), &PanicOracleRunner),
        2
    );
    assert_eq!(
        run_cli_with(&base_argv(&f, &["--repeats", "0"]), &PanicOracleRunner),
        2
    );
}

#[test]
fn missing_base_tape_is_rejected() {
    let f = PackFixture::new("force-arg-notape");
    assert_eq!(run_cli_with(&base_argv(&f, &[]), &PanicOracleRunner), 2);
}

#[test]
fn unknown_policy_is_rejected_by_parser() {
    let f = PackFixture::new("force-arg-policy");
    assert_eq!(
        run_cli_with(&base_argv(&f, &["--policy", "sing"]), &PanicOracleRunner),
        2
    );
}

#[test]
fn parse_formation_takes_decimal_and_hex() {
    let f = PackFixture::new("force-arg-parse");
    assert_eq!(parse_formation("5", &f.pack).unwrap(), 5);
    assert_eq!(parse_formation("0x5", &f.pack).unwrap(), 5);
}

// ---- CaptureGroups (2 tests) ----

#[test]
fn every_capture_logs_command_cells() {
    assert!(GROUPS.split(',').any(|g| g == "bcmd"));
}

#[test]
fn every_group_a_capture_logs_is_in_ram_map() {
    let path = join_rel(&repo_root(), "oracle/ram_map.json");
    let text = fs::read_to_string(&path).unwrap();
    let doc: serde_json::Value = serde_json::from_str(&text).unwrap();
    let known: BTreeSet<&str> = doc["fields"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|f| f.get("group").and_then(serde_json::Value::as_str))
        .collect();
    let unknown: Vec<&str> = GROUPS.split(',').filter(|g| !known.contains(g)).collect();
    assert!(unknown.is_empty(), "unknown groups: {unknown:?}");
}

// ---- DurableCalibrationTests (from retired durable-calibration suite, 2 tests) ----

#[test]
fn alignment_moves_only_hp_cells_and_updates_report_frame() {
    let mut layout = FieldLayout::new();
    layout.insert(
        "hp".to_owned(),
        FieldMeta {
            name: "hp".to_owned(),
            addr: "FFFF1000".to_owned(),
            size: 2,
            group: String::new(),
            hex: false,
        },
    );
    layout.insert(
        "maxhp".to_owned(),
        FieldMeta {
            name: "maxhp".to_owned(),
            addr: "FFFF1002".to_owned(),
            size: 2,
            group: String::new(),
            hex: false,
        },
    );
    let mut durable = Durable {
        hp: 999,
        frame: 22,
        cells: vec!["hp".to_owned(), "maxhp".to_owned()],
        skipped: Vec::new(),
        first_frame: None,
    };
    let mut original = vec!["19:FFFFEF0C:001C".to_owned(), "21:FFFFEC28:0015".to_owned()];
    original.extend(durable.specs(&layout).unwrap());
    let corrected = align_to_capture(&mut durable, &original, &layout, 21).unwrap();
    assert_eq!(&corrected[..2], &original[..2]);
    assert_eq!(&corrected[2..], &["21:FFFF1000:03E7", "21:FFFF1002:03E7"]);
    assert_eq!(durable.report().frame, 21);
    assert_ne!(corrected, original);
}

#[test]
fn incomplete_patch_list_cannot_be_silently_calibrated() {
    let mut layout = FieldLayout::new();
    layout.insert(
        "hp".to_owned(),
        FieldMeta {
            name: "hp".to_owned(),
            addr: "FFFF1000".to_owned(),
            size: 2,
            group: String::new(),
            hex: false,
        },
    );
    let mut durable = Durable {
        hp: 999,
        frame: 22,
        cells: vec!["hp".to_owned()],
        skipped: Vec::new(),
        first_frame: None,
    };
    let err = align_to_capture(&mut durable, &[], &layout, 21).unwrap_err();
    assert!(err.0.contains("every planned HP cell"), "got: {err}");
}

// ---- CLI binary smoke tests ----

#[test]
fn cli_help_exits_zero_and_mentions_flags() {
    let bin = env!("CARGO_BIN_EXE_psiv-oracle");
    let output = Command::new(bin)
        .args(["force", "--help"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    for flag in [
        "--formation",
        "--event",
        "--out",
        "--policy",
        "--party-script",
        "--prepare-script",
        "--runtime-pack",
        "--ram-patch",
        "--delay",
        "--repeats",
        "--max-rounds",
        "--durable",
        "--vehicle",
        "--base-tape",
        "--data-dir",
        "--ram-map",
        "--require-ability",
        "--scout",
        "--refresh-scout",
        "--dry-run",
    ] {
        assert!(stdout.contains(flag), "help missing {flag}");
    }
}

#[test]
fn cli_rejects_missing_or_both_selectors_with_exit_2() {
    let bin = env!("CARGO_BIN_EXE_psiv-oracle");
    let out1 = Command::new(bin)
        .args(["force", "--out", "unused"])
        .output()
        .unwrap();
    assert_eq!(out1.status.code(), Some(2));
    let out2 = Command::new(bin)
        .args([
            "force",
            "--formation",
            "5",
            "--event",
            "8",
            "--out",
            "unused",
        ])
        .output()
        .unwrap();
    assert_eq!(out2.status.code(), Some(2));
}

#[test]
fn cli_dry_run_exits_zero_with_cached_scout() {
    let f = force_support::WholeRunFixture::new("force-cli-dry");
    f.write_scout_cache();
    let bin = env!("CARGO_BIN_EXE_psiv-oracle");
    let mut args = vec!["force".to_owned()];
    args.extend(f.argv(&["--dry-run"]));
    let output = Command::new(bin).args(&args).output().unwrap();
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let patches = fs::read_to_string(f.out.join("forced_05_attack.patches.txt")).unwrap();
    assert!(patches.contains("41:FFFFEC28:0007"));
    assert!(!patches.contains("FFFFEF0C"));
}
