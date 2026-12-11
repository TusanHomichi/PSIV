//! End-to-end tests for in-memory [`PackOverlay`] resolution (#791).
//!
//! Uses a complete synthetic pack fixture so every guarantee — no
//! `mods/_active_pack` staging directory, untouched `base_pack`, table patches,
//! dialogue shorthands, live-palette map PNG reconciliation, multi-mod asset
//! precedence, path-traversal/symlink rejection, and fail-closed schema
//! attribution — runs deterministically even without a ROM-built `runtime-pack`.

use super::test_fixtures::{write_file, write_synthetic_pack};
use super::test_prelude::*;
use super::*;
use crate::MapId;
use psiv_testkit::scratch_dir;
use std::collections::BTreeMap;

fn snapshot_tree(root: &Path) -> BTreeMap<String, Vec<u8>> {
    kit_pack::walk_files_rel(root, "test", "tree", |_| true)
        .unwrap()
        .into_iter()
        .map(|rel| {
            let bytes = fs::read(root.join(&rel)).unwrap();
            (rel, bytes)
        })
        .collect()
}

#[test]
fn pack_overlay_resolves_in_memory_without_staging_dir_or_mutating_base() {
    let scratch = scratch_dir("full-e2e");
    let base = scratch.join("runtime-pack");
    let mods_dir = scratch.join("mods");
    write_synthetic_pack(&base);
    let base_before = snapshot_tree(&base);

    // Mod A (order 10): raises enemy 10 HP to 50, replaces Piata PNG & academy PNG, edits dialogue.
    let mod_a = mods_dir.join("mod-a");
    let mut man_a = ModManifest::new("mod-a", "Mod A", "1.0.0");
    man_a.order = 10;
    init_mod_dir(&mod_a, &man_a).unwrap();
    write_file(
        &mod_a,
        "patches/battle/enemies.json",
        br#"{"enemies":{"10":{"hp":50}}}"#,
    );
    write_file(
        &mod_a,
        "patches/dialogue/trees.json",
        br#"{
            "trees": {
                "1": {
                    "entries": {
                        "0": {"replace": [["Thank goodness you're safe!", "Glad you're okay!"]]},
                        "1": {"lines": [["Hello!", "Modded!"]]}
                    }
                }
            }
        }"#,
    );
    write_file(&mod_a, "assets/maps/010_Piata.png", b"mod-a-piata-png");
    write_file(
        &mod_a,
        "assets/maps/011_PiataAcademy_F1.png",
        b"mod-a-academy-png",
    );

    // Mod B (order 20): overrides enemy 10 HP to 99 and overrides Piata PNG again.
    let mod_b = mods_dir.join("mod-b");
    let mut man_b = ModManifest::new("mod-b", "Mod B", "2.0.0");
    man_b.order = 20;
    init_mod_dir(&mod_b, &man_b).unwrap();
    write_file(
        &mod_b,
        "patches/battle/enemies.json",
        br#"{"enemies":{"10":{"hp":99}}}"#,
    );
    write_file(&mod_b, "assets/maps/010_Piata.png", b"mod-b-piata-png");

    let discovered = discover_mods(&mods_dir).unwrap();
    assert_eq!(
        discovered
            .iter()
            .map(|m| m.manifest.id.as_str())
            .collect::<Vec<_>>(),
        vec!["mod-a", "mod-b"]
    );

    let (overlay, validated) = PackOverlay::load_validated(&base, &discovered).unwrap();

    // 1. No `mods/_active_pack` staging mirror created, and base_pack untouched.
    assert!(
        !mods_dir.join("_active_pack").exists(),
        "PackOverlay must never create mods/_active_pack"
    );
    assert_eq!(
        snapshot_tree(&base),
        base_before,
        "base pack must remain byte-for-byte untouched"
    );
    assert!(overlay.is_modded());
    assert_eq!(overlay.active_mods().len(), 2);
    assert_eq!(
        overlay.patched_files(),
        &["battle/enemies.json", "dialogue/trees.json"]
    );
    assert_eq!(
        overlay.replaced_assets(),
        &["maps/010_Piata.png", "maps/011_PiataAcademy_F1.png"]
    );

    // 2. Multi-mod table patch precedence (Mod B wins over Mod A) and dialogue shorthands.
    let battle = validated.battle_files.as_ref().unwrap();
    assert_eq!(battle.enemies.enemies[0].hp, 99);
    let dialogue = validated.game_data.dialogue().unwrap();
    let entry0 = dialogue.entry(1, 0).unwrap();
    assert!(entry0.text.contains("Glad you're okay!"), "{}", entry0.text);
    let entry1 = dialogue.entry(1, 1).unwrap();
    assert_eq!(entry1.text, "Hello!\nModded!");

    // 3. Live-palette map PNG reconciliation drops stale redirect in memory without touching base.
    assert!(overlay.map_redirect_is_stale("maps/010_Piata.png", "maps/010_Piata_indices.png"));
    assert!(
        !overlay
            .map_redirect_is_stale("maps/010_Piata_over.png", "maps/010_Piata_over_indices.png")
    );
    let piata = validated.game_data.map(MapId(0x010)).unwrap();
    assert!(!piata.map_update_images.contains_key("maps/010_Piata.png"));
    assert_eq!(
        piata
            .map_update_images
            .get("maps/010_Piata_over.png")
            .map(String::as_str),
        Some("maps/010_Piata_over_indices.png")
    );

    // 4. Asset resolution follows reverse load order before falling back to base_pack.
    assert_eq!(
        overlay.resolve_asset("maps/010_Piata.png"),
        Some(mod_b.join("assets/maps/010_Piata.png"))
    );
    assert_eq!(
        overlay.read_asset_bytes("maps/010_Piata.png").unwrap(),
        b"mod-b-piata-png"
    );
    assert_eq!(
        overlay.resolve_asset("maps/011_PiataAcademy_F1.png"),
        Some(mod_a.join("assets/maps/011_PiataAcademy_F1.png"))
    );
    assert_eq!(
        overlay
            .read_asset_bytes("maps/011_PiataAcademy_F1.png")
            .unwrap(),
        b"mod-a-academy-png"
    );
    assert_eq!(
        overlay.resolve_asset("maps/010_Piata_over.png"),
        Some(base.join("maps/010_Piata_over.png"))
    );
    assert_eq!(
        overlay.read_asset_bytes("maps/010_Piata_over.png").unwrap(),
        b"base-piata-over"
    );

    // 5. In-memory patched JSONs are NOT exposed as raw disk paths via resolve_asset,
    //    preventing callers from accidentally reading unpatched base JSON.
    assert_eq!(overlay.resolve_asset("battle/enemies.json"), None);
    assert_eq!(overlay.resolve_asset("maps/010_Piata.json"), None);
    assert!(
        overlay
            .read_text("battle/enemies.json")
            .unwrap()
            .contains("\"hp\":99")
    );

    // 6. Path traversal & absolute paths are rejected cleanly.
    let parent_escape = ["..", "secret.txt"].join("/");
    for bad in [
        "",
        ".",
        "..",
        parent_escape.as_str(),
        "maps/../../secret.txt",
        "/etc/passwd",
        "\\Windows\\System32",
        "C:/Windows/win.ini",
    ] {
        assert_eq!(overlay.resolve_asset(bad), None, "must reject {bad:?}");
        assert!(!overlay.is_file(bad), "is_file must reject {bad:?}");
        assert!(
            overlay.read_asset_bytes(bad).is_err(),
            "read_asset_bytes must reject {bad:?}"
        );
        assert!(
            overlay.read_text(bad).is_err(),
            "read_text must reject {bad:?}"
        );
    }
}

