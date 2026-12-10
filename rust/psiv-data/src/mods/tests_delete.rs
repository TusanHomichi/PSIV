//! Regression tests for `"$delete"` patching, dangling-reference validation,
//! `diff_json` delete round-trips, and manifest field preservation on re-export.

use super::test_fixtures::{init_mod, write_json, write_mod_patch, write_synthetic_pack};
use super::test_prelude::*;
use super::tests_additive::sample_formation;
use super::*;
use psiv_testkit::scratch_dir;
use serde_json::{Value, json};

#[test]
fn delete_removes_records_reconciles_counts_and_rejects_conflicts() {
    let mut formations = json!({
        "format_version": PACK_FORMAT_VERSION,
        "formation_count": 2,
        "boss_formation_count": 0,
        "formations": [
            sample_formation(0, 10),
            sample_formation(1, 10)
        ],
        "boss_formations": []
    });
    apply_json_patch(
        &mut formations,
        &json!({ "formations": { "$delete": [1] } }),
        "battle/formations.json",
    )
    .expect("delete formation 1");
    assert_eq!(formations["formation_count"], json!(1));
    assert_eq!(formations["formations"].as_array().unwrap().len(), 1);

    let mut trees = json!({
        "trees": [{
            "tree": 1,
            "entry_count": 2,
            "entries": [
                {"id": 0, "text": "Zero", "segments": [{"text": "Zero"}], "pages": [{"lines": ["Zero"]}]},
                {"id": 1, "text": "One", "segments": [{"text": "One"}], "pages": [{"lines": ["One"]}]}
            ]
        }],
        "entry_count": 2
    });
    apply_json_patch(
        &mut trees,
        &json!({ "trees": { "1": { "entries": { "$delete": [1] } } } }),
        "dialogue/trees.json",
    )
    .expect("delete tail dialogue entry");
    assert_eq!(trees["entry_count"], json!(1));
    assert_eq!(trees["trees"][0]["entry_count"], json!(1));
    assert_eq!(trees["trees"][0]["entries"].as_array().unwrap().len(), 1);

    // Edit-only table (`battle/characters.json`) rejects $delete.
    let mut chars = json!({ "characters": [{"character_id": 0, "hp": 12}] });
    let err = apply_json_patch(
        &mut chars,
        &json!({ "characters": { "$delete": [0] } }),
        "battle/characters.json",
    )
    .expect_err("edit-only table must reject $delete");
    assert!(err.contains("$delete"), "{err}");

    // Same patch cannot both edit and delete the same record.
    let conflict = apply_json_patch(
        &mut formations,
        &json!({ "formations": { "0": { "escape_chance": 5 }, "$delete": [0] } }),
        "battle/formations.json",
    )
    .expect_err("cannot both edit and delete");
    assert!(conflict.contains("edit and delete"), "{conflict}");

    // Deleting missing key fails cleanly.
    let missing = apply_json_patch(
        &mut formations,
        &json!({ "formations": { "$delete": [99] } }),
        "battle/formations.json",
    )
    .expect_err("missing delete key must fail");
    assert!(missing.contains("99"), "{missing}");
}

