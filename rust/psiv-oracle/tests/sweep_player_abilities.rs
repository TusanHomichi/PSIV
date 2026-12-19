//! Player ability inventory, asm chains, party fixture, and start RAM tests.

#[path = "sweep_support/mod.rs"]
mod support;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::process::ExitCode;

use psiv_oracle::checks::Row;
use psiv_oracle::fixture::observations::battle_start;
use psiv_oracle::fixture::player_state::attach_start_ram;
use psiv_oracle::fixture::roles::animation_hit_pass_actors;
use psiv_oracle::fixture::{Log, RamMap, RamMapField};
use psiv_oracle::force::runs::DEFAULT_RAM_MAP_TSV_REL;
use psiv_oracle::force::script::{party_state, patch_state};
use psiv_oracle::force::script_menu::{party_address, write_map};
use psiv_oracle::force::sha256_bytes;
use psiv_oracle::host_binary::repo_root;
use psiv_oracle::paths::join_rel;
use psiv_oracle::sweep::party_fixture::{patches, require_executed, verify_report};
use psiv_oracle::sweep::player_abilities::{
    self as ledger, PlayerAbilitiesArgs, fresh_engine_with,
};
use psiv_oracle::sweep::player_chains::Chains;
use serde_json::{Value, json};

fn row(kind: &str, id: i64, name: &str) -> Vec<String> {
    vec![
        kind.to_owned(),
        id.to_string(),
        name.to_owned(),
        "Effect (ps4.asm:1)".to_owned(),
        "Object (ps4.asm:2)".to_owned(),
        "single".to_owned(),
        "damage".to_owned(),
        "unsupported".to_owned(),
        "not captured".to_owned(),
        "-".to_owned(),
    ]
}

fn records() -> Value {
    json!({
        "techniques": [{ "id": 1, "display_name": "SAMPLE", "targeting": { "raw": 17 } }],
        "skills": [{ "id": 2, "display_name": "OTHER", "targeting": { "raw": 17 } }],
    })
}

fn engine() -> Vec<Value> {
    vec![
        json!({ "kind": "technique", "id": 1, "battle_supported": true }),
        json!({ "kind": "skill", "id": 2, "battle_supported": true }),
    ]
}