#[test]
fn pack_overlay_attributes_schema_and_typo_errors_to_offending_mod() {
    let scratch = scratch_dir("error-attr");
    let base = scratch.join("runtime-pack");
    let mods_dir = scratch.join("mods");
    write_synthetic_pack(&base);

    // Good Mod A + Bad Mod B (out-of-range u16 HP): must blame Mod B, not Mod A.
    let mod_a = mods_dir.join("good-a");
    let mut man_a = ModManifest::new("good-a", "Good A", "1.0.0");
    man_a.order = 10;
    init_mod_dir(&mod_a, &man_a).unwrap();
    write_file(
        &mod_a,
        "patches/battle/enemies.json",
        br#"{"enemies":{"10":{"hp":50}}}"#,
    );

    let mod_b = mods_dir.join("bad-b");
    let mut man_b = ModManifest::new("bad-b", "Bad B", "1.0.0");
    man_b.order = 20;
    init_mod_dir(&mod_b, &man_b).unwrap();
    write_file(
        &mod_b,
        "patches/battle/enemies.json",
        br#"{"enemies":{"10":{"hp":70000}}}"#,
    );

    let discovered = discover_mods(&mods_dir).unwrap();
    let err = PackOverlay::load(&base, &discovered).expect_err("HP 70000 must fail closed");
    assert_eq!(err.mod_id, "bad-b");
    assert_eq!(err.file, "battle/enemies.json");
    assert!(err.detail.contains("70000"), "{err}");
    assert!(err.detail.contains("u16"), "{err}");
    assert!(!mods_dir.join("_active_pack").exists());

    // Typo field ("HP": 99) fails closed naming mod, file, and field.
    write_file(
        &mod_b,
        "patches/battle/enemies.json",
        br#"{"enemies":{"10":{"HP":99}}}"#,
    );
    let typo_err = PackOverlay::load(&base, &discovered).expect_err("typo field HP must fail");
    assert_eq!(typo_err.mod_id, "bad-b");
    assert!(typo_err.file.contains("battle/enemies.json"), "{typo_err}");
    assert!(typo_err.detail.contains("HP"), "{typo_err}");
}

