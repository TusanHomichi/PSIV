//! Composition over the synthetic pack: what a run reads after the kit
//! merges the active packs, and PSIV's own rules on the result.

use super::super::test_fixtures::{write_mod_asset, write_mod_patch};
use super::*;
use std::collections::BTreeMap;

/// Every file under `dir` with its bytes, to prove a load wrote nothing.
fn snapshot(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut out = BTreeMap::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for entry in fs::read_dir(&d).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else {
                out.insert(path.clone(), fs::read(&path).unwrap());
            }
        }
    }
    out
}

#[test]
fn patches_assets_and_dialogue_shorthands_compose_without_touching_any_pack() {
    let (_scratch, base, mods) = synthetic("overlay-compose");
    let tune = init_mod(&mods, "tune", &json!({}));
    write_mod_patch(
        &tune,
        "battle/enemies.json",
        &json!({"enemies": {"10": {"hp": 99}}}),
    );
    write_mod_patch(
        &tune,
        "dialogue/trees.json",
        &json!({"trees": {"1": {"entries": {
            "1": {"replace": [["Original", "Edited"]]},
            "0": {"lines": [["Hello!"], ["Two pages."]]},
            "$add": {"2": {"lines": ["Brand new."]}}
        }}}}),
    );
    write_mod_asset(&tune, "maps/010_Piata_over.png", b"tuned-over");
    let before = (snapshot(&base), snapshot(&mods));

    let (overlay, validated) = boot(&base, &mods, &all_on(&["tune"])).unwrap();
    let enemies = &validated.battle_files.as_ref().unwrap().enemies.enemies;
    assert_eq!(enemies[0].hp, 99);
    let dialogue = validated.game_data.dialogue().unwrap();
    assert_eq!(dialogue.entry(1, 1).unwrap().text, "Edited line.");
    let paged = dialogue.entry(1, 0).unwrap();
    assert_eq!(paged.text, "Hello!\nTwo pages.");
    assert_eq!(paged.pages.len(), 2);
    assert_eq!(dialogue.entry(1, 2).unwrap().text, "Brand new.");
    assert_eq!(
        dialogue.tree(1).unwrap().entry_count,
        3,
        "counts are derived"
    );

    assert_eq!(
        overlay.resolve_asset("maps/010_Piata_over.png").unwrap(),
        tune.join("assets/maps/010_Piata_over.png")
    );
    // The art changed and its index image did not: the redirect is stale,
    // so the loaded map draws the new art, while the untouched picture keeps
    // its redirect.
    assert!(
        overlay.map_redirect_is_stale("maps/010_Piata_over.png", "maps/010_Piata_over_indices.png")
    );
    assert!(!overlay.map_redirect_is_stale("maps/010_Piata.png", "maps/010_Piata_indices.png"));
    let piata = validated.game_data.map(crate::MapId(0x010)).unwrap();
    assert_eq!(
        piata.map_update_images.keys().collect::<Vec<_>>(),
        ["maps/010_Piata.png"]
    );
    assert_eq!(before, (snapshot(&base), snapshot(&mods)));
}

/// The party leader's "nothing here" lines (`system_messages.messages`) take
/// the same shorthands as tree entries.
#[test]
fn a_system_message_takes_the_dialogue_shorthands() {
    let (_scratch, base, mods) = synthetic("overlay-system-message");
    let mut trees = read_json(&base.join("dialogue/trees.json"));
    let mut line = trees["trees"][0]["entries"][1].clone();
    line["id"] = json!(0);
    trees["system_messages"] = json!({"messages": [line]});
    write_json(&base, "dialogue/trees.json", &trees);

    let edits = [
        (
            "swap",
            json!({"replace": [["Original", "Edited"]]}),
            "Edited line.",
        ),
        (
            "rewrite",
            json!({"lines": ["Nothing here."]}),
            "Nothing here.",
        ),
    ];
    for (id, edit, said) in edits {
        let pack = init_mod(&mods, id, &json!({}));
        write_mod_patch(
            &pack,
            "dialogue/trees.json",
            &json!({"system_messages": {"messages": {"0": edit}}}),
        );
        let (_, validated) = boot(&base, &mods, &all_on(&[id])).unwrap();
        let dialogue = validated.game_data.dialogue().unwrap();
        assert_eq!(dialogue.nothing_here(0).unwrap().text, said, "{id}");
        fs::remove_dir_all(&pack).unwrap();
    }
}

