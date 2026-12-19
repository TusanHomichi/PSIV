//! End-to-end tests for `psiv_oracle::force` with an injectable fake oracle.
//!
//! Direct port of the retired Python force-battle whole-run test suite.

mod force_support;

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use force_support::{
    BASE_TAPE, ENEMIES_LOADED, FakeOracle, FakeOracleConfig, PanicOracleRunner, WholeRunFixture,
    cartridge_seed, empty_encounters,
};
use psiv_oracle::force::{
    TAIL_FRAMES, expand_tape, read_text_lf, run_cli_with, scout_with, tape_frames,
};
use serde_json::json;

fn vehicle_fixture(label: &str) -> WholeRunFixture {
    let mut f = WholeRunFixture::new(label);
    let mut groups = BTreeMap::new();
    groups.insert(8, vec![5; 32]);
    f.pack_fixture.pack_from(&groups, &empty_encounters());
    f
}

// ---- WholeRun (7 tests) ----

#[test]
fn formation_is_forced_to_entry_seed_patch_names() {
    let f = WholeRunFixture::new("force-run-basic");
    f.write_scout_cache();
    let oracle = FakeOracle::new(FakeOracleConfig::default());
    assert_eq!(run_cli_with(&f.argv(&[]), &oracle), 0);
    let report = f.read_report();
    assert_eq!(report["formation"], 5);
    assert_eq!(report["selector"]["group"], 0);
    assert_eq!(report["selector"]["entry"], 0);
    assert_eq!(report["selector"]["kind"], "map");
    assert_eq!(report["draw"]["index_before"], 5);
    assert_eq!(report["draw"]["index_forced"], 0);
    let k = (0x293E_i64 + 23931) & 31;
    assert_eq!(report["draw"]["k"], k);
    let seed_hex = report["patches"][1]
        .as_str()
        .unwrap()
        .split(':')
        .nth(2)
        .unwrap();
    let seed = i64::from_str_radix(seed_hex, 16).unwrap();
    assert_eq!(seed, cartridge_seed(k, 0));
    assert_eq!(report["patches"][0], "41:FFFFEC28:0007");
    assert_eq!(report["patches"][2], "49:FFFFEC28:0015");
    assert_eq!(report["battle_first"], 40);
    assert_eq!(report["battle_last"], 60);
    assert_eq!(report["start_frame"], ENEMIES_LOADED);
    assert_eq!(report["outcome"], "victory");
    assert_eq!(report["abilities"], json!({"e2=0x02": 52, "e1=0x02": 60}));
    assert_eq!(report["rewards"], json!({"experience": 48, "meseta": 12}));
    assert_eq!(report["log_sha256"], report["rerun_log_sha256"]);
    assert_eq!(report["rng_trace_check"], "passed");
    assert_eq!(report["require_ability_met"], true);
    assert_eq!(report["max_rounds"], 0);
    assert_eq!(report["truncated"], false);
    assert!(report["cut_frame"].is_null());
    assert!(report["durable"].is_null());
    assert_eq!(report["rounds_captured"], 2);
}

#[test]
fn capture_and_rerun_take_same_tape_and_patches() {
    let f = WholeRunFixture::new("force-run-verify");
    f.write_scout_cache();
    let oracle = FakeOracle::new(FakeOracleConfig::default());
    assert_eq!(run_cli_with(&f.argv(&[]), &oracle), 0);
    let calls = oracle.recorded();
    let find = |name: &str| calls.iter().find(|c| c.dir == name).unwrap();
    assert_eq!(find("capture").patches, find("verify").patches);
    assert_eq!(find("capture").tape, find("verify").tape);
    assert_eq!(find("probe").patches, &find("capture").patches[..1]);
    assert!(find("probe").tape.len() <= 400);
}

