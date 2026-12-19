//! The enemy abilities a fixture directory shows running, round by round.

use std::fs;
use std::path::Path;
use std::process::ExitCode;

use serde_json::Value;

use crate::force::read_text_lf;
use crate::host_binary::repo_root;
use crate::paths::join_rel;

/// Repository-relative root of committed battle replay fixtures.
pub const FIXTURES_REL: &str = "rust/psiv-core/src/battle/replay_fixtures";

/// One enemy ability action row extracted from a fixture.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AbilityRow {
    pub fixture: String,
    pub round: i64,
    pub frame: i64,
    pub ability: i64,
    pub actor: i64,
    pub rolls: i64,
    pub kind: String,
    pub status: Vec<(i64, i64, i64)>,
    pub stats: Vec<(i64, String, i64, i64)>,
    pub hp: Vec<(i64, i64, i64)>,
    pub damage: Vec<i64>,
}

/// One row per enemy ability action of one fixture.
pub fn ability_actions(path: &Path) -> Result<Vec<AbilityRow>, String> {
    let text = read_text_lf(path).map_err(|err| err.to_string())?;
    let document: Value =
        serde_json::from_str(&text).map_err(|err| format!("parsing {}: {err}", path.display()))?;
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut rows = Vec::new();
    let Some(rounds) = document.get("rounds").and_then(Value::as_array) else {
        return Ok(rows);
    };
    for round in rounds {
        let round_no = round.get("round").and_then(Value::as_i64).unwrap_or(0);
        let Some(actions) = round.get("actions").and_then(Value::as_array) else {
            continue;
        };
        for action in actions {
            let ability = action.get("ability").and_then(Value::as_i64).unwrap_or(0);
            if ability == 0 {
                continue;
            }
            let effect = action.get("effect");
            let status = effect
                .and_then(|e| e.get("status"))
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|item| {
                            let tuple = item.as_array()?;
                            Some((
                                tuple.first()?.as_i64()?,
                                tuple.get(1)?.as_i64()?,
                                tuple.get(2)?.as_i64()?,
                            ))
                        })
                        .collect()
                })
                .unwrap_or_default();
            let stats = effect
                .and_then(|e| e.get("stats"))
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|item| {
                            let tuple = item.as_array()?;
                            Some((
                                tuple.first()?.as_i64()?,
                                tuple.get(1)?.as_str()?.to_owned(),
                                tuple.get(2)?.as_i64()?,
                                tuple.get(3)?.as_i64()?,
                            ))
                        })
                        .collect()
                })
                .unwrap_or_default();
            let hp = effect
                .and_then(|e| e.get("hp"))
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|item| {
                            let tuple = item.as_array()?;
                            Some((
                                tuple.first()?.as_i64()?,
                                tuple.get(1)?.as_i64()?,
                                tuple.get(2)?.as_i64()?,
                            ))
                        })
                        .collect()
                })
                .unwrap_or_default();
            let damage = action
                .get("targets")
                .and_then(Value::as_array)
                .map(|targets| {
                    targets
                        .iter()
                        .filter_map(|t| {
                            if t.get("damage").is_some_and(|d| !d.is_null()) {
                                t.get("id").and_then(Value::as_i64)
                            } else {
                                None
                            }
                        })
                        .collect()
                })
                .unwrap_or_default();
            rows.push(AbilityRow {
                fixture: stem.clone(),
                round: round_no,
                frame: action
                    .get("start_frame")
                    .and_then(Value::as_i64)
                    .unwrap_or(0),
                ability,
                actor: action.get("actor").and_then(Value::as_i64).unwrap_or(0),
                rolls: action
                    .get("roll_count")
                    .and_then(Value::as_i64)
                    .unwrap_or(0),
                kind: action
                    .get("kind")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                status,
                stats,
                hp,
                damage,
            });
        }
    }
    Ok(rows)
}

/// Short description of what the log shows an action doing.
#[must_use]
pub fn what(row: &AbilityRow) -> String {
    let mut parts = Vec::new();
    for &(who, before, after) in &row.status {
        let gained = after & !before & !0x80;
        if gained != 0 {
            parts.push(format!("fighter {who} status ${before:02X}->${after:02X}"));
        }
    }
    for (who, field, before, after) in &row.stats {
        parts.push(format!("fighter {who} {field} {before}->{after}"));
    }
    if !row.damage.is_empty() {
        let ids: Vec<String> = row.damage.iter().map(i64::to_string).collect();
        parts.push(format!("damage on {}", ids.join(", ")));
    }
    if parts.is_empty() {
        "nothing the log carries moves".to_owned()
    } else {
        parts.join("; ")
    }
}

/// Render markdown table for every fixture JSON directly under `directory`.
pub fn markdown(directory: &Path) -> Result<String, String> {
    let mut out = vec![
        "| fixture | ability | round | frame | actor | rolls | what the log shows |".to_owned(),
        "|---|---|---|---|---|---|---|".to_owned(),
    ];
    let mut files = Vec::new();
    for entry in
        fs::read_dir(directory).map_err(|err| format!("reading {}: {err}", directory.display()))?
    {
        let entry = entry.map_err(|err| format!("reading {}: {err}", directory.display()))?;
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) == Some("json") {
            files.push(path);
        }
    }
    files.sort();
    for path in files {
        let text = read_text_lf(&path).map_err(|err| err.to_string())?;
        let document: Value = serde_json::from_str(&text)
            .map_err(|err| format!("parsing {}: {err}", path.display()))?;
        if document.get("rounds").is_none() {
            continue;
        }
        for row in ability_actions(&path)? {
            out.push(format!(
                "| `{}` | `${:02X}` | {} | f{} | {} | {} | {} |",
                row.fixture,
                row.ability,
                row.round,
                row.frame,
                row.actor,
                row.rolls,
                what(&row)
            ));
        }
    }
    Ok(out.join("\n"))
}

/// CLI entry point for `psiv-oracle sweep observed`.
pub fn run_cli(args: &[String]) -> ExitCode {
    let mut dir = "arc_zelan".to_owned();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                println!(
                    "usage: psiv-oracle sweep observed [--dir DIR]\n\
                     DIR is a subdirectory under {FIXTURES_REL} (default: arc_zelan)"
                );
                return ExitCode::SUCCESS;
            }
            "--dir" => {
                if i + 1 >= args.len() {
                    eprintln!("observed: missing value for --dir");
                    return ExitCode::from(2);
                }
                i += 1;
                dir = args[i].clone();
            }
            other => {
                eprintln!("observed: unknown argument: {other}");
                return ExitCode::from(2);
            }
        }
        i += 1;
    }
    let target = join_rel(&join_rel(&repo_root(), FIXTURES_REL), &dir);
    match markdown(&target) {
        Ok(table) => {
            println!("{table}");
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("observed: {err}");
            ExitCode::from(2)
        }
    }
}
