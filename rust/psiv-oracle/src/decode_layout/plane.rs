//! VDP plane, window chrome, text/tile run, sprite, and CRAM decoding.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value, json};

use crate::scroll_state::encode_hex_upper;
use crate::text_decode::window_char;

use super::LayoutDecodeError;

pub const CELL_PIXELS: usize = 8;
pub const PLANE_WIDTH_CELLS: usize = 64;
pub const PLANE_HEIGHT_CELLS: usize = 32;
pub const VISIBLE_WIDTH_CELLS: usize = 40;
pub const VISIBLE_HEIGHT_CELLS: usize = 28;
pub const SPRITE_ENTRY_BYTES: usize = 8;
pub const SPRITE_ENTRY_COUNT: usize = 0x280 / SPRITE_ENTRY_BYTES;

fn chrome_role(pattern: u16, flip_h: bool, flip_v: bool) -> Option<&'static str> {
    match (pattern, flip_h, flip_v) {
        (0x6E9, false, false) => Some("corner_top_left"),
        (0x6EA, false, false) => Some("edge_top"),
        (0x6E9, true, false) => Some("corner_top_right"),
        (0x6F3, false, false) => Some("edge_left"),
        (0x680, false, false) => Some("fill"),
        (0x6F3, true, false) => Some("edge_right"),
        (0x6E9, false, true) => Some("corner_bottom_left"),
        (0x6EA, false, true) => Some("edge_bottom"),
        (0x6E9, true, true) => Some("corner_bottom_right"),
        (0x6F4, false, false) => Some("status_separator_top"),
        (0x6F5, false, false) => Some("status_separator"),
        (0x6F4, false, true) => Some("status_separator_bottom"),
        _ => None,
    }
}

fn is_top_edge(role: Option<&str>) -> bool {
    matches!(role, Some("edge_top" | "status_separator_top"))
}

fn is_bottom_edge(role: Option<&str>) -> bool {
    matches!(role, Some("edge_bottom" | "status_separator_bottom"))
}

/// Decode one VDP pattern-name word.
#[must_use]
pub fn decode_pattern_word(word: u16) -> Value {
    let pattern = word & 0x07FF;
    json!({
        "word": format!("0x{word:04X}"),
        "pattern": pattern,
        "pattern_hex": format!("0x{pattern:03X}"),
        "palette_line": (word >> 13) & 0x03,
        "priority": (word & 0x8000) != 0,
        "flip_h": (word & 0x0800) != 0,
        "flip_v": (word & 0x1000) != 0,
    })
}

fn word_matrix(raw: &[u8]) -> Result<Vec<Vec<u16>>, LayoutDecodeError> {
    if raw.len() != 0x1000 {
        return Err(LayoutDecodeError(format!(
            "plane buffer is {} bytes, expected 4096",
            raw.len()
        )));
    }
    let words: Vec<u16> = raw
        .as_chunks::<2>()
        .0
        .iter()
        .copied()
        .map(u16::from_be_bytes)
        .collect();
    if words.len() != PLANE_WIDTH_CELLS * PLANE_HEIGHT_CELLS {
        return Err(LayoutDecodeError(
            "plane buffer does not contain a 64x32 word grid".to_owned(),
        ));
    }
    Ok(words
        .as_chunks::<PLANE_WIDTH_CELLS>()
        .0
        .iter()
        .map(|row| row.to_vec())
        .collect())
}

fn role(word: u16) -> Option<&'static str> {
    chrome_role(word & 0x07FF, (word & 0x0800) != 0, (word & 0x1000) != 0)
}

fn cell(word: u16, x: usize, y: usize) -> Value {
    let mut obj = decode_pattern_word(word);
    let map = obj.as_object_mut().expect("pattern word is object");
    map.insert("cell_x".to_owned(), json!(x));
    map.insert("cell_y".to_owned(), json!(y));
    obj
}

fn window_glyph(word: u16) -> Option<char> {
    let pattern = word & 0x07FF;
    let code = pattern.checked_sub(0x680)?;
    window_char(u8::try_from(code).ok()?)
}

fn rectangle_kind(x: usize, y: usize, width: usize, height: usize) -> &'static str {
    match (x, y, width, height) {
        (2, 1, 12, 3) => "enemy_name_window",
        (3, 5, 8, 7) => "command_window",
        (2, 21, 36, 6) => "status_strip",
        (10, 16, 20, 5) => "victory_window",
        _ => "window",
    }
}

