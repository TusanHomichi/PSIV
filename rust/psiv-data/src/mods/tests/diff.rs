//! `psiv-pack mod diff`: an edited copy of the root exported as a sparse,
//! shareable overlay that loads back to the edit.

use super::*;
use crate::mods::diff::{DiffOptions, diff_packs};
use serde_json::Value;

fn edit_json(pack: &Path, rel: &str, f: impl FnOnce(&mut Value)) {
    let mut value = read_json(&pack.join(rel));
    f(&mut value);
    write_json(pack, rel, &value);
}

/// A synthetic root, an edited copy of it, and where the export goes.
fn edited(name: &str) -> (psiv_testkit::TempDir, PathBuf, PathBuf, PathBuf) {
    let (scratch, base, mods) = synthetic(name);
    let edited = scratch.join("edited");
    copy_tree(&base, &edited);
    (scratch, base, edited, mods.join("export"))
}

#[test]
fn an_edited_copy_exports_a_sparse_mod_that_loads_back_to_the_edit() {
    let (_scratch, base, edited, out) = edited("diff-round-trip");
    edit_json(&edited, "battle/enemies.json", |v| {
        v["enemies"][0]["hp"] = json!(77)
    });
    edit_json(&edited, "dialogue/trees.json", |v| {
        let entry = &mut v["trees"][0]["entries"][1];
        entry["text"] = json!("Edited line.");
        entry["segments"][0]["text"] = json!("Edited line.");
        entry["pages"][0]["lines"][0] = json!("Edited line.");
    });
    fs::write(edited.join("maps/0FF_NewArt.png"), b"original art").unwrap();

    let summary = diff_packs(
        &base,
        &edited,
        &out,
        &export_manifest(),
        DiffOptions::default(),
    )
    .unwrap();
    assert_eq!(
        summary.patches,
        ["battle/enemies.json", "dialogue/trees.json"]
    );
    assert_eq!(summary.assets, ["maps/0FF_NewArt.png"]);
    assert!(summary.derived_items.is_empty());
    assert_eq!(
        read_json(&out.join("patches/battle/enemies.json")),
        json!({"enemies": {"10": {"hp": 77}}})
    );
    // Dialogue text leaves as the shorthand, never as the entry's segments.
    assert_eq!(
        read_json(&out.join("patches/dialogue/trees.json")),
        json!({"trees": {"1": {"entries": {"1": {"replace": [["Original line.", "Edited line."]]}}}}})
    );

    let mods = out.parent().unwrap();
    let (overlay, validated) = boot(&base, mods, &entries(&[("export", true)])).unwrap();
    assert_eq!(validated.battle_files.unwrap().enemies.enemies[0].hp, 77);
    let dialogue = validated.game_data.dialogue().unwrap();
    assert_eq!(dialogue.entry(1, 1).unwrap().text, "Edited line.");
    assert_eq!(
        overlay.resolve_asset("maps/0FF_NewArt.png").unwrap(),
        out.join("assets/maps/0FF_NewArt.png")
    );
}

#[test]
fn inline_formation_enemies_export_and_reload_by_slot() {
    let (_scratch, base, edited, out) = edited("diff-inline-slot");
    let file = "battle/formations.json";
    for root in [&base, &edited] {
        edit_json(root, file, |v| {
            let mut formation = v["formations"][0].clone();
            formation.as_object_mut().unwrap().remove("id");
            formation["label"] = json!("custom");
            formation["rom_offset"] = json!("0x0");
            formation["loaded_by"] = json!("test");
            v["inline_formations"] = json!([formation]);
        });
    }
    edit_json(&edited, file, |v| {
        v["inline_formations"][0]["enemies"][0]["position"] = json!(20);
    });
    diff_packs(
        &base,
        &edited,
        &out,
        &export_manifest(),
        DiffOptions::default(),
    )
    .unwrap();
    assert_eq!(
        read_json(&out.join("patches").join(file)),
        json!({"inline_formations":{"custom":{"enemies":{"1":{"position":20}}}}})
    );
    let (overlay, _) = boot(&base, out.parent().unwrap(), &all_on(&["export"])).unwrap();
    let reloaded: Value = serde_json::from_str(&overlay.read_text(file).unwrap()).unwrap();
    assert_eq!(
        reloaded["inline_formations"],
        read_json(&edited.join(file))["inline_formations"]
    );
}

