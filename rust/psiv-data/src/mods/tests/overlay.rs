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

#[test]
fn unordered_overlay_scenes_with_same_event_id_are_refused_while_ordered_and_identical_succeed() {
    let (_scratch, base, mods) = synthetic("overlay-scenes-semantic");
    let first = init_mod(&mods, "first", &json!({}));
    let second = init_mod(&mods, "second", &json!({}));

    let scene_a = "scene 0x0200\nname first_scene\nset_mod_flag first:seen true\nend\n";
    let scene_b = "scene 0x0200\nname second_scene\nset_mod_flag second:seen true\nend\n";
    super::super::test_fixtures::write_file(&first, "scenes/a.script", scene_a.as_bytes());
    super::super::test_fixtures::write_file(&second, "scenes/b.script", scene_b.as_bytes());

    // Unordered overlays defining different programs for the same event_id fail closed.
    let err = boot(&base, &mods, &all_on(&["first", "second"])).unwrap_err();
    assert_eq!(err.mod_id, "second", "{err}");
    assert_eq!(err.file, "scenes/b.script", "{err}");
    assert!(
        err.detail.contains("scene:0x0200") && err.detail.contains("load_after"),
        "{err}"
    );

    // Identical compiled programs across unordered overlays classify as redundant and succeed.
    super::super::test_fixtures::write_file(&second, "scenes/b.script", scene_a.as_bytes());
    let (overlay, _) = boot(&base, &mods, &all_on(&["first", "second"])).unwrap();
    assert_eq!(
        overlay.mod_scene_source(0x0200),
        Some(("second", "scenes/b.script"))
    );

    // Different programs succeed when ordered via `load_after`, `requires`, or `load_before`.
    super::super::test_fixtures::write_file(&second, "scenes/b.script", scene_b.as_bytes());
    for (first_extra, second_extra) in [
        (json!({}), json!({"load_after": ["first"]})),
        (json!({}), json!({"requires": {"first": "*"}})),
        (json!({"load_before": ["second"]}), json!({})),
    ] {
        write_json(
            &first,
            MOD_MANIFEST_FILE,
            &super::super::test_fixtures::overlay_json("first", &first_extra),
        );
        write_json(
            &second,
            MOD_MANIFEST_FILE,
            &super::super::test_fixtures::overlay_json("second", &second_extra),
        );
        let (overlay, _) = boot(&base, &mods, &all_on(&["first", "second"])).unwrap();
        assert_eq!(
            overlay.mod_scene_source(0x0200),
            Some(("second", "scenes/b.script"))
        );
        assert_eq!(overlay.mod_scenes()[&0x0200].name, "second_scene");
    }
}

#[test]
fn deferred_symbolic_scenes_keep_true_layer_order_and_conflict_rules() {
    let (_scratch, base, mods) = synthetic("overlay-scenes-deferred");
    // Layer 1 uses symbolic `Monomate` (deferred until pack tables load).
    // Layer 2 uses numeric `125` (compiled immediately) and loads after Layer 1.
    let lower = init_mod(&mods, "lower", &json!({}));
    let upper = init_mod(&mods, "upper", &json!({"load_after": ["lower"]}));

    let symbolic_scene =
        "scene 0x0210\nname lower_symbolic\nadd_item Monomate\nset_mod_flag lower:ran true\nend\n";
    let numeric_scene =
        "scene 0x0210\nname upper_numeric\nadd_item 125\nset_mod_flag upper:ran true\nend\n";
    super::super::test_fixtures::write_file(&lower, "scenes/sym.script", symbolic_scene.as_bytes());
    super::super::test_fixtures::write_file(&upper, "scenes/num.script", numeric_scene.as_bytes());

    let (overlay, _) = boot(&base, &mods, &all_on(&["lower", "upper"])).unwrap();
    assert_eq!(
        overlay.mod_scene_source(0x0210),
        Some(("upper", "scenes/num.script")),
        "deferred lower-layer symbolic script must not overwrite higher-layer immediate script"
    );
    assert_eq!(overlay.mod_scenes()[&0x0210].name, "upper_numeric");

    // Unordered overlays with one deferred symbolic scene and one immediate scene are refused.
    write_json(
        &upper,
        MOD_MANIFEST_FILE,
        &super::super::test_fixtures::overlay_json("upper", &json!({})),
    );
    let err = boot(&base, &mods, &all_on(&["lower", "upper"])).unwrap_err();
    assert_eq!(err.mod_id, "upper", "{err}");
    assert!(err.detail.contains("scene:0x0210"), "{err}");

    // Intra-pack duplicate between an immediate scene and a deferred symbolic scene is refused.
    let dup_mod = init_mod(&mods, "dup", &json!({}));
    super::super::test_fixtures::write_file(
        &dup_mod,
        "scenes/a_num.script",
        numeric_scene.as_bytes(),
    );
    super::super::test_fixtures::write_file(
        &dup_mod,
        "scenes/b_sym.script",
        symbolic_scene.as_bytes(),
    );
    let err = boot(&base, &mods, &all_on(&["dup"])).unwrap_err();
    assert_eq!(err.mod_id, "dup", "{err}");
    assert!(
        err.detail.contains("duplicate") && err.detail.contains("scene:0x0210"),
        "{err}"
    );
}