#[test]
fn trimmed_capture_is_tape_report_names() {
    let f = WholeRunFixture::new("force-run-trim");
    f.write_scout_cache();
    let oracle = FakeOracle::new(FakeOracleConfig::default());
    assert_eq!(run_cli_with(&f.argv(&[]), &oracle), 0);
    let report = f.read_report();
    let tape_path = report["tape"].as_str().unwrap();
    assert!(tape_path.ends_with("forced_05_attack.tape"));
    assert_eq!(report["tape_frames"], 60 + TAIL_FRAMES);
    let text = read_text_lf(Path::new(tape_path)).unwrap();
    let steps = expand_tape(&text).unwrap();
    assert_eq!(tape_frames(&steps), report["tape_frames"].as_i64().unwrap());
    let marks: Vec<&str> = steps
        .iter()
        .filter(|s| !s.mark.is_empty())
        .map(|s| s.mark.as_str())
        .collect();
    assert_eq!(marks, vec!["walk", "encounter"]);
    assert_eq!(steps[2].buttons, "C");
}

#[test]
fn ability_that_never_fires_fails_run() {
    let f = WholeRunFixture::new("force-run-reqab");
    f.write_scout_cache();
    let oracle = FakeOracle::new(FakeOracleConfig::default());
    assert_eq!(
        run_cli_with(&f.argv(&["--require-ability", "0x37"]), &oracle),
        1
    );
    let report = f.read_report();
    assert_eq!(report["require_ability"], json!(["0x37"]));
    assert_eq!(report["require_ability_met"], false);
    assert_eq!(report["abilities"], json!({"e2=0x02": 52, "e1=0x02": 60}));
}

#[test]
fn probe_group_table_mismatch_is_rejected() {
    let f = WholeRunFixture::new("force-run-mismatch");
    f.write_scout_cache();
    let oracle = FakeOracle::new(FakeOracleConfig {
        probe_ids: ("99", "10"),
        ..FakeOracleConfig::default()
    });
    assert_eq!(run_cli_with(&f.argv(&[]), &oracle), 2);
}

#[test]
fn dry_run_writes_tape_and_selector_patches_only() {
    let f = WholeRunFixture::new("force-run-dry");
    f.write_scout_cache();
    assert_eq!(run_cli_with(&f.argv(&["--dry-run"]), &PanicOracleRunner), 0);
    let tape = fs::read_to_string(f.out.join("forced_05_attack.full.tape")).unwrap();
    assert!(tape.contains("20 R walk"));
    assert!(tape.contains("4 C"));
    let patches = fs::read_to_string(f.out.join("forced_05_attack.patches.txt")).unwrap();
    assert!(patches.contains("41:FFFFEC28:0007"));
    assert!(!patches.contains("FFFFEF0C"));
}

#[test]
fn scout_cache_is_reused_rather_than_rerun() {
    let f = WholeRunFixture::new("force-run-scout-cache");
    f.write_scout_cache();
    let facts = scout_with(
        &f.tape,
        BASE_TAPE,
        &f.out,
        &f.scout,
        Path::new("unused.tsv"),
        false,
        true,
        &f.pack_fixture.layout,
        &PanicOracleRunner,
    )
    .unwrap();
    assert_eq!(facts.battle_first, 40);
}

// ---- WholeDurableRun (3 tests) ----

#[test]
fn every_living_member_is_patched_at_start_state_frame() {
    let f = WholeRunFixture::new("force-run-durable");
    f.write_scout_cache();
    let oracle = FakeOracle::new(FakeOracleConfig {
        party_all_999: true,
        ..FakeOracleConfig::default()
    });
    assert_eq!(
        run_cli_with(&f.argv(&["--durable", "--repeats", "20"]), &oracle),
        0
    );
    let report = f.read_report();
    let durable = &report["durable"];
    assert_eq!(durable["hp"], 999);
    assert_eq!(durable["frame"], 48);
    assert_eq!(
        durable["cells"],
        json!([
            "alys_hp",
            "alys_maxhp",
            "chaz_hp",
            "chaz_maxhp",
            "hahn_hp",
            "hahn_maxhp"
        ])
    );
    assert_eq!(durable["skipped"], json!([]));
    let patches = report["patches"].as_array().unwrap();
    let tail: Vec<&str> = patches[patches.len() - 6..]
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert_eq!(
        tail,
        vec![
            "48:FFFFF58E:03E7",
            "48:FFFFF590:03E7",
            "48:FFFFF50E:03E7",
            "48:FFFFF510:03E7",
            "48:FFFFF60E:03E7",
            "48:FFFFF610:03E7",
        ]
    );
    assert!(
        oracle
            .recorded()
            .iter()
            .any(|c| c.dir == "preview-calibrated")
    );
    let patch_text = fs::read_to_string(f.out.join("forced_05_attack.patches.txt")).unwrap();
    assert!(patch_text.contains("durable party patch, 999 HP"));
}

