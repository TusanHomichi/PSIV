//! Plan a walking route across PSIV maps and emit it as an oracle tape.
//!
//! Ported from the retired Python `route` module. Cell coordinates are `pixel / 16`, matching
//! warp records' `x_byte`/`y_byte` fields.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use serde_json::Value;

use crate::paths::join_rel;

/// Blocking collision types (`docs/RUNTIME_DESIGN.md`): 8 solid, 9 water,
/// `$A` sand, `$B` ice, `$C` shop. Type 1 (map change) does not block.
pub const BLOCKING: &[i64] = &[0x8, 0x9, 0xA, 0xB, 0xC];

/// `(dx, dy, tape letter, facing value)`.
pub const DIRS: &[(i64, i64, char, u8)] = &[
    (0, -1, 'U', 4),
    (0, 1, 'D', 0),
    (-1, 0, 'L', 12),
    (1, 0, 'R', 8),
];

/// Measured cartridge frames per cell step.
pub const FRAMES_PER_CELL: i64 = 8;

/// Collision grid row offset relative to `curr_y_pos / 16`.
pub const GRID_Y_BIAS: i64 = 1;

pub type CellKey = (i64, i64, i64);
pub type RouteStep = (CellKey, char);

const USAGE: &str = "\
usage:
  psiv-oracle route [--pack DIR] --from-map N --from-cell X,Y --to-map N [--out FILE]";

/// Parse an integer in decimal, `0x`/`0X`, `0o`/`0O`, or `0b`/`0B` (like Python `int(s, 0)`).
pub fn parse_int_auto(raw: &str) -> Result<i64, String> {
    let trimmed = raw.trim();
    if let Some(hex) = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
    {
        i64::from_str_radix(hex, 16)
    } else if let Some(oct) = trimmed
        .strip_prefix("0o")
        .or_else(|| trimmed.strip_prefix("0O"))
    {
        i64::from_str_radix(oct, 8)
    } else if let Some(bin) = trimmed
        .strip_prefix("0b")
        .or_else(|| trimmed.strip_prefix("0B"))
    {
        i64::from_str_radix(bin, 2)
    } else {
        trimmed.parse::<i64>()
    }
    .map_err(|_| format!("invalid integer: {raw:?}"))
}

/// Load every `maps/*.json` file under `pack_dir`, keyed by numeric map id.
pub fn load_pack(pack_dir: &Path) -> Result<HashMap<i64, Value>, String> {
    let maps_dir = pack_dir.join("maps");
    let entries =
        fs::read_dir(&maps_dir).map_err(|err| format!("reading {}: {err}", maps_dir.display()))?;
    let mut maps = HashMap::new();
    for entry in entries {
        let path = entry.map_err(|err| err.to_string())?.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let text = fs::read_to_string(&path)
            .map_err(|err| format!("reading {}: {err}", path.display()))?;
        let doc: Value = serde_json::from_str(&text)
            .map_err(|err| format!("parsing {}: {err}", path.display()))?;
        let id = doc
            .get("id")
            .and_then(Value::as_i64)
            .ok_or_else(|| format!("{} missing numeric 'id'", path.display()))?;
        maps.insert(id, doc);
    }
    Ok(maps)
}

/// Whether `(x, y)` in `curr_y_pos / 16` space is walkable on `map`.
#[must_use]
pub fn walkable(map: &Value, x: i64, y: i64) -> bool {
    let Some(c) = map.get("collision") else {
        return false;
    };
    let Some(width) = c.get("width_cells").and_then(Value::as_i64) else {
        return false;
    };
    let Some(height) = c.get("height_cells").and_then(Value::as_i64) else {
        return false;
    };
    let gy = y + GRID_Y_BIAS;
    if x < 0 || x >= width || gy < 0 || gy >= height {
        return false;
    }
    let Some(cell) = c
        .get("rows")
        .and_then(Value::as_array)
        .and_then(|rows| rows.get(gy as usize))
        .and_then(Value::as_array)
        .and_then(|row| row.get(x as usize))
        .and_then(Value::as_i64)
    else {
        return false;
    };
    !BLOCKING.contains(&cell)
}

/// Map every cell inside a warp rect to `(target_map, dest_x, dest_y)`.
#[must_use]
pub fn warps_at(map: &Value) -> HashMap<(i64, i64), CellKey> {
    let mut out = HashMap::new();
    let Some(warps) = map.get("warps").and_then(Value::as_array) else {
        return out;
    };
    for w in warps {
        let (Some(tgt), Some(dx), Some(dy), Some(rect)) = (
            w.get("target")
                .and_then(|t| t.get("id"))
                .and_then(Value::as_i64),
            w.get("destination")
                .and_then(|d| d.get("x_cell"))
                .and_then(Value::as_i64),
            w.get("destination")
                .and_then(|d| d.get("y_cell"))
                .and_then(Value::as_i64),
            w.get("rect"),
        ) else {
            continue;
        };
        let (Some(rx), Some(ry), Some(rw), Some(rh)) = (
            rect.get("x").and_then(Value::as_i64),
            rect.get("y").and_then(Value::as_i64),
            rect.get("width").and_then(Value::as_i64),
            rect.get("height").and_then(Value::as_i64),
        ) else {
            continue;
        };
        for yy in (ry - 1)..(ry - 1 + rh) {
            for xx in rx..(rx + rw) {
                out.entry((xx, yy)).or_insert((tgt, dx, dy));
            }
        }
    }
    out
}

