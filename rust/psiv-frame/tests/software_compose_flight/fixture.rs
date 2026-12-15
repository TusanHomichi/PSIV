//! Synthetic flight records for the zero-ROM composition tests.
use psiv_core::{CharId, GameState, RetailLocation, RetailSave};
use psiv_data::color::cram_rgb;
use psiv_data::{DataSceneProgram, GameData};
use psiv_frame::{HEIGHT, WIDTH};
use psiv_runtime::Session;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

const PAL_INIT_ADDR: &str = "0x0009F2BC";
pub(super) const SYNTH_BACKDROP_WORD: u16 = 0x0246;
pub(super) const SYNTH_CAPTION: &str = "  SANDBOX WORLD";

pub(super) fn add_ship_menu(pack: &Path, omit_place_windows: bool) {
    let manifest_path = pack.join("manifest.json");
    let mut manifest: Value = serde_json::from_slice(&fs::read(&manifest_path).unwrap()).unwrap();
    let backgrounds: Vec<Value> = (0..8usize)
        .map(|covers| json!({"covers": covers, "file": format!("ship_{covers}.idx")}))
        .collect();
    let palette: Vec<Value> = (0..32u16)
        .map(|slot| {
            let word = (((slot & 7) << 1) | (((slot >> 3) & 3) << 5) | 0x0200).min(0x0EEE);
            json!({"rgb": cram_rgb(word)})
        })
        .collect();
    let windows = vec![
        json!({"id": 5, "x": 1, "y": 1, "width": 16, "height": 6}),
        json!({"id": 6, "x": 20, "y": 6, "width": 10, "height": 3}),
        json!({"id": 7, "x": 20, "y": 6, "width": 10, "height": 5}),
        json!({"id": 8, "x": 20, "y": 6, "width": 10, "height": 7}),
        json!({"id": 9, "x": 20, "y": 6, "width": 10, "height": 9}),
    ];
    let place_windows: Vec<Value> = if omit_place_windows {
        Vec::new()
    } else {
        (0..9)
            .map(|id| {
                json!({
                    "id": id,
                    "x": 3,
                    "y": 12,
                    "width": 6 + id,
                    "height": 3
                })
            })
            .collect()
    };
    let captions: Vec<_> = (0..6u8)
        .map(|world| {
            json!({
                "world": world,
                "text": SYNTH_CAPTION,
                "glyph_count": SYNTH_CAPTION.chars().count(),
                "instant": true
            })
        })
        .collect();
    let record = json!({
        "kind": "ship_menu",
        "flight_captions": captions,
        "format_version": 1,
        "rom_sha256": manifest["rom"]["sha256"],
        "palette": palette,
        "colors": {"dark": [0, 0, 0], "highlight": [252, 252, 252]},
        "windows": windows,
        "place_windows": place_windows,
        "prompt": "WHERE TO?",
        "confirm_suffix": [" WILL BE", "THE TARGET."],
        "names": ["MOTAVIA", "DEZOLIS", "RYKROS", "ZELAN", "KURAN", "CASTLE"],
        "backgrounds": backgrounds
    });
    let bytes = serde_json::to_vec(&record).unwrap();
    manifest["ship_menu"] = json!({
        "path": "ship_menu.json",
        "sha256": kit_oracle::sha256(&bytes)
    });
    fs::write(pack.join("ship_menu.json"), bytes).unwrap();
    fs::write(
        &manifest_path,
        serde_json::to_vec_pretty(&manifest).unwrap(),
    )
    .unwrap();
    for covers in 0..8u8 {
        fs::write(
            pack.join(format!("ship_{covers}.idx")),
            vec![1 + covers; WIDTH * HEIGHT],
        )
        .unwrap();
    }
}