#[cfg(unix)]
#[test]
fn pack_overlay_rejects_symlinks_in_mod_assets() {
    let scratch = scratch_dir("asset-symlink");
    let base = scratch.join("runtime-pack");
    write_synthetic_pack(&base);

    let mod_dir = scratch.join("mods/sym-asset");
    init_mod_dir(&mod_dir, &ModManifest::new("sym-asset", "Sym", "1.0.0")).unwrap();
    let external = scratch.join("outside.png");
    fs::write(&external, b"outside").unwrap();
    fs::create_dir_all(mod_dir.join("assets/maps")).unwrap();
    std::os::unix::fs::symlink(&external, mod_dir.join("assets/maps/010_Piata.png")).unwrap();

    let err = PackOverlay::load(&base, &[load_mod(&mod_dir).unwrap()])
        .expect_err("symlink inside mod assets/ must be rejected");
    assert_eq!(err.mod_id, "sym-asset");
    assert!(err.detail.contains("symlinks"), "{err}");
}

#[cfg(unix)]
#[test]
fn pack_overlay_rejects_symlinks_in_mod_scenes() {
    let scratch = scratch_dir("scene-symlink");
    let base = scratch.join("runtime-pack");
    write_synthetic_pack(&base);

    let mod_dir = scratch.join("mods/sym-scene");
    init_mod_dir(
        &mod_dir,
        &ModManifest::new("sym-scene", "SymScene", "1.0.0"),
    )
    .unwrap();
    let external = scratch.join("outside.script");
    fs::write(&external, "scene ExternalScene 0x0040\n  end\n").unwrap();
    fs::create_dir_all(mod_dir.join("scenes")).unwrap();
    std::os::unix::fs::symlink(&external, mod_dir.join("scenes/link.script")).unwrap();

    let err = PackOverlay::load(&base, &[load_mod(&mod_dir).unwrap()])
        .expect_err("symlink inside mod scenes/ must be rejected");
    assert_eq!(err.mod_id, "sym-scene");
    assert_eq!(err.file, "scenes/link.script");
    assert!(err.detail.contains("symlinks"), "{err}");
}

