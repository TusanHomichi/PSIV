//! Tests for the newly promoted additive story tables (`F-01` / `#814`–`#819`),
//! count reconciliation, diff round-trips, and published JSON Schema checks.

use super::schema_tests::{load_published_schema, validate_against_schema};
use super::test_fixtures::{
    init_mod, write_file, write_json, write_mod_asset, write_mod_patch, write_synthetic_pack,
};
use super::test_prelude::*;
use super::*;
use crate::MapId;
use psiv_testkit::scratch_dir;
use serde_json::{Value, json};

fn sample_enemy(id: u16, symbol: &str) -> Value {
    let mut properties = serde_json::Map::new();
    for i in 0..crate::ELEMENT_SLOTS {
        properties.insert(format!("elem_{i}"), json!({"value": 2}));
    }
    json!({
        "id": id,
        "symbol": symbol,
        "display_name": symbol,
        "hp": 42,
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
        "enemy_id": enemy_id,
        "symbol": symbol,
        "display_name": symbol,
        "routine_offset": "0x000000",
        "root_object_ids": [],
        "object_ids": [],
        "sfx_id": 0xA1,
        "sfx_name": "Slash",
        "dispatch": {"kind": "Sound_Index", "rom_offset": "0x000000", "object_id": null},
        "sfx_writes": [{
            "object_id": null, "rom_offset": "0x000000",
            "dispatch": "Sound_Index", "sound_id": 0xA1, "sound_name": "Slash"
        }],
        "frame_sequence": null,
        "movement_proven": false,
        "flash_timing_proven": false,
        "sprite_sheet_proven": false
    })
}

fn sample_boss_formation(event_battle_index: u16, enemy_id: u16) -> Value {
    json!({
        "event_battle_index": event_battle_index,
        "ambush_chance": 0,
        "run_chance": 255,
        "can_run": false,
        "drop_rate": 0,
        "drop_item": null,
        "count": 1,
        "count_matches_entries": true,
        "enemies": [{"slot": 1, "enemy_id": enemy_id, "position": 14}]
    })
}

fn sample_item(id: u8, symbol: &str) -> Value {
    json!({
        "id": id,
        "symbol": symbol,
        "display_name": symbol,
        "meseta_cost": 50,
        "type": {"id": 1, "name": "consumable"},
        "bonuses": {
            "strength": 0, "mental": 0, "agility": 0, "dexterity": 0,
            "attack": 0, "defense": 0, "magic_defense": 0
        },
        "element": {"id": 0, "name": "none", "role": null},
        "is_weapon": false,
        "multi_target": false,
        "two_handed": false,
        "post_attack_effect_id": null,
        "equippable_by_mask": "0x0000"
    })
}

fn sample_tree(tree_num: u8, label: &str) -> Value {
    json!({
        "tree": tree_num,
        "label": label,
        "is_talk_tree": false,
        "portrait_operand_bytes": 1,
        "entry_count": 1,
        "entries": [{
            "id": 0,
            "text": "Hello new tree!",
            "segments": [{"text": "Hello new tree!"}],
            "pages": [{"lines": ["Hello new tree!"], "end": "end"}]
        }]
    })
}

fn sample_sheet(id: &str, png: &str) -> Value {
    json!({
        "id": id,
        "png": png,
        "frame_width": 16,
        "frame_height": 24,
        "frame_count": 1,
        "origin_x": 8,
        "origin_y": 24,
        "sequences": {
            "idle_down": {"frames": [{"index": 0, "duration_ticks": 8}], "loop": true}
        }
    })
}

