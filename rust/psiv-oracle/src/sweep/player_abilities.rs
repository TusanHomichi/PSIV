//! Derive the player inventory and route learn set; refuse missing ledger rows.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use serde_json::{Value, json};

use super::player_chains::Chains;
use crate::force::{read_text_lf, sha256};
use crate::host_binary::repo_root;
use crate::paths::join_rel;

/// Repository-relative player abilities ledger path.
pub const LEDGER_REL: &str = "docs/battle/PLAYER_ABILITIES.md";
/// Repository-relative battle replay fixtures root.
pub const FIXTURES_REL: &str = "rust/psiv-core/src/battle/replay_fixtures";
/// Repository-relative default route levels report path.
pub const DEFAULT_REPORT_REL: &str = "build/p88-route/route-levels.json";

/// One learner's earliest observed or progression level for an ability.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Learner {
    pub name: String,
    pub level: i64,
    pub source: Option<String>,
}

/// Earliest learn level per `(character_id)` for each `"technique"`/`"skill"` id.
pub type LearnedMap = BTreeMap<String, BTreeMap<i64, BTreeMap<i64, Learner>>>;

/// One captured execution of a player ability inside a fixture.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CaptureHit {
    pub fixture: String,
    pub round: i64,
    pub frame: i64,
}

/// One row of the derived player ability inventory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AbilityEntry {
    pub kind: String,
    pub id: i64,
    pub name: String,
    pub route: bool,
    pub battle: bool,
    pub engine: String,
    pub capture: Vec<CaptureHit>,
    pub learners: BTreeMap<i64, Learner>,
    pub cells: Vec<String>,
}

/// Each known id's earliest level per character, including starting lists.
pub fn learn_tables(characters: &[Value], levels: &Value) -> Result<LearnedMap, String> {
    let mut learned: LearnedMap = BTreeMap::new();
    learned.insert("technique".to_owned(), BTreeMap::new());
    learned.insert("skill".to_owned(), BTreeMap::new());

    for character in characters {
        let char_id = character
            .get("character_id")
            .and_then(Value::as_i64)
            .ok_or_else(|| "character missing character_id".to_owned())?;
        let display_name = character
            .get("display_name")
            .and_then(Value::as_str)
            .ok_or_else(|| "character missing display_name".to_owned())?;
        let level = character
            .get("level")
            .and_then(Value::as_i64)
            .ok_or_else(|| "character missing level".to_owned())?;
        for kind in ["technique", "skill"] {
            let plural = format!("{kind}s");
            if let Some(known) = character
                .get(&plural)
                .and_then(|v| v.get("known"))
                .and_then(Value::as_array)
            {
                for ability in known {
                    let ab_id = ability
                        .get("id")
                        .and_then(Value::as_i64)
                        .ok_or_else(|| format!("starting {kind} missing id"))?;
                    learned
                        .get_mut(kind)
                        .unwrap()
                        .entry(ab_id)
                        .or_default()
                        .insert(
                            char_id,
                            Learner {
                                name: display_name.to_owned(),
                                level,
                                source: None,
                            },
                        );
                }
            }
        }
    }

    if let Some(chars) = levels.get("characters").and_then(Value::as_array) {
        for character in chars {
            let char_id = character
                .get("character_id")
                .and_then(Value::as_i64)
                .ok_or_else(|| "levels character missing character_id".to_owned())?;
            let char_name = character
                .get("character")
                .and_then(Value::as_str)
                .ok_or_else(|| "levels character missing character name".to_owned())?;
            if let Some(rows) = character.get("levels").and_then(Value::as_array) {
                for row in rows {
                    let level = row
                        .get("level")
                        .and_then(Value::as_i64)
                        .ok_or_else(|| "level row missing level".to_owned())?;
                    for kind in ["technique", "skill"] {
                        let key = format!("new_{kind}");
                        let Some(ability) = row.get(&key).filter(|v| !v.is_null()) else {
                            continue;
                        };
                        let ab_id = ability
                            .get("id")
                            .and_then(Value::as_i64)
                            .ok_or_else(|| format!("{key} missing id"))?;
                        let learners = learned.get_mut(kind).unwrap().entry(ab_id).or_default();
                        let replace = learners.get(&char_id).is_none_or(|prev| level < prev.level);
                        if replace {
                            learners.insert(
                                char_id,
                                Learner {
                                    name: char_name.to_owned(),
                                    level,
                                    source: None,
                                },
                            );
                        }
                    }
                }
            }
        }
    }
    Ok(learned)
}

