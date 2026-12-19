//! Route ability derivation, scene-scope registry, and ledger block tests.

#[path = "sweep_support/mod.rs"]
mod support;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;

use psiv_oracle::force::read_text_lf;
use psiv_oracle::host_binary::repo_root;
use psiv_oracle::paths::join_rel;
use psiv_oracle::sweep::route_abilities::{
    self as ra, Data, LEDGER_REL, LedgerEntry, PACK_REL, ROUTE_REL, STRETCH_SCENE_MODULE, Scope,
    ScopeRow, Stretch, add_scene_doc, classes, derive, endgame_scene_docs, ledger_classes,
    markdown, module_records, pattern_scope, scene_record, scene_scope, stretch_docs,
    stretch_scope, stretch_scope_with_route, stretches, with_doc_block,
};
use serde_json::{Value, json};

fn sample_data() -> Data {
    let skill = |i: i64| json!({ "id": i, "display_name": format!("S{i}"), "effect_id": 1 });
    Data {
        encounters: BTreeMap::from([
            (
                5,
                json!({
                    "map_id": 5, "mode": "position_grid",
                    "groups_available": [7], "vehicle_groups": [8]
                }),
            ),
            (6, json!({ "map_id": 6, "mode": "none" })),
        ]),
        groups: BTreeMap::from([(7, vec![10; 32]), (8, vec![11; 32])]),
        formations: BTreeMap::from([
            (10, json!({ "enemies": [{ "enemy_id": 1 }] })),
            (11, json!({ "enemies": [{ "enemy_id": 2 }] })),
        ]),
        bosses: BTreeMap::from([(9, json!({ "enemies": [{ "enemy_id": 3 }] }))]),
        enemies: BTreeMap::from([
            (
                1,
                json!({ "symbol": "A", "ai": { "regular_ability_ids": [1, 0], "condition_ids": [4], "conditional_ability_ids": [2] } }),
            ),
            (
                2,
                json!({ "symbol": "B", "ai": { "regular_ability_ids": [3] } }),
            ),
            (
                3,
                json!({ "symbol": "C", "ai": { "regular_ability_ids": [4] } }),
            ),
        ]),
        skills: (1..=4).map(|i| (i, skill(i))).collect(),
        map_symbols: BTreeMap::from([(5, "world".to_owned()), (6, "event".to_owned())]),
    }
}

fn sample_scope() -> Scope {
    let mut found = Scope::default();
    found.add_map(5, "test");
    found.add_map(6, "test");
    found.add_battle(9, "SCENE");
    found
}

fn sample_ledger() -> BTreeMap<i64, LedgerEntry> {
    (1..=4)
        .map(|i| {
            (
                i,
                LedgerEntry {
                    class: "damage".to_owned(),
                    status: "unsupported".to_owned(),
                    section: Some("2".to_owned()),
                    gated: false,
                },
            )
        })
        .collect()
}

fn registered(
    module: &'static str,
    symbol: &'static str,
    maps: Vec<u16>,
    battles: Vec<u16>,
) -> ScopeRow {
    ScopeRow {
        battles,
        event: 1,
        flight_legs: Vec::new(),
        maps,
        module,
        name: symbol,
        symbol,
    }
}

fn sample_registry() -> Vec<ScopeRow> {
    vec![
        registered("post_zio_cutscenes", "ONE", vec![0x15F], vec![8]),
        registered("dezolis_route", "ELSEWHERE", vec![0x20], vec![7]),
        registered("post_zio_cutscenes", "TWO", vec![], vec![9]),
    ]
}

#[test]
fn conditional_vehicle_and_event_only_carriers_all_count() {
    let result = derive(&sample_data(), &sample_scope(), &sample_ledger()).unwrap();
    assert_eq!(result["groups"], json!([7, 8]));
    let ids: Vec<i64> = result["abilities"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["ability"].as_i64().unwrap())
        .collect();
    assert_eq!(ids, vec![1, 2, 3, 4]);
    let last = &result["abilities"][3];
    assert_eq!(last["random_carriers"], json!([]));
    assert_eq!(last["event_carriers"], json!([3]));
    assert_eq!(
        result["abilities"][1]["carriers"],
        json!({ "1": "conditional:4" })
    );
    assert_eq!(result["abilities"][2]["foot_maps"], json!([]));
    assert_eq!(result["abilities"][2]["vehicle_maps"], json!([5]));
}