#[test]
fn a_bad_patch_is_refused_naming_its_mod_file_and_place() {
    let (_scratch, base, mods) = synthetic("overlay-typo");
    let typo = init_mod(&mods, "typo", &json!({}));
    write_mod_patch(
        &typo,
        "battle/enemies.json",
        &json!({"enemies": {"10": {"hpp": 1}}}),
    );
    let err = boot(&base, &mods, &all_on(&["typo"])).unwrap_err();
    assert_eq!(err.mod_id, "typo", "{err}");
    assert!(err.detail.contains("hpp"), "{err}");
    assert!(err.detail.contains("patches/battle/enemies.json"), "{err}");

    // A dialogue shorthand the codec refuses names itself too.
    fs::remove_dir_all(typo.join("patches")).unwrap();
    write_mod_patch(
        &typo,
        "dialogue/trees.json",
        &json!({"trees": {"1": {"entries": {"1": {"replace": [["Missing", "x"]]}}}}}),
    );
    let err = boot(&base, &mods, &all_on(&["typo"])).unwrap_err();
    assert_eq!(err.mod_id, "typo", "{err}");
    assert!(
        err.detail.contains("did not match any text segment"),
        "{err}"
    );
}

#[test]
fn psiv_rules_on_the_composed_pack_refuse_a_dangling_reference() {
    let (_scratch, base, mods) = synthetic("overlay-dangling");
    let cut = init_mod(&mods, "cut", &json!({}));
    // Formation 0 still names enemy 10 after these deletes.
    write_mod_patch(
        &cut,
        "battle/enemies.json",
        &json!({"enemies": {"$delete": [10]}}),
    );
    write_mod_patch(
        &cut,
        "battle/enemy_animations.json",
        &json!({"animations": {"$delete": [10]}}),
    );
    let err = boot(&base, &mods, &all_on(&["cut"])).unwrap_err();
    assert_eq!(
        (err.mod_id.as_str(), err.file.as_str()),
        ("cut", "battle/formations.json"),
        "{err}"
    );
    assert!(
        err.detail.contains("formation 0") && err.detail.contains("10"),
        "{err}"
    );
}

#[test]
fn the_palette_shorthand_needs_an_index_image_as_new_as_the_art() {
    let (_scratch, base, mods) = synthetic("overlay-palette");
    let art = init_mod(&mods, "art", &json!({}));
    write_mod_asset(&art, "maps/010_Piata.png", b"new-art");
    write_mod_asset(&art, "maps/010_Piata_indices.png", b"new-idx");
    write_mod_patch(
        &art,
        "maps/010_Piata.json",
        &json!({"palette": {"maps/010_Piata_over.png": "baked"}}),
    );
    let (overlay, validated) = boot(&base, &mods, &all_on(&["art"])).unwrap();
    assert!(!overlay.map_redirect_is_stale("maps/010_Piata.png", "maps/010_Piata_indices.png"));
    let piata = validated.game_data.map(crate::MapId(0x010)).unwrap();
    assert_eq!(
        piata.map_update_images.keys().collect::<Vec<_>>(),
        ["maps/010_Piata.png"]
    );

    // A later pack replacing the art alone cannot claim the old index.
    let later = init_mod(&mods, "later", &json!({"load_after": ["art"]}));
    write_mod_asset(&later, "maps/010_Piata.png", b"newer-art");
    write_mod_patch(
        &later,
        "maps/010_Piata.json",
        &json!({"palette": {"maps/010_Piata.png": "live"}}),
    );
    let err = boot(&base, &mods, &all_on(&["art", "later"])).unwrap_err();
    assert_eq!(err.mod_id, "later", "{err}");
    assert!(err.detail.contains("no longer matches the art"), "{err}");
}