fn edge_matches(roles: &[Vec<Option<&str>>], x: usize, y: usize, x2: usize, y2: usize) -> bool {
    if roles[y][x] != Some("corner_top_left") || roles[y][x2] != Some("corner_top_right") {
        return false;
    }
    if roles[y2][x] != Some("corner_bottom_left") || roles[y2][x2] != Some("corner_bottom_right") {
        return false;
    }
    if ((x + 1)..x2).any(|xx| !is_top_edge(roles[y][xx])) {
        return false;
    }
    if ((x + 1)..x2).any(|xx| !is_bottom_edge(roles[y2][xx])) {
        return false;
    }
    if ((y + 1)..y2).any(|yy| roles[yy][x] != Some("edge_left")) {
        return false;
    }
    if ((y + 1)..y2).any(|yy| roles[yy][x2] != Some("edge_right")) {
        return false;
    }
    true
}

fn find_rectangles(words: &[Vec<u16>]) -> Vec<Value> {
    let roles: Vec<Vec<Option<&str>>> = words[..VISIBLE_HEIGHT_CELLS]
        .iter()
        .map(|row| {
            row[..VISIBLE_WIDTH_CELLS]
                .iter()
                .map(|&w| role(w))
                .collect()
        })
        .collect();
    let mut rectangles: Vec<(usize, usize, Value)> = Vec::new();
    let mut seen: BTreeSet<(usize, usize, usize, usize)> = BTreeSet::new();
    for y in 0..(VISIBLE_HEIGHT_CELLS - 2) {
        for x in 0..(VISIBLE_WIDTH_CELLS - 2) {
            if roles[y][x] != Some("corner_top_left") {
                continue;
            }
            for y2 in (y + 2)..VISIBLE_HEIGHT_CELLS {
                for x2 in (x + 2)..VISIBLE_WIDTH_CELLS {
                    if !edge_matches(&roles, x, y, x2, y2) {
                        continue;
                    }
                    if !seen.insert((x, y, x2, y2)) {
                        continue;
                    }
                    let width = x2 - x + 1;
                    let height = y2 - y + 1;
                    rectangles.push((
                        y,
                        x,
                        json!({
                            "kind": rectangle_kind(x, y, width, height),
                            "x_cell": x,
                            "y_cell": y,
                            "width_cells": width,
                            "height_cells": height,
                            "pixel_rect": {
                                "x": x * CELL_PIXELS,
                                "y": y * CELL_PIXELS,
                                "width": width * CELL_PIXELS,
                                "height": height * CELL_PIXELS,
                            },
                            "interior": {
                                "x_cell": x + 1,
                                "y_cell": y + 1,
                                "width_cells": width - 2,
                                "height_cells": height - 2,
                            },
                        }),
                    ));
                }
            }
        }
    }
    rectangles.sort_by_key(|(y, x, _)| (*y, *x));
    rectangles.into_iter().map(|(_, _, v)| v).collect()
}

fn find_text_runs_in_row(
    words: &[Vec<u16>],
    y: usize,
    glyph_x: &[usize],
    window_index: Option<usize>,
    window_kind: &str,
) -> Vec<Value> {
    let mut groups: Vec<Vec<usize>> = Vec::new();
    for &x in glyph_x {
        if let Some(last) = groups.last_mut()
            && x - *last.last().expect("non-empty group") <= 2
        {
            last.push(x);
        } else {
            groups.push(vec![x]);
        }
    }
    let mut out = Vec::new();
    for group in groups {
        let start = group[0];
        let end = *group.last().expect("non-empty group");
        let mut cells = Vec::with_capacity(end - start + 1);
        let mut text = String::with_capacity(end - start + 1);
        for (x, &word) in words[y].iter().enumerate().take(end + 1).skip(start) {
            cells.push(cell(word, x, y));
            if let Some(ch) = window_glyph(word) {
                text.push(ch);
            }
        }
        if text.trim().is_empty() {
            continue;
        }
        out.push(json!({
            "window_index": window_index,
            "window_kind": window_kind,
            "text": text,
            "cell_x": start,
            "cell_y": y,
            "length_cells": end - start + 1,
            "pixel_x": start * CELL_PIXELS,
            "pixel_y": y * CELL_PIXELS,
            "charset": "window",
            "font_vram_base": "0x680",
            "cells": cells,
        }));
    }
    out
}