fn strict_int(value: &Value) -> Option<i64> {
    if value.is_boolean() {
        return None;
    }
    value.as_i64()
}

/// Maximum observed level per character id from a completed route report.
pub fn route_levels(report: &Value) -> Result<BTreeMap<i64, i64>, String> {
    if report.get("result").and_then(Value::as_str) != Some("completed") {
        return Err("route report needs a completed run and chapter parties".to_owned());
    }
    let Some(chapters) = report.get("chapters").and_then(Value::as_array) else {
        return Err("route report needs a completed run and chapter parties".to_owned());
    };
    if chapters.is_empty() {
        return Err("route report needs a completed run and chapter parties".to_owned());
    }
    let mut levels = BTreeMap::new();
    for chapter in chapters {
        let party = chapter
            .get("party")
            .and_then(Value::as_array)
            .ok_or_else(|| "chapter missing party array".to_owned())?;
        for member in party {
            let id = member.get("character_id").and_then(strict_int);
            let level = member.get("level").and_then(strict_int);
            match (id, level) {
                (Some(id), Some(level)) if (0..=10).contains(&id) && (1..=99).contains(&level) => {
                    let entry = levels.entry(id).or_insert(0);
                    if level > *entry {
                        *entry = level;
                    }
                }
                _ => return Err(format!("invalid route member: {member}")),
            }
        }
    }
    Ok(levels)
}

/// Retain story/upgrade grants observed through the retail save codec.
pub fn include_saved_learning(
    learned: &mut LearnedMap,
    report: &Value,
    characters: &[Value],
    records: &Value,
) -> Result<(), String> {
    let mut names = BTreeMap::new();
    for c in characters {
        if let (Some(id), Some(name)) = (
            c.get("character_id").and_then(Value::as_i64),
            c.get("display_name").and_then(Value::as_str),
        ) {
            names.insert(id, name.to_owned());
        }
    }
    let Some(chapters) = report.get("chapters").and_then(Value::as_array) else {
        return Ok(());
    };
    for chapter in chapters {
        let Some(party) = chapter.get("party").and_then(Value::as_array) else {
            continue;
        };
        for member in party {
            let char_id = member
                .get("character_id")
                .and_then(Value::as_i64)
                .ok_or_else(|| "member missing character_id".to_owned())?;
            let level = member
                .get("level")
                .and_then(Value::as_i64)
                .ok_or_else(|| "member missing level".to_owned())?;
            for kind in ["technique", "skill"] {
                let plural = format!("{kind}s");
                let universe: BTreeSet<i64> = records
                    .get(&plural)
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|r| r.get("id").and_then(Value::as_i64))
                            .collect()
                    })
                    .unwrap_or_default();
                let Some(list) = member.get(&plural).and_then(Value::as_array) else {
                    continue;
                };
                for ability_val in list {
                    let Some(ability) = strict_int(ability_val) else {
                        return Err(format!(
                            "unknown saved {kind} {ability_val} for character {char_id}"
                        ));
                    };
                    if !universe.contains(&ability) {
                        return Err(format!(
                            "unknown saved {kind} {ability} for character {char_id}"
                        ));
                    }
                    let learners = learned.get_mut(kind).unwrap().entry(ability).or_default();
                    let replace = match learners.get(&char_id) {
                        None => true,
                        Some(old) => {
                            old.source.as_deref() == Some("route snapshot") && level < old.level
                        }
                    };
                    if replace {
                        let name = names
                            .get(&char_id)
                            .cloned()
                            .ok_or_else(|| format!("unknown character id {char_id}"))?;
                        learners.insert(
                            char_id,
                            Learner {
                                name,
                                level,
                                source: Some("route snapshot".to_owned()),
                            },
                        );
                    }
                }
            }
        }
    }
    Ok(())
}