#[test]
fn overlay_loads_mod_scenes_dependencies_entry_override_and_priority_assets() {
    let scratch = scratch_dir("scenes-deps-prio");
    let base = scratch.join("runtime-pack");
    let mods_dir = scratch.join("mods");
    write_synthetic_pack(&base);

    let mod_a = mods_dir.join("base-tc");
    let mut man_a = ModManifest::new("base-tc", "Base TC", "1.0.0");
    man_a.order = 10;
    man_a.replaces_base = true;
    man_a.entry_map = Some(0x010);
    man_a.entry_spawn = Some(0);
    init_mod_dir(&mod_a, &man_a).unwrap();
    write_synthetic_pack(&mod_a.join("assets"));
    write_file(
        &mod_a,
        "scenes/01_intro.script",
        b"scene 0x0042\nname \"Intro A\"\nwait 3\nend\n",
    );
    write_file(&mod_a, "assets/audio/bgm/track_01.ogg", b"ogg-a");

    let mod_b = mods_dir.join("addon");
    let mut man_b = ModManifest::new("addon", "Addon", "1.0.0");
    man_b.order = 20;
    man_b.dependencies = vec!["base-tc".to_owned()];
    init_mod_dir(&mod_b, &man_b).unwrap();
    write_file(
        &mod_b,
        "scenes/01_override.script",
        b"scene 0x0042\nname \"Intro B\"\nfade_in\nend\n",
    );
    write_file(&mod_b, "assets/audio/bgm/track_01.wav", b"wav-b");

    // Reversed user load_order puts `addon` before its dependency `base-tc` -> rejected.
    let bad_settings = crate::ModUserSettings {
        load_order: vec!["addon".to_owned(), "base-tc".to_owned()],
        ..Default::default()
    };
    let dep_err = kit_pack::discover_enabled_mods_with_overrides::<ModManifest>(
        &mods_dir,
        &bad_settings.load_order_overrides(),
    )
    .expect_err("loading dependent before dependency must fail");
    assert!(dep_err.detail.contains("must load before"), "{dep_err}");

    let good_settings = crate::ModUserSettings {
        load_order: vec!["base-tc".to_owned(), "addon".to_owned()],
        ..Default::default()
    };
    let discovered = kit_pack::discover_enabled_mods_with_overrides::<ModManifest>(
        &mods_dir,
        &good_settings.load_order_overrides(),
    )
    .unwrap();
    let overlay = PackOverlay::load(&base, &discovered).unwrap();
    assert!(overlay.has_total_conversion());
    assert_eq!(overlay.entry_override(), Some((0x010, 0)));
    assert_eq!(
        overlay.mod_scenes().get(&0x0042).map(|p| p.name.as_str()),
        Some("Intro B")
    );
    let resolved = overlay
        .resolve_first_by_mod_priority(&[
            "audio/bgm/track_01.ogg".to_owned(),
            "audio/bgm/track_01.wav".to_owned(),
        ])
        .expect("priority resolution finds addon wav");
    assert!(
        resolved.ends_with("addon/assets/audio/bgm/track_01.wav"),
        "{resolved:?}"
    );
}

#[test]
fn explicit_mod_list_overlay_validates_dependencies() {
    let scratch = scratch_dir("overlay-explicit-deps");
    let base = scratch.join("base");
    write_synthetic_pack(&base);

    let mod_a_dir = scratch.join("mods/base-a");
    let man_a = ModManifest::new("base-a", "Base A", "1.0.0");
    init_mod_dir(&mod_a_dir, &man_a).unwrap();

    let mod_b_dir = scratch.join("mods/dep-b");
    let mut man_b = ModManifest::new("dep-b", "Dep B", "1.0.0");
    man_b.dependencies = vec!["base-a".to_owned()];
    init_mod_dir(&mod_b_dir, &man_b).unwrap();

    let mod_a = load_mod(&mod_a_dir).unwrap();
    let mod_b = load_mod(&mod_b_dir).unwrap();

    // Missing dependency in explicit list is rejected.
    let missing_err = PackOverlay::load(&base, std::slice::from_ref(&mod_b))
        .expect_err("explicit list missing dependency must fail");
    assert_eq!(missing_err.mod_id, "dep-b");
    assert!(
        missing_err.detail.contains("missing required dependency"),
        "{missing_err}"
    );

    // Out-of-order explicit list is rejected.
    let order_err = PackOverlay::load(&base, &[mod_b.clone(), mod_a.clone()])
        .expect_err("explicit list loading dependent before dependency must fail");
    assert_eq!(order_err.mod_id, "dep-b");
    assert!(order_err.detail.contains("must load before"), "{order_err}");

    // Properly ordered explicit list loads cleanly.
    let overlay = PackOverlay::load(&base, &[mod_a, mod_b]).expect("ordered deps must load");
    assert_eq!(overlay.active_mods().len(), 2);
}

