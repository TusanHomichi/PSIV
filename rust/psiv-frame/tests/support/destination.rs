use psiv_data::color::cram_rgb;
use psiv_frame::{HEIGHT, WIDTH};
use serde_json::{Value, json};
use std::fs;
use std::path::Path;

pub fn add_ship_menu(pack: &Path, omit_list_window: bool) {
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
    let mut windows = vec![
        json!({"id": 5, "x": 1, "y": 1, "width": 16, "height": 6}),
        json!({"id": 6, "x": 20, "y": 6, "width": 10, "height": 3}),
        json!({"id": 7, "x": 20, "y": 6, "width": 10, "height": 5}),
        json!({"id": 8, "x": 20, "y": 6, "width": 10, "height": 7}),
    ];
    if !omit_list_window {
        windows.push(json!({"id": 9, "x": 20, "y": 6, "width": 10, "height": 9}));
    }
    let record = json!({
        "kind": "ship_menu",
        "format_version": 1,
        "rom_sha256": manifest["rom"]["sha256"],
        "palette": palette,
        "colors": {"dark": [0, 0, 0], "highlight": [252, 252, 252]},
        "windows": windows,
        "place_windows": (0..9).map(|id| json!({
            "id": id,
            "x": 3,
            "y": 12,
            "width": 6 + id,
            "height": 3
        })).collect::<Vec<_>>(),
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
        let mut pixels = vec![1 + covers; WIDTH * HEIGHT];
        // Pixel (0, 0) uses slot 0; (1, 0) uses slot 14 (Rykros dark);
        // (2, 0) uses slot 8 (HIGHLIGHT_BASE_WORD 7 + world 1 Dezolis highlight);
        // (3, 0) uses slot 9 (world 2 Rykros highlight).
        pixels[0] = 0;
        pixels[1] = 14;
        pixels[2] = 8;
        pixels[3] = 9;
        fs::write(pack.join(format!("ship_{covers}.idx")), pixels).unwrap();
    }
}
