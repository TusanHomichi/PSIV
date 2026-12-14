//! The committed MIT sandbox pack as the software layers' contract tests
//! use it: its field, its town's picture, and a lit copy whose town record
//! carries a 64-word CRAM shadow, so hosted CI runs them (no ROM, no oracle
//! frame).

use std::path::Path;

use psiv_core::{CharId, GameState, RetailLocation, RetailSave};
use psiv_data::GameData;
use psiv_pack::png;
use psiv_runtime::{Pad, Session};
use serde_json::{Value, json};

pub const TOWN_JSON: &str = "maps/010_SandboxTown.json";
pub const TOWN_PNG: &str = "maps/010_SandboxTown.png";
pub const TOWN_INDICES: &str = "maps/010_SandboxTown_indices.png";

pub fn field(pack: &Path) -> Session {
    Session::start(GameData::load(pack).expect("the pack loads"))
        .field()
        .expect("the sandbox field boots")
}

/// The town's picture: its indices, row-major, and its own palette.
pub fn town_picture(pack: &Path) -> (usize, Vec<u8>, Vec<[u8; 3]>) {
    let bytes = std::fs::read(pack.join(TOWN_PNG)).expect("the town's picture");
    let image = png::decode(&bytes).expect("it decodes");
    assert_eq!(image.colour, 3, "it is indexed");
    let palette = image.plte.as_chunks::<3>().0.to_vec();
    (image.width, image.pixels, palette)
}

/// 64 distinct CRAM words for the copied town's shadow.
pub fn words() -> Vec<u16> {
    (0..64u16)
        .map(|slot| ((slot & 7) << 1) | (((slot >> 3) & 7) << 5))
        .collect()
}

/// The sandbox with the town's record given a 64-word CRAM shadow, and,
/// with `redirect`, an index image for its picture whose indices are not
/// the picture's own: index `i` becomes `31 - i`.
pub fn lit_sandbox(label: &str, redirect: bool) -> psiv_testkit::TempDir {
    let scratch = psiv_testkit::scratch_dir(label);
    psiv_testkit::editable_copy(&psiv_testkit::sandbox_pack(), scratch.path());
    let record_path = scratch.join(TOWN_JSON);
    let mut record: Value = serde_json::from_slice(&std::fs::read(&record_path).unwrap()).unwrap();
    record["map_update_palette"] = json!(words());
    if redirect {
        record["map_update_images"] = json!({ TOWN_PNG: TOWN_INDICES });
        let (width, indices, _) = town_picture(scratch.path());
        let flipped: Vec<u8> = indices.iter().map(|&index| 31 - index).collect();
        let palette: Vec<[u8; 3]> = (0..32u8).map(|index| [index, 0, 0]).collect();
        let height = indices.len() / width;
        let file = png::encode_indexed(width as u32, height as u32, &flipped, &palette, &[])
            .expect("the index image encodes");
        std::fs::write(scratch.join(TOWN_INDICES), file).unwrap();
    }
    std::fs::write(&record_path, serde_json::to_vec_pretty(&record).unwrap()).unwrap();
    scratch
}

/// A lit field whose CRAM holds the shadow: past any fade the field's
/// entry runs.
pub fn lit_field(pack: &Path) -> Session {
    let mut session = field(pack);
    let shadow = words();
    for _ in 0..120 {
        if session.runtime().cram().words[..] == shadow[..] {
            return session;
        }
        session.frame(Pad::NEUTRAL);
    }
    panic!("the field never showed its shadow");
}

