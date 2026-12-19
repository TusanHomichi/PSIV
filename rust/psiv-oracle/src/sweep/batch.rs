//! The batch: every formation, at most N captures at once, recorded as it goes.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde_json::{Value, json};

use super::forced_cases::{CommandRunner, ProcessCommandRunner, command_with};
use super::jobs::{self, Options};
use super::plan::Formation;
use crate::force::read_text_lf;
use crate::host_binary::repo_root;

/// `sweep_motavia.json`, beside the sweep's own working directory.
#[must_use]
pub fn record_path(out: &Path) -> PathBuf {
    out.join("sweep_motavia.json")
}

/// A sweep's state: the list, the record, and atomic persistence.
pub struct Sweep {
    pub out: PathBuf,
    pub options: Options,
    pub formations: Vec<Formation>,
    pub source: Value,
    pub path: PathBuf,
    records: Mutex<BTreeMap<i64, Value>>,
}

impl Sweep {
    /// Create a sweep state and load any previous `sweep_motavia.json`.
    #[must_use]
    pub fn new(out: PathBuf, options: Options, formations: Vec<Formation>, source: Value) -> Self {
        let path = record_path(&out);
        let sweep = Self {
            out,
            options,
            formations,
            source,
            path,
            records: Mutex::new(BTreeMap::new()),
        };
        sweep.load();
        sweep
    }

    /// Load the previous run's record, if present and readable.
    pub fn load(&self) {
        if !self.path.exists() {
            return;
        }
        let Ok(text) = read_text_lf(&self.path) else {
            return;
        };
        let Ok(document) = serde_json::from_str::<Value>(&text) else {
            return;
        };
        let Some(items) = document.get("formations").and_then(Value::as_array) else {
            return;
        };
        let mut records = self.records.lock().unwrap();
        for record in items {
            if let Some(id) = record.get("formation").and_then(Value::as_i64) {
                records.insert(id, record.clone());
            }
        }
    }

    /// Formations that still need to run.
    #[must_use]
    pub fn pending(&self, force: bool) -> Vec<Formation> {
        let records = self.records.lock().unwrap();
        self.formations
            .iter()
            .filter(|entry| {
                if !force
                    && let Some(record) = records.get(&entry.formation)
                    && jobs::is_captured(record, &self.options)
                {
                    return false;
                }
                true
            })
            .cloned()
            .collect()
    }

    /// Run pending formations using the default subprocess runner.
    pub fn run(
        &self,
        jobs_count: usize,
        force: bool,
        limit: usize,
        only: Option<&BTreeSet<i64>>,
    ) -> Result<Value, String> {
        self.run_with(jobs_count, force, limit, only, || ProcessCommandRunner)
    }

    /// Run pending formations using a factory creating one [`CommandRunner`]
    /// per formation task.
    pub fn run_with<R, F>(
        &self,
        jobs_count: usize,
        force: bool,
        limit: usize,
        only: Option<&BTreeSet<i64>>,
        make_runner: F,
    ) -> Result<Value, String>
    where
        R: CommandRunner,
        F: Fn() -> R + Sync,
    {
        fs::create_dir_all(&self.options.fixtures)
            .map_err(|err| format!("creating {}: {err}", self.options.fixtures.display()))?;
        let pending_all = self.pending(force);
        let skipped = self.formations.len().saturating_sub(pending_all.len());
        let mut todo: Vec<Formation> = pending_all
            .into_iter()
            .filter(|entry| only.is_none_or(|set| set.is_empty() || set.contains(&entry.formation)))
            .collect();
        if limit > 0 {
            todo.truncate(limit);
        }
        println!(
            "sweep: {} formation(s) in the list, {skipped} already captured, {} to run",
            self.formations.len(),
            todo.len()
        );
        if let Some((first, rest)) = todo.split_first() {
            // Serial warm-up: the shared scout cache is written once before any worker reads it.
            self.one_with(first, &make_runner)?;
            if !rest.is_empty() {
                let workers = jobs_count.max(1);
                let next_idx = Mutex::new(0usize);
                let first_err: Mutex<Option<String>> = Mutex::new(None);
                std::thread::scope(|scope| {
                    for _ in 0..workers.min(rest.len()) {
                        scope.spawn(|| {
                            loop {
                                let idx = {
                                    let mut guard = next_idx.lock().unwrap();
                                    if *guard >= rest.len() {
                                        break;
                                    }
                                    let cur = *guard;
                                    *guard += 1;
                                    cur
                                };
                                if let Err(err) = self.one_with(&rest[idx], &make_runner) {
                                    let mut err_guard = first_err.lock().unwrap();
                                    if err_guard.is_none() {
                                        *err_guard = Some(err);
                                    }
                                    break;
                                }
                            }
                        });
                    }
                });
                if let Some(err) = first_err.into_inner().unwrap() {
                    return Err(err);
                }
            }
        }
        self.write()
    }

