//! Pure verdict, census, case-parsing, and case-environment tests porting every
//! case in `tests/test_verify_native_flash_attack.py` (`#887`).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use psiv_native_verify::flash_attack::{
    DEFAULT_ATTACKS, DEFAULT_CASES, FlashAttackCase, RECEIPTS_RELATIVE_PATH, WHITE, build_case_env,
    load_receipt_enemy_ids, parse_case, verdict,
};
use serde_json::{Value, json};

const PINK: [i64; 4] = [255, 224, 224, 255];

fn receipt_set() -> BTreeSet<i64> {
    BTreeSet::from([14, 56])
}

fn body_float(fighter: f64, enemy_id: i64, attack: Value, tint: [i64; 4], children: i64) -> Value {
    json!({
        "fighter": fighter,
        "enemy_id": enemy_id,
        "attack": attack,
        "tint": tint,
        "children": children,
    })
}

fn body_int(fighter: i64, enemy_id: i64, attack: Value, tint: [i64; 4], children: i64) -> Value {
    json!({
        "fighter": fighter,
        "enemy_id": enemy_id,
        "attack": attack,
        "tint": tint,
        "children": children,
    })
}

fn attack_entry(
    tick: i64,
    fighter: i64,
    enemy_id: i64,
    kind: &str,
    tint: [i64; 4],
    children: i64,
) -> Value {
    json!({
        "tick": tick,
        "fighter": fighter,
        "enemy_id": enemy_id,
        "attack": kind,
        "tint": tint,
        "children": children,
        "orphans": 0,
    })
}

/// What the driver reports for formation $12 (two Locustas), with floats the
/// way Godot's JSON writes numbers.
fn passing_report() -> Value {
    json!({
        "complete": true,
        "reason": "",
        "orphan_monitor_alive": true,
        "idle": [
            body_float(6.0, 14, Value::Null, WHITE, 0),
            body_float(7.0, 14, Value::Null, WHITE, 0),
        ],
        "attacks": [
            attack_entry(152, 6, 14, "flash", PINK, 0),
            attack_entry(224, 7, 14, "flash", PINK, 0),
            attack_entry(524, 7, 14, "flash", PINK, 0),
        ],
        "orphans_battle_start": 0,
        "orphans_max": 0,
        "orphans_end": 0,
        "final": [
            body_float(6.0, 14, Value::Null, WHITE, 0),
            body_float(7.0, 14, Value::Null, WHITE, 0),
        ],
    })
}

fn failures_after(mutate: impl FnOnce(&mut Value)) -> Vec<String> {
    let mut report = passing_report();
    mutate(&mut report);
    verdict(&report, &receipt_set(), DEFAULT_ATTACKS)
}

#[test]
fn cleanup_requires_explicit_null_attacks_for_every_idle_fighter() {
    for case in ["missing", "dropped", "duplicate", "changed", "bad-idle"] {
        let failures = failures_after(|report| match case {
            "missing" => {
                report["final"][0].as_object_mut().unwrap().remove("attack");
            }
            "dropped" => {
                report["final"].as_array_mut().unwrap().pop();
            }
            "duplicate" => report["final"][1] = report["final"][0].clone(),
            "changed" => report["final"][1]["enemy_id"] = json!(56),
            "bad-idle" => {
                let other = report["idle"][0].clone();
                report["idle"].as_array_mut().unwrap().push(other);
            }
            _ => unreachable!(),
        });
        assert!(!failures.is_empty(), "accepted {case} fighter evidence");
    }
}

#[test]
fn flash_color_channels_are_unsigned_bytes() {
    for channel in [json!(-1), json!(256), json!(1.5), json!(true)] {
        let failures = failures_after(|report| report["attacks"][1]["tint"][2] = channel.clone());
        assert!(!failures.is_empty(), "accepted channel {channel}");
    }
}

#[test]
fn flash_observations_require_distinct_starts_for_the_same_enemy_and_zero_orphans() {
    for case in ["repeated", "swapped", "missing-tick", "orphan", "backwards"] {
        let failures = failures_after(|report| match case {
            "repeated" => report["attacks"][2] = report["attacks"][1].clone(),
            "swapped" => report["attacks"][1]["enemy_id"] = json!(56),
            "missing-tick" => {
                report["attacks"][1].as_object_mut().unwrap().remove("tick");
            }
            "orphan" => report["attacks"][1]["orphans"] = json!(1),
            "backwards" => report["attacks"][1]["tick"] = json!(50),
            _ => unreachable!(),
        });
        assert!(!failures.is_empty(), "accepted {case} attack evidence");
    }
}

