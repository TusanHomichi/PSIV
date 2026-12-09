//! End-to-end runtime tests for Wave 4B-Core modding features:
//! - `SetDialogueTreeById` without Genesis ROM addresses
//! - `validate_data_scene_with_spans` multi-error spanned pack cross-ref checks
//! - `DataMapTrigger` landing triggers (rect, require_flag, forbid_flag, once, set_flag)
//! - `Npc::on_talk_event` custom talk scenes leaving retail NPCs untouched

use std::collections::BTreeMap;
use std::sync::Arc;

use psiv_core::{Cell, Direction, EventIndex, Flag, Input, StepFrames};
use psiv_data::{
    BattleFiles, CellRegion, DialogueEntry, DialogueSet, DialogueTree, FontFile, GameData, Glyph,
    GlyphMetrics, Manifest, MapRecord, OpenAnimation, PACK_FORMAT_VERSION, Page, PageEnd,
    PixelRect, PortraitFile, PortraitGeometry, Role, RoleTile, ScenePalettes, ScrollArrow, Segment,
    TextWindow, TreeFile, TreeWindow, WindowFile, WindowGeometry, WindowPalette,
    parse_scene_script_spanned,
};

use crate::{Runtime, RuntimeEvent, validate_data_scene_with_spans};

const DIGEST: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

fn synthetic_dialogue_no_rom_offsets() -> Arc<DialogueSet> {
    let make_entry = |id: u16, line: &str| DialogueEntry {
        id,
        text: line.to_owned(),
        segments: vec![Segment::Text(line.to_owned())],
        pages: vec![Page {
            lines: vec![line.to_owned()],
            end: PageEnd::End,
        }],
    };
    let mut roles = BTreeMap::new();
    for (idx, role) in Role::ALL.iter().enumerate() {
        roles.insert(
            role.as_str().to_owned(),
            RoleTile {
                tile: idx as u32,
                x: (idx as i32) * 8,
                y: 0,
                width: 8,
                height: 8,
                flip_h: false,
                flip_v: false,
                priority: true,
            },
        );
    }
    Arc::new(DialogueSet {
        trees: TreeFile {
            format_version: PACK_FORMAT_VERSION,
            tree_count: 2,
            entry_count: 3,
            trees: vec![
                DialogueTree {
                    tree: 1,
                    label: "SandboxTree1".to_owned(),
                    rom_offset: None,
                    is_talk_tree: false,
                    portrait_operand_bytes: 1,
                    entry_count: 1,
                    entries: vec![make_entry(0, "Tree 1 hello")],
                },
                DialogueTree {
                    tree: 2,
                    label: "SandboxTree2".to_owned(),
                    rom_offset: None,
                    is_talk_tree: false,
                    portrait_operand_bytes: 1,
                    entry_count: 2,
                    entries: vec![
                        make_entry(0, "Tree 2 entry 0"),
                        make_entry(1, "Tree 2 entry 1"),
                    ],
                },
            ],
            window: TreeWindow {
                chars_per_line: 32,
                lines_per_window: 2,
                glyph_width: 8,
                glyph_height: 16,
                rect: PixelRect {
                    x: 32,
                    y: 160,
                    width: 256,
                    height: 32,
                },
                scroll_arrow: ScrollArrow {
                    screen_x: 280,
                    screen_y: 184,
                    png: "dialogue/arrow.png".to_owned(),
                    width: 16,
                    height: 8,
                },
            },
            system_messages: None,
            world_interaction: None,
            talk_options: None,
        },
        font: FontFile {
            format_version: PACK_FORMAT_VERSION,
            png: "dialogue/font.png".to_owned(),
            by_char: BTreeMap::from([(' ', 0)]),
            glyphs: vec![Glyph {
                byte: 0,
                char: Some(' '),
                x: 0,
                y: 0,
                width: 8,
                height: 16,
                blank: true,
            }],
            glyph: GlyphMetrics {
                count: 1,
                width: 8,
                height: 16,
            },
            unmapped_glyphs: Vec::new(),
        },
        window: WindowFile {
            format_version: PACK_FORMAT_VERSION,
            png: "dialogue/window.png".to_owned(),
            geometry: WindowGeometry {
                border_cells: 1,
                cell_pixels: 8,
                shadow: false,
                open_animation: OpenAnimation {
                    axis: "horizontal".to_owned(),
                    from: "center".to_owned(),
                    step_cells: 2,
                    frames_per_step: 1,
                },
            },
            roles,
            text_window: TextWindow {
                window: 0,
                rect: PixelRect {
                    x: 24,
                    y: 152,
                    width: 272,
                    height: 48,
                },
                chars_per_line: 32,
                lines_per_window: 2,
                glyph_width: 8,
                glyph_height: 16,
                interior: CellRegion {
                    x_cell: 4,
                    y_cell: 20,
                    width_cells: 32,
                    height_cells: 4,
                },
            },
            portrait_window: psiv_data::PortraitWindow {
                window: 1,
                rect: PixelRect {
                    x: 40,
                    y: 104,
                    width: 48,
                    height: 48,
                },
            },
            windows: vec![],
            menu_windows: vec![],
            palette: WindowPalette {
                colors: vec![[0, 0, 0]; 16],
                fill_index: 14,
            },
        },
        portraits: PortraitFile {
            format_version: PACK_FORMAT_VERSION,
            count: 0,
            portraits: Vec::new(),
            geometry: PortraitGeometry {
                width: 48,
                height: 48,
                screen_x: 40,
                screen_y: 104,
                talk_slot_stride_tiles: 8,
            },
        },
    })
}