/// Breadth-first route over `(map, x, y, just_warped)`.
///
/// The start cell is entered with `just_warped = true` to model the
/// cartridge's anti-ping-pong placement rule (`GameMode_LoadFieldMap`).
#[must_use]
pub fn plan(
    maps: &HashMap<i64, Value>,
    start: CellKey,
    goal_map: i64,
    blocked: &HashSet<CellKey>,
) -> Option<Vec<RouteStep>> {
    type Node = (i64, i64, i64, bool);
    let start_node: Node = (start.0, start.1, start.2, true);
    let mut seen: HashMap<Node, Option<(Node, char)>> = HashMap::new();
    seen.insert(start_node, None);
    let mut queue = VecDeque::new();
    queue.push_back(start_node);
    let mut goal = None;
    let mut warp_cache: HashMap<i64, HashMap<(i64, i64), CellKey>> = HashMap::new();

    while let Some(cur) = queue.pop_front() {
        let (mid, x, y, just_warped) = cur;
        if mid == goal_map {
            goal = Some(cur);
            break;
        }
        let Some(map) = maps.get(&mid) else {
            continue;
        };
        let wm = warp_cache.entry(mid).or_insert_with(|| warps_at(map));
        if !just_warped && let Some(&(tgt, dx, dy)) = wm.get(&(x, y)) {
            let nxt = (tgt, dx, dy, true);
            if maps.contains_key(&tgt)
                && !seen.contains_key(&nxt)
                && !blocked.contains(&(tgt, dx, dy))
            {
                seen.insert(nxt, Some((cur, '*')));
                queue.push_back(nxt);
            }
            continue;
        }
        for &(ddx, ddy, letter, _) in DIRS {
            let nx = x + ddx;
            let ny = y + ddy;
            if !walkable(map, nx, ny) {
                continue;
            }
            let nxt = (mid, nx, ny, false);
            if blocked.contains(&(mid, nx, ny)) || seen.contains_key(&nxt) {
                continue;
            }
            seen.insert(nxt, Some((cur, letter)));
            queue.push_back(nxt);
        }
    }

    let mut cur = goal?;
    let mut path = Vec::new();
    while let Some(Some((prev, letter))) = seen.get(&cur).copied() {
        path.push(((prev.0, prev.1, prev.2), letter));
        cur = prev;
    }
    path.reverse();
    Some(path)
}

/// Collapse a step list into held-direction tape lines.
#[must_use]
pub fn to_tape(path: &[RouteStep]) -> Vec<String> {
    let mut lines = Vec::new();
    let mut run_letter: Option<char> = None;
    let mut run_len = 0i64;
    let flush = |lines: &mut Vec<String>, run_letter: &mut Option<char>, run_len: &mut i64| {
        if let Some(letter) = *run_letter
            && *run_len > 0
        {
            lines.push(format!("{} {letter}", *run_len * FRAMES_PER_CELL));
        }
        *run_letter = None;
        *run_len = 0;
    };
    for &((mid, _, _), letter) in path {
        if letter == '*' {
            flush(&mut lines, &mut run_letter, &mut run_len);
            lines.push(format!("120 . warp_from_{mid:02X}"));
            continue;
        }
        if run_letter == Some(letter) {
            run_len += 1;
        } else {
            flush(&mut lines, &mut run_letter, &mut run_len);
            run_letter = Some(letter);
            run_len = 1;
        }
    }
    flush(&mut lines, &mut run_letter, &mut run_len);
    lines
}

fn require_value(args: &[String], index: &mut usize, flag: &str) -> Result<String, String> {
    if *index + 1 >= args.len() {
        return Err(format!("missing value for {flag}"));
    }
    *index += 1;
    Ok(args[*index].clone())
}

