//! JSON table generation for [`super`], zero cartridge bytes or copyrighted strings.

use std::collections::BTreeMap;

use psiv_data::{
    COMMAND_UI_ART_PATH, CREDITS_FILE, CREDITS_VERSION, CreditsArt, CreditsCommands,
    CreditsFontUpload, CreditsMapping, CreditsPalette, CreditsText, DAMAGE_DIGIT_ART_PATH,
    EndingCreditsAssets, FUSION_ART_PATH, PACK_FORMAT_VERSION, PRESENTATION_FILE, Role,
    SOUND_TEST_FILE, TITLE_PALETTE_CYCLE_FILE,
};
use serde_json::{Map, Value, json};

use super::art::DIALOGUE_CHARS;
use super::battle_tables::{
    build_backgrounds_json, build_battle_characters_art, build_battle_enemies_art,
    build_characters_json, build_command_ui_art, build_damage_digit_art, build_enemies_json,
    build_enemy_animations_json, build_enemy_attacks_art, build_equipment_json,
    build_formations_json, build_fusion_art_json, build_levels_json,
};

fn zero_digest() -> String {
    "0".repeat(64)
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest as _, Sha256};
    let hash = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for b in hash {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn serialize_json(v: &Value) -> Vec<u8> {
    let mut text = serde_json::to_string_pretty(v).expect("sandbox JSON value must serialize");
    text.push('\n');
    text.into_bytes()
}

pub(super) fn generate_all_tables(
    image_digests: &BTreeMap<String, String>,
) -> Vec<(String, Vec<u8>)> {
    let mut out = Vec::new();
    let digest = zero_digest();
    let version = PACK_FORMAT_VERSION;

    // 1. Maps
    let town_json = build_town_map_json(version);
    let town_bytes = serialize_json(&town_json);
    let town_sha = sha256_hex(&town_bytes);
    out.push(("maps/010_SandboxTown.json".to_owned(), town_bytes));

    let hall_json = build_hall_map_json(version);
    let hall_bytes = serialize_json(&hall_json);
    let hall_sha = sha256_hex(&hall_bytes);
    out.push(("maps/011_SandboxHall.json".to_owned(), hall_bytes));

    // 2. Guild & Fifth & Credits
    let guild_bytes = serialize_json(&build_guild_json(&digest));
    let guild_sha = sha256_hex(&guild_bytes);
    out.push(("guild/guild.json".to_owned(), guild_bytes));

    let fifth_bytes = serialize_json(&build_fifth_json(&digest));
    let fifth_sha = sha256_hex(&fifth_bytes);
    out.push(("fifth/fifth.json".to_owned(), fifth_bytes));

    let credits = build_credits_assets(&digest);
    out.push((
        CREDITS_FILE.to_owned(),
        serialize_json(&serde_json::to_value(&credits).expect("credits JSON")),
    ));

    // 3. Game start & Title
    out.push((
        "game_start.json".to_owned(),
        serialize_json(&build_game_start_json(version)),
    ));
    out.push((
        TITLE_PALETTE_CYCLE_FILE.to_owned(),
        serialize_json(&json!({
            "frames": {},
            "press_start": {
                "main_frame_offset": 0,
                "step_frames": 6,
                "cram_words": [0x0EEE, 0x0CCC, 0x0AAA, 0x0CCC]
            }
        })),
    ));
    out.push((
        SOUND_TEST_FILE.to_owned(),
        serialize_json(&json!({
            "format_version": 1,
            "track_count": 1,
            "tracks": [{
                "index": 0,
                "title": "SANDBOX PULSE",
                "sound_id": 0x81,
                "composer_id": 0,
                "composer": "ORIGINAL MIT"
            }]
        })),
    ));

    // 4. Sprites
    out.push((
        "sprites/party.json".to_owned(),
        serialize_json(&build_party_sprites(version)),
    ));
    out.push((
        "sprites/npcs.json".to_owned(),
        serialize_json(&build_npc_sprites(version)),
    ));

    // 5. Dialogue
    out.push((
        "dialogue/font.json".to_owned(),
        serialize_json(&build_font_json(version)),
    ));
    out.push((
        "dialogue/window.json".to_owned(),
        serialize_json(&build_window_json(version)),
    ));
    out.push((
        "dialogue/portraits.json".to_owned(),
        serialize_json(&build_portraits_json(version)),
    ));
    out.push((
        "dialogue/trees.json".to_owned(),
        serialize_json(&build_trees_json(version)),
    ));
    out.push((
        PRESENTATION_FILE.to_owned(),
        serialize_json(&json!({
            "format_version": version,
            "palettes": [],
            "panels": [],
            "opening_background": { "screen_y": 24 },
            "temporary_objects": [],
            "portraits": [],
            "scene_pictures": []
        })),
    ));

    // 6. Battle data + art
    out.push((
        "battle/enemies.json".to_owned(),
        serialize_json(&build_enemies_json(version)),
    ));
    out.push((
        "battle/enemy_animations.json".to_owned(),
        serialize_json(&build_enemy_animations_json(version, &digest)),
    ));
    out.push((
        "battle/equipment.json".to_owned(),
        serialize_json(&build_equipment_json(version)),
    ));
    out.push((
        "battle/characters.json".to_owned(),
        serialize_json(&build_characters_json(version)),
    ));
    out.push((
        "battle/levels.json".to_owned(),
        serialize_json(&build_levels_json(version)),
    ));
    out.push((
        "battle/abilities.json".to_owned(),
        serialize_json(&json!({
            "format_version": version,
            "effects": { "table": "0x000000", "count": 44, "bounds_checked": false },
            "techniques": [],
            "skills": [],
            "enemy_skills": [],
            "item_effects": [],
            "combos": []
        })),
    ));
    out.push((
        "battle/formations.json".to_owned(),
        serialize_json(&build_formations_json(version)),
    ));
    out.push((
        FUSION_ART_PATH.to_owned(),
        serialize_json(&build_fusion_art_json(version)),
    ));
    out.push((
        "battle/art/backgrounds.json".to_owned(),
        serialize_json(&build_backgrounds_json(version)),
    ));
    out.push((
        COMMAND_UI_ART_PATH.to_owned(),
        serialize_json(&build_command_ui_art(version)),
    ));
    out.push((
        DAMAGE_DIGIT_ART_PATH.to_owned(),
        serialize_json(&build_damage_digit_art(version)),
    ));
    out.push((
        "battle/art/enemies.json".to_owned(),
        serialize_json(&build_battle_enemies_art()),
    ));
    out.push((
        "battle/art/enemy_overlays.json".to_owned(),
        serialize_json(
            &json!({ "enemies": [{ "id": 10, "pieces": [] }, { "id": 11, "pieces": [] }] }),
        ),
    ));
    out.push((
        "battle/art/enemy_attacks.json".to_owned(),
        serialize_json(&build_enemy_attacks_art()),
    ));
    out.push((
        "battle/art/characters.json".to_owned(),
        serialize_json(&build_battle_characters_art()),
    ));

    // 7. Manifest last so it carries exact map & PNG SHA-256 digests
    let town_png_sha = image_digests
        .get("maps/010_SandboxTown.png")
        .cloned()
        .unwrap_or_else(zero_digest);
    let hall_png_sha = image_digests
        .get("maps/011_SandboxHall.png")
        .cloned()
        .unwrap_or_else(zero_digest);

    let manifest = json!({
        "format_version": version,
        "generator": "psiv_pack.sandbox",
        "rom": { "sha256": digest, "size_bytes": 0 },
        "collision": { "cell_pixels": 16, "blocking_types": [8, 9, 10, 11, 12] },
        "warps": {
            "count": 2,
            "rect_units": "collision cells",
            "standing_cell_y_offset": 1,
            "without_map_change_cell": []
        },
        "guild": { "path": "guild/guild.json", "sha256": guild_sha },
        "fifth": { "path": "fifth/fifth.json", "sha256": fifth_sha },
        "map_count": 2,
        "maps": [
            {
                "id": 16,
                "id_hex": "0x010",
                "symbol": "SandboxTown",
                "json": "maps/010_SandboxTown.json",
                "png": "maps/010_SandboxTown.png",
                "json_sha256": town_sha,
                "png_sha256": town_png_sha,
                "width_cells": 20,
                "height_cells": 14,
                "width_pixels": 320,
                "height_pixels": 224
            },
            {
                "id": 17,
                "id_hex": "0x011",
                "symbol": "SandboxHall",
                "json": "maps/011_SandboxHall.json",
                "png": "maps/011_SandboxHall.png",
                "json_sha256": hall_sha,
                "png_sha256": hall_png_sha,
                "width_cells": 12,
                "height_cells": 10,
                "width_pixels": 192,
                "height_pixels": 160
            }
        ],
        "skipped": [],
        "unpacked_warp_targets": [],
        "unloaded_patterns": [],
        "layout_blob_size_mismatches": [],
        "game_start": {
            "map": { "id": 16, "id_hex": "0x010", "symbol": "SandboxTown" },
            "x_cell": 10,
            "y_cell": 7,
            "facing": { "id": 0, "name": "down" },
            "party": ["Robin"],
            "event_flags_set": [],
            "extended_event_flags_set": [],
            "town_flags_set": [],
            "chest_flags_set": []
        }
    });
    out.push(("manifest.json".to_owned(), serialize_json(&manifest)));
    out
}

fn build_town_map_json(version: u32) -> Value {
    let mut rows = Vec::with_capacity(14);
    for y in 0..14u32 {
        let mut row = Vec::with_capacity(20);
        for x in 0..20u32 {
            let cell = if x == 0 || x == 19 || y == 0 || y == 13 {
                8
            } else if x == 10 && y == 2 {
                1
            } else {
                0
            };
            row.push(cell);
        }
        rows.push(row);
    }
    json!({
        "format_version": version,
        "id": 16,
        "id_hex": "0x010",
        "symbol": "SandboxTown",
        "record_offset": "0x000000",
        "png": "maps/010_SandboxTown.png",
        "dimensions": {
            "width_cells": 20, "height_cells": 14,
            "width_chunks": 10, "height_chunks": 7,
            "width_pixels": 320, "height_pixels": 224, "cell_pixels": 16
        },
        "collision": { "plane": "bg", "plane_byte": 1, "width_cells": 20, "height_cells": 14, "rows": rows },
        "music": { "id": 129, "symbol": "SandboxTown", "changes_music": true },
        "flags": { "poison": 0, "random_battles": 0, "town_teleport": 0, "dungeon_teleport_index": 0 },
        "dialogue_tree": 1,
        "warps": [{
            "index": 0, "table": 2, "trigger": "map_change_tile",
            "record_offset": "0x000000",
            "range": { "id": 3, "name": "XYExact" },
            "source": { "x_byte": 10, "y_byte": 1, "x_cell": 10, "y_cell": 2 },
            "rect": { "x": 10, "y": 2, "width": 1, "height": 1 },
            "target": { "id": 17, "id_hex": "0x011", "symbol": "SandboxHall" },
            "destination": { "x_cell": 5, "y_cell": 7 },
            "facing": { "id": 4, "name": "up" },
            "character_alignment": 0
        }],
        "npcs": [
            {
                "index": 0, "record_offset": "0x000000", "object_id": 56, "symbol": "NPCType1",
                "x_pixels": 128, "y_pixels": 64, "x_cell": 8, "y_cell": 5,
                "facing": { "id": 0, "name": "down" },
                "dialogue_id": 0, "art_tile": 0,
                "sprite": {
                    "sheets": "sprites/npcs.json", "sheet": "Guide",
                    "idle_sequence": "idle_down", "walk_sequence": "walk_down"
                },
                "sprite_reason": null
            },
            {
                "index": 1, "record_offset": "0x000000", "object_id": 56, "symbol": "NPCType1",
                "x_pixels": 192, "y_pixels": 80, "x_cell": 12, "y_cell": 6,
                "facing": { "id": 0, "name": "down" },
                "dialogue_id": 1, "art_tile": 0,
                "sprite": {
                    "sheets": "sprites/npcs.json", "sheet": "Guide",
                    "idle_sequence": "idle_down", "walk_sequence": "walk_down"
                },
                "sprite_reason": null
            }
        ],
        "treasure_chests": [{
            "index": 0, "record_offset": "0x000000",
            "x_cell": 15, "y_cell": 5, "x_pixels": 240, "y_pixels": 64,
            "white_chest": false, "object_symbol": "TreasureChest",
            "contents_type": "item", "item_id": 125, "item_symbol": "Tonic",
            "meseta": null, "chest_flag": 0
        }]
    })
}

fn build_hall_map_json(version: u32) -> Value {
    let mut rows = Vec::with_capacity(10);
    for y in 0..10u32 {
        let mut row = Vec::with_capacity(12);
        for x in 0..12u32 {
            let cell = if x == 0 || x == 11 || y == 0 || y == 9 {
                8
            } else if x == 5 && y == 8 {
                1
            } else {
                0
            };
            row.push(cell);
        }
        rows.push(row);
    }
    json!({
        "format_version": version,
        "id": 17,
        "id_hex": "0x011",
        "symbol": "SandboxHall",
        "record_offset": "0x000000",
        "png": "maps/011_SandboxHall.png",
        "dimensions": {
            "width_cells": 12, "height_cells": 10,
            "width_chunks": 6, "height_chunks": 5,
            "width_pixels": 192, "height_pixels": 160, "cell_pixels": 16
        },
        "collision": { "plane": "bg", "plane_byte": 1, "width_cells": 12, "height_cells": 10, "rows": rows },
        "music": { "id": 129, "symbol": "SandboxHall", "changes_music": false },
        "flags": { "poison": 0, "random_battles": 1, "town_teleport": 0, "dungeon_teleport_index": 0 },
        "dialogue_tree": 1,
        "warps": [{
            "index": 0, "table": 2, "trigger": "map_change_tile",
            "record_offset": "0x000000",
            "range": { "id": 3, "name": "XYExact" },
            "source": { "x_byte": 5, "y_byte": 7, "x_cell": 5, "y_cell": 8 },
            "rect": { "x": 5, "y": 8, "width": 1, "height": 1 },
            "target": { "id": 16, "id_hex": "0x010", "symbol": "SandboxTown" },
            "destination": { "x_cell": 10, "y_cell": 3 },
            "facing": { "id": 0, "name": "down" },
            "character_alignment": 0
        }],
        "npcs": [{
            "index": 0, "record_offset": "0x000000", "object_id": 56, "symbol": "NPCType1",
            "x_pixels": 80, "y_pixels": 48, "x_cell": 5, "y_cell": 4,
            "facing": { "id": 0, "name": "down" },
            "dialogue_id": 4, "art_tile": 0,
            "sprite": {
                "sheets": "sprites/npcs.json", "sheet": "Guide",
                "idle_sequence": "idle_down", "walk_sequence": "walk_down"
            },
            "sprite_reason": null
        }],
        "treasure_chests": [{
            "index": 1, "record_offset": "0x000000",
            "x_cell": 8, "y_cell": 4, "x_pixels": 128, "y_pixels": 48,
            "white_chest": false, "object_symbol": "TreasureChest",
            "contents_type": "meseta", "item_id": null, "item_symbol": null,
            "meseta": 250, "chest_flag": 1
        }]
    })
}

fn build_guild_json(digest: &str) -> Value {
    let line = vec![[0u8, 0, 0]; 16];
    let rows = vec![[1u8; 8]; 8];
    let money = vec![1u8; 8];
    json!({
        "format_version": 1,
        "kind": "guild",
        "rom_sha256": digest,
        "window": { "id": 11, "width": 4, "height": 4, "x": 1, "y": 1 },
        "names": ["Quest 1", "Quest 2", "Quest 3", "Quest 4", "Quest 5", "Quest 6", "Quest 7", "Quest 8"],
        "pending": "In progress.",
        "rows": rows,
        "money": money,
        "font_line": line,
        "done_line": line,
        "closed_line": line
    })
}

fn build_fifth_json(digest: &str) -> Value {
    let fifth_row = json!({ "x": 16, "y": 32, "character": 0, "first_line": 1, "picked_flag": 3 });
    json!({
        "format_version": 1,
        "kind": "fifth",
        "rom_sha256": digest,
        "rows": [fifth_row, fifth_row, fifth_row, fifth_row, fifth_row],
        "records": [2, 4, 6, 8, 9]
    })
}

fn build_credits_assets(sha256: &str) -> EndingCreditsAssets {
    let text = |start, end, count, byte| {
        let mut next = start;
        (0..count)
            .map(|i| {
                let len = if i + 1 == count {
                    (end - next) as usize
                } else {
                    2
                };
                let mut bytes = vec![byte; len];
                bytes[len - 1] = 0xFF;
                let record = CreditsText {
                    rom_addr: next,
                    bytes,
                };
                next += len as u32;
                record
            })
            .collect()
    };
    EndingCreditsAssets {
        version: CREDITS_VERSION,
        source_rom_sha256: sha256.to_owned(),
        art: [
            (0x1DE278, "kosinski", 0x2000, 87),
            (0x1DEA48, "kosinski", 0x4000, 67),
            (0x2A3350, "nemesis", 0xF800, 29),
        ]
        .into_iter()
        .map(|(rom_addr, kind, vram_destination, tiles)| CreditsArt {
            rom_addr,
            compression: kind.to_owned(),
            vram_destination,
            consumed: 2,
            tiles: vec![0; tiles * 32],
        })
        .collect(),
        font_upload: CreditsFontUpload {
            rom_addr: 0x7A26C,
            destination_tile: 0x7C0,
            art_rom_addr: 0x2A3350,
            terminator: 0xFFFF,
        },
        mappings: [
            (0x1DF09C, 0x100, vec![0xFFFF1000]),
            (0x1DF17C, 0x100, vec![0xFFFF1380]),
            (0x1DF294, 0x100, vec![0xFFFF1700]),
            (0x1DF3E0, 0x100, vec![0xFFFF1A80, 0xFFFF1E00]),
            (0x1DF4C2, 0x2200, vec![0xFFFF2000]),
        ]
        .into_iter()
        .map(|(rom_addr, base_tile, ram_destinations)| CreditsMapping {
            rom_addr,
            base_tile,
            ram_destinations,
            consumed: 2,
            columns: 16,
            rows: 28,
            words: vec![base_tile; 448],
        })
        .collect(),
        palettes: vec![
            CreditsPalette {
                rom_addr: 0x1DF53A,
                start_word: 0,
                words: vec![0; 32],
            },
            CreditsPalette {
                rom_addr: 0x1DF57A,
                start_word: 48,
                words: vec![0; 16],
            },
        ],
        commands: [(0x7A522, 18), (0x7A548, 10)]
            .into_iter()
            .map(|(rom_addr, count)| {
                let mut bytes: Vec<u8> = (0..count).flat_map(|tick| [tick, 0]).collect();
                bytes.extend([0xFF, 0]);
                CreditsCommands { rom_addr, bytes }
            })
            .collect(),
        headers: text(0x1FEE26, 0x1FF066, 37, 0x80),
        names: text(0x1FEB42, 0x1FEE25, 128, 0x20),
        fade: CreditsPalette {
            rom_addr: 0x7A6DE,
            start_word: 50,
            words: vec![0; 40],
        },
    }
}

fn build_game_start_json(version: u32) -> Value {
    let mut party_slots = vec![json!({ "empty": false, "id": 0 })];
    for _ in 1..6 {
        party_slots.push(json!({ "empty": true, "id": null }));
    }
    json!({
        "format_version": version,
        "kind": "game_start",
        "new_game_init": {
            "money": 200,
            "party_slots": party_slots,
            "flags": {
                "extended_event_flags": { "set": [] },
                "town_flags": { "set": [] }
            },
            "settings": { "message_speed": 2, "battle_speed": 2, "world_index": 0 }
        },
        "title_handoff": {
            "scene_map": { "id": 16, "id_hex": "0x010", "symbol": "SandboxTown" },
            "event_index": { "value": 0 }
        }
    })
}

fn build_sequences() -> Value {
    let seq = |a: usize, b: usize| {
        json!({
            "frames": [
                { "index": a, "duration_ticks": 8 },
                { "index": b, "duration_ticks": 8 }
            ],
            "loop": true
        })
    };
    json!({
        "idle_down": seq(0, 0),
        "walk_down": seq(0, 1),
        "idle_up": seq(2, 2),
        "walk_up": seq(2, 3),
        "idle_left": seq(4, 4),
        "walk_left": seq(4, 5),
        "idle_right": seq(6, 6),
        "walk_right": seq(6, 7)
    })
}

fn build_party_sprites(version: u32) -> Value {
    json!({
        "format_version": version,
        "kind": "field_party",
        "sheet_count": 1,
        "sheets": [{
            "id": "Robin",
            "png": "sprites/hero.png",
            "frame_width": 16,
            "frame_height": 24,
            "frame_count": 8,
            "origin_x": 8,
            "origin_y": 24,
            "sequences": build_sequences()
        }]
    })
}

fn build_npc_sprites(version: u32) -> Value {
    json!({
        "format_version": version,
        "kind": "field_npcs",
        "sheet_count": 1,
        "sheets": [{
            "id": "Guide",
            "png": "sprites/guide.png",
            "frame_width": 16,
            "frame_height": 24,
            "frame_count": 8,
            "origin_x": 8,
            "origin_y": 24,
            "sequences": build_sequences()
        }]
    })
}

fn build_font_json(version: u32) -> Value {
    let mut by_char = Map::new();
    let mut glyphs = Vec::new();
    for (idx, ch) in DIALOGUE_CHARS.chars().enumerate() {
        let byte = (idx + 1) as u8;
        by_char.insert(ch.to_string(), json!(byte));
        glyphs.push(json!({
            "byte": byte,
            "char": ch.to_string(),
            "x": idx * 8,
            "y": 0,
            "width": 8,
            "height": 16,
            "blank": ch == ' '
        }));
    }
    json!({
        "format_version": version,
        "png": "dialogue/font.png",
        "glyph": { "count": glyphs.len(), "width": 8, "height": 16 },
        "glyphs": glyphs,
        "by_char": by_char,
        "unmapped_glyphs": []
    })
}

fn build_window_json(version: u32) -> Value {
    let mut roles = Map::new();
    for &role in Role::ALL.iter() {
        let tile = match role {
            Role::Fill => 0,
            Role::EdgeLeft => 1,
            Role::EdgeRight => 2,
            Role::EdgeTop => 3,
            Role::EdgeBottom => 4,
            Role::CornerTopLeft => 5,
            Role::CornerTopRight => 6,
            Role::CornerBottomLeft => 7,
            Role::CornerBottomRight => 8,
        };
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
    let mut colors = vec![[0u8, 0, 0]; 16];
    colors[1] = [232, 240, 255];
    colors[2] = [72, 122, 224];
    for (i, slot) in colors.iter_mut().enumerate().take(14).skip(3) {
        let idx = i as u8;
        *slot = [12 * idx, 18 * idx, 32 + 16 * idx];
    }
    colors[14] = [20, 48, 128];
    colors[15] = [244, 248, 255];
    json!({
        "format_version": version,
        "png": "dialogue/window.png",
        "geometry": {
            "cell_pixels": 8,
            "border_cells": 1,
            "shadow": false,
            "open_animation": { "axis": "horizontal", "from": "center", "step_cells": 2, "frames_per_step": 1 }
        },
        "text_window": {
            "window": 0,
            "rect": { "x": 24, "y": 160, "width": 272, "height": 48 },
            "chars_per_line": 32,
            "lines_per_window": 2,
            "glyph_width": 8,
            "glyph_height": 16,
            "interior": { "x_cell": 4, "y_cell": 21, "width_cells": 32, "height_cells": 4 }
        },
        "portrait_window": {
            "window": 1,
            "rect": { "x": 32, "y": 96, "width": 64, "height": 64 }
        },
        "roles": roles,
        "windows": [],
        "menu_windows": [],
        "palette": { "colors": colors, "fill_index": 14 }
    })
}

fn build_portraits_json(version: u32) -> Value {
    json!({
        "format_version": version,
        "count": 2,
        "portraits": [
            { "id": 1, "symbol": "Guide", "png": "dialogue/portraits/01_Guide.png" },
            { "id": 2, "symbol": "Scout", "png": "dialogue/portraits/02_Scout.png" }
        ],
        "geometry": {
            "width": 48, "height": 48, "screen_x": 40, "screen_y": 104, "talk_slot_stride_tiles": 12
        }
    })
}

fn build_trees_json(version: u32) -> Value {
    let entries = [
        (
            0,
            1,
            "Welcome to PSIV Sandbox!",
            "No cartridge assets loaded.",
        ),
        (
            1,
            2,
            "Arrows/WASD move, Enter talks.",
            "C opens Camp, F1 opens Options!",
        ),
        (
            2,
            1,
            "Step north into Sandbox Hall",
            "if you want to test combat!",
        ),
        (3, 1, "There is a chest nearby", "holding a soothing Tonic."),
        (
            4,
            2,
            "Watch for Azure Jellies",
            "wandering inside the Hall!",
        ),
    ];
    let json_entries: Vec<Value> = entries
        .into_iter()
        .map(|(id, portrait, line1, line2)| {
            json!({
                "id": id,
                "text": format!("{line1}\n{line2}"),
                "segments": [
                    { "code": "0xF4", "ctrl": "portrait", "operands": [portrait], "id": portrait },
                    { "text": line1 },
                    { "code": "0xFC", "ctrl": "newline", "operands": [] },
                    { "text": line2 }
                ],
                "pages": [{ "lines": [line1, line2], "end": "end" }]
            })
        })
        .collect();
    json!({
        "format_version": version,
        "tree_count": 1,
        "entry_count": json_entries.len(),
        "window": {
            "chars_per_line": 32,
            "lines_per_window": 2,
            "glyph_width": 8,
            "glyph_height": 16,
            "rect": { "x": 24, "y": 160, "width": 256, "height": 32 },
            "scroll_arrow": { "png": "dialogue/arrow.png", "screen_x": 280, "screen_y": 192, "width": 16, "height": 8 }
        },
        "trees": [{
            "tree": 1,
            "label": "SandboxTree",
            "is_talk_tree": false,
            "portrait_operand_bytes": 1,
            "entry_count": json_entries.len(),
            "entries": json_entries
        }]
    })
}
