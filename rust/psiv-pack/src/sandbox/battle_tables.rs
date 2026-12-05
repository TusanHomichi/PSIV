//! Battle table and battle art JSON generation for [`super`].

use psiv_core::battle::ELEMENT_NAMES;
use psiv_data::{FUSION_FRAMES, MOTAVIA_TERRAIN_ENTRIES};
use serde_json::{Map, Value, json};

pub(super) fn elem_props(default_val: u8) -> Value {
    let mut map = Map::new();
    for name in ELEMENT_NAMES {
        map.insert(name.to_owned(), json!({ "value": default_val }));
    }
    Value::Object(map)
}

pub(super) fn build_enemies_json(version: u32) -> Value {
    let enemy = |id: u16, sym: &str, name: &str, hp: u16, atk: u8| {
        json!({
            "id": id,
            "symbol": sym,
            "display_name": name,
            "hp": hp,
            "stats": {
                "strength": 12, "mental": 6, "agility": 8, "dexterity": 8,
                "attack": atk, "defense": 4, "magic_defense": 2
            },
            "attack": {
                "element": { "id": 1, "name": "physical" },
                "status_effect": { "id": 0, "name": "none" }
            },
            "properties": elem_props(2),
            "ai": {
                "condition_ids": [0, 0, 0, 0],
                "conditional_ability_ids": [0, 0, 0, 0],
                "regular_ability_ids": [0, 0, 0, 0, 0, 0, 0, 0]
            },
            "rewards": { "experience": 15, "meseta": 20 }
        })
    };
    let census: Vec<&str> = ELEMENT_NAMES.to_vec();
    json!({
        "format_version": version,
        "count": 2,
        "properties": census,
        "enemies": [
            enemy(10, "AzureJelly", "AZURE JELLY", 24, 10),
            enemy(11, "ClockMite", "CLOCK MITE", 32, 13)
        ]
    })
}

pub(super) fn build_enemy_animations_json(version: u32, digest: &str) -> Value {
    let anim = |id: u16, sym: &str, name: &str| {
        json!({
            "enemy_id": id,
            "symbol": sym,
            "display_name": name,
            "routine_offset": "0x000000",
            "root_object_ids": [],
            "object_ids": [],
            "sfx_id": 0xA1,
            "sfx_name": "Strike",
            "dispatch": { "kind": "Sound_Index", "rom_offset": "0x000000", "object_id": null },
            "sfx_writes": [{
                "object_id": null, "rom_offset": "0x000000", "dispatch": "Sound_Index",
                "sound_id": 0xA1, "sound_name": "Strike"
            }],
            "frame_sequence": null,
            "movement_proven": false,
            "flash_timing_proven": false,
            "sprite_sheet_proven": false
        })
    };
    json!({
        "format_version": version,
        "count": 2,
        "source": {
            "label": "SandboxEnemyAnims",
            "rom_offset": "0x000000",
            "table_end": "0x000008",
            "record_count": 2,
            "record_bytes": 4,
            "rom_size": 0,
            "rom_sha256": digest,
            "grand_cross": 0,
            "reference_clone": "sandbox",
            "reference_grand_cross": 1,
            "reference_role": "sandbox",
            "tables": [{ "name": "SandboxEnemyAnims", "rom_offset": "0x000000", "entry_count": 2, "entry_bytes": 4, "grand_cross": 0 }]
        },
        "animations": [
            anim(10, "AzureJelly", "AZURE JELLY"),
            anim(11, "ClockMite", "CLOCK MITE")
        ],
        "census": {
            "enemy_count": 2, "distinct_attack_routines": 1, "exact_sfx": 2, "generic_sfx": 0,
            "frame_sequence_records": 0, "timed_frame_sequences": 0, "frame_sequence_deferred": 2,
            "movement_deferred": 2, "flash_timing": 0, "sprite_sheet_deferred": 2
        }
    })
}

