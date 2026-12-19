//! Retail title placement, palette, and menu summary contract.

use std::collections::BTreeSet;

use serde_json::{Map, Value, json};

use super::plane::CELL_PIXELS;

/// Declared retail title mapping rectangle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TitleElementSpec {
    pub name: &'static str,
    pub x: usize,
    pub y: usize,
    pub width: usize,
    pub height: usize,
    pub base_tile: u16,
    pub columns: usize,
    pub rows: usize,
    pub pattern_low: u16,
    pub pattern_high: u16,
    pub palette_line: u8,
}

/// Retail title mappings copied into the visible plane at these exact cells.
pub const TITLE_ELEMENTS: &[TitleElementSpec] = &[
    TitleElementSpec {
        name: "sega_logo",
        x: 12,
        y: 11,
        width: 17,
        height: 5,
        base_tile: 0x10,
        columns: 17,
        rows: 5,
        pattern_low: 0x10,
        pattern_high: 0x55,
        palette_line: 0,
    },
    TitleElementSpec {
        name: "title_logo",
        x: 11,
        y: 3,
        width: 17,
        height: 13,
        base_tile: 0x10,
        columns: 17,
        rows: 13,
        pattern_low: 0x10,
        pattern_high: 0x91,
        palette_line: 0,
    },
    TitleElementSpec {
        name: "subtitle",
        x: 5,
        y: 17,
        width: 29,
        height: 3,
        base_tile: 0x92,
        columns: 29,
        rows: 3,
        pattern_low: 0x92,
        pattern_high: 0xC9,
        palette_line: 0,
    },
    TitleElementSpec {
        name: "press_start",
        x: 11,
        y: 22,
        width: 18,
        height: 1,
        base_tile: 0xD8,
        columns: 18,
        rows: 1,
        pattern_low: 0xD8,
        pattern_high: 0xE2,
        palette_line: 2,
    },
    TitleElementSpec {
        name: "copyright",
        x: 12,
        y: 25,
        width: 17,
        height: 1,
        base_tile: 0xCA,
        columns: 17,
        rows: 1,
        pattern_low: 0xCA,
        pattern_high: 0xD6,
        palette_line: 1,
    },
];

fn parse_hex_word(value: &Value) -> u16 {
    let raw = value.as_str().unwrap_or("0");
    let stripped = raw
        .strip_prefix("0x")
        .or_else(|| raw.strip_prefix("0X"))
        .unwrap_or(raw);
    u16::from_str_radix(stripped, 16).unwrap_or(0)
}

fn visible_matrix(plane: &Value) -> Vec<Vec<u16>> {
    plane
        .get("visible_words")
        .and_then(Value::as_array)
        .map(|rows| {
            rows.iter()
                .map(|row| {
                    row.as_array()
                        .map(|cells| cells.iter().map(parse_hex_word).collect())
                        .unwrap_or_default()
                })
                .collect()
        })
        .unwrap_or_default()
}

fn title_rect_summary(words: &[Vec<u16>], spec: &TitleElementSpec, phase: &str) -> Value {
    let mut nonzero = Vec::new();
    for row in &words[spec.y..(spec.y + spec.height)] {
        for &word in &row[spec.x..(spec.x + spec.width)] {
            if word != 0 {
                nonzero.push(word);
            }
        }
    }
    let patterns: Vec<u16> = nonzero.iter().map(|&w| w & 0x07FF).collect();
    let palette_lines: Vec<u16> = nonzero
        .iter()
        .map(|&w| (w >> 13) & 0x03)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let expected_count = spec.columns * spec.rows;
    let active = match spec.name {
        "sega_logo" => phase == "sega_logo",
        "title_logo" => matches!(phase, "title_reveal" | "title"),
        "subtitle" => matches!(phase, "title_reveal" | "title") && !nonzero.is_empty(),
        "press_start" | "copyright" => phase == "title" && !nonzero.is_empty(),
        _ => false,
    };

    let min_pat = patterns.iter().copied().min();
    let max_pat = patterns.iter().copied().max();
    let pattern_range = match (min_pat, max_pat) {
        (Some(lo), Some(hi)) => json!([format!("0x{lo:03X}"), format!("0x{hi:03X}")]),
        _ => Value::Null,
    };
    let within_declared = patterns
        .iter()
        .all(|&p| p >= spec.pattern_low && p <= spec.pattern_high);
    let matches_declared = min_pat == Some(spec.pattern_low) && max_pat == Some(spec.pattern_high);

    json!({
        "name": spec.name,
        "active": active,
        "cell_rect": {
            "x": spec.x,
            "y": spec.y,
            "width": spec.width,
            "height": spec.height,
        },
        "pixel_rect": {
            "x": spec.x * CELL_PIXELS,
            "y": spec.y * CELL_PIXELS,
            "width": spec.width * CELL_PIXELS,
            "height": spec.height * CELL_PIXELS,
        },
        "mapping": {
            "base_tile": format!("0x{:03X}", spec.base_tile),
            "columns": spec.columns,
            "rows": spec.rows,
            "expected_pattern_range": [
                format!("0x{:03X}", spec.pattern_low),
                format!("0x{:03X}", spec.pattern_high),
            ],
            "expected_cell_count": expected_count,
            "palette_line": spec.palette_line,
        },
        "observed": {
            "nonzero_cells": nonzero.len(),
            "coverage": nonzero.len() as f64 / expected_count as f64,
            "pattern_range": pattern_range,
            "palette_lines": palette_lines,
            "patterns_within_declared_range": within_declared,
            "observed_range_matches_declared": matches_declared,
        },
    })
}