/// Parse all `| technique | ...` and `| skill | ...` rows from `PLAYER_ABILITIES.md`.
pub fn ledger_rows(text: &str) -> Result<BTreeMap<(String, i64), Vec<String>>, String> {
    let mut rows = BTreeMap::new();
    for line in text.lines() {
        if !line.starts_with("| technique |") && !line.starts_with("| skill |") {
            continue;
        }
        let parts: Vec<&str> = line.split('|').collect();
        if parts.len() < 3 {
            return Err(format!("malformed player row: {line}"));
        }
        let cells: Vec<String> = parts[1..parts.len() - 1]
            .iter()
            .map(|c| c.trim().to_owned())
            .collect();
        if cells.len() != 10 {
            return Err(format!("malformed player row: {line}"));
        }
        let id = cells[1]
            .parse::<i64>()
            .map_err(|_| format!("malformed player row: {line}"))?;
        let key = (cells[0].clone(), id);
        if rows.contains_key(&key) {
            return Err(format!("duplicate ledger ability ({}, {})", key.0, key.1));
        }
        rows.insert(key, cells);
    }
    Ok(rows)
}

fn collect_json_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let entries = fs::read_dir(dir).map_err(|err| format!("reading {}: {err}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|err| format!("reading {}: {err}", dir.display()))?;
        let path = entry.path();
        if path.is_dir() {
            collect_json_files(&path, out)?;
        } else if path.extension().and_then(|e| e.to_str()) == Some("json") {
            out.push(path);
        }
    }
    Ok(())
}

/// Collect executed party technique/skill actions across all fixture JSONs under `directory`.
pub fn captures(directory: &Path) -> Result<BTreeMap<(String, i64), Vec<CaptureHit>>, String> {
    let mut files = Vec::new();
    collect_json_files(directory, &mut files)?;
    files.sort();
    let mut found: BTreeMap<(String, i64), Vec<CaptureHit>> = BTreeMap::new();
    for path in files {
        let text = read_text_lf(&path).map_err(|err| err.to_string())?;
        let document: Value = serde_json::from_str(&text)
            .map_err(|err| format!("parsing {}: {err}", path.display()))?;
        if document.get("formation").is_none() {
            continue;
        }
        let rel = path
            .strip_prefix(directory)
            .unwrap_or(&path)
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/");
        let Some(rounds) = document.get("rounds").and_then(Value::as_array) else {
            continue;
        };
        for round in rounds {
            let round_no = round.get("round").and_then(Value::as_i64).unwrap_or(0);
            let Some(actions) = round.get("actions").and_then(Value::as_array) else {
                continue;
            };
            for action in actions {
                let actor = action.get("actor").and_then(Value::as_i64).unwrap_or(0);
                let kind = action.get("kind").and_then(Value::as_str).unwrap_or("");
                let id = action.get("ability").and_then(Value::as_i64).unwrap_or(0);
                if actor > 5 || (kind != "technique" && kind != "skill") || id == 0 {
                    continue;
                }
                let frame = action
                    .get("start_frame")
                    .and_then(Value::as_i64)
                    .unwrap_or(0);
                found
                    .entry((kind.to_owned(), id))
                    .or_default()
                    .push(CaptureHit {
                        fixture: rel.clone(),
                        round: round_no,
                        frame,
                    });
            }
        }
    }
    Ok(found)
}