#[test]
fn negative_controls_each_half_of_the_input_matters() {
    let baseline =
        derive(&sample_data(), &sample_scope(), &sample_ledger()).unwrap()["abilities"].clone();

    let mut broken = sample_data();
    broken.enemies.get_mut(&1).unwrap()["ai"]["conditional_ability_ids"] = json!([]);
    assert_ne!(
        derive(&broken, &sample_scope(), &sample_ledger()).unwrap()["abilities"],
        baseline
    );

    let mut broken = sample_data();
    broken.encounters.get_mut(&5).unwrap()["vehicle_groups"] = json!([]);
    assert_ne!(
        derive(&broken, &sample_scope(), &sample_ledger()).unwrap()["abilities"],
        baseline
    );

    let mut narrow = sample_scope();
    narrow.battles.clear();
    assert_ne!(
        derive(&sample_data(), &narrow, &sample_ledger()).unwrap()["abilities"],
        baseline
    );
}

#[test]
fn unclassified_ability_is_an_error() {
    let mut only_one = BTreeMap::new();
    only_one.insert(1, sample_ledger()[&1].clone());
    let err = derive(&sample_data(), &sample_scope(), &only_one).unwrap_err();
    assert!(err.contains("no inventory classification"), "{err}");
}

#[test]
fn module_records_do_not_import_another_modules_scene() {
    let reg = sample_registry();
    let records = module_records(&reg, "post_zio_cutscenes");
    let names: Vec<&str> = records.iter().map(|(s, _, _)| s.as_str()).collect();
    assert_eq!(names, vec!["ONE", "TWO"]);
    assert_eq!(records[0].1, vec![0x15F]);
    assert_eq!(records[0].2, vec![8]);
    assert_eq!(records[1].1, Vec::<u16>::new());
    assert_eq!(records[1].2, vec![9]);

    let other = module_records(&reg, "dezolis_route");
    assert_eq!(other.len(), 1);
    assert_eq!(other[0].0, "ELSEWHERE");
    assert_eq!(other[0].1, vec![0x20]);
    assert_eq!(other[0].2, vec![7]);
}

#[test]
fn stretch_scenes_are_the_compiled_post_zio_records() {
    let scenes = scene_scope();
    let records = module_records(&scenes, STRETCH_SCENE_MODULE);
    let names: Vec<&str> = records.iter().map(|(s, _, _)| s.as_str()).collect();
    let start = names
        .iter()
        .position(|&n| n == "SPACESHIP_SABOTAGE")
        .unwrap();
    let end = names
        .iter()
        .position(|&n| n == "DARK_FORCE_1_DEFEATED")
        .unwrap();
    assert_eq!(
        &names[start..=end],
        &[
            "SPACESHIP_SABOTAGE",
            "CRASH_LANDING",
            "LANDALE",
            "KURAN_ARRIVAL",
            "NEAR_DARK_FORCE_1",
            "DARK_FORCE_1",
            "DARK_FORCE_1_DEFEATED"
        ]
    );
    let sabotage = records
        .iter()
        .find(|(s, _, _)| s == "SPACESHIP_SABOTAGE")
        .unwrap();
    assert_eq!(sabotage.1, vec![0x18C]);
    assert_eq!(sabotage.2, vec![8]);
}

#[test]
fn named_stretch_reads_the_route_and_the_scenes() {
    let root = repo_root();
    let map = stretches(&root);
    let found = stretch_scope(&map["zelan-kuran"], None).unwrap();
    let battles: Vec<i64> = found.battles.keys().copied().collect();
    assert_eq!(battles, vec![8, 9]);
    for id in 0x190..0x198 {
        assert!(found.maps.contains_key(&id), "missing map {id:#X}");
    }
    assert!(
        found
            .maps
            .values()
            .flat_map(|v| v.iter())
            .any(|w| w.starts_with("chapter "))
    );
    assert!(
        found
            .maps
            .values()
            .flat_map(|v| v.iter())
            .any(|w| w.starts_with("scene "))
    );
}

