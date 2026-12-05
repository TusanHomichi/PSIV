use super::*;
use serde_json::json;

#[test]
fn command_and_damage_streams_retain_vram_addresses_rows_and_palette() {
    let Some(e) = emission() else { return };
    let r = retail().unwrap();
    for (key, specs) in [
        (
            "command_ui",
            &[
                ("icons", 0x27D860, 30, 0x15E),
                ("cursor", 0x27DA70, 8, 0x17C),
            ][..],
        ),
        ("damage_digits", &[("digits", 0x27D778, 28, 0x5E4)][..]),
    ] {
        let file = &e.indexes[key];
        let tiles = array(&file["tiles"]);
        assert_eq!(file["tile_count"], specs.iter().map(|s| s.2).sum::<usize>());
        assert_eq!(array(&file["streams"]).len(), specs.len());
        let mut position = 0;
        for (stream, &(name, at, count, first)) in array(&file["streams"]).iter().zip(specs) {
            assert_eq!(stream["name"], name);
            assert_eq!(stream["rom_offset"], format!("0x{at:X}"));
            assert_eq!(stream["tile_count"], count);
            assert_eq!(stream["first_vram_tile"], first);
            let (raw, _) = crate::decode::nemesis::decompress(&r.rom, at).unwrap();
            for (index, tile) in tiles[position..position + count].iter().enumerate() {
                assert_eq!(tile["vram_tile"], first + index);
                let rows = array(&tile["rows"]);
                assert_eq!(rows.len(), 8);
                for (y, row) in rows.iter().enumerate() {
                    let text = row.as_str().unwrap();
                    assert_eq!(text.len(), 8);
                    for (x, pair) in text.as_bytes().chunks(2).enumerate() {
                        assert_eq!(
                            u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap(),
                            raw[index * 32 + y * 4 + x]
                        );
                    }
                }
            }
            position += count;
        }
        assert_eq!(position, tiles.len());
    }
    let words: Vec<_> = (0..15)
        .map(|i| crate::battle::image_tests::word(&r.rom, 0x76A4 + i * 2))
        .collect();
    assert_eq!(e.indexes["command_ui"]["palette_line_3"], json!(words));
}

/// `loc_740E`'s stream (ROM `$27D152`, nine tiles from `$196`) rides in
/// `command_ui.json` apart from `loc_7382`'s, so the on-foot tiles and their
/// count keep matching the on-foot VRAM, and the line-2 words are the
/// immediates of `loc_7634`'s `move.l` at ROM `$769A`.
#[test]
fn the_mounted_window_stream_and_line_2_words_are_the_retail_ones() {
    let Some(e) = emission() else { return };
    let r = retail().unwrap();
    let mounted = &e.indexes["command_ui"]["mounted_window"];
    let stream = &mounted["stream"];
    assert_eq!(stream["name"], "mounted_window");
    assert_eq!(stream["rom_offset"], "0x27D152");
    assert_eq!(stream["tile_count"], 9);
    assert_eq!(stream["first_vram_tile"], 0x196);
    let (raw, _) = crate::decode::nemesis::decompress(&r.rom, 0x27D152).unwrap();
    let tiles = array(&mounted["tiles"]);
    assert_eq!(tiles.len(), 9);
    for (index, tile) in tiles.iter().enumerate() {
        assert_eq!(tile["vram_tile"], 0x196 + index);
        let rows: String = array(&tile["rows"])
            .iter()
            .map(|row| row.as_str().unwrap())
            .collect();
        let expected: String = raw[index * 32..index * 32 + 32]
            .iter()
            .map(|byte| format!("{byte:02X}"))
            .collect();
        assert_eq!(rows, expected, "tile ${:X}", 0x196 + index);
    }
    assert_eq!(
        e.indexes["command_ui"]["tile_count"], 38,
        "on-foot tiles only"
    );
    let word = |at| crate::battle::image_tests::word(&r.rom, at);
    assert_eq!(word(0x769A), 0x21FC);
    assert_eq!(word(0x76A0), 0xFB5C);
    assert_eq!(mounted["line_2_fill"], 0x0460);
    assert_eq!(mounted["line_2_ink"], 0x08A0);
    let art: psiv_data::CommandUiArt =
        serde_json::from_value(e.indexes["command_ui"].clone()).unwrap();
    // `$197`, the red cursor, fills white; `$196`, the blue one, does not.
    let white = |tile| {
        art.mounted_tile(tile)
            .unwrap()
            .iter()
            .flatten()
            .any(|&i| i == 15)
    };
    assert!(white(0x197) && !white(0x196));
}

