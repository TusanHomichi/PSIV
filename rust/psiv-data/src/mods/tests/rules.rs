//! PSIV's rules over a composed pack, the ones no single document's
//! grammar sees: counts the builder derives, maps joining the inventory,
//! references between tables, and what may ride in as an asset.

use super::super::test_fixtures::{write_file, write_mod_asset, write_mod_patch};
use super::schemas::validator;
use super::*;
use crate::MapId;
use crate::mods::diff::{DiffOptions, diff_packs};
use serde_json::Value;

fn sample_enemy(id: u16, symbol: &str) -> Value {
    let properties: serde_json::Map<String, Value> = (0..crate::ELEMENT_SLOTS)
        .map(|i| (format!("elem_{i}"), json!({"value": 2})))
        .collect();
    json!({
        "id": id, "symbol": symbol, "display_name": symbol, "hp": 42,
        "stats": {
            "strength": 10, "mental": 4, "agility": 8, "dexterity": 9,
            "attack": 14, "defense": 3, "magic_defense": 1
        },
        "attack": {
            "element": {"id": 1, "name": "physical"},
            "status_effect": {"id": 0, "name": "none"}
        },
        "properties": properties,
        "ai": {
            "condition_ids": [0, 0, 0, 0],
            "conditional_ability_ids": [0, 0, 0, 0],
            "regular_ability_ids": [0, 0, 0, 0, 0, 0, 0, 0]
        },
        "rewards": {"experience": 20, "meseta": 15}
    })
}

fn sample_enemy_anim(enemy_id: u16, symbol: &str) -> Value {
    json!({
        "enemy_id": enemy_id, "symbol": symbol, "display_name": symbol,
        "routine_offset": "0x000000", "root_object_ids": [], "object_ids": [],
        "sfx_id": 0xA1, "sfx_name": "Slash",
        "dispatch": {"kind": "Sound_Index", "rom_offset": "0x000000", "object_id": null},
        "sfx_writes": [{
            "object_id": null, "rom_offset": "0x000000",
            "dispatch": "Sound_Index", "sound_id": 0xA1, "sound_name": "Slash"
        }],
        "frame_sequence": null, "movement_proven": false,
        "flash_timing_proven": false, "sprite_sheet_proven": false
    })
}

fn sample_formation(id: u16, enemy_id: u16) -> Value {
    json!({
        "id": id, "ambush_chance": 0, "run_chance": 0, "can_run": true,
        "drop_rate": 8, "drop_item": 125, "count": 2, "count_matches_entries": true,
        "enemies": [
            {"slot": 1, "enemy_id": enemy_id, "position": 14},
            {"slot": 2, "enemy_id": enemy_id, "position": 26}
        ]
    })
}

fn sample_boss_formation(event_battle_index: u16, enemy_id: u16) -> Value {
    json!({
        "event_battle_index": event_battle_index, "ambush_chance": 0, "run_chance": 255,
        "can_run": false, "drop_rate": 0, "drop_item": null, "count": 1,
        "count_matches_entries": true,
        "enemies": [{"slot": 1, "enemy_id": enemy_id, "position": 14}]
    })
}

fn sample_item(id: u8, symbol: &str) -> Value {
    json!({
        "id": id, "symbol": symbol, "display_name": symbol, "meseta_cost": 50,
        "type": {"id": 1, "name": "consumable"},
        "bonuses": {
            "strength": 0, "mental": 0, "agility": 0, "dexterity": 0,
            "attack": 0, "defense": 0, "magic_defense": 0
        },
        "element": {"id": 0, "name": "none", "role": null},
        "is_weapon": false, "multi_target": false, "two_handed": false,
        "post_attack_effect_id": null, "equippable_by_mask": "0x0000"
    })
}