/// Join decoded ability records, learn tables, route maxima, ledger rows,
/// engine gates, and observed captures.
pub fn inventory(
    records: &Value,
    learned: &LearnedMap,
    levels: &BTreeMap<i64, i64>,
    rows: &BTreeMap<(String, i64), Vec<String>>,
    engine: &[Value],
    observed: &BTreeMap<(String, i64), Vec<CaptureHit>>,
) -> Result<Vec<AbilityEntry>, String> {
    let mut gates: BTreeMap<(String, i64), &Value> = BTreeMap::new();
    for row in engine {
        let kind = row
            .get("kind")
            .and_then(Value::as_str)
            .ok_or_else(|| "engine row missing kind".to_owned())?;
        let id = row
            .get("id")
            .and_then(Value::as_i64)
            .ok_or_else(|| "engine row missing id".to_owned())?;
        gates.insert((kind.to_owned(), id), row);
    }
    let mut universe = BTreeSet::new();
    for kind in ["technique", "skill"] {
        let plural = format!("{kind}s");
        let list = records
            .get(&plural)
            .and_then(Value::as_array)
            .ok_or_else(|| format!("abilities missing {plural}"))?;
        for r in list {
            let id = r
                .get("id")
                .and_then(Value::as_i64)
                .ok_or_else(|| format!("{kind} missing id"))?;
            universe.insert((kind.to_owned(), id));
        }
    }
    let gate_keys: BTreeSet<(String, i64)> = gates.keys().cloned().collect();
    if gates.len() != engine.len() || gate_keys != universe {
        return Err("engine inventory is not the decoded ability universe".to_owned());
    }

    let mut result = Vec::new();
    for kind in ["technique", "skill"] {
        let plural = format!("{kind}s");
        let list = records[&plural].as_array().unwrap();
        for record in list {
            let id = record["id"].as_i64().unwrap();
            let name = record
                .get("display_name")
                .and_then(Value::as_str)
                .ok_or_else(|| format!("{kind} {id} missing display_name"))?;
            let key = (kind.to_owned(), id);
            let Some(row) = rows.get(&key) else {
                return Err(format!("ledger lacks {kind} {id} {name}"));
            };
            if row[2] != name || !row[3].contains("ps4.asm:") || !row[4].contains("ps4.asm:") {
                return Err(format!(
                    "ledger name or cited chain invalid for {kind} {id} {name}"
                ));
            }
            let learners = learned
                .get(kind)
                .and_then(|m| m.get(&id))
                .cloned()
                .unwrap_or_default();
            let route = learners
                .iter()
                .any(|(&char_id, entry)| levels.get(&char_id).copied().unwrap_or(0) >= entry.level);
            let raw_target = record
                .get("targeting")
                .and_then(|t| t.get("raw"))
                .and_then(Value::as_i64)
                .unwrap_or(0);
            let battle = (raw_target & 0x10) != 0;
            let supported = gates[&key]
                .get("battle_supported")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let status = if !battle {
                "implemented (field-only)"
            } else if supported {
                "implemented"
            } else {
                "unsupported"
            };
            result.push(AbilityEntry {
                kind: kind.to_owned(),
                id,
                name: name.to_owned(),
                route,
                battle,
                engine: status.to_owned(),
                capture: observed.get(&key).cloned().unwrap_or_default(),
                learners,
                cells: row.clone(),
            });
        }
    }
    let row_keys: BTreeSet<(String, i64)> = rows.keys().cloned().collect();
    let extra: Vec<_> = row_keys.difference(&universe).collect();
    if !extra.is_empty() {
        return Err(format!("ledger has unknown abilities: {extra:?}"));
    }
    Ok(result)
}

