//! Shared sandbox fixtures and synthetic RGBA PNG helper for `field_canvas`.

use std::path::Path;

use psiv_frame::{HEIGHT, Rect, WIDTH};
use psiv_pack::png;
use psiv_runtime::{Pad, Session};
use serde_json::{Value, json};

use crate::png_support::RawPng;
use crate::sandbox::{TOWN_JSON, field, lit_sandbox};

pub const NATIVE_RECT: Rect = Rect::new(0, 0, WIDTH as i32, HEIGHT as i32);

pub fn encode_rgba_png(width: u32, height: u32, pixels: &[u8]) -> Vec<u8> {
    RawPng {
        width,
        height,
        depth: 8,
        colour: 6,
        plte: None,
        trns: None,
        pixels,
    }
    .encode()
}

pub fn set_sprite_cram_lines(pack: &Path) {
    for (file, line) in [("sprites/party.json", 2u8), ("sprites/npcs.json", 3u8)] {
        let path = pack.join(file);
        let mut sheets: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        for sheet in sheets["sheets"].as_array_mut().expect("sheets") {
            sheet["palette"] = json!({ "cram_line": line });
        }
        std::fs::write(&path, serde_json::to_vec_pretty(&sheets).unwrap()).unwrap();
    }
}

pub fn updated_lit_town(label: &str, baked_partial_overlay: bool) -> psiv_testkit::TempDir {
    let tmp = lit_sandbox(label, false);
    set_sprite_cram_lines(tmp.path());
    let record_path = tmp.join(TOWN_JSON);
    let mut record: Value = serde_json::from_slice(&std::fs::read(&record_path).unwrap()).unwrap();
    let mut palette: Vec<[u8; 3]> = (0..32u8).map(|i| [i, 0, 0]).collect();
    palette[5] = [5, 42, 84];
    let tile_png = |path: &str, fill: u8| {
        let bytes = png::encode_indexed(
            WIDTH as u32,
            HEIGHT as u32,
            &vec![fill; WIDTH * HEIGHT],
            &palette,
            &[0],
        )
        .unwrap();
        std::fs::write(tmp.join(path), bytes).unwrap();
    };
    tile_png("maps/variant.png", 1);
    tile_png("maps/next.png", 2);
    tile_png("maps/next_indices.png", 28);
    tile_png("maps/over.png", 0);

    // Patch/belt atlas: 3 tiles x 32px (tile 1 at x=0, tile 2 at x=32, tile 0 at x=64).
    let mut base_atlas = vec![0u8; 96 * 32];
    for y in 0..32 {
        for x in 0..96 {
            base_atlas[y * 96 + x] = match x {
                0..32 => 5,
                32..64 => {
                    if x == 32 {
                        0
                    } else {
                        6
                    }
                }
                _ => {
                    if x == 64 {
                        0
                    } else {
                        7
                    }
                }
            };
        }
    }
    std::fs::write(
        tmp.join("maps/patches.png"),
        png::encode_indexed(96, 32, &base_atlas, &palette, &[0]).unwrap(),
    )
    .unwrap();

    if baked_partial_overlay {
        let mut over_rgba = vec![0u8; WIDTH * HEIGHT * 4];
        for y in 32..64 {
            for x in 64..96 {
                let at = (y * WIDTH + x) * 4;
                over_rgba[at..at + 4].copy_from_slice(&[90, 80, 70, 255]);
            }
        }
        std::fs::write(
            tmp.join("maps/over.png"),
            encode_rgba_png(WIDTH as u32, HEIGHT as u32, &over_rgba),
        )
        .unwrap();
        let mut prio_rgba = vec![0u8; 96 * 32 * 4];
        let put = |buf: &mut [u8], x: usize, y: usize, px: [u8; 4]| {
            let at = (y * 96 + x) * 4;
            buf[at..at + 4].copy_from_slice(&px);
        };
        put(&mut prio_rgba, 30, 31, [210, 40, 20, 128]);
        put(&mut prio_rgba, 31, 31, [120, 220, 160, 255]);
        std::fs::write(
            tmp.join("maps/priority.png"),
            encode_rgba_png(96, 32, &prio_rgba),
        )
        .unwrap();
    } else {
        let mut prio = vec![0u8; 96 * 32];
        prio[31 * 96 + 31] = 8;
        std::fs::write(
            tmp.join("maps/priority.png"),
            png::encode_indexed(96, 32, &prio, &palette, &[0]).unwrap(),
        )
        .unwrap();
    }

    record["map_update_images"] = json!({ "maps/next.png": "maps/next_indices.png" });
    record["layout_variants"] = json!([{
        "png": "maps/variant.png",
        "png_over": "maps/over.png",
        "planes": [{ "plane": "fg", "source": "0x1234" }],
        "collision": record["collision"]
    }]);
    record["art_cycle_images"] = json!({
        "maps/variant.png": ["maps/variant.png", "maps/next.png", "maps/variant.png"]
    });
    let tile_write = |id: u32| {
        json!({
            "kind": "layout_write",
            "patch_tile": id,
            "cell_x": 4,
            "cell_y": 2,
            "collision_authoritative": false,
            "cells": [
                { "x": 4, "y": 2, "collision": 0 },
                { "x": 5, "y": 2, "collision": 0 },
                { "x": 4, "y": 3, "collision": 0 },
                { "x": 5, "y": 3, "collision": 0 }
            ]
        })
    };
    record["map_effects"] = json!([{
        "entry": 1,
        "decoded": true,
        "paths": [{
            "unconditional": true,
            "writes": [
                { "kind": "layout_replace", "source": "0x1234" },
                tile_write(0),
                tile_write(1)
            ]
        }]
    }]);
    record["patch_tiles"] = json!({
        "png": "maps/patches.png",
        "png_over": "maps/priority.png",
        "tile_pixels": 32,
        "count": 3,
        "tiles": [
            { "index": 0, "x": 64, "chunk_id": 4 },
            { "index": 1, "x": 0, "chunk_id": 5 },
            { "index": 2, "x": 32, "chunk_id": 6 }
        ]
    });
    let cycle = [4, 4, 6, 6, 4, 4, 6, 6];
    record["map_updates"] = json!([
        {
            "index": 1,
            "routine": "cycle",
            "address": "0x100",
            "program": {
                "kind": "tile_dma_cycle",
                "frame_count": 3,
                "frame_mask": 1,
                "gates": []
            }
        },
        {
            "index": 2,
            "routine": "belts",
            "address": "0x200",
            "program": {
                "kind": "conveyor_belts",
                "groups": [{
                    "temp_flag": null,
                    "frames_clear": cycle,
                    "frames_set": cycle,
                    "chunks": [[2, 1]]
                }]
            }
        }
    ]);
    std::fs::write(&record_path, serde_json::to_vec_pretty(&record).unwrap()).unwrap();
    tmp
}