pub(super) fn build_equipment_json(version: u32) -> Value {
    json!({
        "format_version": version,
        "count": 2,
        "types": [
            {
                "type": 1, "name": "weapon_single", "slot": "right_hand",
                "two_handed": false, "is_weapon": true, "multi_target": false,
                "equippable": true, "element_role": "attack_element"
            },
            {
                "type": 8, "name": "consumable", "slot": null,
                "two_handed": false, "is_weapon": false, "multi_target": false,
                "equippable": false, "element_role": null
            }
        ],
        "items": [
            {
                "id": 1, "symbol": "IronBlade", "display_name": "IRON BLADE", "meseta_cost": 80,
                "type": { "id": 1, "name": "weapon_single" },
                "bonuses": { "strength": 0, "mental": 0, "agility": 0, "dexterity": 0, "attack": 8, "defense": 0, "magic_defense": 0 },
                "element": { "id": 1, "name": "physical", "role": "attack_element" },
                "is_weapon": true, "multi_target": false, "two_handed": false,
                "post_attack_effect_id": null, "equippable_by_mask": "0xFFFF"
            },
            {
                "id": 125, "symbol": "Tonic", "display_name": "TONIC", "meseta_cost": 15,
                "type": { "id": 8, "name": "consumable" },
                "bonuses": { "strength": 0, "mental": 0, "agility": 0, "dexterity": 0, "attack": 0, "defense": 0, "magic_defense": 0 },
                "element": { "id": 0, "name": "none", "role": null },
                "is_weapon": false, "multi_target": false, "two_handed": false,
                "post_attack_effect_id": null, "equippable_by_mask": "0x0000"
            }
        ]
    })
}

pub(super) fn build_characters_json(version: u32) -> Value {
    json!({
        "format_version": version,
        "count": 1,
        "characters": [{
            "character_id": 0,
            "symbol": "Robin",
            "display_name": "ROBIN",
            "profession": { "id": 0, "name": "Hunter" },
            "age": 18,
            "status_portrait": { "png": "battle/art/characters/hero_status.png" },
            "level": 1,
            "experience": 0,
            "hp": 45,
            "max_hp": 45,
            "tp": 12,
            "max_tp": 12,
            "stats": { "strength": 14, "mental": 8, "agility": 12, "dexterity": 11 },
            "properties": elem_props(2),
            "equipment": {
                "right_hand": { "item_id": 1, "symbol": "IronBlade", "display_name": "IRON BLADE", "type": 1 },
                "left_hand": null, "head": null, "body": null
            },
            "techniques": { "slots": [] },
            "skills": { "slots": [], "uses": [] },
            "initialized": {
                "stats": {
                    "strength": { "base": 14, "mod": 14 },
                    "mental": { "base": 8, "mod": 8 },
                    "agility": { "base": 12, "mod": 12 },
                    "dexterity": { "base": 11, "mod": 11 }
                },
                "atk_pow": 22,
                "dfs_pow": 12,
                "magic_dfs": 8,
                "element_props": elem_props(2),
                "weapon_elements": {
                    "right_hand": { "id": 1, "name": "physical" },
                    "left_hand": { "id": 0, "name": "none" }
                }
            }
        }]
    })
}

pub(super) fn build_levels_json(version: u32) -> Value {
    let levels: Vec<Value> = (1..=5u16)
        .map(|lvl| {
            json!({
                "level": lvl,
                "experience_required": u32::from(lvl - 1) * 50,
                "hp": 45 + (lvl - 1) * 12,
                "tp": 12 + (lvl - 1) * 4,
                "stats": {
                    "strength": 14 + (lvl as u8 - 1) * 2,
                    "mental": 8 + (lvl as u8 - 1),
                    "agility": 12 + (lvl as u8 - 1) * 2,
                    "dexterity": 11 + (lvl as u8 - 1)
                },
                "new_technique": null,
                "new_skill": null,
                "skill_uses": [0, 0, 0, 0, 0, 0, 0, 0]
            })
        })
        .collect();
    json!({
        "format_version": version,
        "character_count": 1,
        "total_records": levels.len(),
        "characters": [{
            "character_id": 0,
            "character": "Robin",
            "starting_level": 1,
            "levels": levels
        }]
    })
}

pub(super) fn build_formations_json(version: u32) -> Value {
    json!({
        "format_version": version,
        "formation_count": 2,
        "boss_formation_count": 0,
        "formations": [
            {
                "id": 0,
                "ambush_chance": 0, "run_chance": 16, "can_run": true,
                "drop_rate": 16, "drop_item": 125, "count": 1, "count_matches_entries": true,
                "enemies": [{ "slot": 1, "enemy_id": 10, "position": 14 }]
            },
            {
                "id": 1,
                "ambush_chance": 0, "run_chance": 16, "can_run": true,
                "drop_rate": 16, "drop_item": 125, "count": 2, "count_matches_entries": true,
                "enemies": [
                    { "slot": 1, "enemy_id": 10, "position": 10 },
                    { "slot": 2, "enemy_id": 11, "position": 18 }
                ]
            }
        ],
        "boss_formations": [],
        "inline_formations": [],
        "encounter_groups": {
            "group_count": 1,
            "entries_per_group": 32,
            "groups": [{ "group": 0, "formation_ids": vec![0u16; 32] }]
        },
        "map_bindings": [{ "map_id": 17, "in_table": true, "value": 0, "mode": "group", "group": 0 }],
        "position_grids": []
    })
}