#[test]
fn entry_override_rejects_missing_map_and_out_of_range_spawn() {
    let scratch = scratch_dir("overlay-entry-override");
    let base = scratch.join("base");
    write_synthetic_pack(&base);

    let bad_map_dir = scratch.join("mods/bad-map");
    let mut bad_map_manifest = ModManifest::new("bad-map", "Bad Map", "1.0.0");
    bad_map_manifest.entry_map = Some(0x9999);
    init_mod_dir(&bad_map_dir, &bad_map_manifest).unwrap();
    let bad_map = load_mod(&bad_map_dir).unwrap();
    let err = PackOverlay::load(&base, &[bad_map])
        .expect_err("entry_map absent from merged pack must fail");
    assert_eq!(err.mod_id, "bad-map");
    assert_eq!(err.file, MOD_MANIFEST_FILE);
    assert!(err.detail.contains("0x9999"), "{err}");
    assert!(err.detail.contains("does not exist"), "{err}");

    let bad_spawn_dir = scratch.join("mods/bad-spawn");
    let mut bad_spawn_manifest = ModManifest::new("bad-spawn", "Bad Spawn", "1.0.0");
    bad_spawn_manifest.entry_map = Some(0x010);
    bad_spawn_manifest.entry_spawn = Some(2);
    init_mod_dir(&bad_spawn_dir, &bad_spawn_manifest).unwrap();
    let bad_spawn = load_mod(&bad_spawn_dir).unwrap();
    let err =
        PackOverlay::load(&base, &[bad_spawn]).expect_err("out-of-range entry_spawn must fail");
    assert_eq!(err.mod_id, "bad-spawn");
    assert_eq!(err.file, MOD_MANIFEST_FILE);
    assert!(err.detail.contains("out of range"), "{err}");

    let ok_dir = scratch.join("mods/ok-entry");
    let mut ok_manifest = ModManifest::new("ok-entry", "OK Entry", "1.0.0");
    ok_manifest.entry_map = Some(0x010);
    ok_manifest.entry_spawn = Some(0);
    init_mod_dir(&ok_dir, &ok_manifest).unwrap();
    let ok_mod = load_mod(&ok_dir).unwrap();
    let overlay = PackOverlay::load(&base, &[ok_mod]).expect("valid entry override loads");
    assert_eq!(overlay.entry_override(), Some((0x010, 0)));
}