fn sample_tree(tree: u8, label: &str) -> Value {
    json!({
        "tree": tree, "label": label, "is_talk_tree": false,
        "portrait_operand_bytes": 1,
        "entries": [{
            "id": 0, "text": "Hello new tree!",
            "segments": [{"text": "Hello new tree!"}],
            "pages": [{"lines": ["Hello new tree!"], "end": "end"}]
        }]
    })
}

fn sample_sheet(id: &str, png: &str) -> Value {
    json!({
        "id": id, "png": png, "frame_width": 16, "frame_height": 24, "frame_count": 1,
        "origin_x": 8, "origin_y": 24,
        "sequences": {"idle_down": {"frames": [{"index": 0, "duration_ticks": 8}], "loop": true}}
    })
}

/// `{"$add": {"<key>": row}}`: a new record keyed by its `key` field,
/// which the row itself leaves out.
fn add(key: &str, mut row: Value) -> Value {
    let id = row
        .as_object_mut()
        .and_then(|o| o.remove(key))
        .unwrap_or_else(|| panic!("no `{key}` in {row}"));
    let id = id.as_str().map_or_else(|| id.to_string(), str::to_owned);
    json!({"$add": {id: row}})
}

fn shop_item(item_id: u8) -> Value {
    json!({
        "item_id": item_id, "buy_price": 20, "display_name": "MONOMATE",
        "symbol": "Monomate", "description": "Restores HP."
    })
}

/// Adds the optional story tables the synthetic pack leaves out: one shop
/// selling item 125, an inn, and one presentation panel.
fn with_story_tables(base: &Path) {
    write_json(
        base,
        "shops.json",
        &json!({
            "portraits": [{"art": "0x100000", "png": "shops/00.png"}],
            "counters": [],
            "inventories": [{"index": 0, "items": [shop_item(125)]}],
            "inns": [{"index": 0, "rate_per_character": 10, "text_variant": 0}],
            "lines": {"farewell": ["Bye!"], "inn_farewell": ["See ya!"]}
        }),
    );
    write_file(base, "shops/00.png", b"shop-png");
    write_json(
        base,
        "presentation/panels.json",
        &json!({
            "palettes": [{"rom_addr": "0x296300", "words": 16, "raw_hex": "0eee".repeat(16)}],
            "panels": [{
                "id": 1, "png": "presentation/panels/panel_01.png", "art_tile_a": 0x8100, "palette_a": "0x296300",
                "art_tile_b": 0xFFFF, "palette_b": null
            }]
        }),
    );
}