fn pack_with_custom_triggers_and_talk_npc() -> GameData {
    let map_json = format!(
        r#"{{
            "format_version": {PACK_FORMAT_VERSION},
            "id": 16,
            "symbol": "ModTown",
            "png": "maps/010_ModTown.png",
            "dimensions": {{
                "width_cells": 6, "height_cells": 6,
                "width_chunks": 3, "height_chunks": 3,
                "width_pixels": 96, "height_pixels": 96,
                "cell_pixels": 16
            }},
            "collision": {{
                "plane": "bg", "plane_byte": 1,
                "width_cells": 6, "height_cells": 6,
                "rows": [
                    [0,0,0,0,0,0],
                    [0,0,0,0,0,0],
                    [0,0,0,0,0,0],
                    [0,0,0,0,0,0],
                    [0,0,0,0,0,0],
                    [0,0,0,0,0,0]
                ]
            }},
            "music": {{"id": 132, "symbol": "MotabiaTown", "changes_music": true}},
            "flags": {{"poison": 0, "random_battles": 0, "town_teleport": 1, "dungeon_teleport_index": 0}},
            "dialogue_tree": 1,
            "events": [0],
            "warps": [],
            "interaction_areas": [],
            "custom_triggers": [
                {{
                    "id": 10,
                    "rect": {{"x": 2, "y": 1, "width": 1, "height": 1}},
                    "require_flag": 32,
                    "forbid_flag": 33,
                    "event_index": 900,
                    "once": true,
                    "set_flag": 33
                }}
            ],
            "npcs": [
                {{
                    "index": 0,
                    "record_offset": "0x000000",
                    "object_id": 60,
                    "symbol": "NPCType2",
                    "x_pixels": 64, "y_pixels": 16,
                    "x_cell": 4, "y_cell": 1,
                    "facing": {{"id": 0, "name": "down"}},
                    "dialogue_id": 0,
                    "art_tile": 0,
                    "interactable": true,
                    "on_talk_event": 901
                }},
                {{
                    "index": 1,
                    "record_offset": "0x000000",
                    "object_id": 60,
                    "symbol": "NPCType2",
                    "x_pixels": 64, "y_pixels": 48,
                    "x_cell": 4, "y_cell": 3,
                    "facing": {{"id": 0, "name": "down"}},
                    "dialogue_id": 0,
                    "art_tile": 0,
                    "interactable": true
                }}
            ],
            "treasure_chests": []
        }}"#
    );
    let manifest_json = format!(
        r#"{{
            "format_version": {PACK_FORMAT_VERSION},
            "rom": {{"sha256": "{DIGEST}", "size_bytes": 3145728}},
            "maps": [{{
                "id": 16, "symbol": "ModTown",
                "json": "maps/010_ModTown.json", "png": "maps/010_ModTown.png",
                "width_cells": 6, "height_cells": 6,
                "width_pixels": 96, "height_pixels": 96
            }}],
            "skipped": [],
            "unpacked_warp_targets": []
        }}"#
    );
    let manifest: Manifest = serde_json::from_str(&manifest_json).unwrap();
    let record: MapRecord = serde_json::from_str(&map_json).unwrap();
    let mut data = GameData::from_parts(manifest, vec![record]).unwrap();
    data.set_dialogue(synthetic_dialogue_no_rom_offsets());
    data.set_scene_palettes(ScenePalettes::from_parts(
        BTreeMap::new(),
        BTreeMap::from([(10, vec![])]),
    ));
    data
}