#[test]
fn total_conversion_isolates_from_base_pack_layers_addons_and_rejects_conflicts() {
    let scratch = scratch_dir("tc-isolation");
    // Deliberately point `base_pack` at a non-existent directory AND also test
    // against a populated base pack containing a sentinel asset the TC lacks.
    let absent_base = scratch.join("no-such-base-pack");
    let populated_base = scratch.join("retail-base");
    write_synthetic_pack(&populated_base);
    write_file(&populated_base, "maps/retail_only.png", b"retail-secret");

    let mods_dir = scratch.join("mods");
    let tc_dir = mods_dir.join("my-tc");
    let mut tc_man = ModManifest::new("my-tc", "My TC", "1.0.0");
    tc_man.order = 10;
    tc_man.replaces_base = true;
    tc_man.entry_map = Some(0x010);
    init_mod_dir(&tc_dir, &tc_man).unwrap();
    write_synthetic_pack(&tc_dir.join("assets"));
    write_file(&tc_dir, "assets/maps/010_Piata.png", b"tc-custom-town");

    let addon_dir = mods_dir.join("tc-addon");
    let mut addon_man = ModManifest::new("tc-addon", "TC Addon", "1.0.0");
    addon_man.order = 20;
    addon_man.dependencies = vec!["my-tc".to_owned()];
    init_mod_dir(&addon_dir, &addon_man).unwrap();
    write_file(
        &addon_dir,
        "patches/battle/enemies.json",
        br#"{"enemies":{"10":{"hp":77}}}"#,
    );

    let mods = vec![load_mod(&tc_dir).unwrap(), load_mod(&addon_dir).unwrap()];

    // 1. Loads cleanly even when `base_pack` does not exist on disk!
    let (overlay, validated) = PackOverlay::load_validated(&absent_base, &mods)
        .expect("TC must load without any base_pack");
    assert!(overlay.has_total_conversion());
    assert!(overlay.is_isolated_from_base());
    assert_eq!(validated.battle_files.unwrap().enemies.enemies[0].hp, 77);
    assert_eq!(
        overlay.read_asset_bytes("maps/010_Piata.png").unwrap(),
        b"tc-custom-town"
    );

    // 2. Against a populated base pack, retail-only files are completely invisible.
    let overlay_vs_retail = PackOverlay::load(&populated_base, &mods).unwrap();
    assert!(!overlay_vs_retail.is_file("maps/retail_only.png"));
    assert_eq!(
        overlay_vs_retail.resolve_asset("maps/retail_only.png"),
        None
    );
    assert_eq!(
        overlay_vs_retail.resolve_first_by_mod_priority(&["maps/retail_only.png".to_owned()]),
        None
    );

    // 3. Conflicting second TC without dependency fails closed with a crisp error.
    let tc2_dir = mods_dir.join("other-tc");
    let mut tc2_man = ModManifest::new("other-tc", "Other TC", "1.0.0");
    tc2_man.order = 30;
    tc2_man.replaces_base = true;
    init_mod_dir(&tc2_dir, &tc2_man).unwrap();
    write_synthetic_pack(&tc2_dir.join("assets"));
    let conflict = PackOverlay::load(
        &absent_base,
        &[load_mod(&tc_dir).unwrap(), load_mod(&tc2_dir).unwrap()],
    )
    .expect_err("two independent TCs must conflict");
    assert_eq!(conflict.mod_id, "other-tc");
    assert!(
        conflict.detail.contains("conflicting total conversion"),
        "{conflict}"
    );

    // 4. Layered TC that explicitly depends on the base TC succeeds.
    tc2_man.dependencies = vec!["my-tc".to_owned()];
    init_mod_dir(&tc2_dir, &tc2_man).unwrap();
    write_file(&tc2_dir, "assets/maps/010_Piata.png", b"tc2-override");
    let layered = PackOverlay::load(
        &absent_base,
        &[load_mod(&tc_dir).unwrap(), load_mod(&tc2_dir).unwrap()],
    )
    .expect("explicitly layered TC must succeed");
    assert_eq!(
        layered.read_asset_bytes("maps/010_Piata.png").unwrap(),
        b"tc2-override"
    );

    // 5. Incomplete TC missing required core files gives an actionable error.
    let broken_tc = mods_dir.join("broken-tc");
    let mut broken_man = ModManifest::new("broken-tc", "Broken TC", "1.0.0");
    broken_man.replaces_base = true;
    init_mod_dir(&broken_tc, &broken_man).unwrap();
    let err = PackOverlay::load(&populated_base, &[load_mod(&broken_tc).unwrap()])
        .expect_err("TC missing manifest.json must fail even when base_pack has one");
    assert_eq!(err.mod_id, "broken-tc");
    assert_eq!(err.file, "manifest.json");
    assert!(err.detail.contains("isolated from the base pack"), "{err}");
}