#[test]
fn inherited_player_settings_and_tape_paths_are_never_passed_to_a_case() {
    let extra = BTreeMap::from([
        ("PSIV_SETTINGS".to_owned(), "player.json".to_owned()),
        ("PSIV_NATIVE_TAPE".to_owned(), "other.tape".to_owned()),
        ("PSIV_TAPE_REPORT".to_owned(), "unrelated.json".to_owned()),
        (
            "PSIV_HEAVY_LOCK_HELD".to_owned(),
            "unrelated.lock".to_owned(),
        ),
    ]);
    let env = build_case_env(
        &extra,
        0x12,
        Path::new("saves"),
        Path::new("report.json"),
        Path::new("pack"),
        DEFAULT_ATTACKS,
    )
    .unwrap();
    for key in extra.keys() {
        assert!(!env.contains_key(key), "{key} reached the child");
    }
}

#[test]
fn clean_run_passes() {
    assert!(verdict(&passing_report(), &receipt_set(), DEFAULT_ATTACKS).is_empty());
}

#[test]
fn leaked_node_per_attack_fails() {
    let fails = failures_after(|report| {
        report["orphans_max"] = json!(3);
        report["orphans_end"] = json!(3);
    });
    assert_eq!(
        fails,
        vec!["orphans_max = 3, not 0", "orphans_end = 3, not 0"]
    );
}

#[test]
fn orphan_freed_before_end_still_fails() {
    let fails = failures_after(|report| {
        report["orphans_max"] = json!(1);
    });
    assert_eq!(fails, vec!["orphans_max = 1, not 0"]);
}

#[test]
fn orphan_before_battle_fails() {
    let fails = failures_after(|report| {
        report["orphans_battle_start"] = json!(2);
    });
    assert_eq!(fails, vec!["orphans_battle_start = 2, not 0"]);
}

#[test]
fn dead_orphan_monitor_fails() {
    let fails = failures_after(|report| {
        report["orphan_monitor_alive"] = json!(false);
    });
    assert_eq!(
        fails,
        vec!["the orphan-node monitor did not count a test orphan"]
    );
}

#[test]
fn sheet_enemy_fails() {
    let fails = failures_after(|report| {
        report["idle"] = json!([
            body_int(6, 10, Value::Null, WHITE, 0),
            body_int(7, 10, Value::Null, WHITE, 0),
        ]);
        let atk = attack_entry(188, 6, 10, "sheet", WHITE, 2);
        report["attacks"] = json!([atk.clone(), atk.clone(), atk]);
        report["final"] = json!([
            body_int(6, 10, Value::Null, WHITE, 0),
            body_int(7, 10, Value::Null, WHITE, 0),
        ]);
    });
    let mut expected = vec!["0 flash attacks, not 3".to_owned()];
    for _ in 0..3 {
        expected.push(
            "tick 188 fighter 6 enemy 10: drew a sheet attack, not the flash branch".to_owned(),
        );
        expected.push("tick 188 fighter 6 enemy 10: enemy 10 is not a receipt enemy".to_owned());
        expected.push("tick 188 fighter 6 enemy 10: 2 children, idle 0".to_owned());
    }
    assert_eq!(fails, expected);
}

#[test]
fn flash_attack_outside_receipts_fails() {
    let fails = failures_after(|report| {
        report["attacks"][0]["enemy_id"] = json!(2);
    });
    assert_eq!(
        fails,
        vec!["tick 152 fighter 6 enemy 2: enemy 2 is not a receipt enemy"]
    );
}

#[test]
fn untinted_flash_fails() {
    let fails = failures_after(|report| {
        report["attacks"][1]["tint"] = json!(WHITE);
    });
    assert_eq!(
        fails,
        vec!["tick 224 fighter 7 enemy 14: the flash attack left the body untinted"]
    );
}

#[test]
fn flash_that_parents_a_node_fails() {
    let fails = failures_after(|report| {
        report["attacks"][2]["children"] = json!(1);
    });
    assert_eq!(
        fails,
        vec!["tick 524 fighter 7 enemy 14: 1 children, idle 0"]
    );
}

#[test]
fn too_few_attacks_fail() {
    let fails = failures_after(|report| {
        report["attacks"].as_array_mut().unwrap().truncate(2);
    });
    assert_eq!(fails, vec!["2 flash attacks, not 3"]);
}

