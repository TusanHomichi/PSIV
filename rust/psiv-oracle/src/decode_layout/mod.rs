//! Decode retail battle/title layout state captured by `psiv_oracle`.
//!
//! Ported from the retired Python `decode_layout` module, split into:
//! - `plane`: VDP pattern planes, window chrome, text runs, tile runs, sprites, CRAM
//! - `title`: retail title placement, palette, and menu summary contract

mod plane;
mod title;

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use serde_json::{Map, Value, json};

use crate::scroll_state::{ScrollDecodeError, decode_hex, decode_scroll_state};
use crate::text_decode::window_char;

pub use plane::{
    CELL_PIXELS, PLANE_HEIGHT_CELLS, PLANE_WIDTH_CELLS, SPRITE_ENTRY_BYTES, SPRITE_ENTRY_COUNT,
    VISIBLE_HEIGHT_CELLS, VISIBLE_WIDTH_CELLS, decode_cram, decode_pattern_word, decode_plane,
    decode_sprites,
};
pub use title::{TITLE_ELEMENTS, TitleElementSpec, decode_title_summary};

const USAGE: &str = "\
usage:
  psiv-oracle decode-layout <STATE> --output PATH [--label LABEL] [--expect-text TEXT]... [--title] [--grand-cross N]

options:
  -o, --output PATH      output layout JSON path (required)
  --label LABEL          capture label stored in the layout
  --expect-text TEXT     require this decoded battle string; repeat for the frame self-check
  --title                add the retail title placement, palette, and menu contract
  --grand-cross N        record the retail grand_cross variant used by placement math (default: 0)
  -h, --help             show this help text";

/// Error returned when a state file cannot be decoded as the expected retail layout.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LayoutDecodeError(pub String);

impl fmt::Display for LayoutDecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for LayoutDecodeError {}

impl From<ScrollDecodeError> for LayoutDecodeError {
    fn from(err: ScrollDecodeError) -> Self {
        Self(err.0)
    }
}

fn read_state(path: &Path) -> Result<Value, LayoutDecodeError> {
    let text = fs::read_to_string(path)
        .map_err(|exc| LayoutDecodeError(format!("cannot read state {}: {exc}", path.display())))?;
    let state: Value = serde_json::from_str(&text)
        .map_err(|exc| LayoutDecodeError(format!("cannot read state {}: {exc}", path.display())))?;
    if state.get("kind").and_then(Value::as_str) != Some("psiv_oracle_state") {
        return Err(LayoutDecodeError(format!(
            "{}: not a psiv_oracle_state document",
            path.display()
        )));
    }
    if state.get("format_version").and_then(Value::as_i64) != Some(1) {
        return Err(LayoutDecodeError(format!(
            "{}: unsupported state format",
            path.display()
        )));
    }
    Ok(state)
}

fn region_bytes(
    state: &Value,
    name: &str,
    expected_size: usize,
) -> Result<Vec<u8>, LayoutDecodeError> {
    let region = state
        .get("regions")
        .and_then(|r| r.get(name))
        .and_then(Value::as_object)
        .ok_or_else(|| LayoutDecodeError(format!("state region '{name}' is malformed")))?;
    let bytes_hex = region
        .get("bytes_hex")
        .and_then(Value::as_str)
        .ok_or_else(|| LayoutDecodeError(format!("state region '{name}' is malformed")))?;
    let raw = decode_hex(bytes_hex)
        .ok_or_else(|| LayoutDecodeError(format!("state region '{name}' is malformed")))?;
    let declared_size = region.get("size_bytes").and_then(Value::as_u64);
    if raw.len() != expected_size || declared_size != Some(expected_size as u64) {
        return Err(LayoutDecodeError(format!(
            "state region '{name}' is {} bytes, expected {expected_size}",
            raw.len()
        )));
    }
    Ok(raw)
}

type OptionalRegion<'a> = (String, Vec<u8>, &'a Map<String, Value>);

