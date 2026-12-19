//! One formation's run: the forced capture, then the fixture's extraction.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::forced_cases::{
    self as capture_runner, Case, CommandResult, CommandRunner, ProcessCommandRunner,
};
use super::plan::Formation;
use crate::force::runs::{DEFAULT_DATA_DIR_REL, DEFAULT_RAM_MAP_JSON_REL, DEFAULT_TAPE_REL};
use crate::force::{ForceError, read_text_lf, sha256 as force_sha256};
use crate::host_binary::repo_root;
use crate::paths::join_rel;

/// Repository-relative default Motavia sweep fixture directory.
pub const FIXTURES_REL: &str = "rust/psiv-core/src/battle/replay_fixtures/sweep_motavia";

/// What every capture in the Motavia sweep is run with.
#[derive(Clone, Debug)]
pub struct Options {
    pub work: PathBuf,
    pub fixtures: PathBuf,
    pub max_rounds: i64,
    pub repeats: i64,
    pub policy: String,
    pub durable: bool,
    pub base_tape: PathBuf,
    pub data_dir: PathBuf,
    pub ram_map: PathBuf,
}

impl Options {
    /// Construct sweep options with the standard repository defaults.
    #[must_use]
    pub fn new(work: PathBuf, fixtures: PathBuf) -> Self {
        let root = repo_root();
        Self {
            work,
            fixtures,
            max_rounds: 5,
            repeats: 900,
            policy: "attack".to_owned(),
            durable: true,
            base_tape: join_rel(&root, DEFAULT_TAPE_REL),
            data_dir: join_rel(&root, DEFAULT_DATA_DIR_REL),
            ram_map: join_rel(&root, DEFAULT_RAM_MAP_JSON_REL),
        }
    }

    /// One shared scout cache for the whole sweep.
    #[must_use]
    pub fn scout(&self) -> PathBuf {
        self.work.join("scout.json")
    }
}

/// Output fixture JSON path for `formation`.
#[must_use]
pub fn fixture_path(options: &Options, formation: i64) -> PathBuf {
    options
        .fixtures
        .join(format!("formation_{formation:02X}.json"))
}

/// Build the common `forced_cases::Case` for a Motavia sweep formation.
#[must_use]
pub fn case_for(entry: &Formation, options: &Options) -> Case {
    let mut case = Case::new(
        format!("formation_{:02X}", entry.formation),
        "Motavia formation sweep",
        None,
        options.max_rounds,
    );
    case.formation = Some(entry.formation);
    case.vehicle = entry.vehicle;
    case.repeats = options.repeats;
    case.durable = options.durable;
    case.policy = options.policy.clone();
    case.base_tape = Some(options.base_tape.to_string_lossy().into_owned());
    case.data_dir = Some(options.data_dir.to_string_lossy().into_owned());
    case.ram_map = Some(options.ram_map.to_string_lossy().into_owned());
    case
}

/// Build the `psiv-oracle force` argv vector for `entry`.
pub fn force_argv(entry: &Formation, options: &Options) -> Result<Vec<String>, String> {
    capture_runner::capture_argv(
        &case_for(entry, options),
        &options.work,
        Some(&options.scout()),
    )
}

/// Build the `psiv-oracle fixture` argv vector for `entry`.
pub fn extractor_argv(
    report: &Value,
    entry: &Formation,
    options: &Options,
) -> Result<Vec<String>, String> {
    capture_runner::extract_argv(
        &case_for(entry, options),
        &options.work,
        &fixture_path(options, entry.formation),
        Some(report),
    )
}

/// Run one tool, keeping its whole output beside the formation's receipt.
pub fn run(argv: &[String], log: &Path) -> Result<i32, String> {
    let mut runner = ProcessCommandRunner;
    runner.run(argv, log)
}

/// The last `lines` lines of a tool's log, for a failure's record.
#[must_use]
pub fn tail(path: &Path, lines: usize) -> String {
    match read_text_lf(path) {
        Ok(text) => {
            let all: Vec<&str> = text.lines().collect();
            let start = all.len().saturating_sub(lines);
            all[start..].join("\n")
        }
        Err(err) => format!("(cannot read {}: {err})", path.display()),
    }
}

/// `path` relative to `root` when under it, otherwise its own string.
#[must_use]
pub fn relative(path: &Path, root: &Path) -> String {
    path.strip_prefix(root)
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| path.to_string_lossy().into_owned())
}

/// Lowercase hex SHA-256 of a file.
pub fn sha256(path: &Path) -> Result<String, ForceError> {
    force_sha256(path)
}

/// Load `<work>/report.json`.
pub fn load_report(work: &Path) -> Result<Value, ForceError> {
    let path = work.join("report.json");
    let text = read_text_lf(&path)?;
    serde_json::from_str(&text).map_err(|err| {
        ForceError(format!(
            "{}: no readable report.json ({err})",
            work.display()
        ))
    })
}