#[test]
fn animation_ids_come_only_from_battle_object_tables() {
    let source = "\
AbilityEffectsOffs:
 dc.w AbilityEffect_None-AbilityEffectsOffs ; 1
AbilityEffect_None:
 rts
BattleObjsGroup6Ptrs:
 dc.l BattleObj_Sample ; $43C
BattleObj_Sample:
 rts
TechObj_Sample:
 move.w #$43C, d0
 bra.w CharTech_LoadBattleObj
TechObj_Next:
 rts
EventTable:
 dc.l Event_Unrelated ; $43C
Event_Unrelated:
 rts
";
    let dir = support::temp_dir("player-chains");
    let path = dir.join("sample.asm");
    fs::write(&path, source).unwrap();
    let chains = Chains::load(&path).unwrap();
    let animation = chains.animation("TechObj_Sample", "TechObj_").unwrap();
    assert!(animation.contains("BattleObj_Sample"), "{animation}");
    assert!(!animation.contains("Event_Unrelated"), "{animation}");
    fs::write(
        &path,
        source.replace("EventTable:", "BattleObjsGroup7Ptrs:"),
    )
    .unwrap();
    let err = Chains::load(&path).err().unwrap();
    assert!(err.contains("duplicate battle object"), "{err}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn learning_uses_earliest_initial_or_progression_level() {
    let characters = vec![json!({
        "character_id": 0,
        "display_name": "Learner",
        "level": 4,
        "techniques": { "known": [{ "id": 1 }] },
        "skills": { "known": [] },
    })];
    let levels = json!({
        "characters": [{
            "character_id": 0,
            "character": "Learner",
            "levels": [
                { "level": 3, "new_technique": { "id": 1 }, "new_skill": { "id": 2 } },
                { "level": 9, "new_technique": { "id": 1 }, "new_skill": null },
            ],
        }],
    });
    let learned = ledger::learn_tables(&characters, &levels).unwrap();
    assert_eq!(learned["technique"][&1][&0].level, 3);
    assert_eq!(learned["skill"][&2][&0].level, 3);
}

#[test]
fn route_maxima_require_a_completed_observed_report() {
    let report = json!({
        "result": "completed",
        "chapters": [
            { "party": [{ "character_id": 0, "level": 2 }] },
            { "party": [{ "character_id": 0, "level": 7 }, { "character_id": 3, "level": 5 }] },
        ],
    });
    let max = ledger::route_levels(&report).unwrap();
    assert_eq!(max, BTreeMap::from([(0, 7), (3, 5)]));
    for bad in [
        json!({ "result": "failed", "chapters": report["chapters"] }),
        json!({ "result": "completed", "chapters": [] }),
        json!({ "result": "completed", "chapters": [{ "party": [{ "character_id": true, "level": 1 }] }] }),
    ] {
        assert!(ledger::route_levels(&bad).is_err(), "{bad}");
    }
}

#[test]
fn ledger_duplicate_or_malformed_rows_are_rejected() {
    let text = format!("| {} |\n", row("technique", 1, "SAMPLE").join(" | "));
    assert_eq!(
        ledger::ledger_rows(&text).unwrap()[&("technique".to_owned(), 1)],
        row("technique", 1, "SAMPLE")
    );
    for bad in [
        format!("{text}{text}"),
        "| technique | 1 | incomplete |".to_owned(),
    ] {
        assert!(ledger::ledger_rows(&bad).is_err(), "{bad}");
    }
}

#[test]
fn saved_grants_are_observed_levels_and_do_not_replace_progression() {
    let mut learned = ledger::learn_tables(
        &[json!({
            "character_id": 0,
            "display_name": "Learner",
            "level": 3,
            "techniques": { "known": [{ "id": 1 }] },
            "skills": { "known": [] },
        })],
        &json!({ "characters": [] }),
    )
    .unwrap();
    let characters = vec![json!({ "character_id": 0, "display_name": "Learner" })];
    let mut report = json!({
        "chapters": [
            { "party": [{ "character_id": 0, "level": 9, "techniques": [1], "skills": [2] }] },
            { "party": [{ "character_id": 0, "level": 7, "techniques": [1], "skills": [2] }] },
        ]
    });
    ledger::include_saved_learning(&mut learned, &report, &characters, &records()).unwrap();
    assert_eq!(learned["technique"][&1][&0].level, 3);
    assert_eq!(learned["technique"][&1][&0].source, None);
    assert_eq!(learned["skill"][&2][&0].level, 7);
    assert_eq!(
        learned["skill"][&2][&0].source.as_deref(),
        Some("route snapshot")
    );

    report["chapters"][0]["party"][0]["skills"] = json!([255]);
    let err =
        ledger::include_saved_learning(&mut learned, &report, &characters, &records()).unwrap_err();
    assert!(err.contains("unknown saved skill 255"), "{err}");
}

#[test]
fn missing_ability_names_it_before_any_rust_process() {
    let root = support::temp_dir("player-missing");
    fs::create_dir_all(root.join("battle")).unwrap();
    fs::write(
        root.join("battle").join("abilities.json"),
        serde_json::to_string(&records()).unwrap(),
    )
    .unwrap();
    let path = root.join("ledger.md");
    fs::write(
        &path,
        format!("| {} |\n", row("technique", 1, "SAMPLE").join(" | ")),
    )
    .unwrap();
    let args = PlayerAbilitiesArgs {
        runtime_pack: root.to_path_buf(),
        ledger: path,
        ..PlayerAbilitiesArgs::default()
    };
    let mut called = false;
    let code = ledger::run_with_engine(&args, |_, _| {
        called = true;
        Ok(engine())
    });
    assert_eq!(code, ExitCode::from(2));
    assert!(!called);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn learners_and_input_hashes_come_from_the_runtime_pack() {
    let root = support::temp_dir("player-pack-hashes");
    fs::create_dir_all(root.join("battle")).unwrap();
    let abilities_doc = records();
    let characters_doc = json!({
        "characters": [{
            "character_id": 0,
            "display_name": "Learner",
            "level": 1,
            "techniques": { "known": [{ "id": 1 }] },
            "skills": { "known": [] },
        }],
    });
    let levels_doc = json!({
        "characters": [{
            "character_id": 0,
            "character": "Learner",
            "levels": [{ "level": 3, "new_technique": null, "new_skill": { "id": 2 } }],
        }],
    });
    for (name, doc) in [
        ("abilities.json", &abilities_doc),
        ("characters.json", &characters_doc),
        ("levels.json", &levels_doc),
    ] {
        fs::write(
            root.join("battle").join(name),
            serde_json::to_string(doc).unwrap(),
        )
        .unwrap();
    }
    let ledger_path = root.join("ledger.md");
    let tech_row = row("technique", 1, "SAMPLE");
    let skill_row = row("skill", 2, "OTHER");
    fs::write(
        &ledger_path,
        format!(
            "| {} |\n| {} |\n",
            tech_row.join(" | "),
            skill_row.join(" | ")
        ),
    )
    .unwrap();
    let asm_path = root.join("sample.asm");
    let report_path = root.join("route.json");
    let report_doc = json!({
        "result": "completed",
        "chapters": [{ "party": [{ "character_id": 0, "level": 5 }] }],
    });
    fs::write(&report_path, serde_json::to_string(&report_doc).unwrap()).unwrap();
    fs::write(&asm_path, "; synthetic asm\n").unwrap();
    let out_path = root.join("out").join("player-abilities.json");
    let fixtures_dir = root.join("fixtures");
    fs::create_dir_all(&fixtures_dir).unwrap();
    let args = PlayerAbilitiesArgs {
        runtime_pack: root.path().to_path_buf(),
        ledger: ledger_path.clone(),
        asm: asm_path.clone(),
        route_report: report_path.clone(),
        fixtures: fixtures_dir,
        out: out_path.clone(),
        update_doc: true,
        require_captures: false,
    };
    let status = ledger::run_with_callbacks(
        &args,
        |_pack, _fresh| Ok(engine()),
        |kind, record| {
            let id = record["id"].as_i64().unwrap();
            let name = record["display_name"].as_str().unwrap();
            Ok(row(kind, id, name))
        },
    );
    assert_eq!(status, ExitCode::SUCCESS);

    let document: Value = serde_json::from_str(&fs::read_to_string(&out_path).unwrap()).unwrap();
    let abilities = document["abilities"].as_array().unwrap();
    assert_eq!(abilities.len(), 2);
    assert_eq!(
        abilities[0]["learners"]["0"],
        json!({ "name": "Learner", "level": 1 })
    );
    assert_eq!(abilities[0]["route"], json!(true));
    assert_eq!(
        abilities[1]["learners"]["0"],
        json!({ "name": "Learner", "level": 3 })
    );
    assert_eq!(abilities[1]["route"], json!(true));

    let inputs = document["inputs"].as_object().unwrap();
    for name in ["abilities.json", "characters.json", "levels.json"] {
        let path = root.join("battle").join(name);
        let key = path.to_string_lossy().into_owned();
        assert_eq!(
            inputs[&key].as_str().unwrap(),
            sha256_bytes(&fs::read(&path).unwrap()),
            "digest mismatch for {name}"
        );
    }
    let updated_ledger = fs::read_to_string(&ledger_path).unwrap();
    assert!(updated_ledger.contains("Learner L1"));
    assert!(updated_ledger.contains("Learner L3"));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn engine_universe_cannot_omit_or_duplicate_an_ability() {
    let rows = BTreeMap::from([
        (("technique".to_owned(), 1), row("technique", 1, "SAMPLE")),
        (("skill".to_owned(), 2), row("skill", 2, "OTHER")),
    ]);
    let learned = BTreeMap::from([
        ("technique".to_owned(), BTreeMap::new()),
        ("skill".to_owned(), BTreeMap::new()),
    ]);
    let all = engine();
    let mut dup = all.clone();
    dup.push(all[0].clone());
    for gates in [all[..1].to_vec(), dup] {
        let err = ledger::inventory(
            &records(),
            &learned,
            &BTreeMap::new(),
            &rows,
            &gates,
            &BTreeMap::new(),
        )
        .unwrap_err();
        assert!(err.contains("decoded ability universe"), "{err}");
    }
}

#[test]
fn successful_cargo_without_fresh_output_cannot_reuse_an_old_inventory() {
    let root = support::temp_dir("player-stale-inv");
    let output = root.join("old.json");
    let expected = serde_json::to_string(&engine()).unwrap();
    fs::write(&output, &expected).unwrap();
    let err = fresh_engine_with(&root, &output, |_argv, _pack, _fresh| {
        Ok((0, "running 0 tests".to_owned()))
    })
    .unwrap_err();
    assert!(err.contains("did not emit fresh output"), "{err}");
    assert_eq!(support::read_json(&output), Value::Array(engine()));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn route_and_status_are_derived_and_update_is_idempotent() {
    let rows = BTreeMap::from([
        (("technique".to_owned(), 1), row("technique", 1, "SAMPLE")),
        (("skill".to_owned(), 2), row("skill", 2, "OTHER")),
    ]);
    let learned = ledger::learn_tables(
        &[json!({
            "character_id": 0,
            "display_name": "Learner",
            "level": 5,
            "techniques": { "known": [{ "id": 1 }] },
            "skills": { "known": [] },
        })],
        &json!({ "characters": [] }),
    )
    .unwrap();
    let values = ledger::inventory(
        &records(),
        &learned,
        &BTreeMap::from([(0, 5)]),
        &rows,
        &engine(),
        &BTreeMap::new(),
    )
    .unwrap();
    assert!(values[0].route);
    assert!(!values[1].route);
    let text = rows
        .values()
        .map(|r| format!("| {} |", r.join(" | ")))
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    let updated = ledger::update(&text, &values);
    assert!(
        updated.contains("implemented | not captured | route; Learner L5"),
        "{updated}"
    );
    assert_eq!(ledger::update(&updated, &values), updated);
}

#[test]
fn capture_counts_executed_party_actions_not_commands_or_enemies() {
    let fixture = json!({
        "formation": {},
        "rounds": [{
            "round": 2,
            "commands": [{ "command": "skill", "ability": 99 }],
            "actions": [
                { "actor": 2, "kind": "skill", "ability": 2, "start_frame": 12 },
                { "actor": 6, "kind": "technique", "ability": 1, "start_frame": 13 },
            ],
        }],
    });
    let dir = support::temp_dir("player-caps");
    fs::write(
        dir.join("case.json"),
        serde_json::to_string(&fixture).unwrap(),
    )
    .unwrap();
    let found = ledger::captures(&dir).unwrap();
    assert_eq!(
        found.keys().cloned().collect::<BTreeSet<_>>(),
        BTreeSet::from([("skill".to_owned(), 2)])
    );
    assert_eq!(found[&("skill".to_owned(), 2)][0].round, 2);
    let err = require_executed(
        &json!({ "rounds": [{ "1": { "command": "skill", "id": 99, "target": 6 } }] }),
        &fixture,
    )
    .unwrap_err();
    assert!(
        err.contains("did not execute") && err.contains("99"),
        "{err}"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn patch_recipes_are_bounded_and_preserve_unrequested_record_bytes() {
    let mut raw = vec![0u8; 65536];
    raw[0xF40A..0xF40F].copy_from_slice(&[1, 255, 255, 255, 255]);
    raw[0xF580] = 77;
    let mut case = json!({
        "defaults": { "tp": 500, "mental": 7 },
        "rounds": [{ "1": { "command": "skill", "id": 2, "target": 6 } }],
    });
    let specs = patches(&case, &raw, 9).unwrap();
    assert_eq!(specs.len(), 2);
    let hex = specs[0].split(':').nth(2).unwrap();
    let first: Vec<u8> = (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
        .collect();
    assert_eq!(first.len(), 64);
    assert_eq!(first[0], 77);
    assert_eq!(u16::from_be_bytes([first[18], first[19]]), 500);
    assert_eq!(&first[27..30], &[7, 7, 7]);
    case["defaults"]["cursor"] = json!(1);
    let err = patches(&case, &raw, 9).unwrap_err();
    assert!(err.contains("unknown party field cursor"), "{err}");
}

#[test]
fn resumed_extraction_rejects_changed_evidence() {
    let dir = support::temp_dir("player-verify-rep");
    let path = dir.join("evidence");
    fs::write(&path, b"stock observation").unwrap();
    let digest = sha256_bytes(b"stock observation");
    let mut obj = serde_json::Map::new();
    for key in ["trace", "log", "rerun_log", "start_ram", "party_script"] {
        obj.insert(key.to_owned(), json!(path.to_string_lossy()));
        obj.insert(format!("{key}_sha256"), json!(digest));
    }
    let report = Value::Object(obj);
    verify_report(&report).unwrap();
    fs::write(&path, b"changed observation").unwrap();
    let err = verify_report(&report).unwrap_err();
    assert!(err.contains("capture trace hash changed"), "{err}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn substituted_party_observations_follow_actual_records() {
    let mut raw = vec![0u8; 65536];
    raw[0xF40A..0xF40F].copy_from_slice(&[1, 0, 2, 255, 255]);
    raw[0xF780] = 99;
    let mut case = json!({
        "characters": [5, 0, 7],
        "rounds": [{ "1": { "command": "defend" }, "2": { "command": "defend" }, "3": { "command": "defend" } }],
    });
    let specs = patches(&case, &raw, 9).unwrap();
    let changed = patch_state(&raw, &specs, 9).unwrap();
    let party = party_state(&changed).unwrap();
    assert_eq!(
        [
            party[&1].character,
            party[&2].character,
            party[&3].character
        ],
        [5, 0, 7]
    );
    assert_eq!(changed[0xF780], 99);
    assert_eq!(party_address("alys_hp", 0xF58E, Some(&party)), 0xF78E);
    assert_eq!(party_address("menu_party_0", 0xF40A, Some(&party)), 0xF40A);

    let dir = support::temp_dir("player-sub-map");
    let out = dir.join("map.tsv");
    let base_tsv = join_rel(&repo_root(), DEFAULT_RAM_MAP_TSV_REL);
    write_map(&base_tsv, &out, Some(&party)).unwrap();
    let json_doc = support::read_json(&out.with_extension("json"));
    let fields: BTreeMap<String, Value> = json_doc["fields"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| (f["name"].as_str().unwrap().to_owned(), f.clone()))
        .collect();
    assert_eq!(fields["alys_hp"]["addr"], "FFFFF78E");
    assert!(
        fs::read_to_string(&out)
            .unwrap()
            .contains("alys_hp\tFFFFF78E\t")
    );
    assert!(fields.len() < 1024);

    case["characters"] = json!([5, 5, 7]);
    let err = patches(&case, &raw, 9).unwrap_err();
    assert!(err.contains("distinct character"), "{err}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn five_member_script_observes_last_two_slots_and_defeat() {
    use psiv_oracle::fixture::observations::wiped_out;
    use psiv_oracle::fixture::state::round_state;
    use psiv_oracle::force::script::PartyMemberState;

    let chars = [0u8, 3, 4, 5, 9];
    let party: BTreeMap<i64, PartyMemberState> = chars
        .iter()
        .enumerate()
        .map(|(i, &ch)| {
            (
                (i + 1) as i64,
                PartyMemberState {
                    character: ch,
                    technique: Vec::new(),
                    skill: Vec::new(),
                    uses: Vec::new(),
                    equipment: Vec::new(),
                    tp: 0,
                    profession: 0,
                },
            )
        })
        .collect();
    let dir = support::temp_dir("player-five");
    let out = dir.join("map.tsv");
    let base_tsv = join_rel(&repo_root(), DEFAULT_RAM_MAP_TSV_REL);
    write_map(&base_tsv, &out, Some(&party)).unwrap();
    let json_doc = support::read_json(&out.with_extension("json"));
    let mut ram_map: RamMap = RamMap::new();
    let mut fields: BTreeMap<String, Value> = BTreeMap::new();
    for f in json_doc["fields"].as_array().unwrap() {
        let name = f["name"].as_str().unwrap().to_owned();
        let hex = f.get("hex").and_then(Value::as_bool).unwrap_or(false);
        ram_map.insert(
            name.clone(),
            RamMapField {
                name: name.clone(),
                hex,
            },
        );
        fields.insert(name, f.clone());
    }
    assert_eq!(fields["party4_hp"]["addr"], "FFFFF78E");
    assert_eq!(fields["party5_hp"]["addr"], "FFFFF98E");
    assert_eq!(fields["party5_player_atk_bat"]["addr"], "FFFFF9A6");
    assert!(fields.len() < 1024);

    let mut row: Row = fields.keys().map(|k| (k.clone(), "0".to_owned())).collect();
    row.insert("frame".to_owned(), "1".to_owned());
    for (i, prefix) in ["alys", "chaz", "hahn", "party4", "party5"]
        .iter()
        .enumerate()
    {
        row.insert(format!("{prefix}_maxhp"), "100".to_owned());
        row.insert(format!("menu_party_{i}"), chars[i].to_string());
    }
    row.insert("party5_hp".to_owned(), "37".to_owned());
    let log = Log::new(vec![row.clone()], ram_map.clone()).unwrap();
    let (members, _) = battle_start(&log, 1).unwrap();
    let char_ids: Vec<Option<i64>> = members.iter().map(|m| m.character_id).collect();
    assert_eq!(char_ids, vec![Some(0), Some(3), Some(4), Some(5), Some(9)]);
    let all_slots_set: BTreeSet<u16> = BTreeSet::from([1, 2, 3, 4, 5]);
    let all_slots_slice: &[u16] = &[1, 2, 3, 4, 5];
    assert_eq!(
        round_state(&log, 1, &all_slots_set)
            .unwrap()
            .unwrap()
            .last()
            .unwrap()
            .hp,
        37
    );
    assert_eq!(wiped_out(&log, all_slots_slice, 1, 1, None).unwrap(), None);

    row.insert("party5_hp".to_owned(), "65511".to_owned());
    let log2 = Log::new(vec![row], ram_map).unwrap();
    assert_eq!(
        wiped_out(&log2, all_slots_slice, 1, 1, None).unwrap(),
        Some(1)
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn animation_hit_pass_keys_on_substituted_character_identity() {
    use psiv_oracle::fixture::observations::PartyMember;
    let party = vec![
        PartyMember {
            id: 1,
            name: "ALYS".to_owned(),
            level: 1,
            hp: 10,
            max_hp: 10,
            tp: 0,
            max_tp: 0,
            status: 0,
            strength: 1,
            mental: 1,
            agility: 1,
            dexterity: 1,
            attack: 1,
            defence: 1,
            experience: 0,
            character_id: Some(5),
            record: Some(Vec::new()),
        },
        PartyMember {
            id: 2,
            name: "CHAZ".to_owned(),
            level: 1,
            hp: 10,
            max_hp: 10,
            tp: 0,
            max_tp: 0,
            status: 0,
            strength: 1,
            mental: 1,
            agility: 1,
            dexterity: 1,
            attack: 1,
            defence: 1,
            experience: 0,
            character_id: Some(9),
            record: Some(Vec::new()),
        },
    ];
    assert_eq!(animation_hit_pass_actors(&party), BTreeSet::from([2]));
}

#[test]
fn scripted_start_uses_live_battle_stats_not_base_stat_columns() {
    use psiv_oracle::fixture::observations::PARTY_NAMES;
    let mut ram_map = RamMap::new();
    let mut row = Row::new();
    row.insert("frame".to_owned(), "1".to_owned());
    for (idx, prefix) in ["alys", "chaz", "hahn"].iter().enumerate() {
        let menu_col = format!("menu_party_{idx}");
        ram_map.insert(
            menu_col.clone(),
            RamMapField {
                name: menu_col.clone(),
                hex: false,
            },
        );
        row.insert(menu_col, "1".to_owned());
        for col in PARTY_NAMES {
            let name = format!("{prefix}_{col}");
            ram_map.insert(
                name.clone(),
                RamMapField {
                    name: name.clone(),
                    hex: false,
                },
            );
            row.insert(name, "1".to_owned());
        }
        for suffix in [
            "str_bat", "men_bat", "dex_bat", "atk_bat", "dfs_bat", "mdfs_bat",
        ] {
            let name = format!("{prefix}_player_{suffix}");
            ram_map.insert(
                name.clone(),
                RamMapField {
                    name: name.clone(),
                    hex: false,
                },
            );
            row.insert(name, "7".to_owned());
        }
    }
    for slot in 1..=4 {
        for suffix in ["maxhp", "hp"] {
            let enemy = format!("e{slot}_{suffix}");
            ram_map.insert(
                enemy.clone(),
                RamMapField {
                    name: enemy.clone(),
                    hex: false,
                },
            );
            row.insert(enemy, "0".to_owned());
        }
    }
    let log = Log::new(vec![row], ram_map).unwrap();
    let (party, enemies) = battle_start(&log, 1).unwrap();
    assert!(enemies.is_empty());
    for member in party {
        assert_eq!(member.strength, 7);
        assert_eq!(member.mental, 7);
        assert_eq!(member.dexterity, 7);
        assert_eq!(member.attack, 7);
        assert_eq!(member.defence, 7);
        assert_eq!(member.hp, 1);
    }
}

#[test]
fn independent_hash_and_csv_cells_are_mandatory() {
    use psiv_oracle::fixture::observations::PartyMember;
    use psiv_oracle::fixture::rolls::RollColumnReport;
    use psiv_oracle::fixture::{Fixture, Formation, Outcome, Provenance, RollTable};

    let mut raw = vec![0u8; 65536];
    raw[0xF40A] = 1;
    let member = PartyMember {
        id: 1,
        name: "ALYS".to_owned(),
        level: 7,
        hp: 10,
        max_hp: 30,
        tp: 8,
        max_tp: 20,
        status: 0,
        strength: 2,
        mental: 3,
        agility: 4,
        dexterity: 5,
        attack: 6,
        defence: 9,
        experience: 0,
        character_id: None,
        record: None,
    };
    for (val, offset, width) in [
        (7u64, 8usize, 2usize),
        (10, 14, 2),
        (30, 16, 2),
        (8, 18, 2),
        (20, 20, 2),
        (0, 22, 1),
        (2, 26, 1),
        (3, 29, 1),
        (4, 32, 1),
        (5, 35, 1),
        (6, 36, 2),
        (9, 40, 2),
    ] {
        if width == 2 {
            raw[0xF580 + offset..0xF580 + offset + 2].copy_from_slice(&(val as u16).to_be_bytes());
        } else {
            raw[0xF580 + offset] = val as u8;
        }
    }
    let dir = support::temp_dir("player-start-ram");
    let path = dir.join("state.bin");
    fs::write(&path, &raw).unwrap();
    let digest = sha256_bytes(&raw);
    let mut fixture = Fixture {
        format_version: 1,
        provenance: Provenance {
            tape: String::new(),
            core: String::new(),
            patch: String::new(),
            trace: String::new(),
            trace_sha256: String::new(),
            log_sha256: String::new(),
            trace_header: None,
            log_header: None,
            battle_frames: [0, 0],
            start_frame: 10,
            priority_frame: None,
            action_end_frame: 0,
            decided_frame: None,
            rewards_frame: 0,
            round_frames: Vec::new(),
            roll_frames: Vec::new(),
            roll_count: 0,
            battle_roll_count: 0,
            outside_roll_count: 0,
            outside_roll_summary: Vec::new(),
            vehicle_battle: false,
            hp_patch: None,
            roll_convention: "",
            roll_column: RollColumnReport {
                agrees: 0,
                subtracts_low_word: 0,
                neither: 0,
            },
            damage_run: 0,
            undetermined: Vec::new(),
            start_ram_sha256: None,
            start_ram_frame: None,
        },
        formation: Formation {
            ambush_chance: 0,
            run_chance: 0,
            drop_rate: 0,
            drop_item: 0,
            enemy_count: 0,
            priority: 0,
            enemies: Vec::new(),
            event_battle_index: None,
        },
        party: vec![member],
        inventory: None,
        animation_hit_pass_ids: Vec::new(),
        vehicle: None,
        rolls: RollTable {
            columns: &[],
            rows: Vec::new(),
        },
        outside_rolls: RollTable {
            columns: &[],
            rows: Vec::new(),
        },
        rounds: Vec::new(),
        outcome: Outcome {
            victory: false,
            defeat: false,
            truncated: false,
            rounds_captured: 0,
            dead_enemy_ids: Vec::new(),
            dead_party_ids: Vec::new(),
            experience_total: 0,
            meseta: 0,
            end_frame: 0,
            victory_frame: 0,
        },
    };
    attach_start_ram(&mut fixture, &path, Some(&digest)).unwrap();
    assert_eq!(fixture.party[0].character_id, Some(1));
    assert_eq!(fixture.party[0].record.as_ref().unwrap().len(), 128);
    for bad in [None, Some("wrong")] {
        let err = attach_start_ram(&mut fixture, &path, bad).unwrap_err();
        assert!(err.0.contains("hash"), "{}", err.0);
    }
    fixture.party[0].tp = 99;
    let err = attach_start_ram(&mut fixture, &path, Some(&digest)).unwrap_err();
    assert!(
        err.0.contains("tp") && err.0.contains("8 != CSV 99"),
        "{}",
        err.0
    );
    let _ = fs::remove_dir_all(&dir);
}
