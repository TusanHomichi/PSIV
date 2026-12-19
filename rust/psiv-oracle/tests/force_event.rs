//! Tests for `psiv-oracle force --event N` (boss formations forced without a draw).
//!
//! Direct port of the retired Python force-event test suite.

mod force_support;

use std::collections::BTreeMap;
use std::fs;

use force_support::{
    FakeOracle, FakeOracleConfig, PanicOracleRunner, WholeRunFixture, default_encounters,
    default_groups, write_pack,
};
use psiv_oracle::force::{
    EVENT_BASE, Pack, describe, event_selector, parse_event, parse_formation, patch_specs,
    run_cli_with,
};
use serde_json::json;

const EVENT_CELL: &str = "FFFFECFC";

fn event_fixture(label: &str) -> WholeRunFixture {
    let mut f = WholeRunFixture::new(label);
    let boss = json!({
        "event_battle_index": 8,
        "enemies": [{"slot": 1, "enemy_id": 10}, {"slot": 2, "enemy_id": 10}],
    });
    write_pack(
        &f.pack_fixture.data,
        &default_groups(),
        &default_encounters(),
        &[boss],
    );
    f.pack_fixture.pack = Pack::load(&f.pack_fixture.data).unwrap();
    f
}

fn event_argv(f: &WholeRunFixture, extra: &[&str]) -> Vec<String> {
    let mut args = vec![
        "--event".to_owned(),
        "8".to_owned(),
        "--out".to_owned(),
        f.out.to_string_lossy().into_owned(),
        "--base-tape".to_owned(),
        f.tape.to_string_lossy().into_owned(),
        "--data-dir".to_owned(),
        f.pack_fixture.data.to_string_lossy().into_owned(),
        "--ram-map".to_owned(),
        f.pack_fixture.ram_map.to_string_lossy().into_owned(),
        "--scout".to_owned(),
        f.scout.to_string_lossy().into_owned(),
    ];
    args.extend(extra.iter().map(|&s| s.to_owned()));
    args
}

// ---- EventNumbering (3 tests) ----

#[test]
fn boss_formation_is_numbered_apart_from_regular_ones() {
    let f = event_fixture("force-ev-num");
    let ids = f.pack_fixture.pack.formation_ids();
    assert!(ids.contains(&(EVENT_BASE + 8)));
    assert_eq!(
        parse_event("8", &f.pack_fixture.pack).unwrap(),
        EVENT_BASE + 8
    );
    assert_eq!(
        parse_event("0x8", &f.pack_fixture.pack).unwrap(),
        EVENT_BASE + 8
    );
    let enemy_ids: Vec<i64> = f
        .pack_fixture
        .pack
        .enemies_of(EVENT_BASE + 8)
        .into_iter()
        .map(|e| e.id)
        .collect();
    assert_eq!(enemy_ids, vec![10, 10]);
}

#[test]
fn two_flags_do_not_reach_into_each_others_numbering() {
    let f = event_fixture("force-ev-ns");
    assert!(parse_event("5", &f.pack_fixture.pack).is_err());
    assert!(parse_formation(&(EVENT_BASE + 8).to_string(), &f.pack_fixture.pack).is_err());
    assert_eq!(parse_formation("5", &f.pack_fixture.pack).unwrap(), 5);
    assert!(parse_event("eight", &f.pack_fixture.pack).is_err());
}

#[test]
fn description_names_event_battle() {
    let f = event_fixture("force-ev-desc");
    let text = describe(&f.pack_fixture.pack, EVENT_BASE + 8);
    assert!(text.contains("event battle 8"), "got: {text}");
    assert!(!text.contains("formation 4104"), "got: {text}");
}

// ---- EventSelector (2 tests) ----

#[test]
fn selector_writes_one_event_cell_and_restores_nothing() {
    let selector = event_selector(8);
    assert_eq!(selector.kind, "event");
    assert_eq!(selector.cells, vec![("event_battle_index".to_owned(), 8)]);
    assert!(selector.restore.is_empty());
}