#[test]
fn set_dialogue_tree_by_id_switches_tree_without_rom_address() {
    let data = pack_with_custom_triggers_and_talk_npc();
    let mut rt = Runtime::new(
        data,
        16,
        Cell::new(1, 1),
        Direction::Down,
        StepFrames::default(),
    )
    .unwrap();

    let script = "\
scene 905
target_map 16
set_dialogue_tree tree:2
dialogue 1
end
";
    let prog = psiv_data::parse_scene_script(script).unwrap();
    rt.register_data_scene(&prog)
        .expect("SetDialogueTreeById scene must validate against tree 2 without rom_offset");
    assert!(rt.install_scene(EventIndex(905)));

    // Warmup tick + execution tick.
    let _ = rt.tick(Input::Neutral);
    let events = rt.tick(Input::Neutral);
    assert!(
        events.contains(&RuntimeEvent::SceneDialogue { entry: 1 }),
        "expected SceneDialogue entry 1, got {events:?}"
    );
    assert_eq!(rt.scene_dialogue_tree(), Some(2));
    assert_eq!(
        rt.open_scene_dialogue(1, false),
        crate::SceneDialogueOpen::Opened
    );
    assert_eq!(
        rt.data
            .dialogue()
            .unwrap()
            .entry(rt.scene_dialogue_tree().unwrap(), 1)
            .unwrap()
            .text,
        "Tree 2 entry 1"
    );
}

#[test]
fn data_map_trigger_fires_on_landing_respects_flags_and_once_without_touching_rng() {
    let data = pack_with_custom_triggers_and_talk_npc();
    let mut rt = Runtime::new(
        data,
        16,
        Cell::new(1, 1),
        Direction::Right,
        StepFrames::default(),
    )
    .unwrap();

    let prog = psiv_data::parse_scene_script("scene 900\ntarget_map 16\nset_flag event:40\nend\n")
        .unwrap();
    rt.register_data_scene(&prog).unwrap();

    // 1. Before `require_flag` (32) is set, landing on (2, 1) does NOT fire.
    let rng_before = rt.rng.clone();
    let ev_blocked = rt.evaluate_triggers(Cell::new(2, 1));
    assert!(
        ev_blocked.is_empty(),
        "require_flag not set: {ev_blocked:?}"
    );
    assert_eq!(
        rt.rng, rng_before,
        "custom triggers must never alter field RNG"
    );

    // 2. Setting `require_flag` (32) lets the trigger fire on (2, 1), setting `set_flag` (33).
    rt.game.set(Flag::event(32)).unwrap();
    let ev_fired = rt.evaluate_triggers(Cell::new(2, 1));
    assert_eq!(
        ev_fired,
        vec![RuntimeEvent::SceneStartedFromInteraction {
            area: 10,
            event: 900,
        }]
    );
    assert!(rt.game.is_set(Flag::event(33)));
    assert_eq!(
        rt.rng, rng_before,
        "custom trigger must leave RNG untouched"
    );

    // Run scene to completion.
    for _ in 0..8 {
        if !rt.scene_active() {
            break;
        }
        let _ = rt.tick(Input::Neutral);
    }
    assert!(rt.game.is_set(Flag::event(40)));

    // 3. Re-evaluating on (2, 1) does NOT fire again (`once: true` + `forbid_flag: 33`).
    let ev_again = rt.evaluate_triggers(Cell::new(2, 1));
    assert!(
        ev_again.is_empty(),
        "once trigger must not re-fire: {ev_again:?}"
    );
}

