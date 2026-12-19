//! Early event-boss capture recipe and fixture checks.

#[path = "sweep_support/mod.rs"]
mod support;

use psiv_oracle::host_binary::repo_root;
use psiv_oracle::paths::join_rel;
use psiv_oracle::sweep::event_bosses;
use psiv_oracle::sweep::forced_cases::{FIXTURE_ROOT_REL, observed};
use psiv_oracle::sweep::party_fixture::patches;
use serde_json::json;

#[test]
fn committed_captures_show_every_required_enemy_action() {
    let fixture_root = join_rel(&repo_root(), FIXTURE_ROOT_REL).join("event_bosses");
    for case in event_bosses::cases() {
        let fixture = support::read_json(&fixture_root.join(format!("{}.json", case.name)));
        assert!(observed(&case, &fixture).is_some(), "{}", case.name);
        assert_eq!(
            fixture["rounds"].as_array().unwrap().len() as i64,
            case.kept(),
            "{}",
            case.name
        );
        assert_eq!(
            fixture["formation"]["event_battle_index"].as_i64(),
            case.event,
            "{}",
            case.name
        );
        assert!(case.script.is_some(), "{}", case.name);

        // Negative control: moving the required ability to a party actor fails.
        let mut missing = fixture;
        for round in missing["rounds"].as_array_mut().unwrap() {
            for action in round["actions"].as_array_mut().unwrap() {
                if action.get("ability").and_then(|v| v.as_i64()) == case.ability {
                    action["actor"] = json!(1);
                }
            }
        }
        assert!(observed(&case, &missing).is_none(), "{}", case.name);
    }
}

#[test]
fn inventory_fixture_is_bounded_and_explicit() {
    let mut raw = vec![0u8; 65536];
    raw[0xF40A..0xF40F].copy_from_slice(&[255; 5]);
    let case = json!({ "rounds": [], "inventory": [0x39] });
    assert_eq!(
        patches(&case, &raw, 10).unwrap(),
        vec![format!("10:FFFFF410:39{}", "00".repeat(39))]
    );
    let too_many: Vec<i64> = vec![1; 41];
    for inventory in [
        json!(too_many),
        json!([-1]),
        json!([256]),
        json!([true]),
        json!("39"),
    ] {
        assert!(
            patches(&json!({ "rounds": [], "inventory": inventory }), &raw, 10).is_err(),
            "{inventory}"
        );
    }
}

#[test]
fn zio_runs_the_full_phase_sequence_in_order() {
    let path = join_rel(&repo_root(), FIXTURE_ROOT_REL)
        .join("event_bosses")
        .join("zio_phases.json");
    let fixture = support::read_json(&path);
    let actions: Vec<i64> = fixture["rounds"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|r| r["actions"].as_array().unwrap())
        .filter(|a| a["actor"].as_i64().unwrap() > 5)
        .map(|a| a["ability"].as_i64().unwrap())
        .collect();
    assert_eq!(actions, vec![0x6B, 0x53, 0x54]);
    assert_eq!(fixture["formation"]["priority"].as_i64(), Some(255));
    assert_eq!(fixture["rounds"][0]["commands"], json!([]));
}

#[test]
fn psycho_wand_executes_and_changes_zios_form() {
    let path = join_rel(&repo_root(), FIXTURE_ROOT_REL)
        .join("event_bosses")
        .join("zio_psycho.json");
    let fixture = support::read_json(&path);
    let items: Vec<i64> = fixture["rounds"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|r| r["actions"].as_array().unwrap())
        .filter(|a| a["actor"].as_i64().unwrap() <= 5 && a["kind"].as_str() == Some("item"))
        .map(|a| a["ability"].as_i64().unwrap())
        .collect();
    assert_eq!(items, vec![0x39]);
    assert_eq!(
        fixture["formation"]["enemies"][0]["enemy_id"].as_i64(),
        Some(139)
    );
    let seated: Vec<i64> = fixture["rounds"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|r| r["state_after"].as_array().unwrap())
        .filter(|s| s["id"].as_i64().unwrap() > 5)
        .filter_map(|s| s.get("enemy_id").and_then(|v| v.as_i64()))
        .collect();
    assert!(seated.contains(&140));
}
