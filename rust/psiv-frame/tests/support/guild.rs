use psiv_core::{CharId, Flag, GameState, RetailLocation, RetailSave};
use psiv_data::{GameData, color::cram_rgb};
use psiv_frame::window::WINDOW_LINE_ROM;
use psiv_pack::png;
use psiv_runtime::Session;
use serde_json::{Value, json};

// The sandbox board starts at cell (16,2). Names start three cells in,
// one row down, with two tiles of vertical spacing between entries.
pub const OPEN_ROW: psiv_frame::Rect = psiv_frame::Rect::new(152, 24, 80, 8);
pub const DONE_ROW: psiv_frame::Rect = psiv_frame::Rect::new(152, 40, 80, 8);
pub const CLOSED_ROW: psiv_frame::Rect = psiv_frame::Rect::new(152, 56, 80, 8);

pub fn line_words(line: u16) -> [u16; 16] {
    std::array::from_fn(|i| {
        if i == 0 {
            0
        } else {
            let i = i as u16;
            ((i & 7) << 1) | (((i >> 3) & 7) << 5) | (line << 9)
        }
    })
}

pub fn install_palette(scratch: &std::path::Path, open_words: [u16; 16]) {
    let baked_rgb = open_words.map(cram_rgb);
    for rel in [
        "dialogue/window.png",
        "dialogue/font.png",
        "dialogue/arrow.png",
        "dialogue/menu_font.png",
        "dialogue/portraits/01_Guide.png",
        "dialogue/portraits/02_Scout.png",
    ] {
        let p = scratch.join(rel);
        let bytes = std::fs::read(&p).unwrap();
        let decoded = png::decode(&bytes).unwrap();
        let trns: Vec<u8> = decoded
            .trns
            .iter()
            .enumerate()
            .filter_map(|(idx, &alpha)| (alpha == 0).then_some(idx as u8))
            .collect();
        let encoded = png::encode_indexed(
            decoded.width as u32,
            decoded.height as u32,
            &decoded.pixels,
            &baked_rgb,
            &trns,
        )
        .unwrap();
        std::fs::write(&p, encoded).unwrap();
    }
    let raw_hex: String = open_words.iter().map(|w| format!("{w:04x}")).collect();
    let panels_path = scratch.join("presentation/panels.json");
    let mut panels: Value = serde_json::from_slice(&std::fs::read(&panels_path).unwrap()).unwrap();
    panels["palettes"] = json!([{
        "rom_addr": format!("0x{WINDOW_LINE_ROM:06x}"),
        "words": open_words.len(),
        "raw_hex": raw_hex,
    }]);
    std::fs::write(&panels_path, serde_json::to_vec_pretty(&panels).unwrap()).unwrap();
}