#[test]
fn records_added_across_the_story_tables_load_with_their_counts_in_step() {
    let (scratch, base, mods) = synthetic("rules-additive");
    with_story_tables(&base);
    let story = init_mod(&mods, "story", &json!({}));
    let adds = [
        (
            "battle/enemies.json",
            json!({"enemies": add("id", sample_enemy(11, "SandWurm"))}),
        ),
        (
            "battle/enemy_animations.json",
            json!({"animations": add("enemy_id", sample_enemy_anim(11, "SandWurm"))}),
        ),
        (
            "battle/formations.json",
            json!({"boss_formations": add("event_battle_index", sample_boss_formation(40, 11))}),
        ),
        (
            "battle/equipment.json",
            json!({"items": add("id", sample_item(126, "StarDew"))}),
        ),
        (
            "dialogue/trees.json",
            json!({"trees": add("tree", sample_tree(2, "CustomTree2"))}),
        ),
        (
            "dialogue/portraits.json",
            json!({"portraits": add(
                "id",
                json!({"id": 3, "symbol": "Elder", "png": "dialogue/portraits/03_Elder.png"}),
            )}),
        ),
        (
            "shops.json",
            json!({
                "inventories": add("index", json!({"index": 1, "items": [shop_item(126)]})),
                "inns": add("index", json!({"index": 1, "rate_per_character": 25, "text_variant": 0})),
                "counters": add("id", json!({
                    "id": 0, "live": true, "map_id": 16, "kind": "shop",
                    "x_cell": 2, "y_cell": 2, "shop_inventory_index": 1, "portrait": "0x100000"
                }))
            }),
        ),
        (
            "presentation/panels.json",
            json!({"panels": add("id", json!({
                "id": 2, "png": "presentation/panels/panel_02.png", "art_tile_a": 0x8100, "palette_a": "0x296300",
                "art_tile_b": 0xFFFF, "palette_b": null
            }))}),
        ),
        (
            "sprites/npcs.json",
            json!({"sheets": add("id", sample_sheet("ElderSheet", "sprites/elder.png"))}),
        ),
    ];
    for (rel, patch) in &adds {
        write_mod_patch(&story, rel, patch);
        let schema = crate::mods::schema_gen::patch_schema_of(rel).unwrap();
        let errors: Vec<String> = validator(&schema)
            .iter_errors(patch)
            .map(|e| e.to_string())
            .collect();
        assert!(errors.is_empty(), "{schema}: {errors:?}");
    }
    write_mod_asset(&story, "dialogue/portraits/03_Elder.png", b"elder-png");
    write_mod_asset(&story, "sprites/elder.png", b"elder-sheet");

    let (overlay, validated) = boot(&base, &mods, &all_on(&["story"])).unwrap();
    let battle = validated.battle_files.as_ref().unwrap();
    assert_eq!(battle.enemies.count, 2);
    assert_eq!(battle.enemy_animations.count, 2);
    assert_eq!(battle.formations.boss_formation_count, 1);
    assert_eq!(battle.equipment.count, 2);
    let dialogue = validated.game_data.dialogue().unwrap();
    assert_eq!(
        (dialogue.trees.tree_count, dialogue.trees.entry_count),
        (2, 3)
    );
    assert_eq!(dialogue.portraits.count, 2);
    let shops = validated.game_data.shops().unwrap();
    assert_eq!(
        (
            shops.inventories.len(),
            shops.inns.len(),
            shops.counters.len()
        ),
        (2, 2, 1)
    );
    assert!(validated.game_data.scene_palettes().panel(2).is_some());
    assert!(validated.game_data.sheet("ElderSheet").is_some());
    let npcs: Value =
        serde_json::from_str(&overlay.read_text("sprites/npcs.json").unwrap()).unwrap();
    assert_eq!(npcs["sheet_count"], json!(1));

    // The composed result, exported back, is the same mod.
    let edited = scratch.join("edited");
    copy_tree(&base, &edited);
    for rel in overlay.patched_files() {
        fs::write(edited.join(rel), overlay.read_text(rel).unwrap()).unwrap();
    }
    for rel in overlay.replaced_assets() {
        write_file(&edited, &rel, &overlay.read_asset_bytes(&rel).unwrap());
    }
    let out = scratch.join("exported").join("export");
    diff_packs(
        &base,
        &edited,
        &out,
        &export_manifest(),
        DiffOptions::default(),
    )
    .unwrap();
    let (_, again) = boot(&base, out.parent().unwrap(), &all_on(&["export"])).unwrap();
    let again_battle = again.battle_files.unwrap();
    assert_eq!(again_battle.enemies, battle.enemies);
    assert_eq!(again_battle.equipment, battle.equipment);
    assert_eq!(again.game_data.shops(), validated.game_data.shops());
}