#[test]
fn member_left_down_is_not_revived() {
    let f = WholeRunFixture::new("force-run-durable-skip");
    f.write_scout_cache();
    let oracle = FakeOracle::new(FakeOracleConfig {
        probe_party: ("53", "25", "0"),
        party_all_999: true,
        ..FakeOracleConfig::default()
    });
    assert_eq!(
        run_cli_with(&f.argv(&["--durable", "--repeats", "20"]), &oracle),
        0
    );
    let report = f.read_report();
    let durable = &report["durable"];
    assert_eq!(durable["skipped"], json!(["hahn"]));
    let cells = durable["cells"].as_array().unwrap();
    assert_eq!(cells.len(), 4);
    assert!(!cells.iter().any(|v| v == "hahn_hp"));
}

#[test]
fn capture_whose_start_state_is_not_patched_is_refused() {
    let f = WholeRunFixture::new("force-run-durable-fail");
    f.write_scout_cache();
    let oracle = FakeOracle::new(FakeOracleConfig::default());
    assert_eq!(
        run_cli_with(&f.argv(&["--durable", "--repeats", "20"]), &oracle),
        2
    );
}

// ---- WholeCappedRun (5 tests) ----

#[test]
fn tape_stops_where_round_three_is_drawn_up() {
    let f = WholeRunFixture::new("force-run-cap");
    f.write_scout_cache();
    let oracle = FakeOracle::new(FakeOracleConfig {
        ended: false,
        rounds: 3,
        ..FakeOracleConfig::default()
    });
    assert_eq!(run_cli_with(&f.argv(&["--max-rounds", "2"]), &oracle), 0);
    let report = f.read_report();
    assert_eq!(report["outcome"], "truncated");
    assert_eq!(report["truncated"], true);
    assert_eq!(report["rounds_captured"], 2);
    assert_eq!(report["cut_frame"], 65);
    assert_eq!(report["tape_frames"], 66);
    assert_eq!(report["battle_last"], 66);
    let text = read_text_lf(Path::new(report["tape"].as_str().unwrap())).unwrap();
    assert_eq!(tape_frames(&expand_tape(&text).unwrap()), 66);
}

#[test]
fn battle_ending_inside_cap_is_captured_whole() {
    let f = WholeRunFixture::new("force-run-cap-short");
    f.write_scout_cache();
    let oracle = FakeOracle::new(FakeOracleConfig {
        rounds: 2,
        ..FakeOracleConfig::default()
    });
    assert_eq!(run_cli_with(&f.argv(&["--max-rounds", "5"]), &oracle), 0);
    let report = f.read_report();
    assert_eq!(report["outcome"], "victory");
    assert_eq!(report["truncated"], false);
    assert!(report["cut_frame"].is_null());
    assert_eq!(report["rounds_captured"], 2);
    assert_eq!(report["battle_first"], 40);
    assert_eq!(report["battle_last"], 60);
}

#[test]
fn battle_outlasting_cap_is_capped_anyway() {
    let f = WholeRunFixture::new("force-run-cap-long");
    f.write_scout_cache();
    let oracle = FakeOracle::new(FakeOracleConfig {
        ended: true,
        rounds: 3,
        ended_at: Some(70),
        ..FakeOracleConfig::default()
    });
    assert_eq!(run_cli_with(&f.argv(&["--max-rounds", "2"]), &oracle), 0);
    let report = f.read_report();
    assert_eq!(report["outcome"], "truncated");
    assert_eq!(report["rounds_captured"], 2);
    assert_eq!(report["cut_frame"], 65);
    assert_eq!(report["tape_frames"], 66);
}