#[test]
fn a_re_export_replaces_the_previous_files_and_keeps_the_descriptor() {
    let (_scratch, base, edited, out) = edited("diff-re-export");
    edit_json(&edited, "battle/enemies.json", |v| {
        v["enemies"][0]["hp"] = json!(77)
    });
    fs::write(edited.join("maps/0FF_NewArt.png"), b"original art").unwrap();
    let mut manifest = export_manifest();
    manifest.description = Some("first".into());
    diff_packs(&base, &edited, &out, &manifest, DiffOptions::default()).unwrap();

    fs::remove_file(edited.join("maps/0FF_NewArt.png")).unwrap();
    edit_json(&edited, "battle/enemies.json", |v| {
        v["enemies"][0]["hp"] = json!(25)
    });
    edit_json(&edited, "battle/enemies.json", |v| {
        v["enemies"][0]["rewards"]["meseta"] = json!(9)
    });
    let summary = diff_packs(
        &base,
        &edited,
        &out,
        &export_manifest(),
        DiffOptions::default(),
    )
    .unwrap();
    assert!(summary.assets.is_empty());
    assert!(!out.join("assets/maps/0FF_NewArt.png").exists());
    assert_eq!(
        read_json(&out.join("patches/battle/enemies.json")),
        json!({"enemies": {"10": {"rewards": {"meseta": 9}}}})
    );
    // Unset fields keep what the earlier export wrote.
    assert_eq!(
        read_json(&out.join(MOD_MANIFEST_FILE))["description"],
        "first"
    );
}

#[test]
fn an_output_inside_either_pack_is_refused_before_anything_is_written() {
    let (_scratch, base, edited, _) = edited("diff-overlap");
    for out in [edited.join("export"), base.join("export"), base.clone()] {
        let err = diff_packs(
            &base,
            &edited,
            &out,
            &export_manifest(),
            DiffOptions::default(),
        )
        .unwrap_err();
        assert!(err.detail.contains("overlap"), "{err}");
        assert!(!out.join(MOD_MANIFEST_FILE).exists() || out == base);
    }
    assert!(!edited.join("export").exists() && !base.join("export").exists());
}

#[test]
fn replaced_root_art_needs_the_derived_opt_in() {
    let (_scratch, base, edited, out) = edited("diff-derived");
    fs::write(edited.join("maps/010_Piata.png"), b"repainted").unwrap();
    let err = diff_packs(
        &base,
        &edited,
        &out,
        &export_manifest(),
        DiffOptions::default(),
    )
    .unwrap_err();
    assert!(err.detail.contains("--allow-derived"), "{err}");
    assert!(!out.exists(), "a refused export writes nothing");

    let summary = diff_packs(
        &base,
        &edited,
        &out,
        &export_manifest(),
        DiffOptions {
            allow_derived: true,
        },
    )
    .unwrap();
    assert_eq!(summary.assets, ["maps/010_Piata.png"]);
    assert_eq!(
        summary.derived_items.len(),
        1,
        "{:?}",
        summary.derived_items
    );
}

/// `value` without `field`, at any depth.
fn strip(value: &mut Value, field: &str) {
    match value {
        Value::Object(object) => {
            object.remove(field);
            object.values_mut().for_each(|v| strip(v, field));
        }
        Value::Array(items) => items.iter_mut().for_each(|v| strip(v, field)),
        _ => {}
    }
}