pub(super) fn build_fusion_art_json(version: u32) -> Value {
    let frames: Vec<Value> = (0..FUSION_FRAMES)
        .map(|index| {
            json!({
                "index": index,
                "png": format!("battle/art/fusion/{index}.png"),
                "origin": [-24, -32],
                "size": [48, 32]
            })
        })
        .collect();
    json!({
        "format_version": version,
        "kind": "battle_fusion_art",
        "palette_enemy_id": 10,
        "frames": frames
    })
}

pub(super) fn build_backgrounds_json(version: u32) -> Value {
    json!({
        "format_version": version,
        "selection": {
            "event_battle": { "indexes": [0] },
            "field_map": { "indexes": vec![0u8; 32], "none": 255 },
            "motavia_terrain": { "indexes": vec![1u8; MOTAVIA_TERRAIN_ENTRIES] },
            "dark_force_2_swap": { "from": 255, "to": 255 }
        },
        "backgrounds": [{ "index": 0, "png": "battle/art/backgrounds/00_Meadow.png" }]
    })
}

pub(super) fn build_command_ui_art(version: u32) -> Value {
    let blank_row = "0".repeat(8);
    let make_tile = |vram_tile: u16| {
        json!({
            "vram_tile": vram_tile,
            "rows": [blank_row, blank_row, blank_row, blank_row, blank_row, blank_row, blank_row, blank_row]
        })
    };
    let mut palette_line_3 = vec![0u16; 15];
    palette_line_3[14] = 0x0800;
    let tiles: Vec<Value> = (0x015Eu16..=0x0183u16).map(make_tile).collect();
    let mounted_tiles: Vec<Value> = (0x0196u16..=0x019Eu16).map(make_tile).collect();
    let vehicle_panels: Vec<Value> = [1u16, 2u16, 3u16]
        .into_iter()
        .map(|vehicle_index| {
            let panel_tilemap = vec![vec![0xE000u16 | 0x019Fu16; 40]; 13];
            json!({
                "vehicle_index": vehicle_index,
                "tiles": [make_tile(0x019F), make_tile(0x01A0)],
                "tilemap": panel_tilemap
            })
        })
        .collect();
    json!({
        "format_version": version,
        "tile_count": tiles.len(),
        "palette_line_3": palette_line_3,
        "tiles": tiles,
        "mounted_window": {
            "tiles": mounted_tiles,
            "line_2_fill": 0x0460u16,
            "line_2_ink": 0x08A0u16
        },
        "vehicle_panels": vehicle_panels
    })
}

pub(super) fn build_damage_digit_art(version: u32) -> Value {
    let row = "e".repeat(8);
    let tiles: Vec<Value> = (0x05E4u16..=0x05FFu16)
        .map(|vram_tile| {
            json!({
                "vram_tile": vram_tile,
                "rows": [row, row, row, row, row, row, row, row]
            })
        })
        .collect();
    json!({
        "format_version": version,
        "tile_count": tiles.len(),
        "tiles": tiles
    })
}

pub(super) fn build_battle_enemies_art() -> Value {
    let words: Vec<&str> = vec![
        "0x0EEE", "0x06AE", "0x024A", "0x0EEE", "0x0000", "0x0000", "0x0000", "0x0000", "0x0000",
        "0x0000", "0x0000",
    ];
    let entry = |id: u16| {
        json!({
            "id": id,
            "half_width_cells": 2,
            "width_cells": 4,
            "height_cells": 4,
            "png": "battle/art/enemies/slime.png",
            "palette_words": words
        })
    };
    json!({
        "palette_layout": {
            "first_table_index": 3,
            "fixed_colors": { "0": "0x0000", "1": "0x0EEE", "2": "0x0444" },
            "ui_color_14": "0x0800",
            "index_15_by_cram_line": { "1": "0x0000", "2": "0x0000" }
        },
        "enemies": [entry(10), entry(11)]
    })
}

pub(super) fn build_enemy_attacks_art() -> Value {
    let entry = |id: u16| {
        json!({
            "id": id,
            "status": "deferred",
            "movement": {
                "status": "none",
                "runtime": { "kind": "static", "initial_offset_pixels": [0, 0], "step_pixels": [0, 0] }
            },
            "frames": []
        })
    };
    json!({ "enemies": [entry(10), entry(11)] })
}

pub(super) fn build_battle_characters_art() -> Value {
    let words = vec!["0x0EEE"; 15];
    json!({
        "palette": {
            "variants": [{ "vehicle_index": 0, "words": words }]
        },
        "characters": [{
            "id": 0,
            "poses": [
                { "pose": 0, "png": "battle/art/characters/hero_0.png" },
                { "pose": 1, "png": "battle/art/characters/hero_0.png" }
            ]
        }]
    })
}