#[test]
fn additive_new_mod_map_registers_in_manifest_validates_and_rejects_duplicates() {
    let scratch = scratch_dir("additive-map");
    let base = scratch.join("base");
    write_synthetic_pack(&base);

    let parsed_base: crate::MapRecord =
        serde_json::from_str(&fs::read_to_string(base.join("maps/011_PiataAcademy.json")).unwrap())
            .unwrap();
    let mut new_map: serde_json::Value = serde_json::to_value(&parsed_base).unwrap();
    new_map["id"] = serde_json::json!(0x0200);
    new_map["symbol"] = serde_json::json!("CustomSanctum");
    new_map["png"] = serde_json::json!("maps/200_CustomSanctum.png");
    new_map["warps"] = serde_json::json!([]);
    new_map["npcs"] = serde_json::json!([]);
    new_map["treasure_chests"] = serde_json::json!([]);
    new_map["interaction_areas"] = serde_json::json!([]);
    new_map["custom_triggers"] = serde_json::json!([
        {
            "id": 1,
            "rect": {"x": 1, "y": 1, "width": 2, "height": 2},
            "event_index": 0x0200,
            "once": true,
            "set_flag": 0x40
        }
    ]);

    let mod_a = scratch.join("mods/add-map");
    init_mod_dir(&mod_a, &ModManifest::new("add-map", "Add Map", "1.0.0")).unwrap();
    write_file(
        &mod_a,
        "patches/maps/200_CustomSanctum.json",
        serde_json::to_string_pretty(&new_map).unwrap().as_bytes(),
    );

    // 1. Missing PNG asset fails closed naming the additive map.
    let missing_png = PackOverlay::load(&base, &[load_mod(&mod_a).unwrap()])
        .expect_err("additive map without PNG asset must fail");
    assert_eq!(missing_png.mod_id, "add-map");
    assert!(
        missing_png.detail.contains("200_CustomSanctum.png"),
        "{missing_png}"
    );

    // 2. Supplying PNG makes it register cleanly in overlaid manifest and GameData.
    write_file(&mod_a, "assets/maps/200_CustomSanctum.png", b"sanctum-png");
    let (_, validated) = PackOverlay::load_validated(&base, &[load_mod(&mod_a).unwrap()]).unwrap();
    assert!(validated.game_data.manifest().packs(MapId(0x0200)));
    let sanctum = validated
        .game_data
        .map(MapId(0x0200))
        .expect("new map loaded");
    assert_eq!(sanctum.symbol.as_deref(), Some("CustomSanctum"));
    assert_eq!(sanctum.custom_triggers.len(), 1);
    assert_eq!(sanctum.custom_triggers[0].event_index, 0x0200);

    // 3. A second mod claiming a duplicate map ID (0x010) under a new filename is rejected.
    let mut dup_map = new_map.clone();
    dup_map["id"] = serde_json::json!(0x010);
    let mod_dup = scratch.join("mods/dup-map");
    init_mod_dir(&mod_dup, &ModManifest::new("dup-map", "Dup Map", "1.0.0")).unwrap();
    write_file(
        &mod_dup,
        "patches/maps/010_DuplicatePiata.json",
        serde_json::to_string_pretty(&dup_map).unwrap().as_bytes(),
    );
    write_file(
        &mod_dup,
        "assets/maps/200_CustomSanctum.png",
        b"sanctum-png",
    );
    let dup_err = PackOverlay::load(&base, &[load_mod(&mod_dup).unwrap()])
        .expect_err("duplicate map id in additive map must fail");
    assert_eq!(dup_err.mod_id, "dup-map");
    assert!(dup_err.detail.contains("duplicate map id"), "{dup_err}");
}

#[test]
fn overlay_compiles_symbolic_scenes_and_reports_spanned_cross_ref_errors() {
    let scratch = scratch_dir("overlay-symbolic-scenes");
    let base = scratch.join("base");
    write_synthetic_pack(&base);

    // 1. Valid symbolic scene lowers map/item/tree names against the loaded pack.
    let mod_ok = scratch.join("mods/sym-ok");
    init_mod_dir(&mod_ok, &ModManifest::new("sym-ok", "Sym OK", "1.0.0")).unwrap();
    write_file(
        &mod_ok,
        "scenes/01_welcome.script",
        b"scene 0x0250\ntarget_map Piata\nset_dialogue_tree tree:TestTree\nadd_item Monomate\ndialogue 0\nend\n",
    );
    let (overlay, _) = PackOverlay::load_validated(&base, &[load_mod(&mod_ok).unwrap()])
        .expect("symbolic scene must compile against loaded pack");
    let prog = overlay.mod_scenes().get(&0x0250).expect("scene registered");
    assert_eq!(prog.target_map, Some(0x010));
    assert_eq!(
        prog.ops[0],
        crate::DataSceneOp::SetDialogueTreeById { tree: 1 }
    );
    assert_eq!(prog.ops[1], crate::DataSceneOp::AddItem { item: 125 });

    // 2. Bad pack cross-reference in a mod scene fails overlay validation with `<file>:<line>:<col>`.
    let mod_bad = scratch.join("mods/sym-bad");
    init_mod_dir(&mod_bad, &ModManifest::new("sym-bad", "Sym Bad", "1.0.0")).unwrap();
    write_file(
        &mod_bad,
        "scenes/02_broken.script",
        b"scene 0x0251\ntarget_map 0x010\nset_dialogue_tree tree:99\nadd_item 250\nend\n",
    );
    let err = PackOverlay::load(&base, &[load_mod(&mod_bad).unwrap()])
        .expect_err("bad scene refs must fail overlay validation");
    assert_eq!(err.mod_id, "sym-bad");
    assert_eq!(err.file, "scenes/02_broken.script");
    assert!(err.detail.contains("scenes/02_broken.script:3:1"), "{err}");
    assert!(err.detail.contains("scenes/02_broken.script:4:1"), "{err}");
}
