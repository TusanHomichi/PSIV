//! Tests for party script parsing, preflight validation, and live menu navigation.
//!
//! Direct port of the retired Python force-script test suite.

mod force_support;

use std::collections::BTreeMap;
use std::fs;

use force_support::{BASE_TAPE, PackFixture, PanicOracleRunner, empty_encounters, write_json};
use psiv_oracle::checks::Row;
use psiv_oracle::force::script::{
    AbilityDefinitions, Command, Script, party_state, patch_state, validate,
};
use psiv_oracle::force::script_menu::{
    command_buttons, confirmation_ready, list_buttons, presses, verify_commands,
};
use psiv_oracle::force::{ScriptStateSnapshot, run_cli_with, sha256};
use serde_json::{Value, json};

fn state() -> Vec<u8> {
    let mut raw = vec![0_u8; 65536];
    raw[0xF40A..0xF40F].copy_from_slice(&[1, 0xFF, 0xFF, 0xFF, 0xFF]);
    raw[0xF58E..0xF594].copy_from_slice(&[0x00, 0x35, 0x00, 0x35, 0x00, 0x0A]);
    raw[0xF5D2..0xF5D5].copy_from_slice(&[1, 30, 31]);
    raw[0xF5E2] = 6;
    raw[0xF5EA] = 2;
    raw[0xF410] = 57;
    raw
}

fn records() -> AbilityDefinitions {
    let mut out = AbilityDefinitions::new();
    let mut tech = BTreeMap::new();
    tech.insert(1, json!({"id": 1, "targeting": {"raw": 17}, "tp_cost": 3}));
    let mut skill = BTreeMap::new();
    skill.insert(6, json!({"id": 6, "targeting": {"raw": 18}}));
    let mut item = BTreeMap::new();
    item.insert(
        57,
        json!({"id": 57, "targeting_or_parameter_3": 2, "battle_object_or_graphic_id": 2}),
    );
    out.insert("technique".to_owned(), tech);
    out.insert("skill".to_owned(), skill);
    out.insert("item".to_owned(), item);
    out
}

fn menu_row(routine: i64) -> Row {
    let mut row = Row::new();
    row.insert("battle_routine_2".to_owned(), format!("{routine:04X}"));
    row.insert("battle_total_comd".to_owned(), "0".to_owned());
    row.insert("menu_command_0".to_owned(), "0".to_owned());
    row
}

// ---- Parsing (5 tests) ----