#[test]
fn unfinished_run_fails_and_still_names_what_it_saw() {
    let fails = failures_after(|report| {
        report["complete"] = json!(false);
        report["reason"] = json!("timed out");
        report["orphans_end"] = json!(-1);
        report["final"] = Value::Null;
        report["attacks"][0]["attack"] = json!("sheet");
    });
    assert_eq!(
        fails,
        vec![
            "incomplete: timed out",
            "2 flash attacks, not 3",
            "tick 152 fighter 6 enemy 14: drew a sheet attack, not the flash branch",
        ]
    );
}

#[test]
fn body_left_tinted_or_mid_attack_fails() {
    let fails = failures_after(|report| {
        report["final"][0] = body_int(6, 14, json!("flash"), PINK, 0);
        report["final"][1] = body_int(7, 14, Value::Null, WHITE, 1);
    });
    assert_eq!(
        fails,
        vec![
            "after cleanup fighter 6: still in a flash attack",
            "after cleanup fighter 6: tint [255, 224, 224, 255], not [255, 255, 255, 255]",
            "after cleanup fighter 7: 1 children, idle 0",
        ]
    );
}

#[test]
fn complete_run_with_no_final_bodies_fails() {
    let fails = failures_after(|report| {
        report["final"] = json!([]);
    });
    assert_eq!(fails, vec!["no enemy body observed after cleanup"]);
}

#[test]
fn passing_report_is_not_mutated_and_non_object_or_bool_counts_fail_closed() {
    let report = passing_report();
    let snapshot = report.clone();
    assert!(verdict(&report, &receipt_set(), DEFAULT_ATTACKS).is_empty());
    assert_eq!(report, snapshot);

    assert_eq!(
        verdict(&json!([1, 2, 3]), &receipt_set(), DEFAULT_ATTACKS),
        vec!["report is not a JSON object"]
    );

    let bool_fails = failures_after(|bad| {
        bad["orphans_max"] = json!(false);
    });
    assert_eq!(bool_fails, vec!["orphans_max = false, not 0"]);

    let bad_tint_fails = failures_after(|bad| {
        bad["attacks"][0]["tint"] = json!("pink");
    });
    assert_eq!(
        bad_tint_fails,
        vec!["tick 152 fighter 6 enemy 14: invalid flash tint pink"]
    );
}

#[test]
fn tracked_receipt_ids_are_the_32_enemy_census_set_covering_default_case_routines() {
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let receipts_path = repo_root.join(RECEIPTS_RELATIVE_PATH);
    let ids =
        load_receipt_enemy_ids(&receipts_path).expect("load tracked battle remainder receipts");
    assert_eq!(ids.len(), 32);
    assert!(ids.contains(&14));
    assert!(ids.contains(&56));
    assert!(!ids.contains(&10)); // Zoran Bult draws a sheet attack

    // Verify the two default cases map to the two expected receipt routine bodies
    // without depending on private runtime-pack files.
    assert_eq!(DEFAULT_CASES, [("locusta", 0x012), ("sand-newt", 0x013)]);
    let raw: Value =
        serde_json::from_str(&fs::read_to_string(&receipts_path).expect("read receipts"))
            .expect("parse receipts");
    let receipts = raw["receipts"].as_array().expect("receipts array");
    let synthetic_formations: BTreeMap<u16, Vec<i64>> =
        BTreeMap::from([(0x012, vec![14, 14]), (0x013, vec![56, 56])]);
    let mut routines = BTreeSet::new();
    for (name, formation) in DEFAULT_CASES {
        let members = &synthetic_formations[&formation];
        assert!(members.len() >= 2, "{name} must field at least two bodies");
        for &enemy_id in members {
            let matching: Vec<&str> = receipts
                .iter()
                .filter(|entry| {
                    entry["enemy_ids"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|v| v.as_i64() == Some(enemy_id))
                })
                .map(|entry| entry["routine_offset"].as_str().unwrap())
                .collect();
            assert_eq!(matching.len(), 1, "{name} enemy {enemy_id}");
            routines.insert(matching[0].to_owned());
        }
    }
    assert_eq!(
        routines,
        BTreeSet::from(["0x010C7C".to_owned(), "0x00FCCA".to_owned()])
    );
}