/// Run `cargo test -p psiv-runtime --lib player_ability_dispatch_inventory`
/// writing to a fresh per-invocation path so stale output cannot be reused.
pub fn fresh_engine_with<F>(pack: &Path, output: &Path, run_cargo: F) -> Result<Vec<Value>, String>
where
    F: FnOnce(&[String], &Path, &Path) -> Result<(i32, String), String>,
{
    if let Some(parent) = output.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|err| format!("creating {}: {err}", parent.display()))?;
    }
    let parent = output.parent().unwrap_or_else(|| Path::new("."));
    let scratch = parent.join(format!(
        "player-inventory-{}-{}",
        std::process::id(),
        super::forced_cases::utc_now_iso().replace([':', '.'], "-")
    ));
    fs::create_dir_all(&scratch).map_err(|err| format!("creating {}: {err}", scratch.display()))?;
    let fresh = scratch.join("inventory.json");
    let manifest_path = join_rel(&repo_root(), "rust/Cargo.toml");
    let command = vec![
        "cargo".to_owned(),
        "test".to_owned(),
        "--manifest-path".to_owned(),
        manifest_path.to_string_lossy().into_owned(),
        "-p".to_owned(),
        "psiv-runtime".to_owned(),
        "--lib".to_owned(),
        "player_ability_dispatch_inventory".to_owned(),
    ];
    let pack_abs = std::path::absolute(pack).unwrap_or_else(|_| pack.to_path_buf());
    let fresh_abs = std::path::absolute(&fresh).unwrap_or_else(|_| fresh.clone());
    let outcome = run_cargo(&command, &pack_abs, &fresh_abs);
    let log_path = output.with_extension("log");
    let result = (|| {
        let (code, combined_output) = outcome?;
        fs::write(&log_path, combined_output)
            .map_err(|err| format!("writing {}: {err}", log_path.display()))?;
        if code != 0 {
            return Err(format!(
                "engine inventory exited {code}; {}",
                log_path.display()
            ));
        }
        if !fresh.is_file() {
            return Err("engine inventory test did not emit fresh output".to_owned());
        }
        let text = read_text_lf(&fresh).map_err(|err| err.to_string())?;
        let rows: Vec<Value> =
            serde_json::from_str(&text).map_err(|err| format!("parsing fresh inventory: {err}"))?;
        fs::write(output, &text).map_err(|err| format!("writing {}: {err}", output.display()))?;
        Ok(rows)
    })();
    let _ = fs::remove_dir_all(&scratch);
    result
}

/// Default `fresh_engine` invoking `cargo test` in the repository root.
pub fn fresh_engine(pack: &Path, output: &Path) -> Result<Vec<Value>, String> {
    fresh_engine_with(pack, output, |argv, pack_dir, fresh_file| {
        let mut cmd = Command::new(&argv[0]);
        cmd.args(&argv[1..])
            .current_dir(repo_root())
            .env("PSIV_PLAYER_PACK", pack_dir)
            .env("PSIV_PLAYER_INVENTORY", fresh_file);
        let out = cmd
            .output()
            .map_err(|err| format!("running cargo test: {err}"))?;
        let mut combined = String::from_utf8_lossy(&out.stdout).into_owned();
        combined.push_str(&String::from_utf8_lossy(&out.stderr));
        Ok((out.status.code().unwrap_or(-1), combined))
    })
}

/// Rewrite the engine, capture, and route/learner columns of `PLAYER_ABILITIES.md`.
#[must_use]
pub fn update(text: &str, abilities: &[AbilityEntry]) -> String {
    let indexed: BTreeMap<(&str, i64), &AbilityEntry> = abilities
        .iter()
        .map(|entry| ((entry.kind.as_str(), entry.id), entry))
        .collect();
    let mut output = Vec::new();
    for line in text.lines() {
        let mut out_line = line.to_owned();
        if line.starts_with("| technique |") || line.starts_with("| skill |") {
            let parts: Vec<&str> = line.split('|').collect();
            if parts.len() >= 12 {
                let mut cells: Vec<String> = parts[1..parts.len() - 1]
                    .iter()
                    .map(|c| c.trim().to_owned())
                    .collect();
                if let Ok(id) = cells[1].parse::<i64>()
                    && let Some(row) = indexed.get(&(cells[0].as_str(), id)).copied()
                {
                    cells[7] = row.engine.clone();
                    cells[8] = if row.capture.is_empty() {
                        "not captured".to_owned()
                    } else {
                        row.capture
                            .iter()
                            .map(|c| format!("`{}` r{}", c.fixture, c.round))
                            .collect::<Vec<_>>()
                            .join("; ")
                    };
                    let learners = if row.learners.is_empty() {
                        "no decoded level learner".to_owned()
                    } else {
                        row.learners
                            .values()
                            .map(|v| {
                                let obs = if v.source.is_some() { "observed " } else { "" };
                                format!("{} {obs}L{}", v.name, v.level)
                            })
                            .collect::<Vec<_>>()
                            .join("; ")
                    };
                    let prefix = if row.route {
                        "route; "
                    } else {
                        "outside route; "
                    };
                    cells[9] = format!("{prefix}{learners}");
                    out_line = format!("| {} |", cells.join(" | "));
                }
            }
        }
        output.push(out_line);
    }
    let mut joined = output.join("\n");
    joined.push('\n');
    joined
}