/// CLI handler for `psiv-oracle route`.
pub fn run_cli(args: &[String]) -> ExitCode {
    let mut pack = PathBuf::from("runtime-pack");
    let mut from_map: Option<i64> = None;
    let mut from_cell: Option<String> = None;
    let mut to_map: Option<i64> = None;
    let mut out: Option<PathBuf> = None;

    let mut i = 0;
    while i < args.len() {
        let flag = args[i].as_str();
        let res = match flag {
            "-h" | "--help" => {
                println!("{USAGE}");
                return ExitCode::SUCCESS;
            }
            "--pack" => require_value(args, &mut i, flag).map(|v| pack = PathBuf::from(v)),
            "--from-map" => require_value(args, &mut i, flag)
                .and_then(|v| parse_int_auto(&v).map(|n| from_map = Some(n))),
            "--from-cell" => require_value(args, &mut i, flag).map(|v| from_cell = Some(v)),
            "--to-map" => require_value(args, &mut i, flag)
                .and_then(|v| parse_int_auto(&v).map(|n| to_map = Some(n))),
            "--out" => require_value(args, &mut i, flag).map(|v| out = Some(PathBuf::from(v))),
            other => Err(format!("unknown argument: {other}")),
        };
        if let Err(err) = res {
            eprintln!("psiv-oracle route: {err}\n{USAGE}");
            return ExitCode::from(2);
        }
        i += 1;
    }

    let (Some(from_map), Some(from_cell), Some(to_map)) = (from_map, from_cell, to_map) else {
        eprintln!("psiv-oracle route: --from-map, --from-cell, and --to-map are required\n{USAGE}");
        return ExitCode::from(2);
    };
    let coords: Result<Vec<i64>, _> = from_cell
        .split(',')
        .map(|s| s.trim().parse::<i64>())
        .collect();
    let Ok(coords) = coords else {
        eprintln!("psiv-oracle route: invalid --from-cell {from_cell:?}");
        return ExitCode::from(2);
    };
    if coords.len() != 2 {
        eprintln!("psiv-oracle route: --from-cell expects x,y");
        return ExitCode::from(2);
    }

    let pack_path = join_rel(&std::env::current_dir().unwrap_or_default(), &pack);
    let maps = match load_pack(&pack_path) {
        Ok(m) => m,
        Err(err) => {
            eprintln!("psiv-oracle route: {err}");
            return ExitCode::FAILURE;
        }
    };
    let Some(path) = plan(
        &maps,
        (from_map, coords[0], coords[1]),
        to_map,
        &HashSet::new(),
    ) else {
        eprintln!("no route from map {from_map:#x} to {to_map:#x}");
        return ExitCode::FAILURE;
    };

    let hops: Vec<&RouteStep> = path.iter().filter(|(_, l)| *l == '*').collect();
    println!(
        "route: {} steps, {} map transitions",
        path.len(),
        hops.len()
    );
    let mut chain = vec![format!("${from_map:02X}")];
    for &((mid, _, _), _) in &hops {
        chain.push(format!("${mid:02X}"));
    }
    println!("  maps traversed: {}", chain.join(" -> "));

    let lines = to_tape(&path);
    let text = if lines.is_empty() {
        "\n".to_owned()
    } else {
        format!("{}\n", lines.join("\n"))
    };
    if let Some(out_path) = out {
        if let Err(err) = fs::write(&out_path, &text) {
            eprintln!("psiv-oracle route: writing {}: {err}", out_path.display());
            return ExitCode::FAILURE;
        }
        let total_frames: i64 = lines
            .iter()
            .filter_map(|l| l.split_whitespace().next()?.parse::<i64>().ok())
            .sum();
        println!(
            "  wrote {} ({} tape lines, {total_frames} frames)",
            out_path.display(),
            lines.len()
        );
    } else {
        println!("{text}");
    }
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn route_bfs_respects_anti_ping_pong_and_collapses_tape() {
        let mut maps = HashMap::new();
        maps.insert(
            1,
            json!({
                "id": 1,
                "collision": {
                    "width_cells": 4,
                    "height_cells": 4,
                    "rows": [
                        [0, 0, 0, 0],
                        [0, 0, 0, 0],
                        [0, 0, 8, 0],
                        [0, 0, 0, 0]
                    ]
                },
                "warps": [{
                    "target": {"id": 2},
                    "destination": {"x_cell": 0, "y_cell": 0},
                    "rect": {"x": 2, "y": 1, "width": 1, "height": 1}
                }]
            }),
        );
        maps.insert(
            2,
            json!({
                "id": 2,
                "collision": {
                    "width_cells": 2,
                    "height_cells": 2,
                    "rows": [[0, 0], [0, 0]]
                },
                "warps": []
            }),
        );
        // Starting on (0,0) walks right twice to (2,0) then warps to map 2.
        let path = plan(&maps, (1, 0, 0), 2, &HashSet::new()).unwrap();
        assert_eq!(
            path,
            vec![((1, 0, 0), 'R'), ((1, 1, 0), 'R'), ((1, 2, 0), '*'),]
        );
        assert_eq!(
            to_tape(&path),
            vec!["16 R".to_owned(), "120 . warp_from_01".to_owned()]
        );
        // Starting on warp cell (2,0) must step off and back because just_warped=true.
        let from_warp = plan(&maps, (1, 2, 0), 2, &HashSet::new()).unwrap();
        assert_ne!(from_warp[0].1, '*');
        assert_eq!(parse_int_auto("0x14").unwrap(), 20);
        assert_eq!(parse_int_auto("20").unwrap(), 20);
    }
}