fn optional_region<'a>(
    state: &'a Value,
    names: &[&str],
    expected_size: usize,
) -> Result<Option<OptionalRegion<'a>>, LayoutDecodeError> {
    let Some(regions) = state.get("regions").and_then(Value::as_object) else {
        return Ok(None);
    };
    for &name in names {
        let Some(region_val) = regions.get(name) else {
            continue;
        };
        let region = region_val
            .as_object()
            .ok_or_else(|| LayoutDecodeError(format!("state region '{name}' is malformed")))?;
        let bytes_hex = region
            .get("bytes_hex")
            .and_then(Value::as_str)
            .ok_or_else(|| LayoutDecodeError(format!("state region '{name}' is malformed")))?;
        let raw = decode_hex(bytes_hex)
            .ok_or_else(|| LayoutDecodeError(format!("state region '{name}' is malformed")))?;
        let declared_size = region.get("size_bytes").and_then(Value::as_u64);
        if raw.len() != expected_size || declared_size != Some(expected_size as u64) {
            return Err(LayoutDecodeError(format!(
                "state region '{name}' is {} bytes, expected {expected_size}",
                raw.len()
            )));
        }
        return Ok(Some((name.to_owned(), raw, region)));
    }
    Ok(None)
}

fn self_check(layout: &Value, expected_texts: &[String]) -> Result<Value, LayoutDecodeError> {
    let planes = layout
        .get("planes")
        .and_then(Value::as_object)
        .ok_or_else(|| LayoutDecodeError("layout missing planes".to_owned()))?;

    let is_28x40 = |name: &str| -> bool {
        planes
            .get(name)
            .and_then(|p| p.get("visible_words"))
            .and_then(Value::as_array)
            .is_some_and(|rows| {
                rows.len() == VISIBLE_HEIGHT_CELLS
                    && rows.iter().all(|row| {
                        row.as_array()
                            .is_some_and(|r| r.len() == VISIBLE_WIDTH_CELLS)
                    })
            })
    };

    let mut text_runs: Vec<&Value> = Vec::new();
    for plane in planes.values() {
        if let Some(runs) = plane.get("text_runs").and_then(Value::as_array) {
            text_runs.extend(runs);
        }
    }

    let decoded: Vec<String> = text_runs
        .iter()
        .filter_map(|run| run.get("text").and_then(Value::as_str).map(str::to_owned))
        .collect();
    let missing: Vec<&String> = expected_texts
        .iter()
        .filter(|expected| !decoded.iter().any(|d| d == *expected))
        .collect();

    let glyphs_valid = text_runs.iter().all(|run| {
        run.get("cells")
            .and_then(Value::as_array)
            .is_some_and(|cells| {
                cells.iter().all(|cell| {
                    let Some(pattern) = cell.get("pattern").and_then(Value::as_u64) else {
                        return false;
                    };
                    let Some(code) = pattern.checked_sub(0x680) else {
                        return false;
                    };
                    u8::try_from(code).ok().and_then(window_char).is_some()
                })
            })
    });

    let plane_a_ok = is_28x40("plane_a");
    let plane_b_ok = is_28x40("plane_b");
    let expected_ok = missing.is_empty();

    if !(plane_a_ok && plane_b_ok && glyphs_valid && expected_ok) {
        let mut failed = Vec::new();
        if !plane_a_ok {
            failed.push("plane_a_visible_matrix");
        }
        if !plane_b_ok {
            failed.push("plane_b_visible_matrix");
        }
        if !glyphs_valid {
            failed.push("text_glyphs_have_window_charset_codes");
        }
        if !expected_ok {
            failed.push("expected_texts_present");
        }
        let suffix = if missing.is_empty() {
            String::new()
        } else {
            format!("; missing={missing:?}")
        };
        return Err(LayoutDecodeError(format!(
            "layout self-check failed: {}{suffix}",
            failed.join(", ")
        )));
    }

    Ok(json!({
        "passed": true,
        "checks": {
            "plane_a_visible_matrix": plane_a_ok,
            "plane_b_visible_matrix": plane_b_ok,
            "text_glyphs_have_window_charset_codes": glyphs_valid,
            "expected_texts_present": expected_ok,
        },
        "expected_texts": expected_texts,
        "decoded_text_runs": decoded,
    }))
}