fn find_text_runs(words: &[Vec<u16>], rectangles: &[Value]) -> Vec<Value> {
    let mut runs = Vec::new();
    for (rect_index, rect) in rectangles.iter().enumerate() {
        let ix = rect["x_cell"].as_u64().expect("x_cell") as usize + 1;
        let iy = rect["y_cell"].as_u64().expect("y_cell") as usize + 1;
        let iw = rect["width_cells"].as_u64().expect("width_cells") as usize - 2;
        let ih = rect["height_cells"].as_u64().expect("height_cells") as usize - 2;
        let kind = rect["kind"].as_str().expect("kind");
        for y in iy..(iy + ih) {
            let glyph_x: Vec<usize> = (ix..(ix + iw))
                .filter(|&x| matches!(window_glyph(words[y][x]), Some(ch) if ch != ' '))
                .collect();
            if glyph_x.is_empty() {
                continue;
            }
            runs.extend(find_text_runs_in_row(
                words,
                y,
                &glyph_x,
                Some(rect_index),
                kind,
            ));
        }
    }
    sort_runs(&mut runs);
    runs
}

fn occupied_text_cells(runs: &[Value]) -> BTreeSet<(usize, usize)> {
    let mut set = BTreeSet::new();
    for run in runs {
        if let Some(cells) = run.get("cells").and_then(Value::as_array) {
            for cell in cells {
                let x = cell["cell_x"].as_u64().expect("cell_x") as usize;
                let y = cell["cell_y"].as_u64().expect("cell_y") as usize;
                set.insert((x, y));
            }
        }
    }
    set
}

fn find_unframed_text_runs(words: &[Vec<u16>], existing: &[Value]) -> Vec<Value> {
    let occupied = occupied_text_cells(existing);
    let mut runs = Vec::new();
    for y in 0..VISIBLE_HEIGHT_CELLS {
        let glyph_x: Vec<usize> = (0..VISIBLE_WIDTH_CELLS)
            .filter(|&x| {
                !occupied.contains(&(x, y))
                    && matches!(window_glyph(words[y][x]), Some(ch) if ch != ' ')
            })
            .collect();
        if glyph_x.is_empty() {
            continue;
        }
        runs.extend(find_text_runs_in_row(
            words,
            y,
            &glyph_x,
            None,
            "vdp_window_plane",
        ));
    }
    sort_runs(&mut runs);
    runs
}

fn sort_runs(runs: &mut [Value]) {
    runs.sort_by_key(|run| {
        (
            run["cell_y"].as_u64().unwrap_or(0),
            run["cell_x"].as_u64().unwrap_or(0),
        )
    });
}

fn window_chrome_cells(
    words: &[Vec<u16>],
    rectangles: &[Value],
    text_runs: &[Value],
) -> (BTreeSet<(usize, usize)>, Vec<Value>) {
    let text_cells = occupied_text_cells(text_runs);
    let mut chrome_cells = BTreeSet::new();
    let mut special = Vec::new();
    for (rect_index, rect) in rectangles.iter().enumerate() {
        let x0 = rect["x_cell"].as_u64().expect("x_cell") as usize;
        let y0 = rect["y_cell"].as_u64().expect("y_cell") as usize;
        let x1 = x0 + rect["width_cells"].as_u64().expect("width_cells") as usize;
        let y1 = y0 + rect["height_cells"].as_u64().expect("height_cells") as usize;
        for (y, row) in words.iter().enumerate().take(y1).skip(y0) {
            for (x, &word) in row.iter().enumerate().take(x1).skip(x0) {
                let Some(cell_role) = role(word) else {
                    continue;
                };
                let border = x == x0 || x == x1 - 1 || y == y0 || y == y1 - 1;
                if !border && text_cells.contains(&(x, y)) {
                    continue;
                }
                if border || cell_role == "fill" || cell_role.starts_with("status_separator") {
                    chrome_cells.insert((x, y));
                }
                if cell_role.starts_with("status_separator") {
                    let mut obj = cell(word, x, y);
                    let map = obj.as_object_mut().expect("cell is object");
                    map.insert("window_index".to_owned(), json!(rect_index));
                    map.insert("role".to_owned(), json!(cell_role));
                    special.push(obj);
                }
            }
        }
    }
    (chrome_cells, special)
}

