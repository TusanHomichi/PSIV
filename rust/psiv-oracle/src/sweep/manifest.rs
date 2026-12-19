//! Turning the port's first divergences into `divergences.json`.
//!
//! `dump_manifest_entries` writes every diverging fixture's first divergence as
//! one JSON object per line to the file `PSIV_MANIFEST_DUMP` names. `load_dump`
//! treats that file as the tool's whole output: every non-empty line must be a
//! JSON object, so libtest progress text prefixed to a finding fails instead of
//! silently dropping that finding.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use serde_json::{Map, Value, json};

use crate::force::read_text_lf;
use crate::host_binary::repo_root;
use crate::paths::join_rel;

/// Repository-relative fixture directory.
pub const FIXTURES_REL: &str = "rust/psiv-core/src/battle/replay_fixtures";
/// Repository-relative divergences manifest path.
pub const MANIFEST_REL: &str = "rust/psiv-core/src/battle/replay_fixtures/divergences.json";
/// Repository-relative default dump path.
pub const DEFAULT_DUMP_REL: &str = "build/lane-evidence/findings.jsonl";
/// Ledger document referenced by generated manifest entries.
pub const LEDGER: &str = "docs/oracle/BATTLE_ORACLE_SWEEP.md";

/// One cause in the worklist: what to call it, and what belongs to it.
#[derive(Clone, Copy)]
pub struct Cluster {
    pub slug: &'static str,
    pub title: &'static str,
    pub anchor: &'static str,
    pub signature: fn(&Value, &Value) -> bool,
}

fn targets_single(finding: &Value, _fixture: &Value) -> bool {
    finding.get("kind").and_then(Value::as_str) == Some("targets")
        && finding
            .get("expected")
            .and_then(Value::as_str)
            .is_some_and(|s| s.matches("FighterId").count() == 1)
}

fn ability_mismatch(finding: &Value, _fixture: &Value) -> bool {
    finding.get("kind").and_then(Value::as_str) == Some("ability")
        && finding
            .get("expected")
            .and_then(Value::as_str)
            .is_some_and(|s| s.starts_with("ability $"))
}

fn critical_value(finding: &Value, _fixture: &Value) -> bool {
    let rolls = finding.get("round_rolls").and_then(Value::as_object);
    let log_rolls = rolls.and_then(|r| r.get("log")).and_then(Value::as_i64);
    let port_rolls = rolls.and_then(|r| r.get("port")).and_then(Value::as_i64);
    finding.get("kind").and_then(Value::as_str) == Some("value")
        && finding
            .get("expected")
            .and_then(Value::as_str)
            .is_some_and(|s| s.contains("hit flag 01"))
        && log_rolls == port_rolls
}

fn missing_draw(finding: &Value, _fixture: &Value) -> bool {
    let kind = finding.get("kind").and_then(Value::as_str);
    if kind == Some("draws") {
        return true;
    }
    let rolls = finding.get("round_rolls").and_then(Value::as_object);
    let log_rolls = rolls
        .and_then(|r| r.get("log"))
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let port_rolls = rolls
        .and_then(|r| r.get("port"))
        .and_then(Value::as_i64)
        .unwrap_or(0);
    kind == Some("value") && port_rolls < log_rolls
}

/// The clusters, in the order the ledger lists them.
pub const CLUSTERS: &[Cluster] = &[
    Cluster {
        slug: "party-retarget",
        title: "A swing whose commanded enemy has fallen lands on another slot",
        anchor: "w1-a-swing-whose-commanded-enemy-has-fallen",
        signature: targets_single,
    },
    Cluster {
        slug: "enemy-ai-conditional",
        title: "The enemy's AI instruction, not the ability roll, picks the ability",
        anchor: "w2-the-enemys-ai-instruction",
        signature: ability_mismatch,
    },
    Cluster {
        slug: "critical-bonus",
        title: "A critical reads the attack power's low byte, not the word",
        anchor: "w3-the-critical-bonus",
        signature: critical_value,
    },
    Cluster {
        slug: "retarget-tiebreak",
        title: "The retarget scan's tiebreak draw is missing from the round",
        anchor: "w4-the-tiebreak-draw",
        signature: missing_draw,
    },
];

