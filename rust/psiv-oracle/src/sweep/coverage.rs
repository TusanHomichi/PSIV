//! What the Motavia sweep covered, formatted as the ledger's coverage section.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use serde_json::Value;

use crate::force::read_text_lf;
use crate::host_binary::repo_root;
use crate::paths::join_rel;

/// Repository-relative default sweep record path.
pub const RECORD_REL: &str = "build/lane-evidence/sweep/sweep_motavia.json";
/// Repository-relative default enemy abilities ledger path.
pub const ABILITIES_REL: &str = "docs/battle/ENEMY_ABILITIES.md";
/// Repository-relative default enemies JSON path.
pub const ENEMIES_REL: &str = "runtime-pack/battle/enemies.json";

/// One regular ability row read from `docs/battle/ENEMY_ABILITIES.md`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AbilityStatus {
    pub name: String,
    pub class: String,
    pub status: String,
}

fn parse_regular_row(line: &str) -> Option<(i64, AbilityStatus)> {
    // Pattern: ^\| `\$([0-9A-F]{2})` \((\d+)\) \*\*(\w+)\*\*.*\| ([^|]*)\| ([^|]*)\|$
    let rest = line.strip_prefix("| `$")?;
    let (hex, rest) = rest.split_once("` (")?;
    if hex.len() != 2
        || !hex
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_lowercase())
    {
        return None;
    }
    let ability = i64::from_str_radix(hex, 16).ok()?;
    let (dec, rest) = rest.split_once(") **")?;
    if dec.is_empty() || !dec.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let (name, rest) = rest.split_once("**")?;
    if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        return None;
    }
    let trimmed = rest.strip_suffix('|')?;
    let (before_status, status) = trimmed.rsplit_once("| ")?;
    let (_, class) = before_status.rsplit_once("| ")?;
    Some((
        ability,
        AbilityStatus {
            name: name.to_owned(),
            class: class.trim().to_owned(),
            status: status.trim().to_owned(),
        },
    ))
}

/// `{ability id: AbilityStatus}` from section 2's regular-ability table.
pub fn ability_status(path: &Path) -> Result<BTreeMap<i64, AbilityStatus>, String> {
    let body = read_text_lf(path).map_err(|err| err.to_string())?;
    let start = body
        .find("## 2.")
        .ok_or_else(|| format!("{}: missing '## 2.' heading", path.display()))?;
    let end = body[start..]
        .find("## 3.")
        .map(|off| start + off)
        .ok_or_else(|| format!("{}: missing '## 3.' heading", path.display()))?;
    let mut out = BTreeMap::new();
    for line in body[start..end].lines() {
        if let Some((ability, status)) = parse_regular_row(line) {
            out.insert(ability, status);
        }
    }
    Ok(out)
}

/// `{enemy id: symbol}` from `runtime-pack/battle/enemies.json`.
pub fn enemy_names(path: &Path) -> Result<BTreeMap<i64, String>, String> {
    let text = read_text_lf(path).map_err(|err| err.to_string())?;
    let doc: Value =
        serde_json::from_str(&text).map_err(|err| format!("parsing {}: {err}", path.display()))?;
    let enemies = doc
        .get("enemies")
        .and_then(Value::as_array)
        .ok_or_else(|| format!("{}: missing 'enemies' array", path.display()))?;
    let mut out = BTreeMap::new();
    for record in enemies {
        let id = record
            .get("id")
            .and_then(Value::as_i64)
            .ok_or_else(|| format!("{}: enemy missing id", path.display()))?;
        let symbol = record
            .get("symbol")
            .and_then(Value::as_str)
            .ok_or_else(|| format!("{}: enemy {id} missing symbol", path.display()))?;
        out.insert(id, symbol.to_owned());
    }
    Ok(out)
}

/// Captured formation records from a sweep record document.
#[must_use]
pub fn captured(record: &Value) -> Vec<&Value> {
    record
        .get("formations")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter(|e| e.get("status").and_then(Value::as_str) == Some("captured"))
                .collect()
        })
        .unwrap_or_default()
}

