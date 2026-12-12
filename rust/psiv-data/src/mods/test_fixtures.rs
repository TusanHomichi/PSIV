//! Shared test fixtures for `psiv_data::mods` tests (zero floats: `psiv-check float`).

use super::*;
use crate::PACK_FORMAT_VERSION;
use crate::game_data::tests::fixtures::{DIGEST, MapJson, SKIPPED_MOTAVIA, manifest_text};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

pub(crate) fn docs_modding_md() -> PathBuf {
    psiv_testkit::repo_root().join("docs/MODDING.md")
}

pub(crate) fn docs_schemas_dir() -> PathBuf {
    psiv_testkit::repo_root().join("docs/schemas")
}

pub(crate) fn write_file(root: &Path, rel: &str, bytes: &[u8]) {
    let path = root.join(rel);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, bytes).unwrap();
}

pub(crate) fn write_json(root: &Path, rel: &str, value: &Value) {
    write_file(
        root,
        rel,
        serde_json::to_string_pretty(value).unwrap().as_bytes(),
    );
}

/// The `mod.json` of overlay `id`, version 1.0.0, with `extra` members.
pub(crate) fn overlay_json(id: &str, extra: &Value) -> Value {
    let mut manifest = json!({
        "schema_version": 1,
        "id": id,
        "name": id,
        "version": "1.0.0",
        "kind": "overlay",
    });
    if let (Some(out), Some(more)) = (manifest.as_object_mut(), extra.as_object()) {
        out.extend(more.clone());
    }
    manifest
}

/// A new overlay `id` under `mods_dir`, with `extra` `mod.json` members.
pub(crate) fn init_mod(mods_dir: &Path, id: &str, extra: &Value) -> PathBuf {
    let dir = mods_dir.join(id);
    init_mod_dir(&dir, &overlay_json(id, extra)).unwrap();
    dir
}

pub(crate) fn write_mod_patch(mod_dir: &Path, rel: &str, value: &Value) {
    write_json(mod_dir, &format!("{MOD_PATCHES_DIR}/{rel}"), value);
}

pub(crate) fn write_mod_asset(mod_dir: &Path, rel: &str, bytes: &[u8]) {
    write_file(mod_dir, &format!("{MOD_ASSETS_DIR}/{rel}"), bytes);
}