pub(super) fn add_arrival_travel(pack: &Path) {
    let manifest_path = pack.join("manifest.json");
    let mut manifest: Value = serde_json::from_slice(&fs::read(&manifest_path).unwrap()).unwrap();
    fs::create_dir_all(pack.join("travel")).unwrap();
    let travel = json!({
        "format_version": 2,
        "kind": "field_travel",
        "rom_sha256": manifest["rom"]["sha256"],
        "towns": [],
        "dungeons": [],
        "entries": [
            {
                "map": 0x10,
                "previous_map": 0x11,
                "name": "SANDBOX",
                "selector": 0xFE
            }
        ],
        "messages": {
            "towns_label": "TOWNS",
            "teleported": "Warped.",
            "cannot_be_used": "Cannot use here.",
            "not_enough_tp": "No TP."
        },
        "world_maps": []
    });
    let bytes = serde_json::to_vec(&travel).unwrap();
    manifest["travel"] = json!({
        "path": "travel/travel.json",
        "sha256": kit_oracle::sha256(&bytes)
    });
    fs::write(pack.join("travel/travel.json"), bytes).unwrap();
    fs::write(
        &manifest_path,
        serde_json::to_vec_pretty(&manifest).unwrap(),
    )
    .unwrap();
}

pub(super) fn add_live_cram_and_pal_init(pack: &Path) {
    // Give SandboxTown (0x10) a synthetic 64-word CRAM shadow so CRAM is live.
    let mut shadow = vec![0x0000u16; 64];
    shadow[0] = SYNTH_BACKDROP_WORD;
    shadow[1] = 0x000E;
    shadow[18] = 0x00E0;
    shadow[33] = 0x0E00;
    shadow[47] = 0x0EEE;
    let map_path = pack.join("maps/010_SandboxTown.json");
    let mut map: Value = serde_json::from_slice(&fs::read(&map_path).unwrap()).unwrap();
    map["map_update_palette"] = json!(shadow);
    fs::write(&map_path, serde_json::to_vec_pretty(&map).unwrap()).unwrap();

    // Provide a synthetic 64-word `Pal_Init` (`0x0009F2BC`) so `InitVramAndCram`,
    // `FadeIn` and `FadeOut` step real CRAM nibbles and toggle `cram.display`.
    let mut pal_init = [0x0000u16; 64];
    pal_init[0] = SYNTH_BACKDROP_WORD;
    pal_init[1] = 0x0222;
    pal_init[47] = 0x0EEE;
    let raw_hex: String = pal_init.iter().map(|w| format!("{w:04X}")).collect();
    add_launch_assets(
        pack,
        vec![json!({ "rom_addr": PAL_INIT_ADDR, "words": 64, "raw_hex": raw_hex })],
    );
}

// Event $8011 stages panel $8E and dialogue 7 before the second
// InitVramAndCram clears the planes. Exercise both in both CRAM modes.
pub(super) fn add_launch_assets(pack: &Path, mut palettes: Vec<Value>) {
    let trees_path = pack.join("dialogue/trees.json");
    let mut trees: Value = serde_json::from_slice(&fs::read(&trees_path).unwrap()).unwrap();
    trees["trees"][0]["rom_offset"] = json!("0x00150000");
    let entries = trees["trees"][0]["entries"].as_array_mut().unwrap();
    for id in entries.len()..=7 {
        let line = "Sandbox launch.";
        entries.push(json!({
            "id": id, "text": line, "segments": [{"text": line}],
            "pages": [{"end": "end", "lines": [line]}]
        }));
    }
    let count = entries.len();
    trees["trees"][0]["entry_count"] = json!(count);
    trees["entry_count"] = json!(count);
    fs::write(&trees_path, serde_json::to_vec_pretty(&trees).unwrap()).unwrap();

    let pres = pack.join("presentation");
    fs::create_dir_all(&pres).unwrap();
    let png = psiv_pack::png::encode_indexed(
        WIDTH as u32,
        HEIGHT as u32,
        &vec![2; WIDTH * HEIGHT],
        &[[0, 0, 0], [0, 0, 0], cram_rgb(0x0A62)],
        &[0],
    )
    .unwrap();
    fs::write(pres.join("launch.png"), png).unwrap();
    palettes.push(json!({
        "rom_addr": "0x00100000", "words": 16,
        "raw_hex": format!("00000A62{}", "0000".repeat(14))
    }));
    let panels = json!({
        "palettes": palettes,
        "panels": [{
            "id": 0x8E,
            "png": "presentation/launch.png",
            "palette_a": "0x00100000",
            "art_tile_a": 0,
            "art_tile_b": 65535
        }],
        "scene_pictures": [],
        "portraits": [],
        "temporary_objects": []
    });
    fs::write(
        pres.join("panels.json"),
        serde_json::to_vec(&panels).unwrap(),
    )
    .unwrap();
}