#[test]
fn npc_on_talk_event_starts_scene_while_retail_npc_emits_interact() {
    let data = pack_with_custom_triggers_and_talk_npc();
    // Stand at (3, 1) facing Right toward NPC 0 at (4, 1) (`on_talk_event: Some(901)`).
    let mut rt = Runtime::new(
        data.clone(),
        16,
        Cell::new(3, 1),
        Direction::Right,
        StepFrames::default(),
    )
    .unwrap();
    let prog = psiv_data::parse_scene_script("scene 901\ntarget_map 16\nset_flag event:41\nend\n")
        .unwrap();
    rt.register_data_scene(&prog).unwrap();

    // Clear initial pending triggers on spawn.
    let _ = rt.tick(Input::Neutral);
    let events = rt.tick(Input::Action);
    assert!(
        events.contains(&RuntimeEvent::SceneStartedFromInteraction {
            area: 0,
            event: 901,
        }),
        "NPC with on_talk_event must launch its scene, got {events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, RuntimeEvent::Interact { .. })),
        "custom talk event must not also emit plain Interact"
    );

    // Stand at (3, 3) facing Right toward NPC 1 at (4, 3) (`on_talk_event: None` — retail behavior).
    let mut rt2 = Runtime::new(
        data,
        16,
        Cell::new(3, 3),
        Direction::Right,
        StepFrames::default(),
    )
    .unwrap();
    let _ = rt2.tick(Input::Neutral);
    let events2 = rt2.tick(Input::Action);
    assert!(
        events2
            .iter()
            .any(|e| matches!(e, RuntimeEvent::Interact { npc_index: 1, .. })),
        "NPC without on_talk_event must preserve retail Interact, got {events2:?}"
    );
}