/// Render the coverage section as Markdown.
#[must_use]
pub fn coverage(
    record: &Value,
    status: &BTreeMap<i64, AbilityStatus>,
    names: &BTreeMap<i64, String>,
) -> String {
    let ok = captured(record);
    let failed: Vec<&Value> = record
        .get("formations")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter(|e| e.get("status").and_then(Value::as_str) != Some("captured"))
                .collect()
        })
        .unwrap_or_default();
    let total_formations = record
        .get("summary")
        .and_then(|s| s.get("formations"))
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let truncated_count = ok
        .iter()
        .filter(|e| e.get("truncated").and_then(Value::as_bool) == Some(true))
        .count();
    let rounds_sum: i64 = ok
        .iter()
        .map(|e| e.get("rounds").and_then(Value::as_i64).unwrap_or(0))
        .sum();

    let mut lines = vec![
        "## 3. Coverage".to_owned(),
        String::new(),
        "| | |".to_owned(),
        "|---|---|".to_owned(),
        format!("| formations in the list | {total_formations} |"),
        format!("| captured, with a fixture | {} |", ok.len()),
        format!("| failed (recorded, not fatal) | {} |", failed.len()),
        format!("| captures that hit the round cap | {truncated_count} |"),
        format!(
            "| captures that ended in battle | {} |",
            ok.len().saturating_sub(truncated_count)
        ),
        format!("| rounds captured | {rounds_sum} |"),
        String::new(),
    ];

    if !failed.is_empty() {
        lines.extend([
            "### Failures".to_owned(),
            String::new(),
            "| formation | stage | error |".to_owned(),
            "|---|---|---|".to_owned(),
        ]);
        for entry in failed {
            let hex = entry.get("hex").and_then(Value::as_str).unwrap_or("?");
            let stage = entry.get("stage").and_then(Value::as_str).unwrap_or("?");
            let raw_err = entry
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("")
                .replace('\n', " ");
            let error: String = raw_err.chars().take(200).collect();
            lines.push(format!("| `{hex}` | {stage} | {error} |"));
        }
        lines.push(String::new());
    }

    let mut selectors: BTreeMap<String, usize> = BTreeMap::new();
    for entry in &ok {
        if let Some(kind) = entry
            .get("selector")
            .and_then(|s| s.get("kind"))
            .and_then(Value::as_str)
        {
            *selectors.entry(kind.to_owned()).or_default() += 1;
        }
    }
    lines.extend([
        "### How each formation was reached".to_owned(),
        String::new(),
        "| selector | formations |".to_owned(),
        "|---|---|".to_owned(),
    ]);
    for (kind, count) in selectors {
        lines.push(format!("| {kind} | {count} |"));
    }
    lines.push(String::new());

    let mut enemies: BTreeMap<i64, usize> = BTreeMap::new();
    for entry in &ok {
        if let Some(list) = entry.get("enemies").and_then(Value::as_array) {
            for enemy in list {
                if let Some(id) = enemy.get("id").and_then(Value::as_i64) {
                    *enemies.entry(id).or_default() += 1;
                }
            }
        }
    }
    lines.extend([
        format!("### Enemies seated ({} distinct)", enemies.len()),
        String::new(),
        "| enemy | formations |".to_owned(),
        "|---|---|".to_owned(),
    ]);
    for (enemy_id, count) in enemies {
        let name = names.get(&enemy_id).map(String::as_str).unwrap_or("?");
        lines.push(format!("| {enemy_id} {name} | {count} |"));
    }
    lines.push(String::new());

    let mut abilities: BTreeMap<i64, usize> = BTreeMap::new();
    let mut seen_frames: BTreeMap<i64, Vec<String>> = BTreeMap::new();
    for entry in &ok {
        let hex = entry.get("hex").and_then(Value::as_str).unwrap_or("?");
        if let Some(map) = entry.get("abilities").and_then(Value::as_object) {
            for (key, frame) in map {
                let Some((_, raw_hex)) = key.split_once('=') else {
                    continue;
                };
                let trimmed = raw_hex
                    .strip_prefix("0x")
                    .or_else(|| raw_hex.strip_prefix("0X"))
                    .unwrap_or(raw_hex);
                let Ok(ability) = i64::from_str_radix(trimmed, 16) else {
                    continue;
                };
                *abilities.entry(ability).or_default() += 1;
                let frame_no = frame.as_i64().unwrap_or(0);
                seen_frames
                    .entry(ability)
                    .or_default()
                    .push(format!("{hex} at f{frame_no}"));
            }
        }
    }
    lines.extend([
        format!(
            "### Enemy abilities the sweep saw run ({} of the inventory's 83)",
            abilities.len()
        ),
        String::new(),
        "| ability | status | formations | first seen |".to_owned(),
        "|---|---|---|---|".to_owned(),
    ]);
    if abilities.is_empty() {
        lines.push("| — | — | — | — |".to_owned());
    } else {
        for (ability, count) in &abilities {
            let (name, state) = match status.get(ability) {
                Some(row) => {
                    let st = if row.status.starts_with("implemented") {
                        "implemented".to_owned()
                    } else {
                        format!("unsupported ({})", row.class)
                    };
                    (row.name.as_str(), st)
                }
                None => ("?", "unsupported (?)".to_owned()),
            };
            let first = seen_frames
                .get(ability)
                .and_then(|v| v.first())
                .map(String::as_str)
                .unwrap_or("—");
            lines.push(format!(
                "| `${ability:02X}` {name} | {state} | {count} | {first} |"
            ));
        }
    }
    lines.push(String::new());

    let seen_set: BTreeSet<i64> = abilities.keys().copied().collect();
    let unexercised: Vec<String> = status
        .keys()
        .filter(|id| !seen_set.contains(id))
        .map(|id| format!("`${id:02X}`"))
        .collect();
    lines.push(format!(
        "{} of the inventory's 83 ability ids were not seen: {}.",
        unexercised.len(),
        unexercised.join(", ")
    ));
    lines.push(String::new());
    lines.join("\n")
}

