//! Ported from the retired Python title boot test suite, plus `decode-layout` decoding and CLI tests.

use std::fs;
use std::process::Command;

use psiv_oracle::decode_layout::{TITLE_ELEMENTS, decode_layout, decode_title_summary};
use psiv_testkit::scratch_dir;
use serde_json::{Value, json};

fn plane(fill: u16) -> Value {
    let words: Vec<Vec<String>> = (0..28)
        .map(|_| (0..40).map(|_| format!("0x{fill:04X}")).collect())
        .collect();
    json!({
        "visible_words": words,
        "visible_nonzero_cells": 0,
        "chrome_rectangles": [],
        "text_runs": [],
    })
}

fn put(
    plane: &mut Value,
    x: usize,
    y: usize,
    width: usize,
    height: usize,
    base: u16,
    palette: u16,
) {
    let mut count = 0u64;
    let words = plane["visible_words"].as_array_mut().expect("rows");
    for row in 0..height {
        let cells = words[y + row].as_array_mut().expect("cols");
        for col in 0..width {
            let pattern = base + (((row * width + col) % width.max(1)) as u16);
            cells[x + col] = json!(format!("0x{:04X}", (palette << 13) | pattern));
            count += 1;
        }
    }
    let prev = plane["visible_nonzero_cells"].as_u64().unwrap_or(0);
    plane["visible_nonzero_cells"] = json!(prev + count);
}

#[test]
fn decoded_title_rectangles_are_the_retail_numbers() {
    let by_name = |name: &str| TITLE_ELEMENTS.iter().find(|e| e.name == name).unwrap();
    let sega = by_name("sega_logo");
    assert_eq!((sega.x, sega.y, sega.width, sega.height), (12, 11, 17, 5));
    let title = by_name("title_logo");
    assert_eq!(
        (title.x, title.y, title.width, title.height),
        (11, 3, 17, 13)
    );
    let subtitle = by_name("subtitle");
    assert_eq!(
        (subtitle.x, subtitle.y, subtitle.width, subtitle.height),
        (5, 17, 29, 3)
    );
    let press_start = by_name("press_start");
    assert_eq!(
        (press_start.pattern_low, press_start.pattern_high),
        (0xD8, 0xE2)
    );
    let copyright = by_name("copyright");
    assert_eq!(
        (copyright.pattern_low, copyright.pattern_high),
        (0xCA, 0xD6)
    );
}

#[test]
fn final_title_summary_reports_background_and_palette_numbers() {
    let mut plane_a = plane(0);
    put(&mut plane_a, 11, 3, 17, 13, 0x10, 0);
    put(&mut plane_a, 5, 17, 29, 3, 0x92, 0);
    put(&mut plane_a, 11, 22, 18, 1, 0xD8, 2);
    put(&mut plane_a, 12, 25, 17, 1, 0xCA, 1);
    let mut plane_b = plane(0);
    put(&mut plane_b, 0, 0, 40, 28, 0xE3, 3);
    let cram = json!({
        "lines": (0..4).map(|line| json!({
            "line": line,
            "words": vec!["0x0000"; 16],
        })).collect::<Vec<_>>()
    });

    let summary = decode_title_summary(&plane_a, &plane_b, &cram, 500);
    assert_eq!(summary["phase"], "title");
    assert_eq!(summary["background"]["observed"]["nonzero_cells"], 1120);
    assert_eq!(summary["background"]["mapping"]["base_tile"], "0x0E3");
    assert_eq!(
        summary["elements"]["title_logo"]["observed"]["nonzero_cells"],
        221
    );
    assert_eq!(
        summary["elements"]["press_start"]["observed"]["palette_lines"],
        json!([2])
    );
    assert_eq!(summary["palette_cycle"]["lines"]["2"], json!(vec![0; 16]));
}

fn hex_upper(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(DIGITS[(b >> 4) as usize] as char);
        out.push(DIGITS[(b & 0x0F) as usize] as char);
    }
    out
}

fn write_word(buf: &mut [u8], x: usize, y: usize, word: u16) {
    let off = (y * 64 + x) * 2;
    let be = word.to_be_bytes();
    buf[off] = be[0];
    buf[off + 1] = be[1];
}