fn tile_runs(words: &[Vec<u16>], excluded: &BTreeSet<(usize, usize)>) -> Vec<Value> {
    let mut runs = Vec::new();
    for (y, row) in words.iter().enumerate().take(VISIBLE_HEIGHT_CELLS) {
        let mut x = 0;
        while x < VISIBLE_WIDTH_CELLS {
            if row[x] == 0 || excluded.contains(&(x, y)) {
                x += 1;
                continue;
            }
            let word = row[x];
            let mut end = x + 1;
            while end < VISIBLE_WIDTH_CELLS && row[end] == word && !excluded.contains(&(end, y)) {
                end += 1;
            }
            let mut obj = decode_pattern_word(word);
            let map = obj.as_object_mut().expect("pattern word is object");
            map.insert("cell_x".to_owned(), json!(x));
            map.insert("cell_y".to_owned(), json!(y));
            map.insert("length_cells".to_owned(), json!(end - x));
            map.insert("pixel_x".to_owned(), json!(x * CELL_PIXELS));
            map.insert("pixel_y".to_owned(), json!(y * CELL_PIXELS));
            runs.push(obj);
            x = end;
        }
    }
    runs
}

/// Decode one 64x32 VDP name-table plane buffer.
pub fn decode_plane(
    raw: &[u8],
    name: &str,
    allow_unframed_text: bool,
    buffer_address: Option<&str>,
    source_region: Option<&str>,
) -> Result<Value, LayoutDecodeError> {
    let words = word_matrix(raw)?;
    let rectangles = find_rectangles(&words);
    let mut text_runs = find_text_runs(&words, &rectangles);
    if allow_unframed_text {
        let unframed = find_unframed_text_runs(&words, &text_runs);
        text_runs.extend(unframed);
        sort_runs(&mut text_runs);
    }
    let (chrome_cells, special_cells) = window_chrome_cells(&words, &rectangles, &text_runs);
    let text_cells = occupied_text_cells(&text_runs);
    let excluded: BTreeSet<(usize, usize)> = chrome_cells.union(&text_cells).copied().collect();
    let tile_runs = tile_runs(&words, &excluded);

    let mut role_counts: BTreeMap<&str, usize> = BTreeMap::new();
    let mut visible_nonzero_cells = 0usize;
    let mut omitted_zero_cells = 0usize;
    let mut visible_words = Vec::with_capacity(VISIBLE_HEIGHT_CELLS);

    for row in &words[..VISIBLE_HEIGHT_CELLS] {
        let mut row_hex = Vec::with_capacity(VISIBLE_WIDTH_CELLS);
        for &word in &row[..VISIBLE_WIDTH_CELLS] {
            row_hex.push(format!("0x{word:04X}"));
            if word != 0 {
                visible_nonzero_cells += 1;
            } else {
                omitted_zero_cells += 1;
            }
            if let Some(cell_role) = role(word) {
                *role_counts.entry(cell_role).or_insert(0) += 1;
            }
        }
        visible_words.push(row_hex);
    }

    let resolved_address = buffer_address.unwrap_or(if name == "plane_a" {
        "0xFFFF8000"
    } else {
        "0xFFFF9000"
    });

    let mut decoded = Map::new();
    decoded.insert("name".to_owned(), json!(name));
    decoded.insert("buffer_address".to_owned(), json!(resolved_address));
    decoded.insert(
        "grid".to_owned(),
        json!({
            "width_cells": PLANE_WIDTH_CELLS,
            "height_cells": PLANE_HEIGHT_CELLS,
            "row_stride_bytes": 0x80,
            "visible_width_cells": VISIBLE_WIDTH_CELLS,
            "visible_height_cells": VISIBLE_HEIGHT_CELLS,
            "cell_pixels": CELL_PIXELS,
        }),
    );
    decoded.insert("visible_words".to_owned(), json!(visible_words));
    decoded.insert("chrome_role_counts".to_owned(), json!(role_counts));
    decoded.insert("chrome_rectangles".to_owned(), json!(rectangles));
    decoded.insert("chrome_special_cells".to_owned(), json!(special_cells));
    decoded.insert("text_runs".to_owned(), json!(text_runs));
    decoded.insert("tile_runs".to_owned(), json!(tile_runs));
    decoded.insert(
        "visible_nonzero_cells".to_owned(),
        json!(visible_nonzero_cells),
    );
    decoded.insert("omitted_zero_cells".to_owned(), json!(omitted_zero_cells));
    if let Some(source) = source_region {
        decoded.insert("source_region".to_owned(), json!(source));
    }
    if allow_unframed_text {
        decoded.insert(
            "text_scan".to_owned(),
            json!("framed_and_unframed_window_charset_runs"),
        );
    }
    Ok(Value::Object(decoded))
}