#[test]
fn an_entry_override_must_name_a_map_and_an_entrance_it_has() {
    let (_scratch, base, mods) = synthetic("overlay-entry");
    init_mod(
        &mods,
        "start",
        &json!({"game": {"psiv": {"entry_map": 0x011}}}),
    );
    let (overlay, _) = boot(&base, &mods, &all_on(&["start"])).unwrap();
    assert_eq!(overlay.entry_override(), Some((0x011, 0)));

    for (id, game, reason) in [
        ("nowhere", json!({"entry_map": 0x0FF}), "does not exist"),
        (
            "far",
            json!({"entry_map": 0x011, "entry_spawn": 9}),
            "out of range",
        ),
    ] {
        let dir = scratch_dir(&format!("overlay-entry-{id}"));
        init_mod(&dir, id, &json!({ "game": { "psiv": game } }));
        let err = boot(&base, &dir, &all_on(&[id])).unwrap_err();
        assert_eq!(err.mod_id, id, "{err}");
        assert!(err.detail.contains(reason), "{err}");
    }
}

#[test]
fn a_total_conversion_replaces_the_root_and_an_addon_layers_on_it() {
    let (_scratch, base, mods) = synthetic("overlay-tc");
    let tc = mods.join("conv");
    write_synthetic_pack(&tc);
    let mut manifest = super::super::test_fixtures::overlay_json("conv", &json!({}));
    manifest["kind"] = json!("total_conversion");
    write_json(&tc, MOD_MANIFEST_FILE, &manifest);
    let mut enemies: serde_json::Value =
        serde_json::from_slice(&fs::read(tc.join("battle/enemies.json")).unwrap()).unwrap();
    enemies["enemies"][0]["hp"] = json!(500);
    write_json(&tc, "battle/enemies.json", &enemies);
    let addon = init_mod(&mods, "addon", &json!({}));
    write_mod_patch(
        &addon,
        "battle/enemies.json",
        &json!({"enemies": {"10": {"attack": {"element": {"id": 2}}}}}),
    );

    // A total conversion found in the folder starts switched off.
    let (overlay, validated) = boot(&base, &mods, &ModSettings::default()).unwrap();
    assert!(!overlay.has_total_conversion());
    assert_eq!(validated.battle_files.unwrap().enemies.enemies[0].hp, 25);

    let (overlay, validated) = boot(&base, &mods, &all_on(&["conv", "addon"])).unwrap();
    assert!(overlay.has_total_conversion());
    assert_eq!(overlay.base_pack(), tc.as_path());
    let enemy = &validated.battle_files.unwrap().enemies.enemies[0];
    assert_eq!(enemy.hp, 500);
    assert_eq!(enemy.attack.element.id, 2);
}

#[cfg(unix)]
#[test]
fn a_symlink_inside_a_mod_never_loads() {
    let (_scratch, base, mods) = synthetic("overlay-symlink");
    let linked = init_mod(&mods, "linked", &json!({}));
    fs::create_dir_all(linked.join("assets/maps")).unwrap();
    std::os::unix::fs::symlink(
        base.join("maps/010_Piata.png"),
        linked.join("assets/maps/010_Piata.png"),
    )
    .unwrap();
    let catalog = ModCatalog::scan(&base, &Selection::Folder(mods.clone())).unwrap();
    assert_eq!(catalog.mods().count(), 0);
    let [bad] = catalog.unreadable() else {
        panic!("{:?}", catalog.unreadable());
    };
    assert!(bad.error.detail.contains("symlink"), "{}", bad.error);
    let (overlay, _) = boot(&base, &mods, &all_on(&["linked"])).unwrap();
    assert!(!overlay.is_modded());
}