/// Build the captured record fields from `report`, `fixture`, and its parsed document.
pub fn captured(report: &Value, fixture: &Path, document: &Value) -> Result<Value, String> {
    let outcome = document.get("outcome").and_then(Value::as_object);
    let truncated = outcome
        .and_then(|o| o.get("truncated"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let report_outcome = report.get("outcome").cloned().unwrap_or(Value::Null);
    let final_outcome = if truncated {
        json!("truncated")
    } else {
        report_outcome.clone()
    };
    let rounds = document
        .get("rounds")
        .and_then(Value::as_array)
        .map(Vec::len)
        .unwrap_or(0);
    let size = fs::metadata(fixture)
        .map_err(|err| format!("stat {}: {err}", fixture.display()))?
        .len();
    let digest = sha256(fixture).map_err(|err| err.to_string())?;
    let selector = report.get("selector");
    Ok(json!({
        "status": "captured",
        "stage": "extracted",
        "error": Value::Null,
        "selector": {
            "group": selector.and_then(|s| s.get("group")).cloned().unwrap_or(Value::Null),
            "kind": selector.and_then(|s| s.get("kind")).cloned().unwrap_or(Value::Null),
            "entry": selector.and_then(|s| s.get("entry")).cloned().unwrap_or(Value::Null),
            "label": selector.and_then(|s| s.get("label")).cloned().unwrap_or(Value::Null),
        },
        "durable": report.get("durable").cloned().unwrap_or(Value::Null),
        "max_rounds": report.get("max_rounds").cloned().unwrap_or(Value::Null),
        "outcome": final_outcome,
        "report_outcome": report_outcome,
        "truncated": truncated,
        "rounds": rounds,
        "rounds_captured": outcome.and_then(|o| o.get("rounds_captured")).cloned().unwrap_or(Value::Null),
        "cut_frame": report.get("cut_frame").cloned().unwrap_or(Value::Null),
        "abilities": report.get("abilities").cloned().unwrap_or(Value::Null),
        "enemies": report.get("enemies").cloned().unwrap_or(Value::Null),
        "capture": {
            "battle_first": report.get("battle_first").cloned().unwrap_or(Value::Null),
            "battle_last": report.get("battle_last").cloned().unwrap_or(Value::Null),
            "start_frame": report.get("start_frame").cloned().unwrap_or(Value::Null),
            "log_sha256": report.get("log_sha256").cloned().unwrap_or(Value::Null),
            "trace_sha256": report.get("trace_sha256").cloned().unwrap_or(Value::Null),
        },
        "fixture": {
            "path": relative(fixture, &repo_root()),
            "sha256": digest,
            "bytes": size,
        },
    }))
}

/// Schedule the shared runner with an injectable executor and adapt its receipt
/// to the Motavia sweep census record.
pub fn run_formation_with<F>(
    entry: &Formation,
    options: &Options,
    mut execute: F,
) -> Result<Value, String>
where
    F: FnMut(&[String], &Path) -> Result<CommandResult, String>,
{
    let case = case_for(entry, options);
    let result = capture_runner::run_case_with(
        &case,
        &options.work,
        &options.fixtures,
        true,
        true,
        Some(&options.scout()),
        &mut execute,
    )?;
    let attempt = result
        .get("attempts")
        .and_then(Value::as_array)
        .and_then(|a| a.last())
        .ok_or_else(|| "run_case produced no attempt".to_owned())?;
    let mut record = entry.as_json();
    let map = record.as_object_mut().unwrap();
    let stage = attempt
        .get("stage")
        .and_then(Value::as_str)
        .unwrap_or("capture");
    map.insert("status".to_owned(), json!("failed"));
    map.insert("stage".to_owned(), json!(stage));
    map.insert(
        "commands".to_owned(),
        attempt
            .get("commands")
            .cloned()
            .unwrap_or_else(|| json!({})),
    );
    for (stage_key, out_key) in [("force", "force_status"), ("extract", "extract_status")] {
        if let Some(exit) = attempt.get(stage_key).and_then(|s| s.get("exit")) {
            map.insert(out_key.to_owned(), exit.clone());
        }
    }
    if result.get("status").and_then(Value::as_str) != Some("captured") {
        let log_name = if stage == "capture" {
            "force.log"
        } else {
            "extract.log"
        };
        let log = options.work.join(&case.name).join(log_name);
        let base_err = attempt
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("capture failed");
        map.insert(
            "error".to_owned(),
            json!(format!("{base_err}\n{}", tail(&log, 12))),
        );
        return Ok(record);
    }
    let fixture_str = result
        .get("fixture")
        .and_then(Value::as_str)
        .ok_or_else(|| "captured result missing fixture path".to_owned())?;
    let fixture = PathBuf::from(fixture_str);
    let report = load_report(&options.work.join(&case.name)).map_err(|err| err.to_string())?;
    let doc_text = read_text_lf(&fixture).map_err(|err| err.to_string())?;
    let doc: Value = serde_json::from_str(&doc_text)
        .map_err(|err| format!("parsing {}: {err}", fixture.display()))?;
    let extra = captured(&report, &fixture, &doc)?;
    if let Some(extra_obj) = extra.as_object() {
        for (k, v) in extra_obj {
            map.insert(k.clone(), v.clone());
        }
    }
    Ok(record)
}

/// Run one formation with the default subprocess executor.
pub fn run_formation(entry: &Formation, options: &Options) -> Result<Value, String> {
    run_formation_with(entry, options, capture_runner::command)
}

/// Whether this formation's fixture is on disk and matches the recorded hash.
#[must_use]
pub fn is_captured(record: &Value, options: &Options) -> bool {
    if record.get("status").and_then(Value::as_str) != Some("captured") {
        return false;
    }
    let Some(formation) = record.get("formation").and_then(Value::as_i64) else {
        return false;
    };
    let fixture = fixture_path(options, formation);
    if !fixture.exists() {
        return false;
    }
    let expected = record
        .get("fixture")
        .and_then(|f| f.get("sha256"))
        .and_then(Value::as_str);
    let Ok(actual) = sha256(&fixture) else {
        return false;
    };
    expected == Some(actual.as_str())
}