/// CLI options for `player_abilities`.
#[derive(Clone, Debug)]
pub struct PlayerAbilitiesArgs {
    pub runtime_pack: PathBuf,
    pub ledger: PathBuf,
    pub asm: PathBuf,
    pub route_report: PathBuf,
    pub fixtures: PathBuf,
    pub out: PathBuf,
    pub update_doc: bool,
    pub require_captures: bool,
}

impl Default for PlayerAbilitiesArgs {
    fn default() -> Self {
        let root = repo_root();
        Self {
            runtime_pack: join_rel(&root, "runtime-pack"),
            ledger: join_rel(&root, LEDGER_REL),
            asm: join_rel(&root, "reference/ps4disasm/ps4.asm"),
            route_report: join_rel(&root, DEFAULT_REPORT_REL),
            fixtures: join_rel(&root, FIXTURES_REL),
            out: join_rel(&root, "build/p88-evidence/player-abilities.json"),
            update_doc: false,
            require_captures: false,
        }
    }
}

/// Execute `player_abilities` with an injectable engine inventory callback.
pub fn run_with_engine<F>(args: &PlayerAbilitiesArgs, load_engine: F) -> ExitCode
where
    F: FnOnce(&Path, &Path) -> Result<Vec<Value>, String>,
{
    run_with_callbacks(args, load_engine, {
        let mut loaded: Option<Chains> = None;
        move |kind: &str, record: &Value| {
            let chains = match loaded.as_ref() {
                Some(c) => c,
                None => {
                    loaded = Some(Chains::load(&args.asm)?);
                    loaded.as_ref().unwrap()
                }
            };
            chains.row(kind, record)
        }
    })
}

