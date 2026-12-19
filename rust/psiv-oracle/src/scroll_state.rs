//! Decode the retail camera and VDP scroll receipt from an oracle state.
//!
//! Ported from the retired Python `scroll_state` module.

use std::fmt;

use serde_json::{Map, Value, json};

pub const SCROLL_LINE_COUNT: usize = 224;
pub const SCROLL_WINDOW_FIRST_LINE: usize = 160;
pub const HINT_RTE_ADDRESS: u32 = 0x758;

/// Error returned when an optional scroll receipt exists but is malformed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScrollDecodeError(pub String);

impl fmt::Display for ScrollDecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ScrollDecodeError {}

pub(crate) fn decode_hex(hex: &str) -> Option<Vec<u8>> {
    let mut cleaned = Vec::with_capacity(hex.len());
    for b in hex.bytes() {
        if !b.is_ascii_whitespace() {
            cleaned.push(b);
        }
    }
    if cleaned.len() % 2 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(cleaned.len() / 2);
    for pair in cleaned.as_chunks::<2>().0 {
        let hi = hex_nibble(pair[0])?;
        let lo = hex_nibble(pair[1])?;
        out.push((hi << 4) | lo);
    }
    Some(out)
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

pub(crate) fn encode_hex_upper(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(DIGITS[(b >> 4) as usize] as char);
        out.push(DIGITS[(b & 0x0F) as usize] as char);
    }
    out
}

type OptionalRegion<'a> = (Vec<u8>, &'a Map<String, Value>);

fn optional_region<'a>(
    state: &'a Value,
    name: &str,
    expected_size: usize,
) -> Result<Option<OptionalRegion<'a>>, ScrollDecodeError> {
    let Some(region_val) = state.get("regions").and_then(|r| r.get(name)) else {
        return Ok(None);
    };
    if region_val.is_null() {
        return Ok(None);
    }
    let region = region_val
        .as_object()
        .ok_or_else(|| ScrollDecodeError(format!("state region '{name}' is malformed")))?;
    let bytes_hex = region
        .get("bytes_hex")
        .and_then(Value::as_str)
        .ok_or_else(|| ScrollDecodeError(format!("state region '{name}' is malformed")))?;
    let raw = decode_hex(bytes_hex)
        .ok_or_else(|| ScrollDecodeError(format!("state region '{name}' is malformed")))?;
    let declared_size = region.get("size_bytes").and_then(Value::as_u64);
    if raw.len() != expected_size || declared_size != Some(expected_size as u64) {
        return Err(ScrollDecodeError(format!(
            "state region '{name}' is {} bytes, expected {expected_size}",
            raw.len()
        )));
    }
    Ok(Some((raw, region)))
}

fn be_words(raw: &[u8]) -> Vec<u16> {
    raw.as_chunks::<2>()
        .0
        .iter()
        .copied()
        .map(u16::from_be_bytes)
        .collect()
}

/// Decode the game-owned 64-word CRAM shadow carried by a state dump.
///
/// The host receipt names this region `Palette_Table_Buffer`.
pub fn decode_cram_shadow(state: &Value) -> Result<Value, ScrollDecodeError> {
    let Some((raw, metadata)) = optional_region(state, "cram", 0x80)? else {
        return Ok(json!({
            "present": false,
            "missing_region": "cram",
            "provenance": {
                "source": "oracle host state dump",
                "region_symbol": "Palette_Table_Buffer",
            },
        }));
    };

    let words = be_words(&raw);
    let entries: Vec<Value> = words
        .iter()
        .enumerate()
        .map(|(index, &word)| {
            json!({
                "index": index,
                "raw": format!("0x{word:04X}"),
                "levels": {
                    "r": (word >> 1) & 0x7,
                    "g": (word >> 5) & 0x7,
                    "b": (word >> 9) & 0x7,
                },
            })
        })
        .collect();
    let lines: Vec<Value> = (0..4)
        .map(|line| {
            json!({
                "line": line,
                "words": entries[line * 16..(line + 1) * 16].to_vec(),
            })
        })
        .collect();

    let symbol = metadata
        .get("symbol")
        .cloned()
        .unwrap_or_else(|| json!("Palette_Table_Buffer"));
    let storage = metadata
        .get("storage")
        .cloned()
        .unwrap_or_else(|| json!("work_ram"));
    let address = metadata.get("address").cloned().unwrap_or(Value::Null);
    let byte_order = metadata
        .get("byte_order")
        .cloned()
        .unwrap_or_else(|| json!("68000_address_order"));
    let paired_frame = state.get("frame").cloned().unwrap_or(Value::Null);

    Ok(json!({
        "present": true,
        "word_count": entries.len(),
        "raw_hex": encode_hex_upper(&raw),
        "source": {
            "symbol": symbol,
            "storage": storage,
            "address": address,
            "byte_order": byte_order,
        },
        "words": entries,
        "lines": lines,
        "provenance": {
            "receipt": "state.regions.cram",
            "paired_frame": paired_frame,
            "region_symbol": "Palette_Table_Buffer",
        },
    }))
}