#[test]
fn delete_dangling_references_fail_closed_even_when_referencing_table_is_untouched() {
    let scratch = scratch_dir("delete-dangling-refs");
    let base = scratch.join("base");
    write_synthetic_pack(&base);

    // Add an encounter group referencing formation 0, plus a second unreferenced formation 1,
    // and add a map_effects object_dialogue write on Piata referencing dialogue entry 1.
    let mut forms: Value =
        serde_json::from_str(&fs::read_to_string(base.join("battle/formations.json")).unwrap())
            .unwrap();
    forms["formations"]
        .as_array_mut()
        .unwrap()
        .push(sample_formation(1, 10));
    forms["formation_count"] = json!(2);
    forms["encounter_groups"] = json!({
        "group_count": 1,
        "entries_per_group": 2,
        "groups": [{"group": 7, "formation_ids": [0, 0]}]
    });
    write_json(&base, "battle/formations.json", &forms);

    let mut piata: Value =
        serde_json::from_str(&fs::read_to_string(base.join("maps/010_Piata.json")).unwrap())
            .unwrap();
    piata["map_effects"] = json!([{
        "entry": 0,
        "decoded": true,
        "paths": [{
            "gates": [],
            "writes": [{
                "kind": "object_dialogue",
                "object_index": 0,
                "dialogue_id": 1
            }]
        }]
    }]);
    write_json(&base, "maps/010_Piata.json", &piata);

    // 1. Deleting dialogue entry 1 (referenced ONLY by untouched map_effects on Piata)
    //    fails closed and blames the deleting mod even when a later unrelated mod loads.
    let mod_del_update_dlg = init_mod(&scratch.join("mods-a"), "del-dlg-update", 10);
    write_mod_patch(
        &mod_del_update_dlg,
        "dialogue/trees.json",
        &json!({"trees": {"1": {"entries": {"$delete": [1]}}}}),
    );
    let mod_unrelated = init_mod(&scratch.join("mods-a"), "unrelated-later", 20);
    write_mod_patch(
        &mod_unrelated,
        "battle/enemies.json",
        &json!({"enemies": {"10": {"hp": 30}}}),
    );
    let err = PackOverlay::load_validated(
        &base,
        &[
            load_mod(&mod_del_update_dlg).unwrap(),
            load_mod(&mod_unrelated).unwrap(),
        ],
    )
    .expect_err("deleting dialogue entry referenced by untouched map_effects must fail");
    assert_eq!(err.mod_id, "del-dlg-update", "{err}");
    assert!(
        err.detail.contains("map effect entry 0") && err.detail.contains("dialogue_id 1"),
        "{err}"
    );

    // 2. Deleting dialogue entries [0, 1] (referenced by untouched NPC 0 on Piata) fails closed
    //    and attributes the error to the deleting mod, not a later unrelated mod.
    let mod_del_npc_dlg = init_mod(&scratch.join("mods-b"), "del-dlg-npc", 10);
    write_mod_patch(
        &mod_del_npc_dlg,
        "dialogue/trees.json",
        &json!({"trees": {"1": {"entries": {"$delete": [0, 1]}}}}),
    );
    let err = PackOverlay::load_validated(
        &base,
        &[
            load_mod(&mod_del_npc_dlg).unwrap(),
            load_mod(&mod_unrelated).unwrap(),
        ],
    )
    .expect_err("deleting dialogue entry referenced by untouched map NPC must fail");
    assert_eq!(err.mod_id, "del-dlg-npc", "{err}");
    assert!(
        err.detail.contains("npc index 0") && err.detail.contains("dialogue_id 0"),
        "{err}"
    );

    // 3. Deleting formation 0 (referenced by untouched encounter group 7) fails closed.
    let mod_del_form = init_mod(&scratch.join("mods-c"), "del-form", 10);
    write_mod_patch(
        &mod_del_form,
        "battle/formations.json",
        &json!({"formations": {"$delete": [0]}}),
    );
    let err = PackOverlay::load_validated(&base, &[load_mod(&mod_del_form).unwrap()])
        .expect_err("deleting formation referenced by untouched encounter group must fail");
    assert_eq!(err.mod_id, "del-form", "{err}");
    assert!(
        err.detail.contains("encounter group 7") && err.detail.contains('0'),
        "{err}"
    );

    // 4. Positive control: deleting unreferenced formation 1 succeeds.
    let mod_del_unused = init_mod(&scratch.join("mods-d"), "del-unused-form", 10);
    write_mod_patch(
        &mod_del_unused,
        "battle/formations.json",
        &json!({"formations": {"$delete": [1]}}),
    );
    let (_, validated) =
        PackOverlay::load_validated(&base, &[load_mod(&mod_del_unused).unwrap()]).unwrap();
    assert_eq!(
        validated.battle_files.unwrap().formations.formations.len(),
        1
    );
}