/// `loc_740E`'s panels (ROM `$748A`'s pairs): each vehicle's Nemesis art from
/// tile `$19F`, and its Enigma map decoded with `$E19F`, 13 rows of 40, every
/// word in line 3 with priority and a tile of its own art. `loc_27D04E`'s
/// sprite-cursor tiles are not among them.
#[test]
fn the_vehicle_panels_are_loc_748a_s_art_and_maps() {
    let Some(e) = emission() else { return };
    let r = retail().unwrap();
    let panels = array(&e.indexes["command_ui"]["vehicle_panels"]);
    let pointers = [
        (0x27AE00, 0x27B7BE, 154),
        (0x27B8C6, 0x27C2DE, 164),
        (0x27C3D8, 0x27CF66, 178),
    ];
    assert_eq!(panels.len(), pointers.len());
    for (index, (panel, (art_at, map_at, count))) in panels.iter().zip(pointers).enumerate() {
        let vehicle = index + 1;
        assert_eq!(panel["vehicle_index"], vehicle);
        let entry = 0x748A + 8 * index;
        assert_eq!(crate::m68k::l(&r.rom, entry).unwrap(), art_at);
        assert_eq!(crate::m68k::l(&r.rom, entry + 4).unwrap(), map_at);
        assert_eq!(panel["art"]["rom_offset"], format!("0x{art_at:X}"));
        assert_eq!(panel["map"]["rom_offset"], format!("0x{map_at:X}"));
        assert_eq!(panel["art"]["tile_count"], count);
        let (raw, _) = crate::decode::nemesis::decompress(&r.rom, art_at as usize).unwrap();
        let tiles = array(&panel["tiles"]);
        assert_eq!(tiles.len(), count);
        for (tile_index, tile) in tiles.iter().enumerate() {
            assert_eq!(tile["vram_tile"], 0x19F + tile_index);
            let rows: String = array(&tile["rows"])
                .iter()
                .map(|row| row.as_str().unwrap())
                .collect();
            let expected: String = raw[tile_index * 32..tile_index * 32 + 32]
                .iter()
                .map(|byte| format!("{byte:02X}"))
                .collect();
            assert_eq!(rows, expected, "vehicle {vehicle} tile {tile_index}");
        }
        let (words, _) =
            crate::decode::enigma::decompress(&r.rom, map_at as usize, 0xE19F, None).unwrap();
        let tilemap = array(&panel["tilemap"]);
        assert_eq!(tilemap.len(), 13);
        let emitted: Vec<u64> = tilemap
            .iter()
            .flat_map(|row| {
                assert_eq!(array(row).len(), 40);
                array(row).iter().map(|word| word.as_u64().unwrap())
            })
            .collect();
        assert_eq!(
            emitted,
            words
                .iter()
                .map(|&word| u64::from(word))
                .collect::<Vec<_>>()
        );
        for &word in &words {
            assert_eq!(word & 0xE000, 0xE000, "vehicle {vehicle}: priority, line 3");
            assert!((0x19F..0x19F + count as u16).contains(&(word & 0x7FF)));
        }
    }
    let art: psiv_data::CommandUiArt =
        serde_json::from_value(e.indexes["command_ui"].clone()).unwrap();
    for vehicle in 1..=3 {
        let panel = art.vehicle_panel(vehicle).unwrap();
        assert!(panel.tile(0x19F).is_some() && panel.tile(0x186).is_none());
    }
}

#[test]
fn local_oracle_vram_and_cram_match_emitted_command_and_digit_tiles() {
    let Some(e) = emission() else { return };
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../oracle/states/battle_command_idle_vdp_25000.json");
    if !path.try_exists().unwrap() {
        eprintln!("local command VDP state absent: tile oracle comparison skipped");
        return;
    }
    let state: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    let bytes = |value: &Value| {
        value
            .as_str()
            .unwrap()
            .as_bytes()
            .chunks(2)
            .map(|p| u8::from_str_radix(std::str::from_utf8(p).unwrap(), 16).unwrap())
            .collect::<Vec<_>>()
    };
    let vram = bytes(&state["regions"]["vdp_vram"]["bytes_hex"]);
    let cram = bytes(&state["regions"]["cram"]["bytes_hex"]);
    for key in ["command_ui", "damage_digits"] {
        for tile in array(&e.indexes[key]["tiles"]) {
            let raw = bytes(&Value::String(
                array(&tile["rows"])
                    .iter()
                    .map(|r| r.as_str().unwrap())
                    .collect(),
            ));
            let at = number(&tile["vram_tile"]) * 32;
            assert!(raw == vram[at..at + 32], "tile differs from oracle VRAM");
        }
    }
    let words: Vec<_> = cram[0x62..0x80]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|p| u16::from_be_bytes(*p))
        .collect();
    assert_eq!(e.indexes["command_ui"]["palette_line_3"], json!(words));
}
