//! Shared by the battle session tests: the pack, the frame loop, and the
//! waits for the battle windows to open and close (#51).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use psiv_runtime::{
    BATTLE_DWELL_FRAMES, BattleView, BeatView, Button, CommandMenuView, Frame, MenuView, Pad,
    Session,
};

pub const PACK: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../runtime-pack");

/// Tape 07's formation: two Zoran Bults at positions `$0E` and `$1A`.
pub const TAPE_07_FORMATION: u16 = 0x8A;

pub fn pack() -> Option<&'static Path> {
    let pack = Path::new(PACK);
    if !pack.join("manifest.json").is_file() {
        eprintln!("runtime pack not present; skipping");
        return None;
    }
    Some(pack)
}

/// One frame the way the shipped shell runs it: one call, the session's
/// frame, which routes its own windows.
pub fn tick(session: &mut Session, pad: Pad) -> Frame {
    session.frame(pad)
}

/// Presses one button and releases it, so the press is a fresh edge, then
/// waits out the windows the press closed and opened: `Battle_DestroyWindow`
/// and `Battle_CreateWindow` take a few frames that read no button (#51).
/// Returns the first frame after them.
pub fn tap(session: &mut Session, button: Button) -> Frame {
    tick(session, Pad::new(button));
    let mut released = tick(session, Pad::NEUTRAL);
    for _ in 0..64 {
        if !growing(&released) {
            break;
        }
        released = tick(session, Pad::NEUTRAL);
    }
    released
}

/// Whether the frame's command window is still opening.
pub fn growing(frame: &Frame) -> bool {
    matches!(
        view_of(frame).and_then(|view| view.menu.as_ref()),
        Some(MenuView::Commands(menu)) if menu.settling
    ) || matches!(
        view_of(frame).and_then(|view| view.menu.as_ref()),
        Some(MenuView::Top { width: Some(_), .. })
    )
}

/// Neutral frames until no window is opening or closing.
pub fn settle_windows(session: &mut Session) {
    for _ in 0..64 {
        if !growing(&tick(session, Pad::NEUTRAL)) {
            return;
        }
    }
    panic!("the windows never settled");
}

/// The view of a battle frame, for the caller's assertions.
pub fn view(frame: &Frame) -> &BattleView {
    frame
        .battle
        .as_ref()
        .and_then(|battle| battle.view.as_ref())
        .expect("a battle frame carries a view")
}

pub fn view_of(frame: &Frame) -> Option<&BattleView> {
    frame
        .battle
        .as_ref()
        .and_then(|battle| battle.view.as_ref())
}

/// Waits out the dwell beats until the command window is open and whole.
pub fn wait_for_menu(session: &mut Session) -> BattleView {
    for _ in 0..2_000 {
        let frame = tick(session, Pad::NEUTRAL);
        if let Some(view) = view_of(&frame)
            && view.ready
            && !growing(&frame)
        {
            return view.clone();
        }
    }
    panic!("the command window never opened");
}

/// The command menu of `frame`, which must have one.
pub fn commands_of(frame: &Frame) -> CommandMenuView {
    match view(frame).menu.clone() {
        Some(MenuView::Commands(menu)) => *menu,
        other => panic!("the command window is open: {other:?}"),
    }
}

/// Asserts that `first_beat` starts at full configured dwell and stays on that
/// beat for every subsequent neutral frame of the dwell period.
pub fn assert_dwells_full_round(session: &mut Session, first_beat: BeatView) {
    assert_eq!(
        first_beat.remaining, first_beat.total,
        "beat 1 must start at full dwell without losing a frame on commit"
    );
    assert_eq!(first_beat.total, BATTLE_DWELL_FRAMES);
    let mut frames_on_first_beat = 1u16;
    for _ in 0..BATTLE_DWELL_FRAMES {
        let frame = tick(session, Pad::NEUTRAL);
        let Some(beat) = view(&frame).current else {
            break;
        };
        if beat.beat == first_beat.beat
            && beat.total == first_beat.total
            && beat.remaining == first_beat.total - frames_on_first_beat
        {
            frames_on_first_beat += 1;
        } else {
            break;
        }
    }
    assert_eq!(
        frames_on_first_beat, BATTLE_DWELL_FRAMES,
        "beat 1 must dwell for every configured frame, matching subsequent beats"
    );
}

struct ScratchDir(PathBuf);