#[test]
fn diff_emits_delete_for_additive_tables_round_trips_and_preserves_manifest_fields() {
    // 1. Non-dense additive table (`battle/formations.json`): delete + add round-trips identically
    //    and strips derived `formation_count`.
    let base_forms = json!({
        "format_version": PACK_FORMAT_VERSION,
        "formation_count": 3,
        "boss_formation_count": 0,
        "formations": [
            sample_formation(0, 10),
            sample_formation(1, 10),
            sample_formation(2, 10)
        ],
        "boss_formations": []
    });
    let edited_forms = json!({
        "format_version": PACK_FORMAT_VERSION,
        "formation_count": 3,
        "boss_formation_count": 0,
        "formations": [
            sample_formation(0, 10),
            sample_formation(2, 10),
            sample_formation(10, 10)
        ],
        "boss_formations": []
    });
    let form_patch = diff_json(&base_forms, &edited_forms, "battle/formations.json")
        .expect("diffing deleted + added formation must succeed")
        .expect("non-empty diff");
    assert!(form_patch.get("formation_count").is_none(), "{form_patch}");
    assert_eq!(form_patch["formations"]["$delete"], json!([1]));
    assert_eq!(
        form_patch["formations"]["$add"],
        json!([sample_formation(10, 10)])
    );

    let mut applied_forms = base_forms.clone();
    apply_json_patch(&mut applied_forms, &form_patch, "battle/formations.json").unwrap();
    assert_eq!(applied_forms, edited_forms);

    // Pure delete also strips `formation_count` and round-trips identically.
    let shrunk_forms = json!({
        "format_version": PACK_FORMAT_VERSION,
        "formation_count": 2,
        "boss_formation_count": 0,
        "formations": [
            sample_formation(0, 10),
            sample_formation(2, 10)
        ],
        "boss_formations": []
    });
    let shrink_patch = diff_json(&base_forms, &shrunk_forms, "battle/formations.json")
        .unwrap()
        .unwrap();
    assert!(
        shrink_patch.get("formation_count").is_none(),
        "{shrink_patch}"
    );
    assert_eq!(shrink_patch["formations"]["$delete"], json!([1]));
    let mut applied_shrunk = base_forms;
    apply_json_patch(&mut applied_shrunk, &shrink_patch, "battle/formations.json").unwrap();
    assert_eq!(applied_shrunk, shrunk_forms);

    // 2. Dense additive table (`dialogue/trees.json`): tail delete round-trips and strips counts,
    //    while non-tail delete fails closed.
    let base_trees = json!({
        "entry_count": 3,
        "trees": [{
            "tree": 1,
            "entry_count": 3,
            "entries": [
                {"id": 0, "text": "Zero", "segments": [{"text": "Zero"}], "pages": [{"lines": ["Zero"], "end": "end"}]},
                {"id": 1, "text": "One", "segments": [{"text": "One"}], "pages": [{"lines": ["One"], "end": "end"}]},
                {"id": 2, "text": "Two", "segments": [{"text": "Two"}], "pages": [{"lines": ["Two"], "end": "end"}]}
            ]
        }]
    });
    let edited_trees = json!({
        "entry_count": 1,
        "trees": [{
            "tree": 1,
            "entry_count": 1,
            "entries": [
                {"id": 0, "text": "Zero", "segments": [{"text": "Zero"}], "pages": [{"lines": ["Zero"], "end": "end"}]}
            ]
        }]
    });
    let tree_patch = diff_json(&base_trees, &edited_trees, "dialogue/trees.json")
        .expect("tail delete on dialogue entries must diff cleanly")
        .unwrap();
    assert!(tree_patch.get("entry_count").is_none(), "{tree_patch}");
    assert!(
        tree_patch["trees"]["1"].get("entry_count").is_none(),
        "{tree_patch}"
    );
    assert_eq!(
        tree_patch["trees"]["1"]["entries"]["$delete"],
        json!([1, 2])
    );
    let mut applied_trees = base_trees.clone();
    apply_json_patch(&mut applied_trees, &tree_patch, "dialogue/trees.json").unwrap();
    assert_eq!(applied_trees, edited_trees);

    let non_tail_trees = json!({
        "entry_count": 2,
        "trees": [{
            "tree": 1,
            "entry_count": 2,
            "entries": [
                {"id": 0, "text": "Zero", "segments": [{"text": "Zero"}], "pages": [{"lines": ["Zero"], "end": "end"}]},
                {"id": 2, "text": "Two", "segments": [{"text": "Two"}], "pages": [{"lines": ["Two"], "end": "end"}]}
            ]
        }]
    });
    let non_tail_err = diff_json(&base_trees, &non_tail_trees, "dialogue/trees.json")
        .expect_err("non-tail delete on dense dialogue entries must fail");
    assert!(non_tail_err.contains("contiguous tail"), "{non_tail_err}");

    // 3. Edit-only table (`battle/characters.json`) still rejects deletion in diff_json.
    let base_chars =
        json!({"characters": [{"character_id": 0, "hp": 25}, {"character_id": 1, "hp": 30}]});
    let edited_chars = json!({"characters": [{"character_id": 0, "hp": 25}]});
    let edit_only_err = diff_json(&base_chars, &edited_chars, "battle/characters.json")
        .expect_err("edit-only table must reject deletion");
    assert!(edit_only_err.contains("removing record"), "{edit_only_err}");

    // 4. `diff_packs` preserves existing `dependencies`, `replaces_base`, `entry_map`, and
    //    `entry_spawn` in `<out_dir>/mod.json`.
    let scratch = scratch_dir("diff-preserve-manifest");
    let base = scratch.join("base");
    let edited = scratch.join("edited");
    write_synthetic_pack(&base);
    write_synthetic_pack(&edited);
    let mut edited_enemies_file: Value =
        serde_json::from_str(&fs::read_to_string(edited.join("battle/enemies.json")).unwrap())
            .unwrap();
    edited_enemies_file["enemies"][0]["hp"] = json!(42);
    write_json(&edited, "battle/enemies.json", &edited_enemies_file);

    let out_mod = scratch.join("out-mod");
    let mut existing = ModManifest::new("my-tc", "My TC", "1.0.0");
    existing.dependencies = vec!["core-lib".to_owned()];
    existing.replaces_base = true;
    existing.entry_map = Some(0x010);
    existing.entry_spawn = Some(1);
    init_mod_dir(&out_mod, &existing).unwrap();

    // Re-running diff_packs with a plain CLI-like manifest must preserve those fields.
    let fresh = ModManifest::new("my-tc", "My TC", "1.1.0");
    diff_packs(&base, &edited, &out_mod, &fresh).unwrap();
    let loaded = load_mod(&out_mod).unwrap().manifest;
    assert_eq!(loaded.version, "1.1.0");
    assert_eq!(loaded.dependencies, vec!["core-lib".to_owned()]);
    assert!(loaded.replaces_base);
    assert_eq!(loaded.entry_map, Some(0x010));
    assert_eq!(loaded.entry_spawn, Some(1));
}