#[test]
fn party_script_refuses_vehicle_only_selector_before_any_capture() {
    let mut f = PackFixture::new("force-script-veh");
    let mut groups = BTreeMap::new();
    groups.insert(8, vec![5; 32]);
    f.pack_from(&groups, &empty_encounters());
    let script_path = f.dir.path().join("commands.json");
    write_json(
        &script_path,
        &json!({"rounds": [{"1": {"command": "defend"}}]}),
    );
    let args: Vec<String> = [
        "--formation",
        "5",
        "--party-script",
        &script_path.to_string_lossy(),
        "--out",
        &f.dir.path().join("unused").to_string_lossy(),
        "--data-dir",
        &f.pack_dir.to_string_lossy(),
        "--ram-map",
        &f.ram_map.to_string_lossy(),
        "--base-tape",
        &f.dir.path().join("missing.tape").to_string_lossy(),
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    // Should refuse on vehicle selector before touching base_tape or oracle.
    assert_eq!(run_cli_with(&args, &PanicOracleRunner), 2);
}

#[test]
fn all_commands_and_hex_ids() {
    let kinds = [
        json!({"command": "attack", "target": 6}),
        json!({"command": "technique", "id": "0x1", "target": 7}),
        json!({"command": "skill", "id": 6, "target": -1}),
        json!({"command": "item", "id": 57, "target": -1}),
        json!({"command": "defend"}),
    ];
    let rounds: Vec<Value> = kinds.into_iter().map(|v| json!({"1": v})).collect();
    let script = Script::parse(&json!({"rounds": rounds, "repeat_last": true})).unwrap();
    let names: Vec<&str> = script.rounds.iter().map(|r| r[&1].kind.as_str()).collect();
    assert_eq!(
        names,
        vec!["attack", "technique", "skill", "item", "defend"]
    );
    assert_eq!(script.round(99).unwrap()[&1], Command::defend());
}

#[test]
fn strict_schema() {
    let bad = vec![
        json!({}),
        json!({"rounds": []}),
        json!({"rounds": [{}]}),
        json!({"rounds": [{"6": {"command": "defend"}}]}),
        json!({"rounds": [{"1": {"command": "technique", "id": true, "target": 6}}]}),
        json!({"rounds": [{"1": {"command": "defend", "target": 6}}]}),
        json!({"rounds": [{"1": {"command": "attack"}}]}),
        json!({"rounds": [{"1": {"command": "item", "id": 0, "target": -1}}]}),
        json!({"rounds": [{"1": {"command": "defend"}}], "repeat_last": 1}),
    ];
    for value in bad {
        assert!(Script::parse(&value).is_err(), "should reject: {value}");
    }
}

#[test]
fn finite_script_refuses_unwritten_round() {
    let script = Script::parse(&json!({"rounds": [{"1": {"command": "defend"}}]})).unwrap();
    let err = script.round(1).unwrap_err();
    assert!(err.0.contains("round 2"), "got: {err}");
}

#[test]
fn cap_boundary_does_not_require_extra_finite_command_round() {
    let script =
        Script::parse(&json!({"rounds": [{"1": {"command": "attack", "target": 6}}]})).unwrap();
    assert_eq!(
        script.command(1, 0, 0, 1).unwrap(),
        Command::new("attack", Some(6), None)
    );
    assert_eq!(script.command(1, 1, 1, 1).unwrap(), Command::defend());
    assert!(script.command(1, 1, 1, 0).is_err());
    assert!(script.round(-1).is_err());
}

// ---- Validation (4 tests) ----

#[test]
fn actual_party_and_inventory() {
    let raw = state();
    assert_eq!(&party_state(&raw).unwrap()[&1].technique[..3], &[1, 30, 31]);
    for value in [
        json!({"command": "technique", "id": 1, "target": 6}),
        json!({"command": "skill", "id": 6, "target": -1}),
        json!({"command": "item", "id": 57, "target": -1}),
    ] {
        let script = Script::parse(&json!({"rounds": [{"1": value}]})).unwrap();
        validate(&script, &raw, &records()).unwrap();
    }
}

#[test]
fn unknown_technique_is_rejected_before_any_frame_runs() {
    let f = PackFixture::new("force-script-preflight");
    let script_path = f.dir.path().join("script.json");
    write_json(
        &script_path,
        &json!({"rounds": [{"1": {"command": "technique", "id": 2, "target": 6}}]}),
    );
    let raw_path = f.dir.path().join("state.bin");
    fs::write(&raw_path, state()).unwrap();
    let tape_path = f.dir.path().join("base.tape");
    fs::write(&tape_path, BASE_TAPE).unwrap();

    let abilities_dir = f.data.join("battle");
    fs::create_dir_all(&abilities_dir).unwrap();
    write_json(
        &abilities_dir.join("abilities.json"),
        &json!({
            "techniques": [
                {"id": 1, "targeting": {"raw": 17}, "tp_cost": 3},
                {"id": 2, "targeting": {"raw": 17}, "tp_cost": 3}
            ],
            "skills": [{"id": 6, "targeting": {"raw": 18}}],
            "item_effects": [{"id": 57, "targeting_or_parameter_3": 2, "battle_object_or_graphic_id": 2}]
        }),
    );

    let mut facts = force_support::default_scout(&tape_path.to_string_lossy());
    facts.script_state = Some(ScriptStateSnapshot {
        path: raw_path.to_string_lossy().into_owned(),
        sha256: sha256(&raw_path).unwrap(),
        frame: 40,
        party: None,
    });
    let scout_path = f.dir.path().join("scout.json");
    write_json(&scout_path, &serde_json::to_value(&facts).unwrap());

    let args: Vec<String> = [
        "--formation",
        "5",
        "--out",
        &f.dir.path().to_string_lossy(),
        "--party-script",
        &script_path.to_string_lossy(),
        "--runtime-pack",
        &f.data.to_string_lossy(),
        "--data-dir",
        &f.data.to_string_lossy(),
        "--ram-map",
        &f.ram_map.to_string_lossy(),
        "--base-tape",
        &tape_path.to_string_lossy(),
        "--scout",
        &scout_path.to_string_lossy(),
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    assert_eq!(run_cli_with(&args, &PanicOracleRunner), 2);
}

#[test]
fn invalid_target_missing_item_and_insufficient_tp() {
    let raw = state();
    let recs = records();
    for value in [
        json!({"command": "attack", "target": 1}),
        json!({"command": "technique", "id": 1, "target": -1}),
        json!({"command": "item", "id": 57, "target": 6}),
    ] {
        let script = Script::parse(&json!({"rounds": [{"1": value}]})).unwrap();
        assert!(validate(&script, &raw, &recs).is_err());
    }
    let mut no_item = raw.clone();
    no_item[0xF410] = 0;
    let item_script =
        Script::parse(&json!({"rounds": [{"1": {"command": "item", "id": 57, "target": -1}}]}))
            .unwrap();
    let err = validate(&item_script, &no_item, &recs).unwrap_err();
    assert!(err.0.contains("no item"), "got: {err}");

    let mut low_tp = raw;
    low_tp[0xF592..0xF594].copy_from_slice(&[0x00, 0x02]);
    let tech_script =
        Script::parse(&json!({"rounds": [{"1": {"command": "technique", "id": 1, "target": 6}}]}))
            .unwrap();
    let err = validate(&tech_script, &low_tp, &recs).unwrap_err();
    assert!(err.0.contains("cannot afford"), "got: {err}");
}

#[test]
fn fixture_patches_cannot_write_commands_or_use_stale_frame() {
    let raw = state();
    let patched = patch_state(&raw, &["41:FFFFF410:39".to_owned()], 41).unwrap();
    assert_eq!(patched[0xF410], 57);
    for spec in ["41:FFFF410A:0201", "40:FFFFF410:39", "41:FFFFFA7F:0102"] {
        assert!(
            patch_state(&raw, &[spec.to_owned()], 41).is_err(),
            "should reject {spec}"
        );
    }
}

// ---- MenuSequence (6 tests) ----

#[test]
fn initialized_results_confirm_but_high_bit_command_lists_do_not() {
    assert!(confirmation_ready(0x2D));
    assert!(confirmation_ready(0x802D));
    assert!(confirmation_ready(0x2E));
    assert!(confirmation_ready(0x802E));
    assert!(confirmation_ready(0x802F));
    assert!(confirmation_ready(0x8020));
    for routine in [0x8005, 0x8011, 0x8017, 0x8001, 0] {
        assert!(!confirmation_ready(routine));
    }
}

#[test]
fn each_command_on_horizontal_strip() {
    let cases = [
        ("attack", vec!["C"]),
        ("technique", vec!["R", "C"]),
        ("skill", vec!["R", "R", "C"]),
        ("item", vec!["L", "L", "C"]),
        ("defend", vec!["L", "C"]),
    ];
    for (kind, expected) in cases {
        let row = menu_row(5);
        let got = command_buttons(&row, &Command::new(kind, None, None)).unwrap();
        assert_eq!(got, expected);
        let expanded: Vec<(i64, String)> = presses(&got)
            .into_iter()
            .map(|s| (s.frames, s.buttons))
            .collect();
        let mut want_steps = Vec::new();
        for b in &got {
            want_steps.push((4, b.clone()));
            want_steps.push((12, ".".to_owned()));
        }
        assert_eq!(expanded, want_steps);
    }
}

#[test]
fn actual_reverse_tech_skill_and_equipment_first_item_lists() {
    let cases: &[(i64, &str, usize, &[i64], i64)] = &[
        (8, "technique", 16, &[31, 30, 1], 1),
        (0x11, "skill", 8, &[9, 6], 6),
        (0x17, "item", 44, &[2, 5, 4, 126, 57], 57),
    ];
    for &(routine, kind, count, values, ability) in cases {
        let mut row = menu_row(routine);
        for i in 0..count {
            let val = values.get(i).copied().unwrap_or(0);
            row.insert(format!("menu_{kind}_{i}"), val.to_string());
        }
        row.insert(format!("menu_{kind}_cursor_0"), "0".to_owned());
        let got = command_buttons(&row, &Command::new(kind, Some(-1), Some(ability))).unwrap();
        let want = if ability == 57 {
            vec!["R".to_owned()]
        } else {
            let pos = values.iter().position(|&v| v == ability).unwrap();
            let mut v = vec!["D".to_owned(); pos];
            v.push("C".to_owned());
            v
        };
        assert_eq!(got, want);
    }
    assert_eq!(list_buttons(4, 5), vec!["D", "C"]);
    assert_eq!(list_buttons(7, 4), vec!["D", "C"]);
}

#[test]
fn disabled_or_missing_live_entry_refuses_command() {
    let mut row = menu_row(8);
    for i in 0..16 {
        row.insert(
            format!("menu_technique_{i}"),
            if i == 0 { "129" } else { "0" }.to_owned(),
        );
    }
    row.insert("menu_technique_cursor_0".to_owned(), "0".to_owned());
    let err = command_buttons(&row, &Command::new("technique", Some(6), Some(1))).unwrap_err();
    assert!(err.0.contains("live technique list rejects"), "got: {err}");
}

#[test]
fn queue_readback_rejects_ignored_command_id_or_target_inputs() {
    let mut raw = vec![0_u8; 65536];
    raw[0x410A..0x410E].copy_from_slice(&[2, 1, 0, 6]);
    let mut commands = BTreeMap::new();
    commands.insert(1, Command::new("technique", Some(6), Some(1)));
    verify_commands(&raw, &commands, &records(), &[1, 6]).unwrap();
    for (offset, value) in [(0x410A, 1_u8), (0x410B, 30), (0x410D, 7)] {
        let mut changed = raw.clone();
        changed[offset] = value;
        assert!(verify_commands(&changed, &commands, &records(), &[1, 6]).is_err());
    }
}

#[test]
fn sparse_enemy_and_party_target_cursors() {
    let cases = [
        (0x0C, 9_i64, 0_i64, vec!["R", "C"]),
        (0x0D, 3, 1, vec!["C"]),
    ];
    let mut last_row = Row::new();
    for (routine, target, current, wanted) in cases {
        let mut row = menu_row(routine);
        for i in 1..=9 {
            row.insert(
                format!("menu_object_{i}"),
                if matches!(i, 1 | 3 | 6 | 9) { "1" } else { "0" }.to_owned(),
            );
        }
        let col = if routine == 0x0C {
            "battle_enemy_index"
        } else {
            "battle_char_index"
        };
        row.insert(col.to_owned(), current.to_string());
        row.insert("menu_target_x".to_owned(), "320".to_owned());
        row.insert(format!("menu_object_x_{target}"), "320".to_owned());
        row.insert("menu_object_x_1".to_owned(), "200".to_owned());
        assert_eq!(
            command_buttons(&row, &Command::new("technique", Some(target), Some(1))).unwrap(),
            wanted
        );
        last_row = row;
    }
    last_row.insert("battle_char_index".to_owned(), "0".to_owned());
    last_row.insert("menu_target_x".to_owned(), "312".to_owned());
    assert_eq!(
        command_buttons(&last_row, &Command::new("technique", Some(3), Some(1))).unwrap(),
        vec!["R", "C"]
    );
}
