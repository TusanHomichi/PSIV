//! Motavia sweep planner, batch runner, reextract, CLI, and manifest dump tests.

#[path = "sweep_support/mod.rs"]
mod support;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, Mutex};

use psiv_oracle::force::Pack;
use psiv_oracle::host_binary::repo_root;
use psiv_oracle::paths::join_rel;
use psiv_oracle::sweep::forced_cases::CommandRunner;
use psiv_oracle::sweep::jobs::{self, Options};
use psiv_oracle::sweep::manifest;
use psiv_oracle::sweep::plan::{list_formations, write_list};
use psiv_oracle::sweep::reextract;
use psiv_oracle::sweep::{Sweep, cli, record_path};
use serde_json::{Value, json};

fn mini_groups() -> Vec<(i64, Vec<i64>)> {
    (0..11)
        .map(|g| {
            let fid = if g == 8 { 6 } else { 5 };
            (g, vec![fid; 32])
        })
        .collect()
}

const MINI_LIST: &[i64] = &[5, 6];

fn sample_report(formation: i64, max_rounds: i64) -> Value {
    json!({
        "formation": formation,
        "outcome": "victory",
        "cut_frame": null,
        "max_rounds": max_rounds,
        "abilities": { "e1=0x02": 25000 },
        "enemies": [{ "slot": 1, "id": 10, "maxhp": 25 }],
        "selector": { "group": 0, "kind": "map", "entry": 0, "label": "map 7 (TestCave)" },
        "durable": { "hp": 999, "frame": 100, "cells": ["chaz_hp"], "skipped": [] },
        "battle_first": 40,
        "battle_last": 200,
        "start_frame": 41,
        "log_sha256": "a".repeat(64),
        "trace_sha256": "b".repeat(64),
        "trace": "trace.csv",
        "log": "capture.csv",
        "tape": "tape.txt",
        "patches": [],
    })
}

fn sample_fixture() -> Value {
    json!({
        "format_version": 1,
        "rounds": [{ "round": 1 }, { "round": 2 }],
        "outcome": { "victory": true, "truncated": false, "rounds_captured": 2 },
    })
}

#[derive(Clone)]
struct FakeRunner {
    calls: Arc<Mutex<Vec<Vec<String>>>>,
    force_fail: BTreeSet<i64>,
    extract_fail: BTreeSet<i64>,
    max_rounds_report: i64,
    fixture_override: Option<Value>,
}

impl FakeRunner {
    fn new() -> Self {
        Self {
            calls: Arc::new(Mutex::new(Vec::new())),
            force_fail: BTreeSet::new(),
            extract_fail: BTreeSet::new(),
            max_rounds_report: 5,
            fixture_override: None,
        }
    }

    fn forced(&self) -> BTreeSet<i64> {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .filter_map(|call| {
                let raw = support::flag_value(call, "--formation")?;
                let hex = raw
                    .strip_prefix("0x")
                    .or_else(|| raw.strip_prefix("0X"))
                    .unwrap_or(raw);
                i64::from_str_radix(hex, 16).ok()
            })
            .collect()
    }
}

impl CommandRunner for FakeRunner {
    fn run(&mut self, argv: &[String], log: &Path) -> Result<i32, String> {
        self.calls.lock().unwrap().push(argv.to_vec());
        let out = PathBuf::from(support::flag_value(argv, "--out").unwrap());
        let stem = out.file_name().unwrap().to_string_lossy();
        let id_hex = stem.split('_').nth(1).unwrap().split('.').next().unwrap();
        let formation = i64::from_str_radix(id_hex, 16).unwrap();
        if let Some(parent) = log.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        if argv.get(1).map(String::as_str) == Some("force") {
            if self.force_fail.contains(&formation) {
                fs::write(log, "force_battle: the probe built something else\n").unwrap();
                return Ok(2);
            }
            fs::write(log, "capture: two runs byte-identical\n").unwrap();
            fs::write(
                log.parent().unwrap().join("report.json"),
                serde_json::to_string(&sample_report(formation, self.max_rounds_report)).unwrap(),
            )
            .unwrap();
            return Ok(0);
        }
        if self.extract_fail.contains(&formation) {
            fs::write(log, "fixture: the trace has no rolls in 40..200\n").unwrap();
            return Ok(1);
        }
        fs::write(log, "wrote the fixture\n").unwrap();
        fs::create_dir_all(out.parent().unwrap()).unwrap();
        let doc = self.fixture_override.clone().unwrap_or_else(sample_fixture);
        fs::write(out, serde_json::to_string(&doc).unwrap()).unwrap();
        Ok(0)
    }
}