#[test]
fn parse_case_accepts_hex_and_rejects_malformed_or_unsafe_names() {
    assert_eq!(
        parse_case("zoran=8a").unwrap(),
        FlashAttackCase::new("zoran", 0x8A)
    );
    assert_eq!(
        parse_case("x=0x105").unwrap(),
        FlashAttackCase::new("x", 0x105)
    );
    assert_eq!(
        parse_case("y=0X012").unwrap(),
        FlashAttackCase::new("y", 0x012)
    );
    for bad in [
        "noequals",
        "=12",
        "name=",
        "name=0x",
        "name=-12",
        "name=+12",
        "name=zz",
        "../escape=12",
        "a/b=12",
        ".=12",
        "..=12",
    ] {
        assert!(parse_case(bad).is_err(), "expected error for {bad:?}");
    }
}

#[test]
fn case_env_drops_other_selectors_and_sets_battle_fixture_vars() {
    let inherited = BTreeMap::from([
        ("PATH".to_owned(), "/usr/bin".to_owned()),
        ("PSIV_DEBUG_CAMP".to_owned(), "1".to_owned()),
        ("PSIV_DEBUG_BATTLE_FORMATION".to_owned(), "ff".to_owned()),
        ("PSIV_LOAD_SLOT".to_owned(), "2".to_owned()),
        ("PSIV_RUNTIME_PACK".to_owned(), "/elsewhere".to_owned()),
    ]);
    let env = build_case_env(
        &inherited,
        0x12,
        Path::new("/s"),
        Path::new("/r.json"),
        Path::new("/pack"),
        DEFAULT_ATTACKS,
    )
    .expect("build case env");

    assert!(!env.contains_key("PSIV_DEBUG_CAMP"));
    assert!(!env.contains_key("PSIV_LOAD_SLOT"));
    assert_eq!(env.get("PATH").map(String::as_str), Some("/usr/bin"));
    assert_eq!(
        env.get("PSIV_RUNTIME_PACK").map(String::as_str),
        Some("/pack")
    );
    assert_eq!(
        env.get("PSIV_DEBUG_BATTLE_FORMATION").map(String::as_str),
        Some("12")
    );
    assert_eq!(
        env.get("PSIV_DEBUG_BATTLE_WINDOW").map(String::as_str),
        Some("top")
    );
    assert_eq!(env.get("PSIV_DEBUG_ROUTE").map(String::as_str), Some("1"));
    assert_eq!(env.get("PSIV_SAVE_DIR").map(String::as_str), Some("/s"));
    assert_eq!(env.get("PSIV_FLASH_ATTACKS").map(String::as_str), Some("3"));
    assert_eq!(
        env.get("PSIV_FLASH_REPORT").map(String::as_str),
        Some("/r.json")
    );
}

#[test]
fn default_cases_field_only_receipt_enemies_of_two_routines_when_pack_present() {
    let Some(pack_dir) = psiv_testkit::runtime_pack("battle/formations.json") else {
        return;
    };
    let formations_raw: Value = serde_json::from_str(
        &fs::read_to_string(pack_dir.join("battle/formations.json"))
            .expect("read battle/formations.json"),
    )
    .expect("parse battle/formations.json");
    let mut formations: BTreeMap<u16, Vec<i64>> = BTreeMap::new();
    for entry in formations_raw["formations"]
        .as_array()
        .expect("formations array")
    {
        let id = u16::try_from(entry["id"].as_u64().expect("formation id")).expect("u16 id");
        let members: Vec<i64> = entry["enemies"]
            .as_array()
            .expect("formation enemies")
            .iter()
            .map(|slot| slot["enemy_id"].as_i64().expect("slot enemy_id"))
            .collect();
        formations.insert(id, members);
    }

    let receipts_path = psiv_testkit::repo_root().join(RECEIPTS_RELATIVE_PATH);
    let receipts_raw: Value =
        serde_json::from_str(&fs::read_to_string(&receipts_path).expect("read receipts"))
            .expect("parse receipts");
    let receipts = receipts_raw["receipts"].as_array().expect("receipts array");

    let mut routines = BTreeSet::new();
    for (name, formation) in DEFAULT_CASES {
        let members = formations
            .get(&formation)
            .unwrap_or_else(|| panic!("missing formation {formation:#05x} for {name}"));
        assert!(members.len() >= 2, "{name} must field at least two bodies");
        for &enemy_id in members {
            let matching: Vec<&str> = receipts
                .iter()
                .filter(|entry| {
                    entry["enemy_ids"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|v| v.as_i64() == Some(enemy_id))
                })
                .map(|entry| entry["routine_offset"].as_str().unwrap())
                .collect();
            assert_eq!(matching.len(), 1, "{name} enemy {enemy_id}");
            routines.insert(matching[0].to_owned());
        }
    }
    assert_eq!(
        routines,
        BTreeSet::from(["0x010C7C".to_owned(), "0x00FCCA".to_owned()])
    );
}