#[test]
fn a_new_map_exports_as_a_mod_writes_it_and_loads_back() {
    let (_scratch, base, edited, out) = edited("diff-new-map");
    // The Academy copied to a free id, as an author would in the edited
    // pack: the builder's `format_version` and cartridge fields included.
    let mut map = read_json(&base.join("maps/011_PiataAcademy.json"));
    map["id"] = json!(0x0FE);
    map["symbol"] = json!("NewTown");
    map["png"] = json!("maps/0FE_NewTown.png");
    map["npcs"] = json!([]);
    assert!(map.get("format_version").is_some() && map.get("id_hex").is_some());
    write_json(&edited, "maps/0FE_NewTown.json", &map);
    fs::write(edited.join("maps/0FE_NewTown.png"), b"town art").unwrap();

    // Where the cartridge kept a record is no field a mod writes.
    let err = diff_packs(
        &base,
        &edited,
        &out,
        &export_manifest(),
        DiffOptions::default(),
    )
    .unwrap_err();
    assert_eq!(err.file, "maps/0FE_NewTown.json", "{err}");
    assert!(err.detail.contains("id_hex"), "{err}");
    assert!(!out.exists(), "a refused export writes nothing");

    strip(&mut map, "id_hex");
    map.as_object_mut().unwrap().remove("record_offset");
    write_json(&edited, "maps/0FE_NewTown.json", &map);
    let summary = diff_packs(
        &base,
        &edited,
        &out,
        &export_manifest(),
        DiffOptions::default(),
    )
    .unwrap();
    assert_eq!(summary.patches, ["maps/0FE_NewTown.json"]);
    let written = read_json(&out.join("patches/maps/0FE_NewTown.json"));
    assert!(
        written.get("format_version").is_none(),
        "the builder's version is left to the load"
    );

    let (_, validated) = boot(&base, out.parent().unwrap(), &all_on(&["export"])).unwrap();
    let town = validated
        .game_data
        .map(crate::MapId(0x0FE))
        .expect("the new map loads");
    assert_eq!(town.symbol.as_deref(), Some("NewTown"));
}

#[test]
fn re_export_preserves_suppress_retail_triggers_across_entry_map_changes() {
    let (_scratch, base, edited, out) = edited("diff-preserve-suppress");
    let mut enemies = read_json(&base.join("battle/enemies.json"));
    enemies["enemies"][0]["hp"] = json!(55);
    write_json(&edited, "battle/enemies.json", &enemies);

    // First export sets suppress_retail_triggers: true and entry_map: 0x010.
    let first = parse_manifest(&crate::mods::test_fixtures::overlay_json(
        "export",
        &json!({
            "game": {
                "psiv": {
                    "entry_map": 0x010,
                    "entry_spawn": 0,
                    "suppress_retail_triggers": true
                }
            }
        }),
    ))
    .unwrap();
    diff_packs(&base, &edited, &out, &first, DiffOptions::default()).unwrap();

    // Re-export with plain manifest (no entry_map, no suppress flag): keeps both.
    diff_packs(
        &base,
        &edited,
        &out,
        &export_manifest(),
        DiffOptions::default(),
    )
    .unwrap();
    let kept1 = parse_manifest(&read_json(&out.join("mod.json"))).unwrap();
    assert_eq!(kept1.game.entry(), Some((0x010, 0)));
    assert!(kept1.game.suppress_retail_triggers());

    // Re-export changing entry_map (without repeating suppress): still keeps suppress_retail_triggers!
    let updated_entry = parse_manifest(&crate::mods::test_fixtures::overlay_json(
        "export",
        &json!({"game": {"psiv": {"entry_map": 0x011}}}),
    ))
    .unwrap();
    diff_packs(&base, &edited, &out, &updated_entry, DiffOptions::default()).unwrap();
    let kept2 = parse_manifest(&read_json(&out.join("mod.json"))).unwrap();
    assert_eq!(kept2.game.entry(), Some((0x011, 0)));
    assert!(kept2.game.suppress_retail_triggers());
}