impl ScratchDir {
    fn new(label: &str) -> Self {
        static NEXT_ID: AtomicUsize = AtomicUsize::new(1);
        let n = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "psiv-session-battle-{label}-{}-{n}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create scratch dir");
        Self(dir)
    }

    fn write(&self, rel: &str, contents: &str) {
        let path = self.0.join(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("create parent dirs");
        }
        std::fs::write(path, contents).expect("write scratch file");
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn synthetic_dialogue_set() -> std::sync::Arc<psiv_data::DialogueSet> {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use psiv_data::{
        CellRegion, DialogueSet, DialogueTree, FontFile, Glyph, GlyphMetrics, OpenAnimation,
        PACK_FORMAT_VERSION, PixelRect, PortraitFile, PortraitGeometry, PortraitWindow, Role,
        RoleTile, ScrollArrow, TextWindow, TreeFile, TreeWindow, WindowFile, WindowGeometry,
        WindowPalette, WindowRecord,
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
            tree_count: 1,
            entry_count: 0,
            trees: vec![DialogueTree {
                tree: 1,
                label: "DialogueTree1".to_owned(),
                rom_offset: None,
                is_talk_tree: false,
                portrait_operand_bytes: 1,
                entry_count: 0,
                entries: Vec::new(),
            }],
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
            portrait_window: PortraitWindow {
                window: 1,
                rect: PixelRect {
                    x: 40,
                    y: 104,
                    width: 48,
                    height: 48,
                },
            },
            windows: vec![WindowRecord {
                index: 0,
                name: "dialogue".to_owned(),
                rect: PixelRect {
                    x: 24,
                    y: 152,
                    width: 272,
                    height: 48,
                },
                width_cells: 34,
                height_cells: 6,
            }],
            menu_windows: Vec::new(),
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

/// Builds an isolated field session armed with minimal synthetic battle files,
/// requiring no `runtime-pack` on disk so CI negative checks exercise it too.
pub fn synthetic_battle_session(label: &str) -> Session {
    use psiv_core::battle::ELEMENT_NAMES;
    use psiv_core::{CharId, GameState, RetailLocation, RetailSave};
    use psiv_data::{BattleFiles, GameData, Manifest, MapRecord, PACK_FORMAT_VERSION};
    use serde_json::json;

    const DIGEST: &str = "0000000000000000000000000000000000000000000000000000000000000000";
    let version = PACK_FORMAT_VERSION;
    let zero_rows = serde_json::to_string(&vec![vec![0u8; 34]; 12]).expect("rows json");
    let map_json = format!(
        r#"{{
            "format_version": {version},
            "id": 16, "id_hex": "0x010", "symbol": "Synthetic",
            "record_offset": "0x11C700", "png": "maps/010_Synthetic.png",
            "dimensions": {{
                "width_cells": 34, "height_cells": 12,
                "width_chunks": 17, "height_chunks": 6,
                "width_pixels": 544, "height_pixels": 192, "cell_pixels": 16
            }},
            "collision": {{
                "plane": "bg", "plane_byte": 1,
                "width_cells": 34, "height_cells": 12,
                "rows": {zero_rows}
            }},
            "music": {{"id": 132, "symbol": "MotabiaTown", "changes_music": true}},
            "flags": {{"poison": 0, "random_battles": 0, "town_teleport": 1, "dungeon_teleport_index": 0}},
            "dialogue_tree": 1, "warps": [], "npcs": [], "treasure_chests": []
        }}"#
    );
    let manifest_json = format!(
        r#"{{
            "format_version": {version},
            "generator": "psiv_tools.pack",
            "rom": {{"sha256": "{DIGEST}", "size_bytes": 3145728}},
            "collision": {{"cell_pixels": 16, "blocking_types": [8, 9, 10, 11, 12]}},
            "warps": {{
                "count": 0, "rect_units": "collision cells",
                "standing_cell_y_offset": 1, "without_map_change_cell": []
            }},
            "guild": {{"path": "guild/guild.json", "sha256": "x"}},
            "fifth": {{"path": "fifth/fifth.json", "sha256": "x"}},
            "map_count": 1,
            "maps": [{{
                "id": 16, "id_hex": "0x010", "symbol": "Synthetic",
                "json": "maps/010_Synthetic.json", "png": "maps/010_Synthetic.png",
                "json_sha256": "{DIGEST}", "png_sha256": "{DIGEST}",
                "width_cells": 34, "height_cells": 12,
                "width_pixels": 544, "height_pixels": 192
            }}],
            "skipped": [],
            "unpacked_warp_targets": [],
            "unloaded_patterns": [],
            "layout_blob_size_mismatches": []
        }}"#
    );
    let manifest: Manifest = serde_json::from_str(&manifest_json).expect("manifest parses");
    let map: MapRecord = serde_json::from_str(&map_json).expect("map parses");
    let mut data = GameData::from_parts(manifest, vec![map]).expect("synthetic pack validates");
    data.set_dialogue(synthetic_dialogue_set());

    let scratch = ScratchDir::new(label);
    let props: serde_json::Map<String, serde_json::Value> = ELEMENT_NAMES
        .iter()
        .map(|name| ((*name).to_owned(), json!({"value": 2})))
        .collect();
    scratch.write(
        "battle/enemies.json",
        &json!({
            "format_version": version,
            "count": 1,
            "properties": ELEMENT_NAMES,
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
                "properties": props,
                "ai": {
                    "condition_ids": [0, 0, 0, 0],
                    "conditional_ability_ids": [0, 0, 0, 0],
                    "regular_ability_ids": [0, 0, 0, 0, 0, 0, 0, 0]
                },
                "rewards": {"experience": 12, "meseta": 3}
            }]
        })
        .to_string(),
    );
    scratch.write(
        "battle/formations.json",
        &json!({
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
        .to_string(),
    );
    scratch.write(
        "battle/levels.json",
        &json!({
            "format_version": version,
            "character_count": 0,
            "total_records": 0,
            "characters": []
        })
        .to_string(),
    );
    scratch.write(
        "battle/abilities.json",
        &json!({
            "format_version": version,
            "effects": {"table": "0x0061BE", "count": 44, "bounds_checked": false},
            "techniques": [], "skills": [], "enemy_skills": [], "item_effects": [], "combos": []
        })
        .to_string(),
    );
    let char_props: serde_json::Map<String, serde_json::Value> = ELEMENT_NAMES
        .iter()
        .map(|name| ((*name).to_owned(), json!({"value": 0})))
        .collect();
    scratch.write(
        "battle/characters.json",
        &json!({
            "format_version": version,
            "count": 1,
            "characters": [{
                "character_id": 0,
                "symbol": "Chaz",
                "display_name": "CHAZ",
                "profession": {"id": 0, "name": "Hunter"},
                "age": 16,
                "level": 1,
                "experience": 0,
                "hp": 50,
                "max_hp": 50,
                "tp": 10,
                "max_tp": 10,
                "stats": {"strength": 20, "mental": 10, "agility": 20, "dexterity": 15},
                "properties": char_props,
                "equipment": {"right_hand": null, "left_hand": null, "head": null, "body": null},
                "techniques": {"slots": vec![0u8; 16]},
                "skills": {"slots": vec![0u8; 8], "uses": vec![0u8; 8]},
                "initialized": {
                    "stats": {
                        "strength": {"base": 20, "mod": 20},
                        "mental": {"base": 10, "mod": 10},
                        "agility": {"base": 20, "mod": 20},
                        "dexterity": {"base": 15, "mod": 15}
                    },
                    "atk_pow": 20,
                    "dfs_pow": 20,
                    "magic_dfs": 10,
                    "element_props": char_props,
                    "weapon_elements": {
                        "right_hand": {"id": 0, "name": "none"},
                        "left_hand": {"id": 0, "name": "none"}
                    }
                }
            }]
        })
        .to_string(),
    );
    scratch.write(
        "battle/equipment.json",
        &json!({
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
        .to_string(),
    );
    scratch.write(
        "battle/enemy_animations.json",
        &json!({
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
        .to_string(),
    );

    let files = BattleFiles::load(&scratch.0).expect("synthetic battle files load");
    let initial = Session::start(data.clone())
        .with_battles(files.clone())
        .field()
        .expect("synthetic session boots");
    let mut game = GameState::from_snapshot(&initial.runtime().game().snapshot());
    game.set_party([Some(CharId(0)), None, None, None, None]);
    Session::start(data)
        .with_battles(files)
        .from_save(RetailSave {
            snapshot: game.snapshot(),
            location: RetailLocation {
                world_index: 0,
                map_index_2: 0,
                map_index: 0x010,
                char_x: 16,
                char_y: 16,
            },
        })
        .expect("synthetic battle session starts")
}