/// CLI entry point for `psiv-oracle sweep coverage`.
pub fn run_cli(args: &[String]) -> ExitCode {
    let root = repo_root();
    let mut record = join_rel(&root, RECORD_REL);
    let mut abilities = join_rel(&root, ABILITIES_REL);
    let mut enemies = join_rel(&root, ENEMIES_REL);
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                println!(
                    "usage: psiv-oracle sweep coverage [--record PATH] [--abilities PATH] [--enemies PATH]"
                );
                return ExitCode::SUCCESS;
            }
            "--record" => {
                if i + 1 >= args.len() {
                    eprintln!("coverage: missing value for --record");
                    return ExitCode::from(2);
                }
                i += 1;
                record = PathBuf::from(&args[i]);
            }
            "--abilities" => {
                if i + 1 >= args.len() {
                    eprintln!("coverage: missing value for --abilities");
                    return ExitCode::from(2);
                }
                i += 1;
                abilities = PathBuf::from(&args[i]);
            }
            "--enemies" => {
                if i + 1 >= args.len() {
                    eprintln!("coverage: missing value for --enemies");
                    return ExitCode::from(2);
                }
                i += 1;
                enemies = PathBuf::from(&args[i]);
            }
            other => {
                eprintln!("coverage: unknown argument: {other}");
                return ExitCode::from(2);
            }
        }
        i += 1;
    }
    let result = (|| -> Result<String, String> {
        let names = enemy_names(&enemies)?;
        let record_text = read_text_lf(&record).map_err(|err| err.to_string())?;
        let record_doc: Value = serde_json::from_str(&record_text)
            .map_err(|err| format!("parsing {}: {err}", record.display()))?;
        let statuses = ability_status(&abilities)?;
        Ok(coverage(&record_doc, &statuses, &names))
    })();
    match result {
        Ok(out) => {
            println!("{out}");
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("coverage: {err}");
            ExitCode::from(2)
        }
    }
}