/// Decode a state dump JSON file into the full battle or title layout JSON.
pub fn decode_layout(
    state_path: &Path,
    expected_texts: &[String],
    label: Option<&str>,
    title: bool,
    grand_cross: i64,
) -> Result<Value, LayoutDecodeError> {
    let state = read_state(state_path)?;
    let plane_a = decode_plane(
        &region_bytes(&state, "plane_a", 0x1000)?,
        "plane_a",
        false,
        None,
        None,
    )?;
    let plane_b = decode_plane(
        &region_bytes(&state, "plane_b", 0x1000)?,
        "plane_b",
        false,
        None,
        None,
    )?;
    let mut planes = Map::new();
    planes.insert("plane_a".to_owned(), plane_a.clone());
    planes.insert("plane_b".to_owned(), plane_b.clone());

    let window_region = optional_region(
        &state,
        &["window_plane", "vdp_window_plane", "vdp_window", "window"],
        0x1000,
    )?;
    let mut window_metadata = Map::new();
    window_metadata.insert("present".to_owned(), Value::Bool(window_region.is_some()));
    window_metadata.insert("name_table".to_owned(), json!("VDP Window plane"));
    window_metadata.insert("expected_size_bytes".to_owned(), json!(0x1000));
    window_metadata.insert(
        "expected_grid".to_owned(),
        json!("64x32 pattern-name words"),
    );

    if let Some((region_name, raw, region)) = window_region {
        let addr = region
            .get("address")
            .and_then(Value::as_str)
            .unwrap_or("0x0000F000");
        let decoded_window =
            decode_plane(&raw, "window_plane", true, Some(addr), Some(&region_name))?;
        planes.insert("window_plane".to_owned(), decoded_window);
        window_metadata.insert("source_region".to_owned(), json!(region_name));
        window_metadata.insert("address".to_owned(), json!(addr));
    }

    let frame = state.get("frame").and_then(Value::as_i64).unwrap_or(0);
    let capture_label = label.map(str::to_owned).unwrap_or_else(|| {
        state_path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default()
    });
    let sprites = decode_sprites(&region_bytes(&state, "sprite_table", 0x280)?)?;
    let cram = decode_cram(&region_bytes(&state, "cram", 0x80)?);
    let scroll = decode_scroll_state(&state, grand_cross)?;

    let mut layout = Map::new();
    layout.insert("format_version".to_owned(), json!(1));
    layout.insert(
        "kind".to_owned(),
        json!(if title {
            "psiv_title_layout"
        } else {
            "psiv_battle_layout"
        }),
    );
    layout.insert(
        "capture".to_owned(),
        json!({
            "label": capture_label,
            "frame": state.get("frame").cloned().unwrap_or(Value::Null),
            "state_path": state_path.to_string_lossy(),
            "state_format": state.get("format_version").cloned().unwrap_or(Value::Null),
        }),
    );
    layout.insert(
        "screen".to_owned(),
        json!({
            "width_pixels": 320,
            "height_pixels": 224,
            "visible_width_cells": VISIBLE_WIDTH_CELLS,
            "visible_height_cells": VISIBLE_HEIGHT_CELLS,
            "plane_width_cells": PLANE_WIDTH_CELLS,
            "plane_height_cells": PLANE_HEIGHT_CELLS,
            "cell_pixels": CELL_PIXELS,
        }),
    );
    layout.insert(
        "pattern_name_word".to_owned(),
        json!({
            "bits": "priority bit 15; palette line bits 14-13; vflip bit 12; hflip bit 11; pattern bits 10-0",
            "word_byte_order": "big-endian in the state JSON",
        }),
    );
    layout.insert("planes".to_owned(), Value::Object(planes));
    layout.insert("window_plane".to_owned(), Value::Object(window_metadata));
    layout.insert("sprites".to_owned(), sprites);
    layout.insert("cram".to_owned(), cram.clone());
    layout.insert("scroll".to_owned(), scroll);

    if title {
        layout.insert(
            "title".to_owned(),
            decode_title_summary(&plane_a, &plane_b, &cram, frame),
        );
    }

    let mut layout_val = Value::Object(layout);
    let check = self_check(&layout_val, expected_texts)?;
    layout_val
        .as_object_mut()
        .expect("layout is object")
        .insert("self_check".to_owned(), check);
    Ok(layout_val)
}