struct Env {
    root: psiv_testkit::TempDir,
    pack_dir: PathBuf,
    ram_map: PathBuf,
    out: PathBuf,
    fixtures: PathBuf,
    options: Options,
}

impl Env {
    fn new(label: &str) -> Self {
        let root = support::temp_dir(label);
        let pack_dir = root.join("runtime-pack");
        support::write_mini_pack(&pack_dir, &mini_groups());
        let ram_map = root.join("ram_map.json");
        support::write_mini_ram_map(&ram_map);
        let out = root.join("sweep");
        let fixtures = root.join("fixtures");
        let options = Options::new(out.clone(), fixtures.clone());
        Self {
            root,
            pack_dir,
            ram_map,
            out,
            fixtures,
            options,
        }
    }

    fn pack(&self) -> Pack {
        Pack::load(&self.pack_dir).unwrap()
    }

    fn sweep(&self) -> Sweep {
        Sweep::new(
            self.out.clone(),
            self.options.clone(),
            list_formations(&self.pack()).unwrap(),
            json!({ "formations": "the mini pack" }),
        )
    }

    fn record(&self) -> Value {
        support::read_json(&record_path(&self.out))
    }

    fn entries(&self) -> BTreeMap<i64, Value> {
        self.record()["formations"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| (e["formation"].as_i64().unwrap(), e.clone()))
            .collect()
    }
}

impl Drop for Env {
    fn drop(&mut self) {}
}