#[test]
fn total_conversion_root_scenes_participate_at_layer_zero_and_allow_overlay_override() {
    let (_scratch, base, mods) = synthetic("overlay-tc-scenes");
    let tc = mods.join("conv");
    write_synthetic_pack(&tc);
    let mut manifest = super::super::test_fixtures::overlay_json("conv", &json!({}));
    manifest["kind"] = json!("total_conversion");
    write_json(&tc, MOD_MANIFEST_FILE, &manifest);

    // Total conversion supplies both an immediate scene and a deferred symbolic scene.
    let tc_immediate = "scene 0x0220\nname tc_intro\nset_mod_flag conv:intro true\nend\n";
    let tc_symbolic = "scene 0x0221\nname tc_gift\nadd_item Monomate\nend\n";
    super::super::test_fixtures::write_file(&tc, "scenes/intro.script", tc_immediate.as_bytes());
    super::super::test_fixtures::write_file(&tc, "scenes/gift.script", tc_symbolic.as_bytes());

    // Loading the total conversion alone exposes both root scenes.
    let (overlay, _) = boot(&base, &mods, &all_on(&["conv"])).unwrap();
    assert!(overlay.has_total_conversion());
    assert_eq!(
        overlay.mod_scene_source(0x0220),
        Some(("conv", "scenes/intro.script"))
    );
    assert_eq!(
        overlay.mod_scene_source(0x0221),
        Some(("conv", "scenes/gift.script"))
    );

    // An overlay overrides the TC root's scene cleanly without requiring `load_after`.
    let addon = init_mod(&mods, "addon", &json!({}));
    let addon_override = "scene 0x0220\nname addon_intro\nset_mod_flag addon:intro true\nend\n";
    super::super::test_fixtures::write_file(
        &addon,
        "scenes/intro_override.script",
        addon_override.as_bytes(),
    );
    let (overlay, _) = boot(&base, &mods, &all_on(&["conv", "addon"])).unwrap();
    assert_eq!(
        overlay.mod_scene_source(0x0220),
        Some(("addon", "scenes/intro_override.script"))
    );
    assert_eq!(overlay.mod_scenes()[&0x0220].name, "addon_intro");
    assert_eq!(
        overlay.mod_scene_source(0x0221),
        Some(("conv", "scenes/gift.script"))
    );
}

#[test]
fn resolve_candidates_all_candidates_and_stack_fingerprint_delegate_to_kit_content() {
    let (_scratch, base, mods) = synthetic("overlay-candidates-fp");
    super::super::test_fixtures::write_file(&base, "audio/bgm/0x81.wav", b"root-wav");
    let low = init_mod(&mods, "low", &json!({}));
    let high = init_mod(&mods, "high", &json!({"load_after": ["low"]}));
    write_mod_asset(&low, "audio/bgm/Title.ogg", b"low-ogg");
    write_mod_asset(&low, "audio/bgm/0x81.wav", b"low-wav");
    write_mod_asset(&high, "audio/bgm/0x81.wav", b"high-wav");

    let (overlay, _) = boot(&base, &mods, &all_on(&["low", "high"])).unwrap();
    let candidates = [
        "audio/bgm/Title.ogg",
        "audio/bgm/Title.wav",
        "audio/bgm/0x81.ogg",
        "audio/bgm/0x81.wav",
    ];
    assert_eq!(
        overlay.resolve_candidates(&candidates),
        Some(high.join("assets/audio/bgm/0x81.wav"))
    );
    assert_eq!(
        overlay.resolve_all_candidates(&candidates),
        vec![
            high.join("assets/audio/bgm/0x81.wav"),
            low.join("assets/audio/bgm/Title.ogg"),
            low.join("assets/audio/bgm/0x81.wav"),
            base.join("audio/bgm/0x81.wav"),
        ]
    );

    let fp1 = overlay
        .stack_fingerprint()
        .expect("composed stack exposes fingerprint")
        .unwrap();
    assert_eq!(fp1.packs.len(), 3);
    assert_eq!(fp1.packs[0].id.as_str(), "psiv");
    assert_eq!(fp1.packs[1].id.as_str(), "low");
    assert_eq!(fp1.packs[2].id.as_str(), "high");
    assert_eq!(fp1.sha256.len(), 64);

    // Mutating an asset changes the stack fingerprint deterministically.
    write_mod_asset(&high, "audio/bgm/0x81.wav", b"high-wav-v2");
    let (overlay2, _) = boot(&base, &mods, &all_on(&["low", "high"])).unwrap();
    let fp2 = overlay2.stack_fingerprint().unwrap().unwrap();
    assert_ne!(fp1.sha256, fp2.sha256);
}