/// Decode the 80-entry Genesis Sprite Attribute Table.
pub fn decode_sprites(raw: &[u8]) -> Result<Value, LayoutDecodeError> {
    if raw.len() != SPRITE_ENTRY_COUNT * SPRITE_ENTRY_BYTES {
        return Err(LayoutDecodeError(
            "sprite table is not 80 eight-byte entries".to_owned(),
        ));
    }
    let mut entries = Vec::new();
    let mut visible_entry_count = 0usize;
    for (index, chunk) in raw.as_chunks::<SPRITE_ENTRY_BYTES>().0.iter().enumerate() {
        let y = u16::from_be_bytes([chunk[0], chunk[1]]);
        let size_link = u16::from_be_bytes([chunk[2], chunk[3]]);
        let attr = u16::from_be_bytes([chunk[4], chunk[5]]);
        let x = u16::from_be_bytes([chunk[6], chunk[7]]);
        if y == 0 && size_link == 0 && attr == 0 && x == 0 {
            continue;
        }
        let width = ((size_link >> 10) & 0x03) as usize + 1;
        let height = ((size_link >> 8) & 0x03) as usize + 1;
        let visible = y != 0;
        if visible {
            visible_entry_count += 1;
        }
        let mut obj = decode_pattern_word(attr);
        let map = obj.as_object_mut().expect("pattern word is object");
        map.insert("index".to_owned(), json!(index));
        map.insert("raw".to_owned(), json!(encode_hex_upper(chunk)));
        map.insert("stored_x".to_owned(), json!(x));
        map.insert("stored_y".to_owned(), json!(y));
        map.insert("screen_x".to_owned(), json!(i32::from(x) - 128));
        map.insert("screen_y".to_owned(), json!(i32::from(y) - 128));
        map.insert("hidden".to_owned(), json!(y == 0));
        map.insert("visible".to_owned(), json!(visible));
        map.insert(
            "size_cells".to_owned(),
            json!({"width": width, "height": height}),
        );
        map.insert(
            "size_pixels".to_owned(),
            json!({"width": width * CELL_PIXELS, "height": height * CELL_PIXELS}),
        );
        map.insert("link".to_owned(), json!(size_link & 0x7F));
        entries.push(obj);
    }

    Ok(json!({
        "buffer_address": "0xFFFFFC00",
        "entry_bytes": SPRITE_ENTRY_BYTES,
        "entry_capacity": SPRITE_ENTRY_COUNT,
        "coordinate_system": {
            "origin": "visible_screen_top_left",
            "screen_x": "SAT_x - 128",
            "screen_y": "SAT_y - 128",
            "note": "Y=0 is the Genesis hidden-sprite sentinel; retained with hidden=true.",
        },
        "entries": entries,
        "visible_entry_count": visible_entry_count,
    }))
}

/// Decode the 64-word Genesis CRAM table.
#[must_use]
pub fn decode_cram(raw: &[u8]) -> Value {
    let words: Vec<u16> = raw
        .as_chunks::<2>()
        .0
        .iter()
        .copied()
        .map(u16::from_be_bytes)
        .collect();
    let lines: Vec<Value> = (0..4)
        .map(|line| {
            let line_words: Vec<String> = words[line * 16..(line + 1) * 16]
                .iter()
                .map(|w| format!("0x{w:04X}"))
                .collect();
            json!({
                "line": line,
                "words": line_words,
            })
        })
        .collect();
    json!({
        "buffer_address": "0xFFFFFB00",
        "word_count": words.len(),
        "format": "Genesis CRAM words, preserved big-endian; four 16-color lines",
        "lines": lines,
    })
}