pub(super) fn arrival_scene_program() -> DataSceneProgram {
    serde_json::from_value(json!({
        "format_version": 1,
        "event_id": 0x80F0u16,
        "name": "SandboxArrival",
        "ops": [
            {
                "op": "load_map",
                "map": 0x10,
                "prev_map": 0x11,
                "start_x": 12,
                "start_y": 8,
                "facing": "down",
                "align": 0,
                "clear_load_flags": 0
            },
            {"op": "return", "value": 0}
        ]
    }))
    .unwrap()
}

pub(super) fn session_on_town(
    data: GameData,
    mod_scenes: BTreeMap<u16, DataSceneProgram>,
) -> Session {
    let mut game = GameState::new();
    game.set_party([Some(CharId(0)), None, None, None, None]);
    let mut start = Session::start(data);
    if !mod_scenes.is_empty() {
        start = start.with_mod_scenes(mod_scenes);
    }
    start
        .from_save(RetailSave {
            snapshot: game.snapshot(),
            location: RetailLocation {
                world_index: 0,
                map_index_2: 0x11,
                map_index: 0x10,
                char_x: 12 * 16,
                char_y: 8 * 16,
            },
        })
        .unwrap()
}

/// The scripted flight loads map $18E at an eight-pixel start ($3E, $20).
/// Use an empty 40 x 20 cell sandbox map large enough for that position.
pub(super) fn add_target_map(pack: &Path) {
    let path = "maps/18e_SandboxTarget.json";
    let image = "maps/18e_SandboxTarget.png";
    let png = psiv_pack::png::encode_indexed(
        640,
        320,
        &vec![1; 640 * 320],
        &[[0, 0, 0], [32, 128, 64]],
        &[0],
    )
    .unwrap();
    fs::write(pack.join(image), &png).unwrap();
    let mut record: Value =
        serde_json::from_slice(&fs::read(pack.join("maps/010_SandboxTown.json")).unwrap()).unwrap();
    let identity = json!({
        "id": 0x18E, "id_hex": "0x18e", "symbol": "SandboxTarget", "png": image
    });
    let dimensions =
        json!({"width_cells": 40, "height_cells": 20, "width_pixels": 640, "height_pixels":320});
    record
        .as_object_mut()
        .unwrap()
        .extend(identity.as_object().unwrap().clone());
    record["dimensions"]
        .as_object_mut()
        .unwrap()
        .extend(dimensions.as_object().unwrap().clone());
    record["dimensions"]["width_chunks"] = json!(20);
    record["dimensions"]["height_chunks"] = json!(10);
    record["collision"]["rows"] = json!(vec![vec![0u8; 40]; 20]);
    record["collision"]["width_cells"] = json!(40);
    record["collision"]["height_cells"] = json!(20);
    for kind in ["warps", "treasure_chests", "npcs"] {
        record[kind] = json!([]);
    }
    let bytes = serde_json::to_vec(&record).unwrap();
    fs::write(pack.join(path), &bytes).unwrap();
    let mut entry = identity;
    entry
        .as_object_mut()
        .unwrap()
        .extend(dimensions.as_object().unwrap().clone());
    entry["json"] = json!(path);
    entry["json_sha256"] = json!(kit_oracle::sha256(&bytes));
    entry["png_sha256"] = json!(kit_oracle::sha256(&png));
    let manifest = pack.join("manifest.json");
    let mut data: Value = serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
    let maps = data["maps"].as_array_mut().unwrap();
    maps.push(entry);
    data["map_count"] = json!(maps.len());
    fs::write(manifest, serde_json::to_vec(&data).unwrap()).unwrap();
}