/// Writes a minimal, fully valid synthetic pack that passes `GameData::load`
/// and `BattleFiles::load`, including dialogue, live-palette map redirects,
/// and enemy battle tables.
pub(crate) fn write_synthetic_pack(base: &Path) {
    let version = PACK_FORMAT_VERSION;
    write_json(base, MOD_MANIFEST_FILE, &root_manifest(PackKind::Base));
    let piata = MapJson::default();
    let academy = MapJson::academy();
    write_file(
        base,
        "manifest.json",
        manifest_text(version, &[&piata, &academy], SKIPPED_MOTAVIA, "").as_bytes(),
    );

    // Inject live-palette `map_update_images` redirects and align dialogue_tree /
    // dialogue_id with the synthetic tree 1 below.
    let mut piata_json: Value = serde_json::from_str(&piata.text()).unwrap();
    piata_json["dialogue_tree"] = json!(1);
    piata_json["npcs"][0]["dialogue_id"] = json!(0);
    piata_json["map_update_images"] = json!({
        "maps/010_Piata.png": "maps/010_Piata_indices.png",
        "maps/010_Piata_over.png": "maps/010_Piata_over_indices.png"
    });
    write_file(
        base,
        &piata.json_name(),
        serde_json::to_string_pretty(&piata_json)
            .unwrap()
            .as_bytes(),
    );
    let mut academy_json: Value = serde_json::from_str(&academy.text()).unwrap();
    academy_json["dialogue_tree"] = json!(1);
    write_file(
        base,
        &academy.json_name(),
        serde_json::to_string_pretty(&academy_json)
            .unwrap()
            .as_bytes(),
    );
    write_file(base, "maps/010_Piata.png", b"base-piata-png");
    write_file(base, "maps/010_Piata_indices.png", b"base-piata-idx");
    write_file(base, "maps/010_Piata_over.png", b"base-piata-over");
    write_file(
        base,
        "maps/010_Piata_over_indices.png",
        b"base-piata-over-idx",
    );
    write_file(base, "maps/011_PiataAcademy.png", b"base-academy-png");
    write_file(base, "maps/011_PiataAcademy_F1.png", b"base-academy-png");

    // Guild & fifth tables (required by GameData::load).
    let line = vec![[0u8, 0, 0]; 16];
    let rows = vec![[1u8; 8]; 8];
    let money = vec![1u8; 8];
    write_file(
        base,
        "guild/guild.json",
        json!({
            "format_version": 1, "kind": "guild", "rom_sha256": DIGEST,
            "window": {"id": 11, "width": 4, "height": 4, "x": 1, "y": 1},
            "names": ["a", "b", "c", "d", "e", "f", "g", "h"], "pending": "p",
            "rows": rows, "money": money,
            "font_line": line, "done_line": line, "closed_line": line
        })
        .to_string()
        .as_bytes(),
    );
    let fifth_row = json!({"x": 16, "y": 32, "character": 2, "first_line": 1, "picked_flag": 3});
    write_file(
        base,
        "fifth/fifth.json",
        json!({
            "format_version": 1, "kind": "fifth", "rom_sha256": DIGEST,
            "rows": [fifth_row, fifth_row, fifth_row, fifth_row, fifth_row],
            "records": [2, 4, 6, 8, 9]
        })
        .to_string()
        .as_bytes(),
    );

    // Fusion frames + credits + sprite index files.
    let frames: Vec<_> = (0..crate::FUSION_FRAMES)
        .map(|index| {
            let png = format!("battle/art/fusion/{index}.png");
            write_file(base, &png, b"fusion-png");
            json!({"index": index, "png": png, "origin": [-24, -32], "size": [48, 32]})
        })
        .collect();
    write_file(
        base,
        crate::FUSION_ART_PATH,
        json!({
            "format_version": version,
            "kind": "battle_fusion_art",
            "palette_enemy_id": 10,
            "frames": frames
        })
        .to_string()
        .as_bytes(),
    );
    write_file(
        base,
        crate::CREDITS_FILE,
        serde_json::to_string(&crate::presentation::credits::tests::fixture(DIGEST))
            .unwrap()
            .as_bytes(),
    );
    write_file(
        base,
        "sprites/party.json",
        format!(
            r#"{{"format_version":{version},"kind":"field_party","sheet_count":0,"sheets":[]}}"#
        )
        .as_bytes(),
    );
    write_file(
        base,
        "sprites/npcs.json",
        format!(
            r#"{{"format_version":{version},"kind":"field_npcs","sheet_count":0,"sheets":[]}}"#
        )
        .as_bytes(),
    );

    // Minimal dialogue set supporting replace + lines shorthands.
    let chars: Vec<char> = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz !'.0123456789,-?"
        .chars()
        .collect();
    let mut by_char = serde_json::Map::new();
    let mut glyphs = Vec::new();
    for (idx, ch) in chars.iter().enumerate() {
        let byte = (idx + 1) as u8;
        by_char.insert(ch.to_string(), json!(byte));
        glyphs.push(json!({
            "byte": byte,
            "char": ch.to_string(),
            "x": idx * 8,
            "y": 0,
            "width": 8,
            "height": 16,
            "blank": *ch == ' '
        }));
    }
    write_file(
        base,
        "dialogue/font.json",
        json!({
            "format_version": version,
            "png": "dialogue/font.png",
            "glyph": {"count": glyphs.len(), "width": 8, "height": 16},
            "glyphs": glyphs,
            "by_char": by_char,
            "unmapped_glyphs": []
        })
        .to_string()
        .as_bytes(),
    );
    write_file(base, "dialogue/font.png", b"base-font-png");
    let mut roles = serde_json::Map::new();
    for (tile, role) in crate::Role::ALL.iter().enumerate() {
        roles.insert(
            role.as_str().to_owned(),
            json!({
                "tile": tile,
                "x": tile * 8,
                "y": 0,
                "width": 8,
                "height": 8,
                "flip_h": false,
                "flip_v": false,
                "priority": true
            }),
        );
    }
    write_file(
        base,
        "dialogue/window.json",
        json!({
            "format_version": version,
            "png": "dialogue/window.png",
            "geometry": {
                "cell_pixels": 8,
                "border_cells": 1,
                "shadow": false,
                "open_animation": {
                    "axis": "horizontal",
                    "from": "center",
                    "step_cells": 2,
                    "frames_per_step": 1
                }
            },
            "text_window": {
                "window": 0,
                "rect": {"x": 24, "y": 160, "width": 272, "height": 48},
                "chars_per_line": 32,
                "lines_per_window": 2,
                "glyph_width": 8,
                "glyph_height": 16,
                "interior": {"x_cell": 4, "y_cell": 21, "width_cells": 32, "height_cells": 4}
            },
            "portrait_window": {
                "window": 1,
                "rect": {"x": 32, "y": 96, "width": 64, "height": 64}
            },
            "roles": roles,
            "windows": [],
            "menu_windows": [],
            "palette": {
                "colors": line,
                "fill_index": 14
            }
        })
        .to_string()
        .as_bytes(),
    );
    write_file(base, "dialogue/window.png", b"base-window-png");
    write_file(
        base,
        "dialogue/portraits.json",
        json!({
            "format_version": version,
            "count": 1,
            "portraits": [{"id": 2, "symbol": "Hahn", "png": "dialogue/portraits/02_Hahn.png"}],
            "geometry": {
                "width": 48,
                "height": 48,
                "screen_x": 40,
                "screen_y": 104,
                "talk_slot_stride_tiles": 12
            }
        })
        .to_string()
        .as_bytes(),
    );
    write_file(
        base,
        "dialogue/portraits/02_Hahn.png",
        b"base-hahn-portrait",
    );
    write_file(
        base,
        "dialogue/trees.json",
        json!({
            "format_version": version,
            "tree_count": 1,
            "entry_count": 2,
            "window": {
                "chars_per_line": 32,
                "lines_per_window": 2,
                "glyph_width": 8,
                "glyph_height": 16,
                "rect": {"x": 24, "y": 160, "width": 256, "height": 32},
                "scroll_arrow": {"png": "dialogue/arrow.png", "screen_x": 280, "screen_y": 192, "width": 16, "height": 8}
            },
            "trees": [{
                "tree": 1,
                "label": "TestTree",
                "is_talk_tree": false,
                "portrait_operand_bytes": 1,
                "entry_count": 2,
                "entries": [
                    {
                        "id": 0,
                        "text": "Professor!\nThank goodness you're safe!",
                        "segments": [
                            {"code": "0xF4", "ctrl": "portrait", "operands": [2], "id": 2},
                            {"text": "Professor!"},
                            {"code": "0xFC", "ctrl": "newline", "operands": []},
                            {"text": "Thank goodness you're safe!"}
                        ],
                        "pages": [{"lines": ["Professor!", "Thank goodness you're safe!"], "end": "end"}]
                    },
                    {
                        "id": 1,
                        "text": "Original line.",
                        "segments": [{"text": "Original line."}],
                        "pages": [{"lines": ["Original line."], "end": "end"}]
                    }
                ]
            }]
        })
        .to_string()
        .as_bytes(),
    );
    write_file(base, "dialogue/arrow.png", b"base-arrow-png");

    // Minimal valid BattleFiles (1 enemy id=10, 1 formation, 1 character, 1 equipment, 1 anim).
    let mut properties = serde_json::Map::new();
    for i in 0..crate::ELEMENT_SLOTS {
        properties.insert(format!("elem_{i}"), json!({"value": 2}));
    }
    write_file(
        base,
        "battle/enemies.json",
        json!({
            "format_version": version,
            "count": 1,
            "enemies": [{
                "id": 10,
                "symbol": "ZoranBult",
                "display_name": "ZORAN-BULT",
                "hp": 25,
                "stats": {
                    "strength": 18, "mental": 4, "agility": 6, "dexterity": 8,
                    "attack": 16, "defense": 2, "magic_defense": 0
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
                "rewards": {"experience": 12, "meseta": 3}
            }]
        })
        .to_string()
        .as_bytes(),
    );
    write_file(
        base,
        "battle/formations.json",
        json!({
            "format_version": version,
            "formation_count": 1,
            "boss_formation_count": 0,
            "formations": [{
                "id": 0,
                "ambush_chance": 0, "run_chance": 0, "can_run": true,
                "drop_rate": 0, "drop_item": null, "count": 1,
                "count_matches_entries": true,
                "enemies": [{"slot": 1, "enemy_id": 10, "position": 14}]
            }],
            "boss_formations": [],
            "inline_formations": []
        })
        .to_string()
        .as_bytes(),
    );
    write_file(
        base,
        "battle/levels.json",
        json!({
            "format_version": version,
            "character_count": 0,
            "total_records": 0,
            "characters": []
        })
        .to_string()
        .as_bytes(),
    );
    write_file(
        base,
        "battle/abilities.json",
        json!({
            "format_version": version,
            "effects": {"table": "0x0061BE", "count": 44, "bounds_checked": false},
            "techniques": [], "skills": [], "enemy_skills": [], "item_effects": [], "combos": []
        })
        .to_string()
        .as_bytes(),
    );
    write_file(
        base,
        "battle/characters.json",
        json!({
            "format_version": version,
            "count": 0,
            "characters": []
        })
        .to_string()
        .as_bytes(),
    );
    write_file(
        base,
        "battle/equipment.json",
        json!({
            "format_version": version,
            "count": 1,
            "types": [{
                "type": 1,
                "name": "consumable",
                "slot": null,
                "two_handed": false,
                "is_weapon": false,
                "multi_target": false,
                "equippable": false,
                "element_role": null
            }],
            "items": [{
                "id": 125,
                "symbol": "Monomate",
                "display_name": "MONOMATE",
                "meseta_cost": 10,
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
            }]
        })
        .to_string()
        .as_bytes(),
    );
    write_file(
        base,
        "battle/enemy_animations.json",
        json!({
            "format_version": version,
            "count": 1,
            "source": {
                "label": "EnemyAttackOffs",
                "rom_offset": "0x000000",
                "table_end": "0x000004",
                "record_count": 1,
                "record_bytes": 4,
                "rom_size": 3145728,
                "rom_sha256": DIGEST,
                "grand_cross": 0,
                "reference_clone": "test",
                "reference_grand_cross": 1,
                "reference_role": "test",
                "tables": [{
                    "name": "EnemyAttackOffs",
                    "rom_offset": "0x000000",
                    "entry_count": 1,
                    "entry_bytes": 4,
                    "grand_cross": 0
                }]
            },
            "animations": [{
                "enemy_id": 10,
                "symbol": "ZoranBult",
                "display_name": "ZORAN-BULT",
                "routine_offset": "0x000000",
                "root_object_ids": [],
                "object_ids": [],
                "sfx_id": 0xA1,
                "sfx_name": "Slash",
                "dispatch": {
                    "kind": "Sound_Index",
                    "rom_offset": "0x000000",
                    "object_id": null
                },
                "sfx_writes": [{
                    "object_id": null,
                    "rom_offset": "0x000000",
                    "dispatch": "Sound_Index",
                    "sound_id": 0xA1,
                    "sound_name": "Slash"
                }],
                "frame_sequence": null,
                "movement_proven": false,
                "flash_timing_proven": false,
                "sprite_sheet_proven": false
            }],
            "census": {
                "enemy_count": 1,
                "distinct_attack_routines": 1,
                "exact_sfx": 1,
                "generic_sfx": 0,
                "frame_sequence_records": 0,
                "timed_frame_sequences": 0,
                "frame_sequence_deferred": 1,
                "movement_deferred": 1,
                "flash_timing": 0,
                "sprite_sheet_deferred": 1
            }
        })
        .to_string()
        .as_bytes(),
    );

    crate::GameData::load(base).expect("synthetic base pack GameData must load");
    crate::BattleFiles::load(base).expect("synthetic base pack BattleFiles must load");
}
