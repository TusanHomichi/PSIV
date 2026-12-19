//! Ported from the retired Python scroll state test suite.

use psiv_oracle::scroll_state::{decode_cram_shadow, decode_scroll_state};
use serde_json::{Value, json};

fn hex_lower(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(DIGITS[(b >> 4) as usize] as char);
        out.push(DIGITS[(b & 0x0F) as usize] as char);
    }
    out
}

fn region(raw: &[u8], address: &str) -> Value {
    json!({
        "address": address,
        "size_bytes": raw.len(),
        "bytes_hex": hex_lower(raw),
    })
}

fn word_region(words: &[u16], size: usize, address: &str) -> Value {
    let mut raw = Vec::with_capacity(size);
    for &word in words {
        raw.extend_from_slice(&word.to_be_bytes());
    }
    raw.resize(size, 0);
    region(&raw, address)
}

#[test]
fn cram_shadow_keeps_words_and_logical_levels() {
    let mut raw = Vec::with_capacity(0x80);
    for word in [0x0000_u16, 0x0020, 0x0248, 0x0EEE] {
        raw.extend_from_slice(&word.to_be_bytes());
    }
    raw.resize(0x80, 0);
    let mut cram = region(&raw, "0xFFFFFB00");
    cram.as_object_mut()
        .expect("object")
        .insert("symbol".to_owned(), json!("Palette_Table_Buffer"));

    let decoded = decode_cram_shadow(&json!({
        "frame": 7250,
        "regions": { "cram": cram },
    }))
    .unwrap();
    assert_eq!(decoded["present"], true);
    assert_eq!(decoded["source"]["symbol"], "Palette_Table_Buffer");
    assert_eq!(decoded["provenance"]["paired_frame"], 7250);
    assert_eq!(decoded["words"][2]["raw"], "0x0248");
    assert_eq!(
        decoded["words"][2]["levels"],
        json!({"r": 4, "g": 2, "b": 1})
    );
}

#[test]
fn missing_receipt_is_reported_without_fabricating_zeroes() {
    let decoded = decode_scroll_state(&json!({"regions": {}}), 0).unwrap();
    assert_eq!(decoded["present"], false);
    assert_eq!(decoded["cram_shadow"]["present"], false);
    assert_eq!(
        decoded["missing_regions"],
        json!(["camera", "camera_step_counters", "h_int_state"])
    );
}

#[test]
fn camera_and_split_receipt_decode_as_retail_numbers() {
    let mut camera = Vec::with_capacity(16);
    for value in [0_i32, 3, 0, 3] {
        camera.extend_from_slice(&(value << 16).to_be_bytes());
    }
    let h_int: [u8; 18] = [
        0x4E, 0xF9, 0x00, 0x00, 0x07, 0x58, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00,
    ];
    let mut registers = [0_u8; 0x20];
    registers[11] = 0;
    registers[13] = 0x37;

    let state = json!({
        "regions": {
            "camera": region(&camera, "0xFFFFEF90"),
            "camera_step_counters": region(&[0_u8; 0x10], "0xFFFFEC50"),
            "h_int_state": region(&h_int, "0xFFFFECB0"),
            "hscroll_work_buffer": region(&[0_u8; 0x1C0], "0xFFFF60E0"),
            "vsram_shadow": region(&[0_u8; 0x1C0], "0xFFFF6000"),
            "vdp_registers": region(&registers, "0x0000"),
            "vdp_vsram": word_region(&[0x0012, 0x0034], 0x80, "0x0000"),
            "vdp_hscroll_table": word_region(&[0x0056, 0x0078], 0x400, "0xDC00"),
        }
    });

    let decoded = decode_scroll_state(&state, 0).unwrap();
    assert_eq!(decoded["present"], true);
    assert_eq!(decoded["camera"]["x_fg"]["whole_pixels"], 3);
    assert_eq!(decoded["camera"]["x_bg"]["raw"], "0x00030000");
    assert_eq!(decoded["h_int"]["enabled"], false);
    assert_eq!(
        decoded["hardware"]["registers"]["hscroll_mode"],
        "full_screen"
    );
    assert_eq!(decoded["hardware"]["hscroll_table"]["plane_a"], "0x0056");
    assert_eq!(decoded["hardware"]["vsram"]["plane_b"], "0x0034");
    assert_eq!(decoded["window_rows"]["plane_a_source"], "VDP VSRAM[0]");
    assert!(decoded.get("placement_provenance").is_none());
}