fn title_palette_summary(cram: &Value) -> Value {
    let mut lines = Map::new();
    if let Some(arr) = cram.get("lines").and_then(Value::as_array) {
        for line in arr {
            let key = line
                .get("line")
                .and_then(Value::as_u64)
                .map(|n| n.to_string())
                .unwrap_or_default();
            let words: Vec<u16> = line
                .get("words")
                .and_then(Value::as_array)
                .map(|ws| ws.iter().map(parse_hex_word).collect())
                .unwrap_or_default();
            lines.insert(key, json!(words));
        }
    }
    json!({
        "line_count": 4,
        "colors_per_line": 16,
        "raw_word_format": "big-endian Genesis CRAM words; decimal values",
        "lines": Value::Object(lines),
        "active_logo_lines": [0],
        "active_press_start_lines": [2],
        "active_copyright_lines": [1],
    })
}

/// Add the title-specific contract over the lossless plane decode.
#[must_use]
pub fn decode_title_summary(plane_a: &Value, plane_b: &Value, cram: &Value, frame: i64) -> Value {
    let a_nonzero = plane_a
        .get("visible_nonzero_cells")
        .and_then(Value::as_u64)
        .unwrap_or(0)
        != 0;
    let a_runs = plane_a
        .get("text_runs")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let has_menu_run = a_runs.iter().any(|run| {
        matches!(
            run.get("text").and_then(Value::as_str),
            Some("START" | "CONTINUE" | "ERASE DATA")
        )
    });
    let phase = if frame <= 225 && a_nonzero {
        "sega_logo"
    } else if has_menu_run {
        "menu"
    } else if a_nonzero {
        "title"
    } else {
        "title_reveal"
    };

    let words_a = visible_matrix(plane_a);
    let words_b = visible_matrix(plane_b);

    let mut elements = Map::new();
    for spec in TITLE_ELEMENTS {
        elements.insert(
            spec.name.to_owned(),
            title_rect_summary(&words_a, spec, phase),
        );
    }

    let background_words: Vec<u16> = words_b
        .iter()
        .flat_map(|row| row.iter().copied())
        .filter(|&word| word != 0)
        .collect();
    let bg_min = background_words.iter().map(|&w| w & 0x07FF).min();
    let bg_max = background_words.iter().map(|&w| w & 0x07FF).max();
    let bg_pattern_range = match (bg_min, bg_max) {
        (Some(lo), Some(hi)) => json!([format!("0x{lo:03X}"), format!("0x{hi:03X}")]),
        _ => Value::Null,
    };
    let bg_palette_lines: Vec<u16> = background_words
        .iter()
        .map(|&w| (w >> 13) & 0x03)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let bg_priority_values: Vec<bool> = background_words
        .iter()
        .map(|&w| (w & 0x8000) != 0)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();

    let background = json!({
        "cell_rect": {"x": 0, "y": 0, "width": 40, "height": 28},
        "pixel_rect": {"x": 0, "y": 0, "width": 320, "height": 224},
        "mapping": {
            "base_tile": "0x0E3",
            "palette_line": 3,
            "priority": true,
            "destination": "plane_b",
        },
        "observed": {
            "nonzero_cells": background_words.len(),
            "pattern_range": bg_pattern_range,
            "palette_lines": bg_palette_lines,
            "priority_values": bg_priority_values,
        },
    });

    let menu_rectangles = plane_a
        .get("chrome_rectangles")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let menu_runs: Vec<Value> = a_runs
        .iter()
        .filter(|run| {
            run.get("text")
                .and_then(Value::as_str)
                .is_some_and(|t| !t.trim().is_empty())
        })
        .map(|run| {
            let mut copy = run.as_object().cloned().unwrap_or_default();
            copy.remove("cells");
            Value::Object(copy)
        })
        .collect();
    let labels: Vec<String> = menu_runs
        .iter()
        .filter_map(|run| run.get("text").and_then(Value::as_str).map(str::to_owned))
        .collect();
    let matches_rect = |rect: &Value, x: u64, y: u64, w: u64, h: u64| -> bool {
        rect.get("x_cell").and_then(Value::as_u64) == Some(x)
            && rect.get("y_cell").and_then(Value::as_u64) == Some(y)
            && rect.get("width_cells").and_then(Value::as_u64) == Some(w)
            && rect.get("height_cells").and_then(Value::as_u64) == Some(h)
    };
    let window_kind = if menu_rectangles
        .iter()
        .any(|r| matches_rect(r, 13, 12, 14, 3))
    {
        Some("no_save_data")
    } else if menu_rectangles
        .iter()
        .any(|r| matches_rect(r, 13, 10, 14, 7))
    {
        Some("save_slots")
    } else {
        None
    };
    let continue_present = labels.iter().any(|l| l == "CONTINUE");

    json!({
        "phase": phase,
        "elements": Value::Object(elements),
        "background": background,
        "palette_cycle": title_palette_summary(cram),
        "menu": {
            "window_kind": window_kind,
            "window_rectangles": menu_rectangles,
            "text_runs": menu_runs,
            "options": labels,
            "continue_present": continue_present,
            "continue_gate": if continue_present { "save_present" } else { "no_valid_save_slots" },
        },
    })
}