#[test]
fn dense_tables_reject_non_tail_deletes_and_allow_contiguous_tail_deletes() {
    let entry = |id: u16, label: &str| json!({"id": id, "text": label, "segments": [{"text": label}], "pages": [{"lines": [label]}]});
    let mut trees = json!({
        "trees": [{
            "tree": 1,
            "entry_count": 3,
            "entries": [entry(0, "Zero"), entry(1, "One"), entry(2, "Two")]
        }],
        "entry_count": 3
    });

    // Deleting a non-tail entry from dense `trees.*.entries` must fail closed.
    let err = apply_json_patch(
        &mut trees,
        &json!({ "trees": { "1": { "entries": { "$delete": [0] } } } }),
        "dialogue/trees.json",
    )
    .expect_err("non-tail dialogue delete must fail");
    assert!(err.contains("dense/positional"), "{err}");
    assert!(err.contains("contiguous tail"), "{err}");
    assert_eq!(trees["trees"][0]["entries"].as_array().unwrap().len(), 3);

    // Non-contiguous gap `[0, 2]` must also fail closed.
    let err = apply_json_patch(
        &mut trees,
        &json!({ "trees": { "1": { "entries": { "$delete": [0, 2] } } } }),
        "dialogue/trees.json",
    )
    .expect_err("non-contiguous dialogue delete must fail");
    assert!(err.contains("contiguous tail"), "{err}");

    // Dense `maps/*.json` `npcs` also rejects non-tail delete.
    let mut map = json!({
        "npcs": [{"index": 0, "x_cell": 1}, {"index": 1, "x_cell": 2}],
        "treasure_chests": [],
        "warps": []
    });
    let err = apply_json_patch(
        &mut map,
        &json!({ "npcs": { "$delete": [0] } }),
        "maps/010_Piata.json",
    )
    .expect_err("non-tail map NPC delete must fail");
    assert!(err.contains("dense/positional"), "{err}");

    // Unsorted multi-element contiguous tail delete `[2, 1]` succeeds on dense table.
    apply_json_patch(
        &mut trees,
        &json!({ "trees": { "1": { "entries": { "$delete": [2, 1] } } } }),
        "dialogue/trees.json",
    )
    .expect("contiguous tail delete must succeed");
    assert_eq!(trees["entry_count"], json!(1));
    assert_eq!(trees["trees"][0]["entry_count"], json!(1));
    assert_eq!(trees["trees"][0]["entries"], json!([entry(0, "Zero")]));

    // Non-dense `battle/formations.json` still allows deleting arbitrary keys.
    let mut formations = json!({
        "format_version": PACK_FORMAT_VERSION,
        "formation_count": 2,
        "boss_formation_count": 0,
        "formations": [sample_formation(0, 10), sample_formation(1, 10)],
        "boss_formations": []
    });
    apply_json_patch(
        &mut formations,
        &json!({ "formations": { "$delete": [0] } }),
        "battle/formations.json",
    )
    .expect("non-dense formation delete of key 0 must succeed");
    assert_eq!(formations["formation_count"], json!(1));
    assert_eq!(formations["formations"].as_array().unwrap().len(), 1);
    assert_eq!(formations["formations"][0]["id"], json!(1));
}