#[test]
fn three_layer_deferred_symbolic_middle_layer_matches_numeric_conflict_resolution() {
    let (_scratch, base, mods) = synthetic("overlay-3layer-deferred");
    let a = init_mod(&mods, "mod_a", &json!({}));
    let b = init_mod(&mods, "mod_b", &json!({}));
    let c = init_mod(&mods, "mod_c", &json!({"load_after": ["mod_b"]}));

    // A supplies immediate numeric scene X (item 125 = Monomate).
    let scene_x_num = "scene 0x0230\nname shared_x\nadd_item 125\nend\n";
    // B supplies identical scene X using symbolic item ID (deferred until tables load).
    let scene_x_sym = "scene 0x0230\nname shared_x\nadd_item Monomate\nend\n";
    // C supplies scene Y and declares load_after: ["mod_b"].
    let scene_y = "scene 0x0230\nname final_y\nset_mod_flag mod_c:ran true\nend\n";

    super::super::test_fixtures::write_file(&a, "scenes/x.script", scene_x_num.as_bytes());
    super::super::test_fixtures::write_file(&b, "scenes/x.script", scene_x_sym.as_bytes());
    super::super::test_fixtures::write_file(&c, "scenes/y.script", scene_y.as_bytes());

    let (overlay_sym, _) = boot(&base, &mods, &all_on(&["mod_a", "mod_b", "mod_c"]))
        .expect("symbolic middle layer must classify identically to numeric");
    assert_eq!(overlay_sym.mod_scenes()[&0x0230].name, "final_y");
    assert_eq!(
        overlay_sym.mod_scene_source(0x0230),
        Some(("mod_c", "scenes/y.script"))
    );

    // Replace B's symbolic spelling with numeric spelling: must match identically.
    super::super::test_fixtures::write_file(&b, "scenes/x.script", scene_x_num.as_bytes());
    let (overlay_num, _) = boot(&base, &mods, &all_on(&["mod_a", "mod_b", "mod_c"]))
        .expect("numeric middle layer succeeds");
    assert_eq!(overlay_sym.mod_scenes(), overlay_num.mod_scenes());
}

#[test]
fn base_root_scenes_do_not_activate_when_unrelated_cosmetic_overlay_is_enabled() {
    let (_scratch, base, mods) = synthetic("overlay-base-scenes-isolated");
    let root_scene = "scene 0x0240\nname hidden_root_scene\nset_mod_flag psiv:s true\nend\n";
    super::super::test_fixtures::write_file(&base, "scenes/root.script", root_scene.as_bytes());

    let (standalone, _) = boot(&base, &mods, &ModSettings::default()).unwrap();
    assert!(standalone.mod_scenes().is_empty());

    // Enabling an unrelated cosmetic overlay must NOT suddenly activate base root scenes.
    let art = init_mod(&mods, "art_only", &json!({}));
    write_mod_asset(&art, "audio/bgm/0x81.wav", b"cosmetic-wav");
    let (with_art, _) = boot(&base, &mods, &all_on(&["art_only"])).unwrap();
    assert!(
        with_art.mod_scenes().is_empty(),
        "base root scenes must stay inactive under cosmetic overlays"
    );
}

#[test]
fn load_paths_rejects_explicit_path_aliasing_installed_root() {
    let (_scratch, base, _mods) = synthetic("overlay-explicit-root-alias");
    let err = load_paths(&base, std::slice::from_ref(&base))
        .expect_err("explicitly naming the installed root must fail");
    assert!(
        err.detail.contains("duplicates the installed root"),
        "expected duplicate-root error, got: {err}"
    );
}
