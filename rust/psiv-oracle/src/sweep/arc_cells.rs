//! Augment legacy stock-log captures with party battle attack/defence cells.
//!
//! GELUN changes `atk_pow_battle` (`$26`), while the extractor's legacy party
//! `atk` column is the derived `$24` cell; battle defence is `$2A` rather than
//! derived `$28`. Scripted captures log enemy battle cells directly and need no
//! augmentation (`crate::fixture::observations::EFFECT_FIELDS`).

use std::fs;
use std::path::Path;

use serde_json::{Value, json};

use crate::fixture::{Log, load_ram_map, load_rows};
use crate::force::runs::DEFAULT_RAM_MAP_JSON_REL;
use crate::host_binary::repo_root;
use crate::paths::join_rel;

/// Party slots and CSV column prefixes augmented from legacy stock logs.
pub const MEMBERS: &[(i64, &str)] = &[(1, "alys"), (2, "chaz"), (3, "hahn")];
/// Battle-stat cell suffixes appended to `effect.stats`.
pub const EXTRA: &[&str] = &["atk_bat", "dfs_bat"];

/// Append the battle attack and defence cells to each non-attack ability
/// action in the fixture at `path`. Returns how many cells moved.
pub fn augment(path: &Path, log_path: &Path) -> Result<usize, String> {
    let text =
        fs::read_to_string(path).map_err(|err| format!("reading {}: {err}", path.display()))?;
    let mut document: Value =
        serde_json::from_str(&text).map_err(|err| format!("parsing {}: {err}", path.display()))?;
    let ram_map_path = join_rel(&repo_root(), DEFAULT_RAM_MAP_JSON_REL);
    let ram_map = load_ram_map(&ram_map_path).map_err(|err| err.to_string())?;
    let rows = load_rows(log_path).map_err(|err| err.to_string())?;
    let log = Log::new(rows, ram_map).map_err(|err| err.to_string())?;
    let mut moved = 0usize;

    let rounds = document
        .get_mut("rounds")
        .and_then(Value::as_array_mut)
        .ok_or_else(|| format!("{}: missing 'rounds' array", path.display()))?;
    for round in rounds {
        let Some(actions) = round.get_mut("actions").and_then(Value::as_array_mut) else {
            continue;
        };
        for action in actions {
            if action.get("kind").and_then(Value::as_str) == Some("attack") {
                continue;
            }
            let Some(start) = action.get("start_frame").and_then(Value::as_i64) else {
                continue;
            };
            let Some(end) = action.get("end_frame").and_then(Value::as_i64) else {
                continue;
            };
            let mut appended = Vec::new();
            for &(fighter, prefix) in MEMBERS {
                for &field in EXTRA {
                    let column = format!("{prefix}_{field}");
                    if !log.has(&column) {
                        continue;
                    }
                    let before = log.signed(start, &column).map_err(|err| err.to_string())?;
                    let after = log.signed(end, &column).map_err(|err| err.to_string())?;
                    if before != after {
                        appended.push(json!([fighter, field, before, after]));
                        moved += 1;
                    }
                }
            }
            if !appended.is_empty()
                && let Some(stats) = action
                    .get_mut("effect")
                    .and_then(|e| e.get_mut("stats"))
                    .and_then(Value::as_array_mut)
            {
                stats.extend(appended);
            }
        }
    }

    if let Some(prov) = document
        .get_mut("provenance")
        .and_then(Value::as_object_mut)
    {
        prov.insert("effect_cells_added".to_owned(), json!(EXTRA));
    }
    let mut out = serde_json::to_string(&document)
        .map_err(|err| format!("serializing {}: {err}", path.display()))?;
    out.push('\n');
    fs::write(path, out).map_err(|err| format!("writing {}: {err}", path.display()))?;
    Ok(moved)
}