/// Read the finding lines `dump_manifest_entries` wrote, in file order.
pub fn load_dump(path: &Path) -> Result<Vec<Value>, String> {
    let text = match read_text_lf(path) {
        Ok(text) => text,
        Err(_) if !path.exists() => {
            return Err(format!(
                "{}: no such dump: run `dump_manifest_entries` with \
                 PSIV_MANIFEST_DUMP set to this path first \
                 (docs/oracle/BATTLE_ORACLE_SWEEP.md, \"Reproducing this ledger\")",
                path.display()
            ));
        }
        Err(err) => return Err(err.to_string()),
    };
    let mut findings = Vec::new();
    for (idx, line) in text.lines().enumerate() {
        let number = idx + 1;
        if line.trim().is_empty() {
            continue;
        }
        let finding: Value = serde_json::from_str(line).map_err(|err| {
            format!(
                "{}:{number}: not JSON ({err}), and the dump is what \
                 `dump_manifest_entries` wrote, one object per line - a line \
                 it did not write is an error, never a line to skip",
                path.display()
            )
        })?;
        if !finding.is_object() {
            let kind = match &finding {
                Value::Null => "null",
                Value::Bool(_) => "bool",
                Value::Number(_) => "number",
                Value::String(_) => "string",
                Value::Array(_) => "array",
                Value::Object(_) => "object",
            };
            return Err(format!(
                "{}:{number}: a JSON {kind}, not a JSON object: \
                 the dump holds one finding per line",
                path.display()
            ));
        }
        findings.push(finding);
    }
    Ok(findings)
}

/// Human-readable description of the action containing `finding["frame"]`.
#[must_use]
pub fn action_text(finding: &Value, fixture: &Value) -> String {
    let round_no = finding.get("round").and_then(Value::as_i64).unwrap_or(0);
    let frame = finding.get("frame").and_then(Value::as_i64).unwrap_or(0);
    let round = fixture
        .get("rounds")
        .and_then(Value::as_array)
        .and_then(|rounds| {
            rounds
                .iter()
                .find(|entry| entry.get("round").and_then(Value::as_i64) == Some(round_no))
        });
    let Some(round) = round else {
        return format!("round {round_no}");
    };
    let actor = round
        .get("actions")
        .and_then(Value::as_array)
        .and_then(|actions| {
            actions.iter().find(|action| {
                let start = action
                    .get("start_frame")
                    .and_then(Value::as_i64)
                    .unwrap_or(i64::MAX);
                let end = action
                    .get("end_frame")
                    .and_then(Value::as_i64)
                    .unwrap_or(i64::MIN);
                start <= frame && frame <= end
            })
        });
    let Some(actor) = actor else {
        return format!("round {round_no}'s queue build");
    };
    let mut shape = actor
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("attack")
        .to_owned();
    if shape != "attack" {
        let ability = actor.get("ability").and_then(Value::as_i64).unwrap_or(0);
        shape.push_str(&format!(" ${ability:02X}"));
    }
    let actor_id = actor.get("actor").and_then(Value::as_i64).unwrap_or(0);
    let rolls = actor.get("roll_count").and_then(Value::as_i64).unwrap_or(0);
    let targets = actor
        .get("targets")
        .and_then(Value::as_array)
        .map(Vec::len)
        .unwrap_or(0);
    format!("round {round_no}: actor {actor_id} ({shape}), {rolls} roll(s), {targets} target(s)")
}