#[test]
fn deleting_a_record_keeps_counts_in_step_and_a_dangling_reference_names_the_deleter() {
    let (_scratch, base, mods) = synthetic("rules-delete");
    // Formation 1 is unreferenced, formation 0 is in encounter group 7;
    // Piata's map effect writes dialogue 1 and its NPC 0 says dialogue 0.
    let mut formations = read_json(&base.join("battle/formations.json"));
    formations["formations"]
        .as_array_mut()
        .unwrap()
        .push(sample_formation(1, 10));
    formations["formation_count"] = json!(2);
    formations["encounter_groups"] = json!({
        "group_count": 1, "entries_per_group": 2,
        "groups": [{"group": 7, "formation_ids": [0, 0]}]
    });
    write_json(&base, "battle/formations.json", &formations);
    let mut piata = read_json(&base.join("maps/010_Piata.json"));
    piata["map_effects"] = json!([{
        "entry": 0, "decoded": true,
        "paths": [{"gates": [], "writes": [
            {"kind": "object_dialogue", "object_index": 0, "dialogue_id": 1}
        ]}]
    }]);
    write_json(&base, "maps/010_Piata.json", &piata);
    let mut sprites = read_json(&base.join("sprites/npcs.json"));
    sprites["sheets"] = json!([sample_sheet("Old", "sprites/old.png")]);
    sprites["sheet_count"] = json!(1);
    write_json(&base, "sprites/npcs.json", &sprites);
    write_file(&base, "sprites/old.png", b"old-sheet");

    let unrelated = init_mod(&mods, "unrelated", &json!({}));
    write_mod_patch(
        &unrelated,
        "battle/enemies.json",
        &json!({"enemies": {"10": {"hp": 30}}}),
    );
    let refused = [
        (
            "cut-effect-line",
            "dialogue/trees.json",
            json!({"trees": {"1": {"entries": {"$delete": [1]}}}}),
            "map effect entry 0",
            "dialogue_id 1",
        ),
        (
            "cut-npc-line",
            "dialogue/trees.json",
            json!({"trees": {"1": {"entries": {"$delete": [0, 1]}}}}),
            "npc index 0",
            "dialogue_id 0",
        ),
        (
            "cut-formation",
            "battle/formations.json",
            json!({"formations": {"$delete": [0]}}),
            "encounter group 7",
            "0",
        ),
    ];
    for (id, rel, patch, who, what) in refused {
        let cut = init_mod(&mods, id, &json!({}));
        write_mod_patch(&cut, rel, &patch);
        let err = boot(&base, &mods, &all_on(&[id, "unrelated"])).unwrap_err();
        assert_eq!(err.mod_id, id, "{err}");
        assert!(
            err.detail.contains(who) && err.detail.contains(what),
            "{err}"
        );
        fs::remove_dir_all(&cut).unwrap();
    }

    let tidy = init_mod(&mods, "tidy", &json!({}));
    write_mod_patch(
        &tidy,
        "battle/formations.json",
        &json!({"formations": {"$delete": [1]}}),
    );
    write_mod_patch(
        &tidy,
        "sprites/npcs.json",
        &json!({"sheets": {"$delete": ["Old"]}}),
    );
    let (overlay, validated) = boot(&base, &mods, &all_on(&["tidy"])).unwrap();
    let formations = &validated.battle_files.unwrap().formations;
    assert_eq!(
        (formations.formations.len(), formations.formation_count),
        (1, 1)
    );
    assert!(validated.game_data.sheet("Old").is_none());
    let npcs: Value =
        serde_json::from_str(&overlay.read_text("sprites/npcs.json").unwrap()).unwrap();
    assert_eq!(npcs["sheet_count"], json!(0));
}

#[test]
fn a_shop_item_must_name_an_equipment_record() {
    let (_scratch, base, mods) = synthetic("rules-shop");
    with_story_tables(&base);
    let patch = |item| json!({"inventories": {"0": {"items": [shop_item(item)]}}});
    let good = init_mod(&mods, "good", &json!({}));
    write_mod_patch(&good, "shops.json", &patch(125));
    boot(&base, &mods, &all_on(&["good"])).expect("a known item loads");
    fs::remove_dir_all(&good).unwrap();

    let bad = init_mod(&mods, "bad", &json!({}));
    write_mod_patch(&bad, "shops.json", &patch(250));
    let err = boot(&base, &mods, &all_on(&["bad"])).unwrap_err();
    assert_eq!(
        (err.mod_id.as_str(), err.file.as_str()),
        ("bad", "shops.json"),
        "{err}"
    );
    assert!(err.detail.contains("250"), "{err}");
}