    fn one_with<R, F>(&self, entry: &Formation, make_runner: &F) -> Result<Value, String>
    where
        R: CommandRunner,
        F: Fn() -> R,
    {
        let record = jobs::run_formation_with(entry, &self.options, |argv, log| {
            let mut runner = make_runner();
            command_with(argv, log, &mut runner)
        })?;
        {
            let mut records = self.records.lock().unwrap();
            records.insert(entry.formation, record.clone());
            self.write_locked(&records)?;
        }
        let status = record
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("failed");
        if status == "captured" {
            let outcome = record.get("outcome").and_then(Value::as_str).unwrap_or("?");
            let rounds = record.get("rounds").and_then(Value::as_i64).unwrap_or(0);
            let abilities = record
                .get("abilities")
                .filter(|v| !v.is_null() && v.as_object().is_some_and(|m| !m.is_empty()))
                .map(Value::to_string)
                .unwrap_or_else(|| "none".to_owned());
            println!(
                "  {:>4} {status:<8} {outcome}, {rounds} round(s), abilities {abilities}",
                entry.hex()
            );
        } else {
            let stage = record.get("stage").and_then(Value::as_str).unwrap_or("?");
            let error = record.get("error").and_then(Value::as_str).unwrap_or("");
            println!("  {:>4} {status:<8} {stage} failed: {error}", entry.hex());
        }
        Ok(record)
    }

    fn summary_locked(&self, records: &BTreeMap<i64, Value>) -> Value {
        let mut captured_count = 0usize;
        let mut failed_count = 0usize;
        let mut truncated_count = 0usize;
        let mut enemies: BTreeMap<i64, usize> = BTreeMap::new();
        let mut abilities: BTreeMap<String, usize> = BTreeMap::new();
        let mut outcomes: BTreeMap<String, usize> = BTreeMap::new();
        let mut failures: Vec<Value> = Vec::new();
        for record in records.values() {
            if record.get("status").and_then(Value::as_str) == Some("captured") {
                captured_count += 1;
                if record
                    .get("truncated")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                {
                    truncated_count += 1;
                }
                if let Some(list) = record.get("enemies").and_then(Value::as_array) {
                    for enemy in list {
                        if let Some(id) = enemy.get("id").and_then(Value::as_i64) {
                            *enemies.entry(id).or_default() += 1;
                        }
                    }
                }
                if let Some(map) = record.get("abilities").and_then(Value::as_object) {
                    for key in map.keys() {
                        *abilities.entry(key.clone()).or_default() += 1;
                    }
                }
                if let Some(outcome) = record.get("outcome").and_then(Value::as_str) {
                    *outcomes.entry(outcome.to_owned()).or_default() += 1;
                }
            } else {
                failed_count += 1;
                failures.push(json!({
                    "formation": record.get("formation").cloned().unwrap_or(Value::Null),
                    "stage": record.get("stage").cloned().unwrap_or(Value::Null),
                    "error": record.get("error").cloned().unwrap_or(Value::Null),
                }));
            }
        }
        let enemies_json: serde_json::Map<String, Value> = enemies
            .into_iter()
            .map(|(k, v)| (k.to_string(), json!(v)))
            .collect();
        json!({
            "formations": self.formations.len(),
            "recorded": records.len(),
            "captured": captured_count,
            "failed": failed_count,
            "truncated": truncated_count,
            "outcomes": outcomes,
            "enemies_seen": enemies_json,
            "abilities_seen": abilities,
            "failures": failures,
        })
    }

    fn document_locked(&self, records: &BTreeMap<i64, Value>) -> Value {
        let ordered: Vec<Value> = self
            .formations
            .iter()
            .filter_map(|entry| records.get(&entry.formation).cloned())
            .collect();
        json!({
            "generated_by": "psiv-oracle sweep",
            "source": self.source,
            "options": {
                "base_tape": self.options.base_tape.to_string_lossy(),
                "policy": self.options.policy,
                "repeats": self.options.repeats,
                "max_rounds": self.options.max_rounds,
                "durable": self.options.durable,
                "fixtures": jobs::relative(&self.options.fixtures, &repo_root()),
            },
            "formations": ordered,
            "summary": self.summary_locked(records),
        })
    }

    fn write_locked(&self, records: &BTreeMap<i64, Value>) -> Result<Value, String> {
        let document = self.document_locked(records);
        if let Some(parent) = self.path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)
                .map_err(|err| format!("creating {}: {err}", parent.display()))?;
        }
        let name = self
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "sweep_motavia.json".to_owned());
        let temp = self
            .path
            .with_file_name(format!(".{name}.{}.tmp", std::process::id()));
        let mut text = serde_json::to_string_pretty(&document)
            .map_err(|err| format!("serializing sweep record: {err}"))?;
        text.push('\n');
        let result = (|| {
            fs::write(&temp, text).map_err(|err| format!("writing {}: {err}", temp.display()))?;
            fs::rename(&temp, &self.path).map_err(|err| {
                format!(
                    "renaming {} to {}: {err}",
                    temp.display(),
                    self.path.display()
                )
            })?;
            Ok(document)
        })();
        if result.is_err() {
            let _ = fs::remove_file(&temp);
        }
        result
    }

    /// Write the record atomically and return its JSON document.
    pub fn write(&self) -> Result<Value, String> {
        let records = self.records.lock().unwrap();
        self.write_locked(&records)
    }
}