#[test]
fn cell_has_layout_entry_even_without_log_column() {
    let f = event_fixture("force-ev-cell");
    let field = &f.pack_fixture.layout["event_battle_index"];
    assert_eq!(field.addr, EVENT_CELL);
    assert_eq!(field.size, 1);
    let specs = patch_specs(
        &event_selector(8),
        40,
        &BTreeMap::new(),
        &f.pack_fixture.layout,
        None,
        None,
    )
    .unwrap();
    assert_eq!(specs, vec![format!("41:{EVENT_CELL}:08")]);
    assert!(
        patch_specs(
            &event_selector(256),
            40,
            &BTreeMap::new(),
            &f.pack_fixture.layout,
            None,
            None,
        )
        .is_err()
    );
}

// ---- EventCommandLine (3 tests) ----

#[test]
fn exactly_one_of_two_selectors_is_required() {
    let f = event_fixture("force-ev-excl");
    let out_s = f.out.to_string_lossy().into_owned();
    assert_eq!(
        run_cli_with(&["--out".to_owned(), out_s.clone()], &PanicOracleRunner),
        2
    );
    assert_eq!(
        run_cli_with(
            &[
                "--out".to_owned(),
                out_s,
                "--formation".to_owned(),
                "5".to_owned(),
                "--event".to_owned(),
                "8".to_owned(),
            ],
            &PanicOracleRunner,
        ),
        2
    );
}

#[test]
fn dry_run_writes_only_event_cell() {
    let f = event_fixture("force-ev-dry");
    f.write_scout_cache();
    assert_eq!(
        run_cli_with(&event_argv(&f, &["--dry-run"]), &PanicOracleRunner),
        0
    );
    let patches = fs::read_to_string(f.out.join("forced_event08_attack.patches.txt")).unwrap();
    assert!(patches.contains(&format!("41:{EVENT_CELL}:08")));
    assert!(!patches.contains("FFFFEF0C"));
    assert!(!patches.contains("FFFFEC28"));
}

#[test]
fn unknown_event_battle_is_usage_error() {
    let f = event_fixture("force-ev-unknown");
    f.write_scout_cache();
    let mut argv = event_argv(&f, &["--dry-run"]);
    argv[1] = "99".to_owned();
    assert_eq!(run_cli_with(&argv, &PanicOracleRunner), 2);
}

// ---- EventRun (3 tests) ----

#[test]
fn whole_flow_forces_boss_formation_and_reports_it() {
    let f = event_fixture("force-ev-run");
    f.write_scout_cache();
    let oracle = FakeOracle::new(FakeOracleConfig::default());
    assert_eq!(run_cli_with(&event_argv(&f, &[]), &oracle), 0);
    let report = f.read_report();
    assert_eq!(report["formation"], EVENT_BASE + 8);
    assert_eq!(report["event_battle"], 8);
    assert_eq!(report["selector"]["kind"], "event");
    assert_eq!(report["patches"], json!([format!("41:{EVENT_CELL}:08")]));
    assert_eq!(report["outcome"], "victory");
    assert_eq!(report["log_sha256"], report["rerun_log_sha256"]);
    for call in oracle.recorded() {
        assert_eq!(call.patches, vec![format!("41:{EVENT_CELL}:08")]);
    }
}

#[test]
fn probe_that_built_another_formation_is_refused() {
    let f = event_fixture("force-ev-mismatch");
    f.write_scout_cache();
    let oracle = FakeOracle::new(FakeOracleConfig {
        probe_ids: ("99", "10"),
        ..FakeOracleConfig::default()
    });
    assert_eq!(run_cli_with(&event_argv(&f, &[]), &oracle), 2);
}

#[test]
fn regular_encounter_report_has_no_event_battle() {
    let f = event_fixture("force-ev-regular");
    f.write_scout_cache();
    let oracle = FakeOracle::new(FakeOracleConfig::default());
    assert_eq!(run_cli_with(&f.argv(&[]), &oracle), 0);
    assert!(f.read_report()["event_battle"].is_null());
}