#[test]
fn chapter_appended_to_the_route_does_not_widen_a_stretch() {
    let root = repo_root();
    let route_text = read_text_lf(&join_rel(&root, ROUTE_REL)).unwrap();
    let original: Value = serde_json::from_str(&route_text).unwrap();
    let mut extended = original.clone();
    extended["chapters"].as_array_mut().unwrap().push(json!({
        "id": "an-appended-chapter",
        "title": "t",
        "source": "s",
        "random_battle_policy": "run_then_win",
        "objectives": [{ "do": "go_to_map", "map": 0x1A0 }],
    }));
    let dir = support::temp_dir("route-append");
    let orig_path = dir.join("original.json");
    let ext_path = dir.join("extended.json");
    fs::write(&orig_path, serde_json::to_string(&original).unwrap()).unwrap();
    fs::write(&ext_path, serde_json::to_string(&extended).unwrap()).unwrap();

    let map = stretches(&root);
    let s1 = stretch_scope_with_route(&map["zelan-kuran"], None, &orig_path, &root)
        .unwrap()
        .maps
        .keys()
        .copied()
        .collect::<Vec<_>>();
    let s2 = stretch_scope_with_route(&map["zelan-kuran"], None, &ext_path, &root)
        .unwrap()
        .maps
        .keys()
        .copied()
        .collect::<Vec<_>>();
    assert_eq!(s1, s2);
    assert!(!s2.contains(&0x1A0));

    let open_ended = Stretch {
        first_chapter: Some("zelan-wren-canceller".to_owned()),
        last_chapter: Some("an-appended-chapter".to_owned()),
        ..Stretch::default()
    };
    let s3 = stretch_scope_with_route(&open_ended, None, &ext_path, &root).unwrap();
    assert!(s3.maps.contains_key(&0x1A0));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn c7_and_endgame_stretches_with_optional_pack() {
    let root = repo_root();
    let map = stretches(&root);
    let c7 = stretch_scope(&map["dezolis-air-castle"], None).unwrap();
    assert_eq!(
        c7.battles.keys().copied().collect::<Vec<_>>(),
        vec![10, 14, 16, 17]
    );
    assert!(c7.maps.contains_key(&0x184));
    assert!(c7.maps.contains_key(&0x173));
    assert!(
        c7.maps
            .values()
            .flat_map(|v| v.iter())
            .any(|w| w.contains("dezolis-ice-digger"))
    );
    assert!(
        !c7.maps
            .values()
            .flat_map(|v| v.iter())
            .any(|w| w.contains("kuran-dark-force-1"))
    );

    let pack_dir = join_rel(&root, PACK_REL);
    if !pack_dir.join("manifest.json").is_file() {
        eprintln!("skipping pack-backed assertions: runtime pack absent");
        return;
    }
    let data = Data::load(&pack_dir).unwrap();
    let ledger = ledger_classes(None).unwrap();
    let c7_res = derive(&data, &c7, &ledger).unwrap();
    let listed: BTreeMap<i64, String> = c7_res["abilities"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| {
            (
                a["ability"].as_i64().unwrap(),
                a["ledger_status"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    for ability in [0x31, 0x3A, 0x5C, 0x5F, 0x60, 0x61, 0x62, 0x64, 0x65] {
        assert!(listed.contains_key(&ability), "{ability:#X}");
    }
    let unsupported: Vec<i64> = listed
        .iter()
        .filter(|(_, s)| *s == "unsupported")
        .map(|(&a, _)| a)
        .collect();
    assert!(unsupported.is_empty(), "{unsupported:?}");

    // Endgame stretch.
    let endgame = stretch_scope(&map["air-castle-ending"], Some(&data)).unwrap();
    let end_res = derive(&data, &endgame, &ledger).unwrap();
    let battles: BTreeMap<i64, Vec<i64>> = end_res["event_battles"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(k, v)| {
            (
                k.parse::<i64>().unwrap(),
                v["enemies"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter_map(Value::as_i64)
                    .collect(),
            )
        })
        .collect();
    for (index, enemy) in [
        (17, 131),
        (18, 132),
        (11, 117),
        (12, 122),
        (22, 120),
        (23, 121),
        (24, 126),
        (25, 127),
    ] {
        assert!(
            battles.get(&index).is_some_and(|e| e.contains(&enemy)),
            "battle {index}"
        );
    }
    assert_eq!(battles[&26], vec![133, 134, 135]);

    let manifest = support::read_json(&join_rel(&pack_dir, "manifest.json"));
    let mut held = Vec::new();
    for entry in manifest["maps"].as_array().unwrap() {
        let map_json = support::read_json(&join_rel(&pack_dir, entry["json"].as_str().unwrap()));
        let map_id = entry["id"].as_i64().unwrap();
        let mode = data
            .encounters
            .get(&map_id)
            .and_then(|e| e.get("mode"))
            .and_then(Value::as_str);
        let drawn = !matches!(mode, None | Some("none") | Some("outside_table"));
        let has_event = map_json["events"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_i64)
            .any(|ev| (0x37..=0x54).contains(&ev));
        if drawn && has_event {
            held.push(map_id);
            assert!(endgame.maps.contains_key(&map_id), "{}", entry["symbol"]);
        }
    }
    assert_eq!(held.len(), 7, "{held:?}");

    // Negative control: without form changes PD2/PD3 ability 0x69 disappears.
    let mut narrow = endgame.clone();
    narrow.battle_enemies.clear();
    let narrow_abs: BTreeSet<i64> = derive(&data, &narrow, &ledger).unwrap()["abilities"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["ability"].as_i64().unwrap())
        .collect();
    let full_abs: BTreeSet<i64> = end_res["abilities"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["ability"].as_i64().unwrap())
        .collect();
    assert!(!narrow_abs.contains(&0x69));
    assert!(full_abs.contains(&0x69));

    // Committed route doc blocks match the derivation.
    let docs = stretch_docs(&root);
    assert_eq!(
        docs.keys().copied().collect::<BTreeSet<_>>(),
        map.keys().copied().collect::<BTreeSet<_>>()
    );
    for (stretch_name, doc_path) in docs {
        let scope = stretch_scope(&map[stretch_name], Some(&data)).unwrap();
        let expected = markdown(&derive(&data, &scope, &ledger).unwrap());
        let text = read_text_lf(&doc_path).unwrap();
        assert_eq!(
            text,
            with_doc_block(&text, &expected).unwrap(),
            "{} is stale",
            doc_path.display()
        );
    }
}

#[test]
fn extra_enemy_needs_a_battle_the_stretch_reaches() {
    let stretch = Stretch {
        extra_enemies: vec![(26, 134, "why".to_owned())],
        ..Stretch::default()
    };
    let err = stretch_scope(&stretch, None).unwrap_err();
    assert!(err.contains("does not reach"), "{err}");
}

#[test]
fn scene_record_requires_matching_module_and_symbol() {
    let reg = sample_registry();
    let (maps, battles) = scene_record(&reg, "post_zio_cutscenes", "TWO").unwrap();
    assert!(maps.is_empty());
    assert_eq!(battles, vec![9]);
    for (module, symbol) in [("dezolis_route", "ONE"), ("post_zio_cutscenes", "ABSENT")] {
        let err = scene_record(&reg, module, symbol).unwrap_err();
        assert!(
            err.contains(&format!("no registered scene {module}::{symbol}")),
            "{err}"
        );
    }
}

#[test]
fn every_endgame_scene_document_names_a_registered_scene() {
    let root = repo_root();
    let docs = endgame_scene_docs(&root);
    let mut scope = Scope::default();
    for doc in &docs {
        add_scene_doc(&mut scope, &join_rel(&root, doc)).unwrap();
    }
    let recorded: Vec<String> = scope
        .scenes
        .iter()
        .map(|s| s["document"].as_str().unwrap().to_owned())
        .collect();
    let expected: Vec<String> = docs
        .iter()
        .map(|d| join_rel(&root, d).to_string_lossy().into_owned())
        .collect();
    assert_eq!(recorded, expected);
    assert!(scope.registry_sha256.is_some());

    let dir = support::temp_dir("route-scene-neg");
    let doc_path = dir.join("scene.md");
    fs::write(
        &doc_path,
        "- **Data:** `dezo_campaign.rs`, `DARK_FORCE_2_DEFEATED`.\n",
    )
    .unwrap();
    let err = add_scene_doc(&mut Scope::default(), &doc_path).unwrap_err();
    assert!(
        err.contains("no registered scene dezo_campaign::DARK_FORCE_2_DEFEATED"),
        "{err}"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn map_outside_encounter_table_draws_nothing_and_unknown_mode_errors() {
    let mut outside = sample_data();
    outside.encounters.insert(
        7,
        json!({ "map_id": 7, "mode": "outside_table", "in_table": false, "group": null }),
    );
    outside.map_symbols.insert(7, "space".to_owned());
    let mut found = sample_scope();
    found.add_map(7, "test");
    let res = derive(&outside, &found, &sample_ledger()).unwrap();
    assert_eq!(res["groups"], json!([7, 8]));
    assert_eq!(
        res["abilities"],
        derive(&sample_data(), &sample_scope(), &sample_ledger()).unwrap()["abilities"]
    );
    outside.encounters.get_mut(&7).unwrap()["mode"] = json!("mystery");
    assert!(derive(&outside, &found, &sample_ledger()).is_err());
}

#[test]
fn pattern_selects_by_symbol_and_missing_data_row_errors() {
    let found = pattern_scope(&sample_data(), "^wor", &[]).unwrap();
    assert_eq!(found.maps.keys().copied().collect::<Vec<_>>(), vec![5]);
    let err = pattern_scope(&sample_data(), "^nothing", &[]).unwrap_err();
    assert!(err.contains("selects no maps"), "{err}");

    let dir = support::temp_dir("route-no-data");
    let doc_path = dir.join("scene.md");
    fs::write(&doc_path, "# a scene with no Data row\n").unwrap();
    let err = pattern_scope(&sample_data(), "^wor", &[doc_path]).unwrap_err();
    assert!(err.contains("no literal scene Data row"), "{err}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn ledger_parsing_and_committed_counts() {
    let text = "\
| `$02` (2) damage-ish name | record | chain | effect | carrier | status/stat effect | unsupported |
| `$03` (3) harmless name | record | chain | effect | carrier | damage † | unsupported |
| `$04` (4) name | record | chain | effect | carrier | — | implemented enemy_damage::resolve_damage_skill |";
    assert_eq!(
        classes(Some(text)).unwrap(),
        BTreeMap::from([
            (2, "status/stat effect".to_owned()),
            (3, "damage".to_owned()),
            (4, "damage".to_owned()),
        ])
    );
    assert!(ledger_classes(Some(text)).unwrap()[&3].gated);

    let sectioned = "\
## 2. Inventory
| `$02` (2) A | s | d | h | c | damage | unsupported |
## 3. Conditional
| `$05` (5) B | s | carriers | 1 Cond | scripted/custom | implemented |
## 4. Where they appear
| `$02` FLAME | damage | 5 | map |";
    assert_eq!(
        classes(Some(sectioned)).unwrap(),
        BTreeMap::from([(2, "damage".to_owned()), (5, "scripted/custom".to_owned())])
    );

    let rows: BTreeMap<i64, LedgerEntry> = ledger_classes(None)
        .unwrap()
        .into_iter()
        .filter(|(_, r)| r.section.as_deref() == Some("2"))
        .collect();
    let count = |word: &str| rows.values().filter(|r| r.status.starts_with(word)).count();
    let (implemented, partial, unsupported) =
        (count("implemented"), count("partial"), count("unsupported"));
    assert_eq!(implemented + partial + unsupported, rows.len());
    let doc = read_text_lf(&join_rel(&repo_root(), LEDGER_REL)).unwrap();
    assert!(
        doc.contains(&format!(
            "**{} distinct nonzero regular ability ids.** {implemented} implemented, {partial} partial",
            rows.len()
        )),
        "summary mismatch"
    );
    assert!(doc.contains(&format!("| unsupported | {unsupported} |")));
    assert!(doc.contains(&format!("| implemented | {implemented}")));
}

#[test]
fn doc_block_update_detects_staleness_and_missing_markers() {
    let text = "intro\n<!-- route_abilities:begin -->\n\nold\n\n<!-- route_abilities:end -->\n";
    let updated = with_doc_block(text, "new").unwrap();
    assert_ne!(text, updated);
    assert!(updated.contains("\n\nnew\n\n"));
    assert!(with_doc_block("no markers here", "new").is_err());

    // Reference `ra::REGISTRY_INPUT` to keep smoke coverage of the module export.
    assert_eq!(ra::REGISTRY_INPUT, "psiv-scene-loads scene-scope");
}