/// Copies the sandbox pack and adds a toroidal map (`id: 0`, `Topology::Torus`,
/// `CameraEdges::Wrapping`) of `width_chunks` x `height_chunks` 32px chunks.
///
/// Base pixel `(x, y)` carries palette index `((x / 16 + 5 * (y / 16)) % 28 + 1)`,
/// baked as `[index, 0, 0]`; the priority overlay is opaque index `29` on rows
/// `0..8` and transparent (`0`) elsewhere.
pub fn wrapping_sandbox(
    label: &str,
    width_chunks: u32,
    height_chunks: u32,
    npcs: Value,
) -> psiv_testkit::TempDir {
    let scratch = psiv_testkit::scratch_dir(label);
    psiv_testkit::editable_copy(&psiv_testkit::sandbox_pack(), scratch.path());
    let width_cells = width_chunks * 2;
    let height_cells = height_chunks * 2;
    let width_pixels = width_cells * 16;
    let height_pixels = height_cells * 16;
    let base_png = "maps/000_SandboxWorld.png";
    let over_png = "maps/000_SandboxWorld_over.png";
    let patch_png = "maps/000_SandboxWorld_patch.png";
    let patch_over_png = "maps/000_SandboxWorld_patch_over.png";
    let record_rel = "maps/000_SandboxWorld.json";

    let palette: Vec<[u8; 3]> = (0..32u8).map(|index| [index, 0, 0]).collect();
    let base_pixels: Vec<u8> = (0..height_pixels as usize)
        .flat_map(|y| {
            (0..width_pixels as usize).map(move |x| ((x / 16 + 5 * (y / 16)) % 28 + 1) as u8)
        })
        .collect();
    std::fs::write(
        scratch.join(base_png),
        png::encode_indexed(width_pixels, height_pixels, &base_pixels, &palette, &[0])
            .expect("wrapping base encodes"),
    )
    .unwrap();
    let over_pixels: Vec<u8> = (0..height_pixels as usize)
        .flat_map(|y| (0..width_pixels as usize).map(move |_| if y < 8 { 29 } else { 0 }))
        .collect();
    std::fs::write(
        scratch.join(over_png),
        png::encode_indexed(width_pixels, height_pixels, &over_pixels, &palette, &[0])
            .expect("wrapping overlay encodes"),
    )
    .unwrap();
    std::fs::write(
        scratch.join(patch_png),
        png::encode_indexed(32, 32, &[30u8; 32 * 32], &palette, &[0])
            .expect("wrapping patch atlas encodes"),
    )
    .unwrap();
    std::fs::write(
        scratch.join(patch_over_png),
        png::encode_indexed(32, 32, &[0u8; 32 * 32], &palette, &[0])
            .expect("wrapping overlay patch atlas encodes"),
    )
    .unwrap();

    let rows = vec![vec![0u8; width_cells as usize]; height_cells as usize];
    let record = json!({
        "format_version": 5,
        "id": 0,
        "id_hex": "0x000",
        "symbol": "SandboxWorld",
        "record_offset": "0x000000",
        "png": base_png,
        "png_over": over_png,
        "dimensions": {
            "cell_pixels": 16,
            "width_chunks": width_chunks,
            "height_chunks": height_chunks,
            "width_cells": width_cells,
            "height_cells": height_cells,
            "width_pixels": width_pixels,
            "height_pixels": height_pixels
        },
        "collision": {
            "width_cells": width_cells,
            "height_cells": height_cells,
            "plane": "bg",
            "plane_byte": 1,
            "rows": rows
        },
        "music": {
            "changes_music": true,
            "id": 129,
            "symbol": "SandboxWorld"
        },
        "flags": {
            "dungeon_teleport_index": 0,
            "poison": 0,
            "random_battles": 0,
            "town_teleport": 0
        },
        "dialogue_tree": 1,
        "warps": [],
        "npcs": npcs,
        "treasure_chests": [],
        "layout_patches": [{
            "triggered_by_plane": "bg",
            "page": 0,
            "routine": "0x000100",
            "event_flag": {"id": 53, "id_hex": "0x35", "symbol": null},
            "writes": [
                {"plane": "fg", "chunk_x": 0, "chunk_y": 0, "cell_x": 0, "cell_y": 0, "chunk_ids": ["0x00"], "displacement": 0},
                {"plane": "bg", "chunk_x": 0, "chunk_y": 0, "cell_x": 0, "cell_y": 0, "chunk_ids": ["0x48"], "displacement": 0}
            ]
        }],
        "overworld_patches": [{
            "event_flag": 53,
            "tiles": [{
                "chunk_x": 0,
                "chunk_y": 0,
                "fg_chunk_id": 0,
                "bg_chunk_id": 72,
                "collision_chunk_id": 72,
                "collision": [0, 0, 0, 0],
                "patch_tile": 0
            }]
        }],
        "patch_tiles": {
            "png": patch_png,
            "png_over": patch_over_png,
            "tile_pixels": 32,
            "count": 1,
            "tiles": [{
                "index": 0,
                "chunk_id": null,
                "fg_chunk_id": 0,
                "bg_chunk_id": 72,
                "x": 0,
                "priority_tiles": 0,
                "collision": [0, 0, 0, 0]
            }]
        }
    });
    std::fs::write(
        scratch.join(record_rel),
        serde_json::to_vec_pretty(&record).unwrap(),
    )
    .unwrap();

    let manifest_path = scratch.join("manifest.json");
    let mut manifest: Value =
        serde_json::from_slice(&std::fs::read(&manifest_path).unwrap()).unwrap();
    let maps = manifest["maps"].as_array_mut().expect("manifest maps");
    maps.push(json!({
        "id": 0,
        "id_hex": "0x000",
        "symbol": "SandboxWorld",
        "json": record_rel,
        "png": base_png,
        "width_cells": width_cells,
        "height_cells": height_cells,
        "width_pixels": width_pixels,
        "height_pixels": height_pixels
    }));
    let count = maps.len();
    manifest["map_count"] = json!(count);
    std::fs::write(
        &manifest_path,
        serde_json::to_vec_pretty(&manifest).unwrap(),
    )
    .unwrap();
    scratch
}

/// Boots a session on the wrapping sandbox map (`id: 0`) with the leader at
/// `(cell_x, cell_y)`.
pub fn world_session(pack: &Path, cell_x: u16, cell_y: u16) -> Session {
    let mut game = GameState::new();
    game.set_party([Some(CharId(0)), None, None, None, None]);
    Session::start(GameData::load(pack).expect("the wrapping pack loads"))
        .from_save(RetailSave {
            snapshot: game.snapshot(),
            location: RetailLocation {
                world_index: 0,
                map_index_2: 0,
                map_index: 0,
                char_x: cell_x * 16,
                char_y: cell_y * 16,
            },
        })
        .expect("the wrapping world boots")
}