/// One-line summary of the first divergence.
#[must_use]
pub fn summarise(finding: &Value) -> String {
    let frame = finding.get("frame").and_then(Value::as_i64).unwrap_or(0);
    let kind = finding.get("kind").and_then(Value::as_str).unwrap_or("");
    let expected = finding
        .get("expected")
        .and_then(Value::as_str)
        .unwrap_or("");
    let actual = finding.get("actual").and_then(Value::as_str).unwrap_or("");
    format!("f{frame} ({kind}): the log has {expected}, the port {actual}")
}

/// One `divergences.json` entry.
#[must_use]
pub fn entry_for(finding: &Value, fixture: &Value, cluster: &Cluster) -> Value {
    json!({
        "round": finding.get("round").cloned().unwrap_or(Value::Null),
        "frame": finding.get("frame").cloned().unwrap_or(Value::Null),
        "kind": finding.get("kind").cloned().unwrap_or(Value::Null),
        "action": action_text(finding, fixture),
        "expected": finding.get("expected").cloned().unwrap_or(Value::Null),
        "actual": finding.get("actual").cloned().unwrap_or(Value::Null),
        "round_rolls": finding.get("round_rolls").cloned().unwrap_or(Value::Null),
        "ledger": format!("{LEDGER}#{}", cluster.anchor),
    })
}

/// Load a fixture JSON by relative stem (e.g. `sweep_motavia/formation_3B`).
pub fn load_fixture(fixtures: &Path, name: &str) -> Result<Value, String> {
    let path = join_rel(fixtures, format!("{name}.json"));
    let text = read_text_lf(&path).map_err(|err| err.to_string())?;
    serde_json::from_str(&text).map_err(|err| format!("parsing {}: {err}", path.display()))
}

/// Assign each finding to exactly one cluster.
pub fn assign<'a>(
    findings: &'a [Value],
    clusters: &[Cluster],
    fixtures: &Path,
) -> Result<BTreeMap<&'static str, Vec<&'a Value>>, String> {
    let mut grouped: BTreeMap<&'static str, Vec<&'a Value>> =
        clusters.iter().map(|c| (c.slug, Vec::new())).collect();
    for finding in findings {
        let name = finding
            .get("fixture")
            .and_then(Value::as_str)
            .ok_or_else(|| "finding missing 'fixture' string".to_owned())?;
        let fixture = load_fixture(fixtures, name)?;
        let matches: Vec<&Cluster> = clusters
            .iter()
            .filter(|c| (c.signature)(finding, &fixture))
            .collect();
        if matches.len() != 1 {
            let frame = finding.get("frame").and_then(Value::as_i64).unwrap_or(0);
            let slugs: Vec<&str> = matches.iter().map(|c| c.slug).collect();
            return Err(format!(
                "{name}: {frame} matches {} cluster(s) ({}): exactly one cluster owns a finding",
                matches.len(),
                slugs.join(", ")
            ));
        }
        grouped.get_mut(matches[0].slug).unwrap().push(finding);
    }
    Ok(grouped)
}

/// Build the `divergences.json` document, keyed by fixture name.
pub fn manifest_document(
    findings: &[Value],
    clusters: &[Cluster],
    fixtures: &Path,
) -> Result<Value, String> {
    let grouped = assign(findings, clusters, fixtures)?;
    let mut entries = Map::new();
    for cluster in clusters {
        for finding in &grouped[cluster.slug] {
            let name = finding
                .get("fixture")
                .and_then(Value::as_str)
                .ok_or_else(|| "finding missing 'fixture' string".to_owned())?;
            let fixture = load_fixture(fixtures, name)?;
            entries.insert(name.to_owned(), entry_for(finding, &fixture, cluster));
        }
    }
    Ok(json!({ "fixtures": entries }))
}

/// Print cluster headings and their assigned findings.
pub fn print_clusters(grouped: &BTreeMap<&'static str, Vec<&Value>>, clusters: &[Cluster]) {
    for cluster in clusters {
        let rows = &grouped[cluster.slug];
        println!(
            "\n### {} (`{}`, {} fixture(s))",
            cluster.title,
            cluster.slug,
            rows.len()
        );
        if rows.is_empty() {
            println!("(no fixtures)");
            continue;
        }
        for finding in rows {
            let name = finding
                .get("fixture")
                .and_then(Value::as_str)
                .unwrap_or("?");
            println!("- `{name}` - {}", summarise(finding));
        }
    }
}

