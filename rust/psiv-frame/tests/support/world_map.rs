use psiv_pack::png;
use serde_json::{Value, json};
use std::fs;
use std::path::Path;

pub fn add_world_maps(pack: &Path) {
    let manifest_path = pack.join("manifest.json");
    let mut manifest: Value = serde_json::from_slice(&fs::read(&manifest_path).unwrap()).unwrap();
    fs::create_dir_all(pack.join("travel")).unwrap();
    let palette: Vec<[u8; 3]> = (0..16u8)
        .map(|i| [i.wrapping_mul(16), (i & 7).wrapping_mul(32), 64])
        .collect();
    let mota_pixels: Vec<u8> = (0..256usize)
        .flat_map(|y| (0..256usize).map(move |x| ((x / 16 + y / 16) % 15 + 1) as u8))
        .collect();
    fs::write(
        pack.join("travel/world_map_motavia.png"),
        png::encode_indexed(256, 256, &mota_pixels, &palette, &[]).unwrap(),
    )
    .unwrap();
    let dezo_pixels: Vec<u8> = (0..128usize)
        .flat_map(|y| (0..256usize).map(move |x| ((x / 8 + 3 * (y / 8)) % 15 + 1) as u8))
        .collect();
    fs::write(
        pack.join("travel/world_map_dezolis.png"),
        png::encode_indexed(256, 128, &dezo_pixels, &palette, &[]).unwrap(),
    )
    .unwrap();
    let travel = json!({
        "format_version": 2,
        "kind": "field_travel",
        "rom_sha256": manifest["rom"]["sha256"],
        "towns": [],
        "dungeons": [],
        "entries": [],
        "messages": {
            "towns_label": "TOWNS",
            "teleported": "Warped.",
            "cannot_be_used": "Cannot use here.",
            "not_enough_tp": "No TP."
        },
        "world_maps": [
            {
                "world": 0,
                "name": "MOTAVIA",
                "png": "travel/world_map_motavia.png",
                "width": 256,
                "height": 256,
                "scroll_y": true,
                "initial_y": 0
            },
            {
                "world": 1,
                "name": "DEZOLIS",
                "png": "travel/world_map_dezolis.png",
                "width": 256,
                "height": 128,
                "scroll_y": false,
                "initial_y": -48
            }
        ]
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
