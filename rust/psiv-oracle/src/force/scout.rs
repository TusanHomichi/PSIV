//! The scout: where the base tape's first battle starts, and what it wrote.
//!
//! Direct port of `oracle/force/scout.py`.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::errors::ForceError;
use super::pack::{FieldLayout, cell_from_row};
use super::runs::{
    GROUPS, OracleRequest, OracleRunner, battle_window, by_frame, read_rows, sha256, sha256_bytes,
};

/// Groups logged by the scout run (adds `pos` for field coordinates).
pub const SCOUT_GROUPS: &str = "core,battle,bhit,enemy,chars,rng,vehicle,bcmd,pos";

/// Cells a selector may need to restore after the formation draw.
pub const SELECTOR_CELLS: &[&str] = &[
    "map_index",
    "c1_x_px",
    "c1_y_px",
    "vehicle_index",
    "mota_battle_bg_index",
];

/// Cached RAM snapshot produced by `--prepare-script`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScriptStateSnapshot {
    pub path: String,
    pub sha256: String,
    pub frame: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub party: Option<serde_json::Value>,
}

/// Persisted `scout.json` facts describing the base tape's encounter seam.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScoutFacts {
    pub base_tape: String,
    pub base_sha256: String,
    pub battle_first: i64,
    pub battle_last: i64,
    pub cells: BTreeMap<String, i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scout_log: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scout_log_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script_state: Option<ScriptStateSnapshot>,
}

/// Run (or reuse cached) scout run with an injectable [`OracleRunner`].
#[expect(
    clippy::too_many_arguments,
    reason = "direct port of oracle/force/scout.py scout()"
)]
pub fn scout_with(
    base_tape: &Path,
    base_text: &str,
    out_dir: &Path,
    cache: &Path,
    ram_map_tsv: &Path,
    refresh: bool,
    dry_run: bool,
    layout: &FieldLayout,
    runner: &dyn OracleRunner,
) -> Result<ScoutFacts, ForceError> {
    let digest = sha256_bytes(base_text.as_bytes());
    let base_tape_str = base_tape.to_string_lossy().into_owned();
    if cache.exists() && !refresh {
        let text = fs::read_to_string(cache)
            .map_err(|err| ForceError(format!("reading scout cache {}: {err}", cache.display())))?;
        let cached: ScoutFacts = serde_json::from_str(&text)
            .map_err(|err| ForceError(format!("parsing scout cache {}: {err}", cache.display())))?;
        if cached.base_tape == base_tape_str && cached.base_sha256 == digest {
            return Ok(cached);
        }
    }
    if dry_run {
        return Err(ForceError(format!(
            "no usable scout data at {}: a dry run cannot start one \
             (the scout is the base tape's own oracle run and it is what says \
             where the encounter fires). Run without --dry-run once.",
            cache.display()
        )));
    }
    let request = OracleRequest {
        tape: base_tape.to_path_buf(),
        out_dir: out_dir.join("scout"),
        stem: "scout".to_owned(),
        patches: Vec::new(),
        groups: SCOUT_GROUPS.to_owned(),
        ram_map: ram_map_tsv.to_path_buf(),
        dump_ram: None,
    };
    let run = runner.run(&request)?;
    if run.status != 0 {
        return Err(ForceError(format!(
            "the scout run failed (exit {}):\n{}",
            run.status,
            run.stderr.trim()
        )));
    }
    let rows = read_rows(&run.log)?;
    let Some((first, last)) = battle_window(&rows) else {
        return Err(ForceError(format!(
            "{} never enters a battle: no Game_Mode_Index $10/$14 frame in its own log",
            base_tape.display()
        )));
    };
    let indexed = by_frame(&rows)?;
    let Some(&row) = indexed.get(&first) else {
        return Err(ForceError(format!("the scout log has no frame {first}")));
    };
    let mut cells = BTreeMap::new();
    for &name in SELECTOR_CELLS {
        cells.insert(name.to_owned(), cell_from_row(row, layout, name)?);
    }
    let facts = ScoutFacts {
        base_tape: base_tape_str,
        base_sha256: digest,
        battle_first: first,
        battle_last: last,
        cells,
        scout_log: Some(run.log.to_string_lossy().into_owned()),
        scout_log_sha256: Some(sha256(&run.log)?),
        script_state: None,
    };
    write_scout_cache(cache, &facts)?;
    Ok(facts)
}

/// Write `scout.json` with deterministic sorted keys and trailing LF.
pub fn write_scout_cache(cache: &Path, facts: &ScoutFacts) -> Result<(), ForceError> {
    if let Some(parent) = cache.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|err| {
            ForceError(format!(
                "creating scout directory {}: {err}",
                parent.display()
            ))
        })?;
    }
    let value = serde_json::to_value(facts)
        .map_err(|err| ForceError(format!("serializing scout cache: {err}")))?;
    let mut text = serde_json::to_string_pretty(&value)
        .map_err(|err| ForceError(format!("serializing scout cache: {err}")))?;
    text.push('\n');
    fs::write(cache, text)
        .map_err(|err| ForceError(format!("writing scout cache {}: {err}", cache.display())))
}

/// Helper to keep `GROUPS` constant aligned with `SCOUT_GROUPS`.
#[must_use]
pub fn default_scout_ram_map(repo_root: &Path) -> PathBuf {
    let _ = GROUPS;
    crate::paths::join_rel(repo_root, super::runs::DEFAULT_RAM_MAP_TSV_REL)
}