#[test]
fn malformed_receipts_and_report_shapes_fail_closed() {
    let scratch = psiv_testkit::scratch_dir("flash-malformed-data");
    assert!(load_receipt_enemy_ids(scratch.path()).is_err());

    #[cfg(unix)]
    {
        let valid_path = scratch.join("valid-receipts.json");
        fs::write(
            &valid_path,
            r#"{"receipts":[{"routine_offset":"0x010C7C","enemy_ids":[14]}]}"#,
        )
        .expect("write valid receipts");
        let link = scratch.join("receipts-link.json");
        std::os::unix::fs::symlink(&valid_path, &link).expect("symlink receipts");
        let err = load_receipt_enemy_ids(&link).expect_err("symlink receipts must fail");
        assert!(err.contains("symbolic link"), "{err}");
    }
    for (label, body) in [
        ("invalid-json", "{broken"),
        ("missing-receipts", "{}"),
        ("empty-receipts", r#"{"receipts":[]}"#),
        ("missing-enemy-ids", r#"{"receipts":[{}]}"#),
        (
            "non-integer-enemy-id",
            r#"{"receipts":[{"enemy_ids":["14"]}]}"#,
        ),
        ("empty-enemy-ids", r#"{"receipts":[{"enemy_ids":[]}]}"#),
    ] {
        let path = scratch.join(format!("{label}.json"));
        fs::write(&path, body).expect("write malformed receipts");
        assert!(
            load_receipt_enemy_ids(&path).is_err(),
            "expected error for {label}"
        );
    }

    let bad_idle = failures_after(|report| {
        report["idle"] = json!("not-an-array");
    });
    assert!(bad_idle.iter().any(|f| f == "idle is not an array"));

    let bad_attacks = failures_after(|report| {
        report["attacks"] = json!({"unexpected": true});
    });
    assert!(bad_attacks.iter().any(|f| f == "attacks is not an array"));

    let bad_final = failures_after(|report| {
        report["final"] = json!(42);
    });
    assert!(bad_final.iter().any(|f| f == "final is not an array"));

    let bad_attack_entry = failures_after(|report| {
        report["attacks"][0] = json!("not-an-object");
    });
    assert!(
        bad_attack_entry
            .iter()
            .any(|f| f.contains("attack entry is not an object"))
    );

    let bad_final_entry = failures_after(|report| {
        report["final"][0] = json!(123);
    });
    assert!(
        bad_final_entry
            .iter()
            .any(|f| f.contains("final body entry is not an object"))
    );

    let fractional_orphans = failures_after(|report| {
        report["orphans_max"] = json!(1.5);
    });
    assert_eq!(fractional_orphans, vec!["orphans_max = 1.5, not 0"]);

    let string_complete = failures_after(|report| {
        report["complete"] = json!("true");
    });
    assert_eq!(string_complete, vec!["incomplete: no reason given"]);
}

#[test]
fn help_spelling_in_a_path_cannot_skip_case_validation() {
    use psiv_native_verify::flash_attack::{FlashAttackAction, parse_flash_attack_args};
    for name in ["-h", "--help"] {
        let mut args = vec!["--receipt-dir".into(), name.into()];
        let FlashAttackAction::Run(parsed) = parse_flash_attack_args(&args).unwrap() else {
            panic!("receipt directory {name} selected help")
        };
        assert_eq!(parsed.receipt_dir.as_deref(), Some(Path::new(name)));
        args.extend(["--case".into(), "invalid".into()]);
        assert!(parse_flash_attack_args(&args).is_err());
    }
}

#[test]
fn formation_matches_the_native_unsigned_word() {
    assert_eq!(parse_case("upper=FFFF").unwrap().formation, 0xffff);
    assert!(parse_case("overflow=0x10000").is_err());
}

fn bevy_attack_entry(
    tick: i64,
    fighter: i64,
    enemy_id: i64,
    attack: &str,
    tint: [i64; 4],
) -> Value {
    json!({
        "tick": tick,
        "fighter": fighter,
        "enemy_id": enemy_id,
        "attack": attack,
        "tint": tint,
        "children": 0,
    })
}

fn passing_bevy_report() -> Value {
    let digest = |ch: &str| ch.repeat(64);
    json!({
        "host": "bevy",
        "formation": "0x012",
        "complete": true,
        "reason": "",
        "telemetry_flat": true,
        "adapter": {"name": "llvmpipe", "backend": "Vulkan", "device_type": "Cpu"},
        "idle": [
            body_int(6, 14, Value::Null, WHITE, 0),
            body_int(7, 14, Value::Null, WHITE, 0),
        ],
        "attacks": [
            bevy_attack_entry(152, 6, 14, "flash", PINK),
            bevy_attack_entry(224, 7, 14, "flash", PINK),
            bevy_attack_entry(524, 7, 14, "flash", PINK),
        ],
        "final": [
            body_int(6, 14, Value::Null, WHITE, 0),
            body_int(7, 14, Value::Null, WHITE, 0),
        ],
        "captures": {
            "idle": {"label": "idle", "rgb_sha256": digest("a")},
            "flash": {"label": "flash", "rgb_sha256": digest("b")},
            "final": {"label": "final", "rgb_sha256": digest("a")},
        },
    })
}

fn bevy_failures_after(mutate: impl FnOnce(&mut Value)) -> Vec<String> {
    use psiv_native_verify::flash_attack::bevy_verdict;
    let mut report = passing_bevy_report();
    mutate(&mut report);
    bevy_verdict(&report, &receipt_set(), DEFAULT_ATTACKS)
}

#[test]
fn bevy_flash_verdict_enforces_host_telemetry_captures_and_flash_semantics() {
    assert!(bevy_failures_after(|_| {}).is_empty());

    let wrong_host = bevy_failures_after(|r| r["host"] = json!("godot"));
    assert_eq!(wrong_host, vec!["report host is not bevy"]);

    let drifted = bevy_failures_after(|r| r["telemetry_flat"] = json!(false));
    assert_eq!(drifted, vec!["bevy host telemetry drifted across frames"]);

    let spoofed = bevy_failures_after(|r| r["orphan_monitor_alive"] = json!(true));
    assert_eq!(
        spoofed,
        vec!["bevy report must not spoof Godot orphan_monitor_alive"]
    );

    let missing_adapter = bevy_failures_after(|r| r["adapter"] = Value::Null);
    assert_eq!(missing_adapter, vec!["missing Bevy GPU adapter receipt"]);

    let identical_flash = bevy_failures_after(|r| {
        r["captures"]["flash"]["rgb_sha256"] = r["captures"]["idle"]["rgb_sha256"].clone();
    });
    assert_eq!(
        identical_flash,
        vec!["flash capture rgb_sha256 matches idle capture"]
    );

    let bad_hash = bevy_failures_after(|r| {
        r["captures"]["final"]["rgb_sha256"] = json!("not-a-sha256");
    });
    assert_eq!(
        bad_hash,
        vec!["missing or invalid final capture rgb_sha256"]
    );

    let sheet_attack = bevy_failures_after(|r| r["attacks"][0]["attack"] = json!("sheet"));
    assert!(
        sheet_attack
            .iter()
            .any(|f| f.contains("drew a sheet attack, not the flash branch"))
    );

    let white_flash = bevy_failures_after(|r| r["attacks"][0]["tint"] = json!(WHITE));
    assert!(
        white_flash
            .iter()
            .any(|f| f.contains("the flash attack left the body untinted"))
    );

    let bad_enemy = bevy_failures_after(|r| {
        r["idle"][0]["enemy_id"] = json!(99);
        r["attacks"][0]["enemy_id"] = json!(99);
        r["final"][0]["enemy_id"] = json!(99);
    });
    assert!(
        bad_enemy
            .iter()
            .any(|f| f.contains("enemy 99 is not a receipt enemy"))
    );

    let dirty_final = bevy_failures_after(|r| {
        r["final"][0]["tint"] = json!(PINK);
        r["final"][0]["attack"] = json!("flash");
    });
    assert!(
        dirty_final
            .iter()
            .any(|f| f.contains("still in a flash attack"))
    );
    assert!(
        dirty_final
            .iter()
            .any(|f| f.contains("tint [255, 224, 224, 255]"))
    );

    let dropped_enemy = bevy_failures_after(|r| {
        r["final"].as_array_mut().unwrap().pop();
    });
    assert!(
        dropped_enemy
            .iter()
            .any(|f| f == "enemy roster changed during cleanup")
    );

    let incomplete = bevy_failures_after(|r| {
        r["complete"] = json!(false);
        r["reason"] = json!("timed out");
    });
    assert!(incomplete.iter().any(|f| f == "incomplete: timed out"));
}