pub fn guild_sandbox(label: &str, with_window_pal: bool, live_cram: bool) -> psiv_testkit::TempDir {
    let scratch = psiv_testkit::scratch_dir(label);
    psiv_testkit::editable_copy(&psiv_testkit::sandbox_pack(), scratch.path());

    // Add dialogue entries 15..=19 used by `Event_HuntersGuild` (`0x0F..=0x13`).
    let trees_path = scratch.join("dialogue/trees.json");
    let mut trees: Value = serde_json::from_slice(&std::fs::read(&trees_path).unwrap()).unwrap();
    let entries = trees["trees"][0]["entries"].as_array_mut().unwrap();
    for id in entries.len()..=19 {
        let text = match id {
            15 => "Welcome to the Guild.",
            16 => "Pick a commission.",
            17 => "Already completed.",
            18 => "Not yet available.",
            19 => "See you soon.",
            _ => "Sandbox line.",
        };
        entries.push(json!({
            "id": id,
            "pages": [{"end": "end", "lines": [text]}],
            "segments": [{"text": text}],
            "text": text
        }));
    }
    let entry_count = entries.len();
    trees["entry_count"] = json!(entry_count);
    trees["trees"][0]["entry_count"] = json!(entry_count);
    std::fs::write(&trees_path, serde_json::to_vec_pretty(&trees).unwrap()).unwrap();

    // Configure 8 guild rows with Open (rows 0, 3..7), Done (row 1), Closed/Pending (row 2).
    // Row layout: [taken, earned, paid, offer, progress, reward, available, closed].
    let done_words = line_words(1);
    let open_words = line_words(2);
    let closed_words = line_words(3);
    let to_rgb = |words: [u16; 16]| words.map(cram_rgb).to_vec();
    let guild_path = scratch.join("guild/guild.json");
    let guild = json!({
        "format_version": 1,
        "kind": "guild",
        "rom_sha256": "0000000000000000000000000000000000000000000000000000000000000000",
        "window": {"id": 11, "x": 16, "y": 2, "width": 16, "height": 17},
        "names": [
            "Open Job",
            "Done Job",
            "Hidden Job",
            "Row Four",
            "Row Five",
            "Row Six",
            "Row Seven",
            "Row Eight"
        ],
        "pending": "Pending...",
        "money": [1, 1, 1, 1, 1, 1, 1, 1],
        "rows": [
            [10, 11, 12, 17, 17, 17, 20, 29],
            [13, 14, 15, 17, 17, 17, 20, 29],
            [16, 17, 18, 17, 17, 17, 21, 29],
            [30, 31, 32, 17, 17, 17, 20, 29],
            [33, 34, 35, 17, 17, 17, 20, 29],
            [36, 37, 38, 17, 17, 17, 20, 29],
            [39, 40, 41, 17, 17, 17, 20, 29],
            [42, 43, 44, 17, 17, 17, 20, 29]
        ],
        "font_line": to_rgb(open_words),
        "done_line": to_rgb(done_words),
        "closed_line": to_rgb(closed_words)
    });
    std::fs::write(&guild_path, serde_json::to_vec_pretty(&guild).unwrap()).unwrap();

    if with_window_pal {
        install_palette(scratch.path(), open_words);
    }

    if live_cram {
        let mut shadow = vec![0u16; 64];
        shadow[0..16].copy_from_slice(&line_words(0));
        // Distinct live CRAM colours for lines 1 (Done) and 3 (Closed) vs guild.json defaults.
        let mut live_done = done_words;
        let mut live_closed = closed_words;
        for slot in 1..16 {
            live_done[slot] = 0x00E0; // bright green for Done rows
            live_closed[slot] = 0x000E; // bright red for Closed/Pending rows
        }
        shadow[16..32].copy_from_slice(&live_done);
        shadow[32..48].copy_from_slice(&open_words);
        shadow[48..64].copy_from_slice(&live_closed);
        let map_path = scratch.join("maps/010_SandboxTown.json");
        let mut map_json: Value =
            serde_json::from_slice(&std::fs::read(&map_path).unwrap()).unwrap();
        map_json["map_update_palette"] = json!(shadow);
        std::fs::write(&map_path, serde_json::to_vec_pretty(&map_json).unwrap()).unwrap();
        for (file, line) in [("sprites/party.json", 2u8), ("sprites/npcs.json", 3u8)] {
            let p = scratch.join(file);
            let mut sheets: Value = serde_json::from_slice(&std::fs::read(&p).unwrap()).unwrap();
            for sheet in sheets["sheets"].as_array_mut().unwrap() {
                sheet["palette"] = json!({ "cram_line": line });
            }
            std::fs::write(&p, serde_json::to_vec_pretty(&sheets).unwrap()).unwrap();
        }
    }
    scratch
}

pub fn guild_session(path: &std::path::Path, map_id: u16, cell_x: u16, cell_y: u16) -> Session {
    let mut game = GameState::new();
    game.set_party([Some(CharId(0)), None, None, None, None]);
    // Flag 20: available for Open rows; Flag 15: paid for row 1 (Done); Flag 21 unset -> row 2 Pending/Closed.
    game.set(Flag::event(20)).unwrap();
    game.set(Flag::event(15)).unwrap();
    Session::start(GameData::load(path).unwrap())
        .from_save(RetailSave {
            snapshot: game.snapshot(),
            location: RetailLocation {
                world_index: 0,
                map_index_2: map_id,
                map_index: map_id,
                char_x: cell_x * 16,
                char_y: cell_y * 16,
            },
        })
        .unwrap()
}