/// The synthetic Academy record moved to map `id`, with no NPCs, written
/// as a mod writes a new map.
fn new_map(base: &Path, id: u16, symbol: &str) -> Value {
    let mut map = read_json(&base.join("maps/011_PiataAcademy.json"));
    map["id"] = json!(id);
    map["id_hex"] = json!(format!("0x{id:03X}"));
    map["symbol"] = json!(symbol);
    map["png"] = json!(format!("maps/{id:03X}_{symbol}.png"));
    map["npcs"] = json!([]);
    // The builder's own: the version every added document takes, the hex
    // spellings it records beside ids, and where the record sat in the
    // cartridge.
    strip(&mut map, &["format_version", "id_hex"]);
    map.as_object_mut().unwrap().remove("record_offset");
    map
}

/// `value` without `fields`, at any depth.
fn strip(value: &mut Value, fields: &[&str]) {
    match value {
        Value::Object(object) => {
            object.retain(|k, _| !fields.contains(&k.as_str()));
            object.values_mut().for_each(|v| strip(v, fields));
        }
        Value::Array(items) => items.iter_mut().for_each(|v| strip(v, fields)),
        _ => {}
    }
}

#[test]
fn a_new_map_joins_the_inventory_and_needs_an_unused_id_and_its_art() {
    let (_scratch, base, mods) = synthetic("rules-new-map");
    let town = init_mod(&mods, "town", &json!({}));
    write_mod_patch(
        &town,
        "maps/0FE_NewTown.json",
        &new_map(&base, 0x0FE, "NewTown"),
    );
    write_mod_asset(&town, "maps/0FE_NewTown.png", b"town-art");
    let (overlay, validated) = boot(&base, &mods, &all_on(&["town"])).unwrap();
    let entry = validated
        .game_data
        .manifest()
        .maps
        .iter()
        .find(|e| e.id == MapId(0x0FE))
        .expect("the new map is in the inventory");
    assert_eq!(entry.json, "maps/0FE_NewTown.json");
    assert!(validated.game_data.map(MapId(0x0FE)).is_some());
    let manifest: Value =
        serde_json::from_str(&overlay.read_text("manifest.json").unwrap()).unwrap();
    assert_eq!(manifest["maps"].as_array().unwrap().len(), 3);

    let cases = [
        (
            "no-art",
            "maps/0FD_Bare.json",
            new_map(&base, 0x0FD, "Bare"),
            "missing image",
        ),
        (
            "taken",
            "maps/0FC_Again.json",
            new_map(&base, 0x011, "Again"),
            "already packed",
        ),
        (
            "skipped",
            "maps/0FB_Gone.json",
            new_map(&base, 0x000, "Gone"),
            "skipped",
        ),
    ];
    for (id, rel, record, why) in cases {
        let pack = init_mod(&mods, id, &json!({}));
        write_mod_patch(&pack, rel, &record);
        let err = boot(&base, &mods, &all_on(&[id])).unwrap_err();
        assert_eq!((err.mod_id.as_str(), err.file.as_str()), (id, rel), "{err}");
        assert!(err.detail.contains(why), "{err}");
        fs::remove_dir_all(&pack).unwrap();
    }
}