#[test]
fn decode_layout_decodes_framed_window_text_sprites_and_cli() {
    let temp = scratch_dir("psiv_decode_layout");
    let mut plane_a = vec![0u8; 0x1000];
    let plane_b = vec![0u8; 0x1000];
    let mut sprites = vec![0u8; 0x280];
    let cram = vec![0u8; 0x80];

    // Draw a 12x3 enemy_name_window at (2, 1) with text "HI" inside.
    let pal3 = 3u16 << 13;
    write_word(&mut plane_a, 2, 1, pal3 | 0x6E9);
    for x in 3..13 {
        write_word(&mut plane_a, x, 1, pal3 | 0x6EA);
        write_word(&mut plane_a, x, 3, pal3 | 0x6EA | 0x1000);
    }
    write_word(&mut plane_a, 13, 1, pal3 | 0x6E9 | 0x0800);
    write_word(&mut plane_a, 2, 2, pal3 | 0x6F3);
    write_word(&mut plane_a, 13, 2, pal3 | 0x6F3 | 0x0800);
    write_word(&mut plane_a, 2, 3, pal3 | 0x6E9 | 0x1000);
    write_word(&mut plane_a, 13, 3, pal3 | 0x6E9 | 0x0800 | 0x1000);
    // 'H' = 0x08, 'I' = 0x09 in WINDOW_CHARSET
    write_word(&mut plane_a, 3, 2, pal3 | (0x680 + 0x08));
    write_word(&mut plane_a, 4, 2, pal3 | (0x680 + 0x09));

    // One visible sprite at screen (10, 20) -> stored (138, 148).
    sprites[0..2].copy_from_slice(&148u16.to_be_bytes());
    sprites[2..4].copy_from_slice(&0x0501u16.to_be_bytes());
    sprites[4..6].copy_from_slice(&0x8010u16.to_be_bytes());
    sprites[6..8].copy_from_slice(&138u16.to_be_bytes());

    let state = json!({
        "kind": "psiv_oracle_state",
        "format_version": 1,
        "frame": 500,
        "regions": {
            "plane_a": { "size_bytes": 0x1000, "bytes_hex": hex_upper(&plane_a) },
            "plane_b": { "size_bytes": 0x1000, "bytes_hex": hex_upper(&plane_b) },
            "sprite_table": { "size_bytes": 0x280, "bytes_hex": hex_upper(&sprites) },
            "cram": { "size_bytes": 0x80, "bytes_hex": hex_upper(&cram) },
        }
    });
    let state_path = temp.path().join("state.json");
    fs::write(&state_path, serde_json::to_string(&state).unwrap()).unwrap();

    let decoded = decode_layout(
        &state_path,
        &["HI".to_owned()],
        Some("test-battle"),
        false,
        0,
    )
    .unwrap();
    assert_eq!(decoded["kind"], "psiv_battle_layout");
    assert_eq!(decoded["capture"]["label"], "test-battle");
    assert_eq!(
        decoded["planes"]["plane_a"]["chrome_rectangles"][0]["kind"],
        "enemy_name_window"
    );
    assert_eq!(decoded["planes"]["plane_a"]["text_runs"][0]["text"], "HI");
    assert_eq!(decoded["sprites"]["visible_entry_count"], 1);
    assert_eq!(decoded["sprites"]["entries"][0]["screen_x"], 10);
    assert_eq!(decoded["sprites"]["entries"][0]["screen_y"], 20);
    assert_eq!(decoded["scroll"]["present"], false);
    assert_eq!(decoded["self_check"]["passed"], true);

    // Missing expected text fails closed.
    let err = decode_layout(&state_path, &["MISSING".to_owned()], None, false, 0).unwrap_err();
    assert!(err.to_string().contains("expected_texts_present"));

    // Verify CLI exit codes and output file generation.
    let out_path = temp.path().join("out").join("layout.json");
    let exe = env!("CARGO_BIN_EXE_psiv-oracle");
    let status = Command::new(exe)
        .args([
            "decode-layout",
            state_path.to_str().unwrap(),
            "-o",
            out_path.to_str().unwrap(),
            "--label",
            "cli-battle",
            "--expect-text",
            "HI",
            "--grand-cross",
            "0",
        ])
        .status()
        .expect("run psiv-oracle decode-layout");
    assert!(status.success());
    let written: Value = serde_json::from_str(&fs::read_to_string(&out_path).unwrap()).unwrap();
    assert_eq!(written["capture"]["label"], "cli-battle");
    assert_eq!(written["self_check"]["passed"], true);
}