/// Execute `player_abilities` with injectable engine and source-chain callbacks.
pub fn run_with_callbacks<F, C>(
    args: &PlayerAbilitiesArgs,
    load_engine: F,
    mut derive_chain: C,
) -> ExitCode
where
    F: FnOnce(&Path, &Path) -> Result<Vec<Value>, String>,
    C: FnMut(&str, &Value) -> Result<Vec<String>, String>,
{
    let result: Result<ExitCode, String> = (|| {
        let read_json = |p: &Path| -> Result<Value, String> {
            let text = read_text_lf(p).map_err(|err| err.to_string())?;
            serde_json::from_str(&text).map_err(|err| format!("parsing {}: {err}", p.display()))
        };
        let ledger_text = read_text_lf(&args.ledger).map_err(|err| err.to_string())?;
        let mut rows = ledger_rows(&ledger_text)?;
        let records = read_json(&join_rel(&args.runtime_pack, "battle/abilities.json"))?;
        // Validate ledger completeness before starting any Rust process.
        for kind in ["technique", "skill"] {
            let plural = format!("{kind}s");
            let list = records
                .get(&plural)
                .and_then(Value::as_array)
                .ok_or_else(|| format!("abilities.json missing {plural}"))?;
            for record in list {
                let id = record
                    .get("id")
                    .and_then(Value::as_i64)
                    .ok_or_else(|| format!("{kind} missing id"))?;
                let name = record
                    .get("display_name")
                    .and_then(Value::as_str)
                    .ok_or_else(|| format!("{kind} {id} missing display_name"))?;
                if !rows.contains_key(&(kind.to_owned(), id)) {
                    return Err(format!("ledger lacks {kind} {id} {name}"));
                }
            }
        }
        let characters_doc = read_json(&join_rel(&args.runtime_pack, "battle/characters.json"))?;
        let characters = characters_doc
            .get("characters")
            .and_then(Value::as_array)
            .ok_or_else(|| "characters.json missing 'characters' array".to_owned())?;
        let levels_doc = read_json(&join_rel(&args.runtime_pack, "battle/levels.json"))?;
        let mut learned = learn_tables(characters, &levels_doc)?;
        let report = read_json(&args.route_report)?;
        let levels = route_levels(&report)?;
        include_saved_learning(&mut learned, &report, characters, &records)?;

        for kind in ["technique", "skill"] {
            let plural = format!("{kind}s");
            for record in records[&plural].as_array().unwrap() {
                let id = record["id"].as_i64().unwrap();
                let name = record["display_name"].as_str().unwrap();
                let key = (kind.to_owned(), id);
                let derived = derive_chain(kind, record)?;
                if args.update_doc {
                    rows.get_mut(&key).unwrap()[..7].clone_from_slice(&derived[..7]);
                } else if rows[&key][..7] != derived[..7] {
                    return Err(format!(
                        "stale source chain for {kind} {id} {name}; run --update-doc"
                    ));
                }
            }
        }

        let engine = load_engine(
            &args.runtime_pack,
            &args.out.with_file_name("dispatch-inventory.json"),
        )?;
        let abilities = inventory(
            &records,
            &learned,
            &levels,
            &rows,
            &engine,
            &captures(&args.fixtures)?,
        )?;
        if let Some(parent) = args.out.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)
                .map_err(|err| format!("creating {}: {err}", parent.display()))?;
        }

        let mut inputs = vec![
            args.ledger.clone(),
            args.asm.clone(),
            args.route_report.clone(),
        ];
        for name in ["abilities.json", "characters.json", "levels.json"] {
            inputs.push(args.runtime_pack.join("battle").join(name));
        }
        if let Some(chapters) = report.get("chapters").and_then(Value::as_array) {
            for chapter in chapters {
                if let Some(save) = chapter.get("save").and_then(Value::as_str) {
                    inputs.push(PathBuf::from(save));
                }
            }
        }

        let mut base = ledger_text.clone();
        if args.update_doc {
            let mut rebuilt = Vec::new();
            for line in base.lines() {
                if line.starts_with("| technique |") || line.starts_with("| skill |") {
                    let parts: Vec<&str> = line.split('|').collect();
                    let cells: Vec<&str> =
                        parts[1..parts.len() - 1].iter().map(|c| c.trim()).collect();
                    let id = cells[1].parse::<i64>().unwrap();
                    let updated_row = &rows[&(cells[0].to_owned(), id)];
                    rebuilt.push(format!("| {} |", updated_row.join(" | ")));
                } else {
                    rebuilt.push(line.to_owned());
                }
            }
            base = rebuilt.join("\n") + "\n";
        }
        let rendered = update(&base, &abilities);
        if args.update_doc {
            fs::write(&args.ledger, &rendered)
                .map_err(|err| format!("writing {}: {err}", args.ledger.display()))?;
        } else if rendered != ledger_text {
            return Err("generated player ledger is stale; run --update-doc".to_owned());
        }

        let mut inputs_json = serde_json::Map::new();
        for p in inputs {
            let digest = sha256(&p).map_err(|err| err.to_string())?;
            inputs_json.insert(p.to_string_lossy().into_owned(), Value::String(digest));
        }
        let abilities_json: Vec<Value> = abilities
            .iter()
            .map(|r| {
                let mut learners = serde_json::Map::new();
                for (&cid, l) in &r.learners {
                    let mut obj = serde_json::Map::new();
                    obj.insert("name".to_owned(), json!(l.name));
                    obj.insert("level".to_owned(), json!(l.level));
                    if let Some(ref src) = l.source {
                        obj.insert("source".to_owned(), json!(src));
                    }
                    learners.insert(cid.to_string(), Value::Object(obj));
                }
                let caps: Vec<Value> = r
                    .capture
                    .iter()
                    .map(|c| json!({ "fixture": c.fixture, "round": c.round, "frame": c.frame }))
                    .collect();
                json!({
                    "kind": r.kind,
                    "id": r.id,
                    "name": r.name,
                    "route": r.route,
                    "battle": r.battle,
                    "engine": r.engine,
                    "capture": caps,
                    "learners": learners,
                })
            })
            .collect();
        let document = json!({
            "abilities": abilities_json,
            "inputs": inputs_json,
        });
        let mut out_text = serde_json::to_string_pretty(&document)
            .map_err(|err| format!("serializing output: {err}"))?;
        out_text.push('\n');
        fs::write(&args.out, out_text)
            .map_err(|err| format!("writing {}: {err}", args.out.display()))?;

        let route: Vec<&AbilityEntry> = abilities.iter().filter(|r| r.route && r.battle).collect();
        let bad: Vec<&AbilityEntry> = route
            .iter()
            .copied()
            .filter(|r| r.engine != "implemented")
            .collect();
        let missing: Vec<&AbilityEntry> = route
            .iter()
            .copied()
            .filter(|r| r.capture.is_empty())
            .collect();
        println!(
            "{} abilities; {} battle route abilities; {} unsupported/partial; {} without capture",
            abilities.len(),
            route.len(),
            bad.len(),
            missing.len()
        );
        for row in &bad {
            println!("{} {} {}: {}", row.kind, row.id, row.name, row.engine);
        }
        if args.require_captures {
            for row in &missing {
                println!("missing capture: {} {} {}", row.kind, row.id, row.name);
            }
        }
        let failed = !bad.is_empty() || (args.require_captures && !missing.is_empty());
        Ok(if failed {
            ExitCode::from(1)
        } else {
            ExitCode::SUCCESS
        })
    })();
    match result {
        Ok(code) => code,
        Err(err) => {
            eprintln!("player_abilities: {err}");
            ExitCode::from(2)
        }
    }
}