pub fn lit_session_with_palette(pack: &Path, shadow: &[u16]) -> Session {
    let record_path = pack.join(TOWN_JSON);
    let mut record: Value = serde_json::from_slice(&std::fs::read(&record_path).unwrap()).unwrap();
    record["map_update_palette"] = json!(shadow);
    std::fs::write(&record_path, serde_json::to_vec_pretty(&record).unwrap()).unwrap();
    let mut session = field(pack);
    for _ in 0..120 {
        if session.runtime().cram().words[..] == shadow[..] {
            return session;
        }
        session.frame(Pad::NEUTRAL);
    }
    panic!("the field never reached the requested shadow palette");
}

pub fn guide_npc_json(index: usize, x_cell: u32, y_cell: u32) -> Value {
    json!({
        "art_tile": 0,
        "dialogue_id": 0,
        "facing": { "id": 0, "name": "down" },
        "index": index,
        "object_id": 56,
        "record_offset": "0x000000",
        "sprite": {
            "idle_sequence": "idle_down",
            "sheet": "Guide",
            "sheets": "sprites/npcs.json",
            "walk_sequence": "walk_down"
        },
        "sprite_reason": null,
        "symbol": "NPCType1",
        "x_cell": x_cell,
        "x_pixels": x_cell * 16,
        "y_cell": y_cell,
        "y_pixels": y_cell.saturating_sub(1) * 16
    })
}

pub fn paint_solid_guide_strip(pack: &Path, rgb: [u8; 3]) {
    let mut palette = vec![[0u8, 0, 0]; 16];
    palette[1] = rgb;
    std::fs::write(
        pack.join("sprites/guide.png"),
        png::encode_indexed(128, 24, &[1u8; 128 * 24], &palette, &[0]).unwrap(),
    )
    .unwrap();
}