#[test]
fn validate_data_scene_with_spans_collects_multi_error_pack_cross_refs() {
    let scratch = psiv_testkit::scratch_dir("spanned-cross-refs");
    let pack = scratch.join("pack");
    // Build a minimal BattleFiles directory for item & formation cross-checks.
    let mut properties = serde_json::Map::new();
    for i in 0..psiv_data::ELEMENT_SLOTS {
        properties.insert(format!("elem_{i}"), serde_json::json!({"value": 2}));
    }
    let write_json = |rel: &str, val: serde_json::Value| {
        let path = pack.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, val.to_string()).unwrap();
    };
    write_json(
        "battle/enemies.json",
        serde_json::json!({
            "format_version": PACK_FORMAT_VERSION,
            "count": 1,
            "enemies": [{
                "id": 10, "symbol": "Slime", "hp": 10,
                "stats": {"strength": 1, "mental": 1, "agility": 1, "dexterity": 1, "attack": 1, "defense": 1, "magic_defense": 1},
                "attack": {"element": {"id": 1, "name": "physical"}, "status_effect": {"id": 0, "name": "none"}},
                "properties": properties,
                "ai": {"condition_ids": [0,0,0,0], "conditional_ability_ids": [0,0,0,0], "regular_ability_ids": [0,0,0,0,0,0,0,0]},
                "rewards": {"experience": 1, "meseta": 1}
            }]
        }),
    );
    write_json(
        "battle/formations.json",
        serde_json::json!({
            "format_version": PACK_FORMAT_VERSION,
            "formation_count": 1, "boss_formation_count": 1,
            "formations": [{
                "id": 12, "ambush_chance": 0, "run_chance": 0, "can_run": true,
                "drop_rate": 0, "drop_item": null, "count": 1, "count_matches_entries": true,
                "enemies": [{"slot": 1, "enemy_id": 10, "position": 14}]
            }],
            "boss_formations": [{
                "event_battle_index": 20, "ambush_chance": 0, "run_chance": 255, "can_run": false,
                "drop_rate": 0, "drop_item": null, "count": 1, "count_matches_entries": true,
                "enemies": [{"slot": 1, "enemy_id": 10, "position": 14}]
            }]
        }),
    );
    write_json(
        "battle/levels.json",
        serde_json::json!({"format_version": PACK_FORMAT_VERSION, "character_count": 0, "total_records": 0, "characters": []}),
    );
    write_json(
        "battle/abilities.json",
        serde_json::json!({
            "format_version": PACK_FORMAT_VERSION,
            "effects": {"table": "0x0061BE", "count": 44, "bounds_checked": false},
            "techniques": [], "skills": [], "enemy_skills": [], "item_effects": [], "combos": []
        }),
    );
    write_json(
        "battle/characters.json",
        serde_json::json!({"format_version": PACK_FORMAT_VERSION, "count": 0, "characters": []}),
    );
    write_json(
        "battle/equipment.json",
        serde_json::json!({
            "format_version": PACK_FORMAT_VERSION, "count": 1,
            "types": [{"type": 1, "name": "consumable", "slot": null, "two_handed": false, "is_weapon": false, "multi_target": false, "equippable": false, "element_role": null}],
            "items": [{
                "id": 125, "symbol": "Monomate", "meseta_cost": 10,
                "type": {"id": 1, "name": "consumable"},
                "bonuses": {"strength": 0, "mental": 0, "agility": 0, "dexterity": 0, "attack": 0, "defense": 0, "magic_defense": 0},
                "element": {"id": 0, "name": "none", "role": null},
                "is_weapon": false, "multi_target": false, "two_handed": false,
                "post_attack_effect_id": null, "equippable_by_mask": "0x0000"
            }]
        }),
    );
    write_json(
        "battle/enemy_animations.json",
        serde_json::json!({
            "format_version": PACK_FORMAT_VERSION, "count": 1,
            "source": {
                "label": "EnemyAttackOffs", "rom_offset": "0x000000", "table_end": "0x000004",
                "record_count": 1, "record_bytes": 4, "rom_size": 3145728, "rom_sha256": DIGEST,
                "grand_cross": 0, "reference_clone": "t", "reference_grand_cross": 1, "reference_role": "t",
                "tables": [{"name": "EnemyAttackOffs", "rom_offset": "0x000000", "entry_count": 1, "entry_bytes": 4, "grand_cross": 0}]
            },
            "animations": [{
                "enemy_id": 10, "symbol": "Slime", "routine_offset": "0x000000",
                "root_object_ids": [], "object_ids": [], "sfx_id": 0xA1, "sfx_name": "Slash",
                "dispatch": {"kind": "Sound_Index", "rom_offset": "0x000000", "object_id": null},
                "sfx_writes": [{"object_id": null, "rom_offset": "0x000000", "dispatch": "Sound_Index", "sound_id": 0xA1, "sound_name": "Slash"}],
                "frame_sequence": null, "movement_proven": false, "flash_timing_proven": false, "sprite_sheet_proven": false
            }],
            "census": {"enemy_count": 1, "distinct_attack_routines": 1, "exact_sfx": 1, "generic_sfx": 0, "frame_sequence_records": 0, "timed_frame_sequences": 0, "frame_sequence_deferred": 1, "movement_deferred": 1, "flash_timing": 0, "sprite_sheet_deferred": 1}
        }),
    );
    let battle = BattleFiles::load(&pack).unwrap();
    let data = pack_with_custom_triggers_and_talk_npc();

    let src = "\
scene 910
target_map 16
start_battle 21
add_item 124
remove_item 250
panel_create 11
set_dialogue_tree tree:3
end
";
    let (spanned, parse_report) = parse_scene_script_spanned(src, "scenes/bad_refs.script");
    assert!(parse_report.is_ok(), "{parse_report}");
    let spanned = spanned.unwrap();

    let report = validate_data_scene_with_spans(
        &spanned.program,
        Some(&spanned.op_spans),
        &data,
        Some(&battle),
    );
    assert_eq!(report.error_count(), 5, "{report}");
    let rendered = report.format_with_source(Some(src));
    assert!(
        rendered.contains("scenes/bad_refs.script:3:1"),
        "{rendered}"
    );
    assert!(
        rendered.contains("scenes/bad_refs.script:4:1"),
        "{rendered}"
    );
    assert!(
        rendered.contains("scenes/bad_refs.script:5:1"),
        "{rendered}"
    );
    assert!(
        rendered.contains("scenes/bad_refs.script:6:1"),
        "{rendered}"
    );
    assert!(
        rendered.contains("scenes/bad_refs.script:7:1"),
        "{rendered}"
    );
    assert!(rendered.contains("did you mean `20`?"), "{rendered}");
    assert!(rendered.contains("did you mean `125`?"), "{rendered}");
    assert!(rendered.contains("did you mean `10`?"), "{rendered}");
    assert!(
        rendered.contains("did you mean `1`?") || rendered.contains("did you mean `2`?"),
        "{rendered}"
    );
}
