//! Palette line bindings for the sandbox actors in a live CRAM fixture.

use std::path::Path;

use serde_json::{Value, json};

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