fn require_value(args: &[String], index: &mut usize, flag: &str) -> Result<String, String> {
    if *index + 1 >= args.len() {
        return Err(format!("missing value for {flag}"));
    }
    *index += 1;
    Ok(args[*index].clone())
}

/// CLI handler for `psiv-oracle decode-layout`.
pub fn run_cli(args: &[String]) -> ExitCode {
    let mut state_path: Option<PathBuf> = None;
    let mut output_path: Option<PathBuf> = None;
    let mut label: Option<String> = None;
    let mut expected_texts: Vec<String> = Vec::new();
    let mut title = false;
    let mut grand_cross: i64 = 0;

    let mut index = 0;
    while index < args.len() {
        let arg = args[index].as_str();
        match arg {
            "-h" | "--help" => {
                println!("{USAGE}");
                return ExitCode::SUCCESS;
            }
            "-o" | "--output" => match require_value(args, &mut index, arg) {
                Ok(val) => output_path = Some(PathBuf::from(val)),
                Err(err) => {
                    eprintln!("psiv-oracle decode-layout: {err}\n{USAGE}");
                    return ExitCode::from(2);
                }
            },
            "--label" => match require_value(args, &mut index, arg) {
                Ok(val) => label = Some(val),
                Err(err) => {
                    eprintln!("psiv-oracle decode-layout: {err}\n{USAGE}");
                    return ExitCode::from(2);
                }
            },
            "--expect-text" => match require_value(args, &mut index, arg) {
                Ok(val) => expected_texts.push(val),
                Err(err) => {
                    eprintln!("psiv-oracle decode-layout: {err}\n{USAGE}");
                    return ExitCode::from(2);
                }
            },
            "--title" => {
                title = true;
            }
            "--grand-cross" => match require_value(args, &mut index, arg) {
                Ok(val) => match val.parse::<i64>() {
                    Ok(parsed) => grand_cross = parsed,
                    Err(_) => {
                        eprintln!(
                            "psiv-oracle decode-layout: invalid --grand-cross integer: {val}\n{USAGE}"
                        );
                        return ExitCode::from(2);
                    }
                },
                Err(err) => {
                    eprintln!("psiv-oracle decode-layout: {err}\n{USAGE}");
                    return ExitCode::from(2);
                }
            },
            other if other.starts_with('-') => {
                eprintln!("psiv-oracle decode-layout: unknown argument: {other}\n{USAGE}");
                return ExitCode::from(2);
            }
            positional => {
                if state_path.is_some() {
                    eprintln!(
                        "psiv-oracle decode-layout: unexpected positional argument: {positional}\n{USAGE}"
                    );
                    return ExitCode::from(2);
                }
                state_path = Some(PathBuf::from(positional));
            }
        }
        index += 1;
    }

    let Some(state_path) = state_path else {
        eprintln!("psiv-oracle decode-layout: missing required state path\n{USAGE}");
        return ExitCode::from(2);
    };
    let Some(output_path) = output_path else {
        eprintln!("psiv-oracle decode-layout: missing required --output\n{USAGE}");
        return ExitCode::from(2);
    };

    let layout = match decode_layout(
        &state_path,
        &expected_texts,
        label.as_deref(),
        title,
        grand_cross,
    ) {
        Ok(layout) => layout,
        Err(err) => {
            eprintln!("psiv-oracle decode-layout: error: {err}");
            return ExitCode::from(2);
        }
    };

    if let Some(parent) = output_path.parent().filter(|p| !p.as_os_str().is_empty())
        && let Err(err) = fs::create_dir_all(parent)
    {
        eprintln!("psiv-oracle decode-layout: error: {err}");
        return ExitCode::from(2);
    }
    let rendered = match serde_json::to_string_pretty(&layout) {
        Ok(mut text) => {
            text.push('\n');
            text
        }
        Err(err) => {
            eprintln!("psiv-oracle decode-layout: error: {err}");
            return ExitCode::from(2);
        }
    };
    if let Err(err) = fs::write(&output_path, rendered) {
        eprintln!("psiv-oracle decode-layout: error: {err}");
        return ExitCode::from(2);
    }
    ExitCode::SUCCESS
}