#[test]
fn cap_tape_never_reaches_is_refused() {
    let f = WholeRunFixture::new("force-run-cap-unreached");
    f.write_scout_cache();
    let oracle = FakeOracle::new(FakeOracleConfig {
        ended: false,
        rounds: 1,
        ..FakeOracleConfig::default()
    });
    assert_eq!(run_cli_with(&f.argv(&["--max-rounds", "5"]), &oracle), 2);
}

#[test]
fn negative_cap_is_rejected() {
    let f = WholeRunFixture::new("force-run-cap-neg");
    f.write_scout_cache();
    assert_eq!(
        run_cli_with(&f.argv(&["--max-rounds", "-1"]), &PanicOracleRunner),
        2
    );
}

// ---- WholeVehicleRun (2 tests) ----

#[test]
fn report_names_vehicle_capture_was_told_to_use() {
    let f = vehicle_fixture("force-run-veh");
    f.write_scout_cache();
    let oracle = FakeOracle::new(FakeOracleConfig::default());
    assert_eq!(run_cli_with(&f.argv(&["--vehicle", "2"]), &oracle), 0);
    let report = f.read_report();
    assert_eq!(report["selector"]["kind"], "vehicle");
    assert_eq!(report["selector"]["group"], 8);
    assert_eq!(report["selector"]["cells"][1], json!(["vehicle_index", 2]));
    assert_eq!(
        report["vehicle"],
        json!({
            "index": 2,
            "name": "Ice Digger",
            "table": 8,
            "fighter_hp_at_end": report["vehicle_fighter_hp"],
        })
    );
    assert!(
        report["tape"]
            .as_str()
            .unwrap()
            .ends_with("forced_05_attack_v2.tape")
    );
    assert_eq!(report["patches"][1], "41:FFFFF43C:0002");
    assert!(
        !report["patches"]
            .as_array()
            .unwrap()
            .last()
            .unwrap()
            .as_str()
            .unwrap()
            .contains("FFFFF43C")
    );
}

#[test]
fn without_vehicle_flag_table_default_is_used() {
    let f = vehicle_fixture("force-run-veh-default");
    f.write_scout_cache();
    let oracle = FakeOracle::new(FakeOracleConfig::default());
    assert_eq!(run_cli_with(&f.argv(&[]), &oracle), 0);
    let report = f.read_report();
    assert_eq!(report["vehicle"]["index"], 1);
    assert_eq!(report["selector"]["cells"][1], json!(["vehicle_index", 1]));
    assert!(
        report["tape"]
            .as_str()
            .unwrap()
            .ends_with("forced_05_attack.tape")
    );
}

// ---- WholeVehicleDurableRun (2 tests) ----

#[test]
fn vehicle_battle_patches_vehicle_fighters_own_cells() {
    let f = vehicle_fixture("force-run-veh-durable");
    f.write_scout_cache();
    let oracle = FakeOracle::new(FakeOracleConfig {
        probe_vehicle_hp: "740",
        vehicle_hp: "999",
        ..FakeOracleConfig::default()
    });
    assert_eq!(
        run_cli_with(&f.argv(&["--durable", "--repeats", "20"]), &oracle),
        0
    );
    let report = f.read_report();
    assert_eq!(
        report["durable"]["cells"],
        json!(["vehicle_fighter_hp", "vehicle_fighter_max_hp"])
    );
    assert_eq!(report["vehicle"]["index"], 1);
    assert_eq!(report["vehicle_fighter_hp"], 999);
}

#[test]
fn wrecked_vehicle_is_left_alone() {
    let f = vehicle_fixture("force-run-veh-wrecked");
    f.write_scout_cache();
    let oracle = FakeOracle::new(FakeOracleConfig {
        probe_vehicle_hp: "0",
        ..FakeOracleConfig::default()
    });
    assert_eq!(
        run_cli_with(&f.argv(&["--durable", "--repeats", "20"]), &oracle),
        0
    );
    let report = f.read_report();
    assert_eq!(report["durable"]["cells"], json!([]));
    assert_eq!(report["durable"]["skipped"], json!(["vehicle"]));
}