/// CLI entry point for `psiv-oracle sweep manifest`.
pub fn run_cli(args: &[String]) -> ExitCode {
    let root = repo_root();
    let mut dump = join_rel(&root, DEFAULT_DUMP_REL);
    let mut manifest = join_rel(&root, MANIFEST_REL);
    let mut fixtures = join_rel(&root, FIXTURES_REL);
    let mut show_clusters = false;
    let mut check = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                println!(
                    "usage: psiv-oracle sweep manifest [--dump PATH] [--manifest PATH] [--fixtures DIR] [--clusters] [--check]"
                );
                return ExitCode::SUCCESS;
            }
            "--dump" => {
                if i + 1 >= args.len() {
                    eprintln!("manifest: missing value for --dump");
                    return ExitCode::from(2);
                }
                i += 1;
                dump = PathBuf::from(&args[i]);
            }
            "--manifest" => {
                if i + 1 >= args.len() {
                    eprintln!("manifest: missing value for --manifest");
                    return ExitCode::from(2);
                }
                i += 1;
                manifest = PathBuf::from(&args[i]);
            }
            "--fixtures" => {
                if i + 1 >= args.len() {
                    eprintln!("manifest: missing value for --fixtures");
                    return ExitCode::from(2);
                }
                i += 1;
                fixtures = PathBuf::from(&args[i]);
            }
            "--clusters" => show_clusters = true,
            "--check" => check = true,
            other => {
                eprintln!("manifest: unknown argument: {other}");
                return ExitCode::from(2);
            }
        }
        i += 1;
    }

    let findings = match load_dump(&dump) {
        Ok(f) => f,
        Err(err) => {
            eprintln!("manifest: {err}");
            return ExitCode::from(1);
        }
    };
    let grouped = match assign(&findings, CLUSTERS, &fixtures) {
        Ok(g) => g,
        Err(err) => {
            eprintln!("manifest: {err}");
            return ExitCode::from(1);
        }
    };
    if show_clusters {
        println!(
            "{} finding(s) in {} cluster(s)",
            findings.len(),
            CLUSTERS.len()
        );
        print_clusters(&grouped, CLUSTERS);
        return ExitCode::SUCCESS;
    }
    let document = match manifest_document(&findings, CLUSTERS, &fixtures) {
        Ok(d) => d,
        Err(err) => {
            eprintln!("manifest: {err}");
            return ExitCode::from(1);
        }
    };
    let mut text = match serde_json::to_string_pretty(&document) {
        Ok(s) => s,
        Err(err) => {
            eprintln!("manifest: serializing manifest: {err}");
            return ExitCode::from(1);
        }
    };
    text.push('\n');
    if check {
        match read_text_lf(&manifest) {
            Ok(existing) if existing == text => {}
            _ => {
                eprintln!("{} is not what this dump builds", manifest.display());
                return ExitCode::from(1);
            }
        }
    }
    if let Some(parent) = manifest.parent()
        && !parent.as_os_str().is_empty()
        && let Err(err) = fs::create_dir_all(parent)
    {
        eprintln!("manifest: creating {}: {err}", parent.display());
        return ExitCode::from(1);
    }
    if let Err(err) = fs::write(&manifest, text) {
        eprintln!("manifest: writing {}: {err}", manifest.display());
        return ExitCode::from(1);
    }
    let count = document
        .get("fixtures")
        .and_then(Value::as_object)
        .map(Map::len)
        .unwrap_or(0);
    println!(
        "wrote {} ({count} entry/entries, {} cluster(s))",
        manifest.display(),
        CLUSTERS.len()
    );
    ExitCode::SUCCESS
}