#[test]
fn a_document_never_rides_in_as_an_asset() {
    let (_scratch, base, mods) = synthetic("rules-asset-doc");
    let mut enemies = read_json(&base.join("battle/enemies.json"));
    enemies["enemies"][0]["hp"] = json!(99);
    let documents = [
        ("shadow", "battle/enemies.json", enemies.to_string()),
        ("fresh", "maps/0FF_Nowhere.json", "{}".to_owned()),
    ];
    for (id, rel, text) in documents {
        let pack = init_mod(&mods, id, &json!({}));
        write_mod_asset(&pack, rel, text.as_bytes());
        let err = boot(&base, &mods, &all_on(&[id])).unwrap_err();
        assert_eq!(err.mod_id, id, "{err}");
        assert!(err.detail.contains("change it with a patch"), "{err}");
        fs::remove_dir_all(&pack).unwrap();
    }

    // A file outside the documents is an asset like any other.
    let notes = init_mod(&mods, "notes", &json!({}));
    write_mod_asset(&notes, "extra/notes.json", br#"{"note": 1}"#);
    let (overlay, _) = boot(&base, &mods, &all_on(&["notes"])).unwrap();
    assert_eq!(overlay.replaced_assets(), ["extra/notes.json"]);
}

#[test]
fn a_redirect_is_stale_by_pack_path_however_it_is_spelled() {
    let (_scratch, base, mods) = synthetic("rules-redirect");
    let art = init_mod(&mods, "art", &json!({}));
    write_mod_asset(&art, "maps/010_Piata.png", b"png");
    let (overlay, _) = boot(&base, &mods, &all_on(&["art"])).unwrap();
    for (image, index) in [
        ("maps/010_Piata.png", "maps/010_Piata_indices.png"),
        ("./maps//010_Piata.png", "maps/010_Piata_indices.png"),
        ("maps\\010_Piata.png", "maps/./010_Piata_indices.png"),
    ] {
        assert!(overlay.map_redirect_is_stale(image, index), "{image}");
    }
    // A path that cannot name a pack file is never a stale redirect.
    for image in ["maps\\x\\..\\010_Piata.png", "/maps/010_Piata.png"] {
        assert!(
            !overlay.map_redirect_is_stale(image, "maps/010_Piata_indices.png"),
            "{image}"
        );
    }

    write_mod_asset(&art, "maps/010_Piata_indices.png", b"idx");
    let (overlay, _) = boot(&base, &mods, &all_on(&["art"])).unwrap();
    assert!(!overlay.map_redirect_is_stale("maps/010_Piata.png", "./maps/010_Piata_indices.png"));
    assert!(!overlay.map_redirect_is_stale("maps//010_Piata.png", "maps\\010_Piata_indices.png"));
}

#[test]
fn a_layout_variant_collision_cell_is_a_nibble_patched_one_cell_at_a_time() {
    let (_scratch, base, mods) = synthetic("rules-variant-cells");
    let variant = "maps/011_PiataAcademy_F1.png";
    let mut academy = read_json(&base.join("maps/011_PiataAcademy.json"));
    academy["layout_variants"] = json!([{
        "png": variant,
        "collision": {"width_cells": 4, "height_cells": 4, "rows": vec![[0u8; 4]; 4]}
    }]);
    write_json(&base, "maps/011_PiataAcademy.json", &academy);
    let cell = |value: Value| json!({"layout_variants": {variant: {"collision": {"rows": {"cells": [[1, 2, value]]}}}}});

    let wall = init_mod(&mods, "wall", &json!({}));
    write_mod_patch(&wall, "maps/011_PiataAcademy.json", &cell(json!(15)));
    let (_, validated) = boot(&base, &mods, &all_on(&["wall"])).unwrap();
    let academy = validated.game_data.map(MapId(0x011)).unwrap();
    assert_eq!(academy.layout_variants[0].collision.rows[1], [0, 0, 15, 0]);
    fs::remove_dir_all(&wall).unwrap();

    for value in [json!(16), json!("0f")] {
        let bad = init_mod(&mods, "bad", &json!({}));
        write_mod_patch(&bad, "maps/011_PiataAcademy.json", &cell(value.clone()));
        let err = boot(&base, &mods, &all_on(&["bad"])).unwrap_err();
        assert_eq!(err.mod_id, "bad", "{value}: {err}");
        assert!(err.detail.contains("layout_variants"), "{value}: {err}");
        fs::remove_dir_all(&bad).unwrap();
    }
}