#[test]
fn promoted_story_tables_add_reconcile_counts_validate_and_diff_round_trip() {
    let scratch = scratch_dir("story-tables");
    let base = scratch.join("base");
    write_synthetic_pack(&base);

    // Add minimal shops.json and presentation/panels.json to base pack so we exercise them too.
    write_json(
        &base,
        "shops.json",
        &json!({
            "portraits": [{"art": "0x100000", "png": "shops/00.png"}],
            "counters": [],
            "inventories": [{
                "index": 0,
                "items": [{
                    "item_id": 125,
                    "buy_price": 10,
                    "display_name": "MONOMATE",
                    "symbol": "Monomate",
                    "description": "Restores HP"
                }]
            }],
            "inns": [{"index": 0, "rate_per_character": 10, "text_variant": 0}],
            "lines": {"farewell": ["Bye!"], "inn_farewell": ["See ya!"]}
        }),
    );
    write_file(&base, "shops/00.png", b"shop-png");
    let words = "0eee".repeat(16);
    write_json(
        &base,
        "presentation/panels.json",
        &json!({
            "palettes": [{"rom_addr": "0x296300", "words": 16, "raw_hex": words}],
            "panels": [{
                "id": 1,
                "art_tile_a": 0x8100,
                "palette_a": "0x296300",
                "art_tile_b": 0xFFFF,
                "palette_b": null
            }]
        }),
    );

    let mod_dir = init_mod(&scratch.join("mods"), "story-mod", 100);

    // 1. Add custom enemy + enemy animation + boss formation + item.
    write_mod_patch(
        &mod_dir,
        "battle/enemies.json",
        &json!({"enemies": {"$add": [sample_enemy(11, "SandWurm")]}}),
    );
    write_mod_patch(
        &mod_dir,
        "battle/enemy_animations.json",
        &json!({"animations": {"$add": [sample_enemy_anim(11, "SandWurm")]}}),
    );
    write_mod_patch(
        &mod_dir,
        "battle/formations.json",
        &json!({"boss_formations": {"$add": [sample_boss_formation(40, 11)]}}),
    );
    write_mod_patch(
        &mod_dir,
        "battle/equipment.json",
        &json!({"items": {"$add": [sample_item(126, "StarDew")]}}),
    );

    // 2. Add custom dialogue tree + portrait.
    write_mod_patch(
        &mod_dir,
        "dialogue/trees.json",
        &json!({"trees": {"$add": [sample_tree(2, "CustomTree2")]}}),
    );
    write_mod_patch(
        &mod_dir,
        "dialogue/portraits.json",
        &json!({"portraits": {"$add": [{"id": 3, "symbol": "Elder", "png": "dialogue/portraits/03_Elder.png"}]}}),
    );
    write_mod_asset(&mod_dir, "dialogue/portraits/03_Elder.png", b"elder-png");

    // 3. Add shop inventory (selling new item 126!), inn, and counter.
    write_mod_patch(
        &mod_dir,
        "shops.json",
        &json!({
            "inventories": {"$add": [{
                "index": 1,
                "items": [{
                    "item_id": 126,
                    "buy_price": 50,
                    "display_name": "STAR DEW",
                    "symbol": "StarDew",
                    "description": "Restores full HP"
                }]
            }]},
            "inns": {"$add": [{"index": 1, "rate_per_character": 25, "text_variant": 0}]},
            "counters": {"$add": [{
                "id": 0, "live": true, "map_id": 16, "kind": "shop",
                "x_cell": 2, "y_cell": 2, "shop_inventory_index": 1,
                "portrait": "0x100000"
            }]}
        }),
    );

    // 4. Add presentation panel + sprite sheet.
    write_mod_patch(
        &mod_dir,
        "presentation/panels.json",
        &json!({"panels": {"$add": [{
            "id": 2, "art_tile_a": 0x8100, "palette_a": "0x296300",
            "art_tile_b": 0xFFFF, "palette_b": null
        }]}}),
    );
    write_mod_patch(
        &mod_dir,
        "sprites/npcs.json",
        &json!({"sheets": {"$add": [sample_sheet("ElderSheet", "sprites/elder.png")]}}),
    );
    write_mod_asset(&mod_dir, "sprites/elder.png", b"elder-sheet");

    // 5. Add map interaction_area and custom_trigger (even though base Piata JSON omitted `custom_triggers`!).
    write_mod_patch(
        &mod_dir,
        "maps/010_Piata.json",
        &json!({
            "interaction_areas": {"$add": [{
                "index": 0,
                "record_offset": "0x000000",
                "range": {"id": 3, "name": "XYExact"},
                "source": {"x_byte": 2, "y_byte": 2, "x_cell": 1, "y_cell": 1},
                "rect": {"x": 1, "y": 1, "width": 1, "height": 1},
                "flag_type": {"id": 0, "name": "event_flag"},
                "flag": 0,
                "interaction_type": 2,
                "parameter": 1,
                "event_index": 0x0200
            }]},
            "custom_triggers": {"$add": [{
                "id": 7,
                "rect": {"x": 2, "y": 2, "width": 1, "height": 1},
                "require_flag": 0x10,
                "forbid_flag": 0x11,
                "event_index": 0x0201,
                "once": true,
                "set_flag": 0x11
            }]}
        }),
    );

    let loaded = load_mod(&mod_dir).unwrap();
    let (overlay, validated) = PackOverlay::load_validated(&base, &[loaded])
        .expect("all promoted additive story tables must load and validate");

    let battle = validated.battle_files.as_ref().unwrap();
    assert_eq!(battle.enemies.count, 2);
    assert_eq!(battle.enemy_animations.count, 2);
    assert_eq!(battle.formations.boss_formation_count, 1);
    assert_eq!(battle.equipment.count, 2);

    let dialogue = validated.game_data.dialogue().unwrap();
    assert_eq!(dialogue.trees.tree_count, 2);
    assert_eq!(dialogue.trees.entry_count, 3);
    assert_eq!(dialogue.portraits.count, 2);

    let shops = validated.game_data.shops().unwrap();
    assert_eq!(shops.inventories.len(), 2);
    assert_eq!(shops.inns.len(), 2);
    assert_eq!(shops.counters.len(), 1);

    assert!(validated.game_data.scene_palettes().panel(2).is_some());
    assert!(validated.game_data.sheet("ElderSheet").is_some());

    let piata = validated.game_data.map(MapId(0x010)).unwrap();
    assert_eq!(piata.interaction_areas.len(), 1);
    assert_eq!(piata.custom_triggers.len(), 1);
    assert_eq!(piata.custom_triggers[0].id, 7);

    // Verify published schemas accept the new `$add` patches too.
    validate_against_schema(
        &load_published_schema("patches/battle/enemies.schema.json"),
        &json!({"enemies": {"$add": [sample_enemy(11, "SandWurm")]}}),
    )
    .unwrap();
    validate_against_schema(
        &load_published_schema("patches/battle/formations.schema.json"),
        &json!({"boss_formations": {"$add": [sample_boss_formation(40, 11)]}}),
    )
    .unwrap();
    validate_against_schema(
        &load_published_schema("patches/battle/equipment.schema.json"),
        &json!({"items": {"$add": [sample_item(126, "StarDew")]}}),
    )
    .unwrap();
    validate_against_schema(
        &load_published_schema("patches/dialogue/trees.schema.json"),
        &json!({"trees": {"$add": [sample_tree(2, "CustomTree2")]}}),
    )
    .unwrap();
    validate_against_schema(
        &load_published_schema("patches/map.schema.json"),
        &json!({"custom_triggers": {"$add": [{"id": 7, "event_index": 513, "once": true}]}}),
    )
    .unwrap();

    // Round-trip through strict diff_packs.
    let edited_copy = scratch.join("edited-copy");
    tests::materialize_overlay_for_diff_test(&overlay, &edited_copy);
    let exported = scratch.join("exported");
    let summary = diff_packs(
        &base,
        &edited_copy,
        &exported,
        &ModManifest::new("exported-story", "Exported Story", "1.0.0"),
    )
    .expect("strict diff_packs must round-trip promoted additive story tables");
    assert!(summary.derived_items.is_empty());

    let (_, revalidated) =
        PackOverlay::load_validated(&base, &[load_mod(&exported).unwrap()]).unwrap();
    assert_eq!(
        revalidated.battle_files.as_ref().unwrap().enemies.count,
        battle.enemies.count
    );
    assert_eq!(
        revalidated
            .game_data
            .map(MapId(0x010))
            .unwrap()
            .custom_triggers,
        piata.custom_triggers
    );
}