fn fixed_camera(raw: &[u8], offset: usize) -> Value {
    let bytes: [u8; 4] = raw[offset..offset + 4].try_into().expect("4-byte slice");
    let value = i32::from_be_bytes(bytes);
    json!({
        "raw": format!("0x{:08X}", value as u32),
        "signed_16_16": value,
        "whole_pixels": value >> 16,
        "fraction_16": value & 0xFFFF,
    })
}

fn line_values(raw: &[u8]) -> Vec<Value> {
    be_words(raw)
        .into_iter()
        .take(SCROLL_LINE_COUNT)
        .enumerate()
        .map(|(line, word)| {
            json!({
                "line": line,
                "word": format!("0x{word:04X}"),
                "decimal": word,
            })
        })
        .collect()
}

/// Decode camera, VDP scroll, and the retail H-int split inputs.
///
/// Older state files predate the host VDP receipt. They remain decodable, but
/// explicitly report the missing receipt instead of inventing zeros.
pub fn decode_scroll_state(state: &Value, grand_cross: i64) -> Result<Value, ScrollDecodeError> {
    let cram_shadow = decode_cram_shadow(state)?;
    let needed = [
        ("camera", 0x10_usize),
        ("camera_step_counters", 0x10_usize),
        ("h_int_state", 0x12_usize),
    ];
    let mut camera_raw = None;
    let mut steps_raw = None;
    let mut hint_raw = None;
    let mut missing: Vec<&str> = Vec::new();

    for (name, size) in needed {
        match optional_region(state, name, size)? {
            None => missing.push(name),
            Some((raw, _)) => match name {
                "camera" => camera_raw = Some(raw),
                "camera_step_counters" => steps_raw = Some(raw),
                "h_int_state" => hint_raw = Some(raw),
                _ => unreachable!(),
            },
        }
    }

    if !missing.is_empty() {
        return Ok(json!({
            "present": false,
            "missing_regions": missing,
            "cram_shadow": cram_shadow,
            "provenance": {
                "grand_cross": grand_cross,
                "source": "oracle host VDP/state receipt (not present in this file)",
            },
        }));
    }

    let camera_raw = camera_raw.expect("checked missing");
    let steps_raw = steps_raw.expect("checked missing");
    let hint = hint_raw.expect("checked missing");

    let mut camera = Map::new();
    for (name, offset) in ["y_fg", "x_fg", "y_bg", "x_bg"]
        .into_iter()
        .zip((0..16).step_by(4))
    {
        camera.insert(name.to_owned(), fixed_camera(&camera_raw, offset));
    }

    let mut steps = Map::new();
    for (name, offset) in ["x_fg", "y_fg", "x_bg", "y_bg"]
        .into_iter()
        .zip((0..16).step_by(4))
    {
        steps.insert(name.to_owned(), fixed_camera(&steps_raw, offset));
    }

    let jump_word = u16::from_be_bytes([hint[0], hint[1]]);
    let hint_address = u32::from_be_bytes([hint[2], hint[3], hint[4], hint[5]]);
    let mode = u16::from_be_bytes([hint[8], hint[9]]);
    let split_cursor_bytes = u16::from_be_bytes([hint[10], hint[11]]);
    let split_slope = u32::from_be_bytes([hint[12], hint[13], hint[14], hint[15]]);
    let split_flags = u16::from_be_bytes([hint[16], hint[17]]);
    let hint_enabled = hint_address != HINT_RTE_ADDRESS;

    let h_int = json!({
        "jump_word": format!("0x{jump_word:04X}"),
        "address": format!("0x{hint_address:08X}"),
        "mode": mode,
        "split_cursor_bytes": split_cursor_bytes,
        "split_slope": format!("0x{split_slope:08X}"),
        "split_flags": format!("0x{split_flags:04X}"),
        "enabled": hint_enabled,
        "disabled_entry": "HInt = 0x00000758 (RTE)",
    });

    let vdp_registers = optional_region(state, "vdp_registers", 0x20)?;
    let vdp_vsram = optional_region(state, "vdp_vsram", 0x80)?;
    let vdp_hscroll = optional_region(state, "vdp_hscroll_table", 0x400)?;

    let mut hardware = Map::new();
    hardware.insert("present".to_owned(), Value::Bool(vdp_registers.is_some()));
    if let Some((regs, _)) = vdp_registers {
        let hscroll_mode_bits = regs[11] & 0x03;
        let hscroll_mode = match hscroll_mode_bits {
            0 => "full_screen",
            1 => "per_line",
            2 => "per_cell",
            _ => "invalid",
        };
        let vscroll_mode = if (regs[11] & 0x04) == 0 {
            "full_screen"
        } else {
            "per_2_cell"
        };
        hardware.insert(
            "registers".to_owned(),
            json!({
                "raw_hex": encode_hex_upper(&regs),
                "hscroll_mode": hscroll_mode,
                "hscroll_mode_bits": hscroll_mode_bits,
                "hscroll_base_register": format!("0x{:04X}", u32::from(regs[13]) << 10),
                "vscroll_mode": vscroll_mode,
            }),
        );
    }
    if let Some((vsram, _)) = vdp_vsram {
        let vsram_words = be_words(&vsram);
        let words_hex: Vec<String> = vsram_words.iter().map(|w| format!("0x{w:04X}")).collect();
        hardware.insert(
            "vsram".to_owned(),
            json!({
                "words": words_hex,
                "plane_a": format!("0x{:04X}", vsram_words[0]),
                "plane_b": format!("0x{:04X}", vsram_words[1]),
            }),
        );
    }
    if let Some((hscroll, metadata)) = vdp_hscroll {
        let hscroll_words = be_words(&hscroll);
        let pair_count = SCROLL_LINE_COUNT.min(hscroll_words.len() / 2);
        let first_pairs: Vec<Value> = (0..pair_count)
            .map(|line| {
                json!({
                    "line": line,
                    "plane_a": format!("0x{:04X}", hscroll_words[line * 2]),
                    "plane_b": format!("0x{:04X}", hscroll_words[line * 2 + 1]),
                })
            })
            .collect();
        hardware.insert(
            "hscroll_table".to_owned(),
            json!({
                "base_address": metadata.get("address").cloned().unwrap_or(Value::Null),
                "plane_a": format!("0x{:04X}", hscroll_words[0]),
                "plane_b": format!("0x{:04X}", hscroll_words[1]),
                "first_224_line_pairs": first_pairs,
            }),
        );
    }

    let work_h = optional_region(state, "hscroll_work_buffer", 0x1C0)?;
    let work_v = optional_region(state, "vsram_shadow", 0x1C0)?;

    let plane_a_source = if hint_enabled {
        "HInt2 + Chunk_Table + Camera_Y_Pos_FG"
    } else {
        "VDP VSRAM[0]"
    };
    let plane_b_source = if hint_enabled {
        "HInt2 + Chunk_Table + Camera_Y_Pos_BG"
    } else {
        "VDP VSRAM[1]"
    };

    Ok(json!({
        "present": true,
        "cram_shadow": cram_shadow,
        "provenance": {
            "grand_cross": grand_cross,
            "camera_symbols": "ps4.constants.asm:2346-2349, 16.16 fixed point",
            "camera_step_symbols": "ps4.constants.asm:2161-2164",
            "h_int_symbols": "ps4.constants.asm:2230-2231; ps4.asm:640-750",
            "hscroll_work_symbols": "ps4.asm:670-689 (loc_69E, $FFFF60E0)",
            "split_source_symbols": "ps4.constants.asm:2074-2075; ps4.asm:691-713,736-750",
            "vdp_receipt": "Genesis Plus GX local VDP symbols resolved from the loaded ELF",
        },
        "camera": Value::Object(camera),
        "step_counters": Value::Object(steps),
        "h_int": h_int,
        "hardware": Value::Object(hardware),
        "work_ram": {
            "hscroll_buffer": work_h.map(|(raw, _)| line_values(&raw)),
            "vsram_shadow_or_chunk_table": work_v.map(|(raw, _)| line_values(&raw)),
        },
        "window_rows": {
            "first_scanline": SCROLL_WINDOW_FIRST_LINE,
            "last_scanline": SCROLL_LINE_COUNT - 1,
            "h_int_split_active": hint_enabled,
            "plane_a_source": plane_a_source,
            "plane_b_source": plane_b_source,
        },
    }))
}
