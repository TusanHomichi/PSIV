//! Air Castle forced-capture recipe tests.

#[path = "sweep_support/mod.rs"]
mod support;

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use psiv_oracle::force::sha256_bytes;
use psiv_oracle::sweep::air_castle;
use psiv_oracle::sweep::forced_cases::Case;
use serde_json::json;

fn write_report(work: &Path, case: &Case) {
    let out = work.join(&case.name);
    fs::create_dir_all(&out).unwrap();
    fs::write(
        out.join("report.json"),
        serde_json::to_string(&json!({
            "trace": "t.csv",
            "log": "l.csv",
            "tape": "x.tape",
            "battle_first": 10,
            "battle_last": 20,
            "durable": { "hp": 999 },
        }))
        .unwrap(),
    )
    .unwrap();
}

#[test]
fn every_case_is_a_formation_or_an_event_and_names_its_ability() {
    let list = air_castle::cases();
    let names: BTreeSet<&str> = list.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names.len(), list.len());
    for case in &list {
        assert_ne!(
            case.formation.is_some(),
            case.event.is_some(),
            "{}",
            case.name
        );
        assert!(case.kept() <= case.rounds, "{}", case.name);
        let ability = case.ability.expect("air_castle cases name an ability");
        assert!(ability > 0 && ability < 0x71, "{}", case.name);
    }
}

#[test]
fn only_an_enemy_action_with_the_ability_counts() {
    let fixture = json!({
        "rounds": [
            { "round": 1, "actions": [{ "actor": 2, "ability": 0x31 }, { "actor": 6, "ability": 0 }] },
            { "round": 2, "actions": [{ "actor": 7, "ability": 0x31 }] },
            { "round": 3, "actions": [{ "actor": 6, "ability": 0x30 }] }
        ]
    });
    assert_eq!(air_castle::used_in(&fixture, 0x31), vec![2]);
    assert!(air_castle::used_in(&fixture, 0x2C).is_empty());
}

#[test]
fn an_event_case_records_its_index_in_the_fixture() {
    let mut case = Case::new("e", "event", Some(0x64), 3);
    case.event = Some(17);
    let work = support::temp_dir("air-castle-event");
    write_report(&work, &case);
    let argv = air_castle::extract_argv(&case, &work, &work.join("out.json"), None).unwrap();
    assert_eq!(support::flag_value(&argv, "--event-battle"), Some("17"));
    assert_eq!(support::flag_value(&argv, "--max-rounds"), Some("3"));
    assert_eq!(support::flag_value(&argv, "--hp-patch"), Some("999"));
    let _ = fs::remove_dir_all(&work);
}

#[test]
fn a_scripted_case_uses_the_script_scout_and_its_party_fixture() {
    let mut case = Case::new("s", "script", Some(0x2C), 2);
    case.keep = Some(1);
    case.formation = Some(0x164);
    case.script = Some(json!({
        "defaults": { "hp": 999, "max_hp": 999 },
        "rounds": [{ "1": { "command": "defend" } }]
    }));
    let work = support::temp_dir("air-castle-script");
    let mut raw = vec![0u8; 0x10000];
    raw[0xF40A..0xF40F].copy_from_slice(&[1, 255, 255, 255, 255]);
    let state = work.join("state.bin");
    fs::write(&state, &raw).unwrap();
    let scout = work.join("script-scout.json");
    fs::write(
        &scout,
        serde_json::to_string(&json!({
            "battle_first": 100,
            "script_state": {
                "path": state.to_string_lossy(),
                "sha256": sha256_bytes(&raw),
            }
        }))
        .unwrap(),
    )
    .unwrap();
    let argv = air_castle::capture_argv(&case, &work, None).unwrap();
    let commands = support::read_json(&work.join("s").join("commands.json"));
    assert_eq!(
        support::flag_value(&argv, "--scout"),
        Some(scout.to_string_lossy().as_ref())
    );
    let patches: Vec<&str> = argv
        .windows(2)
        .filter_map(|p| (p[0] == "--ram-patch").then_some(p[1].as_str()))
        .collect();
    let prefixes: Vec<Vec<&str>> = patches
        .iter()
        .map(|p| p.split(':').take(2).collect())
        .collect();
    assert_eq!(
        prefixes,
        vec![vec!["101", "FFFFF580"], vec!["101", "FFFFF5C0"]]
    );
    let payload = patches[0].split(':').nth(2).unwrap();
    assert_eq!(&payload[28..36], "03e703e7");
    assert_eq!(commands["repeat_last"], json!(true));

    // A changed scout state is refused, not used.
    fs::write(&state, b"changed").unwrap();
    let err = air_castle::capture_argv(&case, &work, None).unwrap_err();
    assert!(err.contains("changed"), "{err}");
    let _ = fs::remove_dir_all(&work);
}