/// CLI entry point for `psiv-oracle sweep player-abilities`.
pub fn run_cli(args: &[String]) -> ExitCode {
    let mut parsed = PlayerAbilitiesArgs::default();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                println!(
                    "usage: psiv-oracle sweep player-abilities [--runtime-pack DIR] [--ledger PATH] \
                     [--asm PATH] [--route-report PATH] [--fixtures DIR] [--out PATH] \
                     [--update-doc] [--require-captures]"
                );
                return ExitCode::SUCCESS;
            }
            "--runtime-pack" => {
                if i + 1 >= args.len() {
                    eprintln!("player_abilities: missing value for --runtime-pack");
                    return ExitCode::from(2);
                }
                i += 1;
                parsed.runtime_pack = PathBuf::from(&args[i]);
            }
            "--ledger" => {
                if i + 1 >= args.len() {
                    eprintln!("player_abilities: missing value for --ledger");
                    return ExitCode::from(2);
                }
                i += 1;
                parsed.ledger = PathBuf::from(&args[i]);
            }
            "--asm" => {
                if i + 1 >= args.len() {
                    eprintln!("player_abilities: missing value for --asm");
                    return ExitCode::from(2);
                }
                i += 1;
                parsed.asm = PathBuf::from(&args[i]);
            }
            "--route-report" => {
                if i + 1 >= args.len() {
                    eprintln!("player_abilities: missing value for --route-report");
                    return ExitCode::from(2);
                }
                i += 1;
                parsed.route_report = PathBuf::from(&args[i]);
            }
            "--fixtures" => {
                if i + 1 >= args.len() {
                    eprintln!("player_abilities: missing value for --fixtures");
                    return ExitCode::from(2);
                }
                i += 1;
                parsed.fixtures = PathBuf::from(&args[i]);
            }
            "--out" => {
                if i + 1 >= args.len() {
                    eprintln!("player_abilities: missing value for --out");
                    return ExitCode::from(2);
                }
                i += 1;
                parsed.out = PathBuf::from(&args[i]);
            }
            "--update-doc" => parsed.update_doc = true,
            "--require-captures" => parsed.require_captures = true,
            other => {
                eprintln!("player_abilities: unknown argument: {other}");
                return ExitCode::from(2);
            }
        }
        i += 1;
    }
    run_with_engine(&parsed, fresh_engine)
}