#[test]
fn formation_list_is_union_of_motavia_groups_with_vehicle_mounted() {
    let env = Env::new("sweep-list");
    let formations = list_formations(&env.pack()).unwrap();
    let ids: Vec<i64> = formations.iter().map(|e| e.formation).collect();
    assert_eq!(ids, MINI_LIST);
    let kinds: BTreeSet<&str> = formations.iter().map(|e| e.kind.as_str()).collect();
    assert_eq!(kinds, BTreeSet::from(["foot", "vehicle"]));

    let by_id: BTreeMap<i64, _> = formations.into_iter().map(|f| (f.formation, f)).collect();
    assert_eq!(by_id[&5].kind, "foot");
    assert_eq!(by_id[&5].vehicle, None);
    assert_eq!(by_id[&6].kind, "vehicle");
    assert_eq!(by_id[&6].vehicle, Some(1));

    let list_path = env.root.join("list.json");
    write_list(
        &list_path,
        &list_formations(&env.pack()).unwrap(),
        &json!({ "formations": "the mini pack" }),
    )
    .unwrap();
    let doc = support::read_json(&list_path);
    assert_eq!(doc["count"], MINI_LIST.len());
    let written_ids: Vec<i64> = doc["formations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["formation"].as_i64().unwrap())
        .collect();
    assert_eq!(written_ids, MINI_LIST);
    assert_eq!(doc["formations"][0]["hex"], "0x05");
}

#[test]
fn commands_and_record_match_expected_shape() {
    let env = Env::new("sweep-cmds");
    let entry = list_formations(&env.pack()).unwrap().remove(0);

    let force = jobs::force_argv(&entry, &env.options).unwrap();
    assert_eq!(force[1], "force");
    assert_eq!(support::flag_value(&force, "--formation"), Some("0x5"));
    assert!(force.iter().any(|a| a == "--durable"));
    assert_eq!(support::flag_value(&force, "--max-rounds"), Some("5"));
    assert_eq!(
        support::flag_value(&force, "--scout"),
        Some(env.options.scout().to_string_lossy().as_ref())
    );
    assert!(support::flag_value(&force, "--vehicle").is_none());

    let extract =
        jobs::extractor_argv(&sample_report(entry.formation, 5), &entry, &env.options).unwrap();
    assert_eq!(extract[1], "fixture");
    assert_eq!(support::flag_value(&extract, "--max-rounds"), Some("5"));
    assert_eq!(support::flag_value(&extract, "--hp-patch"), Some("999"));
    assert!(extract.iter().any(|a| a == "--minified"));
    assert_eq!(support::flag_value(&extract, "--battle-last"), Some("200"));
    assert!(
        support::flag_value(&extract, "--out")
            .unwrap()
            .ends_with("formation_05.json")
    );

    let fake = FakeRunner::new();
    env.sweep()
        .run_with(1, false, 0, None, || fake.clone())
        .unwrap();
    let doc = env.record();
    assert_eq!(doc["source"], json!({ "formations": "the mini pack" }));
    assert_eq!(doc["options"]["max_rounds"], 5);
    assert_eq!(doc["options"]["durable"], true);
    assert_eq!(doc["summary"]["formations"], MINI_LIST.len());
}

#[test]
fn recording_handles_success_failures_and_truncation() {
    let env = Env::new("sweep-rec");
    let fake = FakeRunner::new();
    env.sweep()
        .run_with(1, false, 0, None, || fake.clone())
        .unwrap();
    let entry = &env.entries()[&5];
    assert_eq!(entry["status"], "captured");
    assert_eq!(entry["outcome"], "victory");
    assert_eq!(entry["truncated"], false);
    assert_eq!(entry["rounds"], 2);
    assert_eq!(entry["abilities"], json!({ "e1=0x02": 25000 }));
    assert_eq!(entry["selector"]["kind"], "map");
    assert_eq!(entry["capture"]["log_sha256"], "a".repeat(64));
    let fix_path_str = entry["fixture"]["path"].as_str().unwrap();
    assert!(fix_path_str.ends_with("formation_05.json"));
    let fix_path = join_rel(&repo_root(), fix_path_str);
    assert_eq!(
        entry["fixture"]["bytes"],
        fs::metadata(fix_path).unwrap().len()
    );
    assert_eq!(env.record()["summary"]["captured"], MINI_LIST.len());
    assert!(
        entry["commands"]["force"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "--durable")
    );
    assert_eq!(
        entry["commands"]["extract"]
            .as_array()
            .unwrap()
            .last()
            .unwrap(),
        "999"
    );

    // Force failure.
    let env2 = Env::new("sweep-rec-ffail");
    let mut fake2 = FakeRunner::new();
    fake2.force_fail.insert(5);
    let doc = env2
        .sweep()
        .run_with(1, false, 0, None, || fake2.clone())
        .unwrap();
    let e = &env2.entries()[&5];
    assert_eq!(e["status"], "failed");
    assert_eq!(e["stage"], "capture");
    assert_eq!(e["force_status"], 2);
    assert!(
        e["error"]
            .as_str()
            .unwrap()
            .contains("the probe built something else")
    );
    assert!(e["commands"].get("extract").is_none());
    assert_eq!(doc["summary"]["failed"], 1);
    assert_eq!(doc["summary"]["failures"][0]["formation"], 5);

    // Extract failure.
    let env3 = Env::new("sweep-rec-efail");
    let mut fake3 = FakeRunner::new();
    fake3.extract_fail.insert(6);
    let doc = env3
        .sweep()
        .run_with(2, false, 0, None, || fake3.clone())
        .unwrap();
    let e = &env3.entries()[&6];
    assert_eq!(e["status"], "failed");
    assert_eq!(e["stage"], "extract");
    assert_eq!(e["extract_status"], 1);
    assert!(e["error"].as_str().unwrap().contains("no rolls"));
    assert_eq!(
        e["commands"]["extract"].as_array().unwrap().last().unwrap(),
        "999"
    );
    assert_eq!(doc["summary"]["captured"], MINI_LIST.len() - 1);

    // Both failing do not stop each other.
    let env4 = Env::new("sweep-rec-both");
    let mut fake4 = FakeRunner::new();
    fake4.force_fail.insert(5);
    fake4.extract_fail.insert(6);
    let doc = env4
        .sweep()
        .run_with(3, false, 0, None, || fake4.clone())
        .unwrap();
    assert_eq!(doc["summary"]["formations"], MINI_LIST.len());
    assert_eq!(doc["summary"]["captured"], 0);
    assert_eq!(doc["summary"]["failed"], 2);
    let mut failed_ids: Vec<i64> = doc["summary"]["failures"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["formation"].as_i64().unwrap())
        .collect();
    failed_ids.sort();
    assert_eq!(failed_ids, vec![5, 6]);

    // Truncated capture.
    let env5 = Env::new("sweep-rec-trunc");
    let mut fake5 = FakeRunner::new();
    fake5.fixture_override = Some(json!({
        "format_version": 1,
        "rounds": [{ "round": 1 }],
        "outcome": { "victory": false, "truncated": true, "rounds_captured": 5 },
    }));
    env5.sweep()
        .run_with(1, false, 0, None, || fake5.clone())
        .unwrap();
    assert_eq!(env5.entries()[&5]["truncated"], true);
    assert_eq!(env5.entries()[&5]["rounds_captured"], 5);
}

#[test]
fn resume_force_only_limit_and_cli() {
    let env = Env::new("sweep-resume");
    let fake = FakeRunner::new();
    env.sweep()
        .run_with(2, false, 0, None, || fake.clone())
        .unwrap();
    fake.calls.lock().unwrap().clear();
    let doc = env
        .sweep()
        .run_with(2, false, 0, None, || fake.clone())
        .unwrap();
    assert!(fake.calls.lock().unwrap().is_empty());
    assert_eq!(doc["summary"]["captured"], MINI_LIST.len());
    assert_eq!(doc["summary"]["recorded"], MINI_LIST.len());

    // Changed fixture is recaptured.
    fs::write(
        env.fixtures.join("formation_06.json"),
        r#"{"format_version":1,"rounds":[],"outcome":{}}"#,
    )
    .unwrap();
    fake.calls.lock().unwrap().clear();
    env.sweep()
        .run_with(1, false, 0, None, || fake.clone())
        .unwrap();
    assert_eq!(fake.forced(), BTreeSet::from([6]));

    // Force reruns everything.
    fake.calls.lock().unwrap().clear();
    env.sweep()
        .run_with(2, true, 0, None, || fake.clone())
        .unwrap();
    assert_eq!(fake.calls.lock().unwrap().len(), 2 * MINI_LIST.len());

    // Failed formation is retried.
    let env2 = Env::new("sweep-retry-fail");
    let mut fake2 = FakeRunner::new();
    fake2.force_fail.insert(5);
    env2.sweep()
        .run_with(1, false, 0, None, || fake2.clone())
        .unwrap();
    fake2.force_fail.clear();
    fake2.calls.lock().unwrap().clear();
    let doc = env2
        .sweep()
        .run_with(1, false, 0, None, || fake2.clone())
        .unwrap();
    assert_eq!(fake2.forced(), BTreeSet::from([5]));
    assert_eq!(doc["summary"]["captured"], MINI_LIST.len());

    // CLI writes list and record; whole-battle round cap survives reextract.
    let env3 = Env::new("sweep-cli");
    let list_path = env3.out.join("list.json");
    let base_tape = env3.root.join("base.tape");
    let args: Vec<String> = [
        "--out",
        &env3.out.to_string_lossy(),
        "--fixtures",
        &env3.fixtures.to_string_lossy(),
        "--data-dir",
        &env3.pack_dir.to_string_lossy(),
        "--ram-map",
        &env3.ram_map.to_string_lossy(),
        "--list",
        &list_path.to_string_lossy(),
        "--jobs",
        "1",
        "--max-rounds",
        "0",
        "--base-tape",
        &base_tape.to_string_lossy(),
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    let mut fake3 = FakeRunner::new();
    fake3.max_rounds_report = 0;
    assert_eq!(
        cli::run_cli_with(&args, || fake3.clone()),
        ExitCode::SUCCESS
    );
    assert_eq!(env3.record()["summary"]["captured"], MINI_LIST.len());
    assert_eq!(env3.record()["options"]["max_rounds"], 0);
    for cmd in fake3.calls.lock().unwrap().iter() {
        assert_eq!(support::flag_value(cmd, "--max-rounds"), Some("0"));
    }
    let listed = support::read_json(&list_path);
    let ids: Vec<i64> = listed["formations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["formation"].as_i64().unwrap())
        .collect();
    assert_eq!(ids, MINI_LIST);

    for dir in reextract::directories(&env3.out) {
        let cap = dir.join("capture");
        fs::create_dir_all(&cap).unwrap();
        fs::write(cap.join("forced_test.csv"), "constructed log").unwrap();
        fs::write(cap.join("forced_test_rolls.csv"), "constructed trace").unwrap();
    }
    fake3.calls.lock().unwrap().clear();
    assert_eq!(
        reextract::run_reextract_with(&env3.out, &env3.options, 1, || fake3.clone()),
        0
    );
    assert_eq!(fake3.calls.lock().unwrap().len(), MINI_LIST.len());
    for cmd in fake3.calls.lock().unwrap().iter() {
        assert_eq!(cmd[1], "fixture");
        assert_eq!(support::flag_value(cmd, "--max-rounds"), Some("0"));
    }

    // CLI failure exit code is 1.
    let env4 = Env::new("sweep-cli-fail");
    let base_tape4 = env4.root.join("base.tape");
    let args4: Vec<String> = [
        "--out",
        &env4.out.to_string_lossy(),
        "--fixtures",
        &env4.fixtures.to_string_lossy(),
        "--data-dir",
        &env4.pack_dir.to_string_lossy(),
        "--ram-map",
        &env4.ram_map.to_string_lossy(),
        "--jobs",
        "1",
        "--base-tape",
        &base_tape4.to_string_lossy(),
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    let mut fake4 = FakeRunner::new();
    fake4.force_fail.insert(5);
    fake4.force_fail.insert(6);
    assert_eq!(
        cli::run_cli_with(&args4, || fake4.clone()),
        ExitCode::from(1)
    );

    // only and limit run a subset.
    let env5 = Env::new("sweep-subset");
    let fake5 = FakeRunner::new();
    env5.sweep()
        .run_with(1, false, 0, Some(&BTreeSet::from([6])), || fake5.clone())
        .unwrap();
    assert_eq!(env5.entries().keys().copied().collect::<Vec<_>>(), vec![6]);
    fake5.calls.lock().unwrap().clear();
    env5.sweep()
        .run_with(1, false, 1, None, || fake5.clone())
        .unwrap();
    assert_eq!(fake5.calls.lock().unwrap().len(), 2);

    // CLI --help smoke check through compiled binary.
    let bin = env!("CARGO_BIN_EXE_psiv-oracle");
    let out = std::process::Command::new(bin)
        .args(["sweep", "--help"])
        .output()
        .unwrap();
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("psiv-oracle sweep"));
}

#[test]
fn manifest_dump_accepts_clean_and_empty_and_rejects_corrupt_or_missing() {
    let root = support::temp_dir("manifest-dump");
    let dump_path = root.join("findings.jsonl");
    let manifest_path = root.join("divergences.json");
    let finding = |fixture: &str| {
        json!({
            "fixture": fixture,
            "round": 3,
            "frame": 26155,
            "kind": "value",
            "expected": "FighterId(1): hit flag 00, damage Some(241)",
            "actual": "Normal with Some(276)",
            "round_rolls": { "log": 126, "port": 82 },
        })
    };

    // Missing file fails and mentions PSIV_MANIFEST_DUMP.
    let err = manifest::load_dump(&dump_path).unwrap_err();
    assert!(
        err.contains(&dump_path.to_string_lossy().to_string()),
        "{err}"
    );
    assert!(err.contains("PSIV_MANIFEST_DUMP"), "{err}");

    // Clean dump with blank line returns all findings in order.
    let first = finding("tape07_first_battle");
    let second = finding("sweep_motavia/formation_3B");
    fs::write(
        &dump_path,
        format!(
            "{}\n\n{}\n",
            serde_json::to_string(&first).unwrap(),
            serde_json::to_string(&second).unwrap()
        ),
    )
    .unwrap();
    assert_eq!(
        manifest::load_dump(&dump_path).unwrap(),
        vec![first.clone(), second]
    );

    // Libtest progress line prefixed onto JSON fails loudly instead of dropping.
    let line = format!(
        "test battle::engine::tests::replay::replay::data::dump_manifest_entries ... {}\n",
        serde_json::to_string(&first).unwrap()
    );
    fs::write(&dump_path, line).unwrap();
    let err = manifest::load_dump(&dump_path).unwrap_err();
    assert!(err.contains(&format!("{}:1", dump_path.display())), "{err}");

    // Non-object JSON line fails loudly with line number.
    fs::write(
        &dump_path,
        format!("{}\n[1, 2]\n", serde_json::to_string(&first).unwrap()),
    )
    .unwrap();
    let err = manifest::load_dump(&dump_path).unwrap_err();
    assert!(err.contains(&format!("{}:2", dump_path.display())), "{err}");

    // Empty dump builds `{"fixtures": {}}` and passes `--check`.
    fs::write(&dump_path, "").unwrap();
    assert!(manifest::load_dump(&dump_path).unwrap().is_empty());
    let argv: Vec<String> = [
        "--dump",
        &dump_path.to_string_lossy(),
        "--manifest",
        &manifest_path.to_string_lossy(),
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    assert_eq!(manifest::run_cli(&argv), ExitCode::SUCCESS);
    assert_eq!(
        support::read_json(&manifest_path),
        json!({ "fixtures": {} })
    );
    let mut check_argv = argv;
    check_argv.push("--check".to_owned());
    assert_eq!(manifest::run_cli(&check_argv), ExitCode::SUCCESS);
    let _ = fs::remove_dir_all(&root);
}
