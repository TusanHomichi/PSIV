//! Flash-only attack verdict rules, receipt census parsing, case environment
//! isolation, and atomic `receipt.json` publication (`#887`).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::certification::bevy::CaptureBackendKind;
use crate::certification::provenance::{GitProvenance, display_path, utc_stamp, write_json_atomic};
use crate::native_rss::json_int_or_whole_float as json_whole_i64;
use crate::run_root::RunRootRecord;

use super::WHITE;

/// One flash-attack verification case (`NAME=HEX_FORMATION`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlashAttackCase {
    pub name: String,
    pub formation: u16,
}

impl FlashAttackCase {
    /// Construct a named formation case.
    #[must_use]
    pub fn new(name: impl Into<String>, formation: u16) -> Self {
        Self {
            name: name.into(),
            formation,
        }
    }

    /// Formation formatted as `0x012` (matching Python `f"{formation:#05x}"`).
    #[must_use]
    pub fn formation_hex(&self) -> String {
        format!("{:#05x}", self.formation)
    }
}

fn parse_rgba(value: &Value) -> Option<[i64; 4]> {
    let items = value.as_array()?;
    if items.len() != 4 {
        return None;
    }
    let channel = |value| json_whole_i64(value).filter(|n| (0..=255).contains(n));
    Some([
        channel(&items[0])?,
        channel(&items[1])?,
        channel(&items[2])?,
        channel(&items[3])?,
    ])
}

fn format_rgba(rgba: [i64; 4]) -> String {
    format!("[{}, {}, {}, {}]", rgba[0], rgba[1], rgba[2], rgba[3])
}

fn format_json_scalar(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => "None".to_owned(),
        Some(v) => json_whole_i64(v)
            .map(|n| n.to_string())
            .or_else(|| v.as_str().map(str::to_owned))
            .unwrap_or_else(|| v.to_string()),
    }
}

/// Load every enemy id named by `oracle/fixtures/battle_animation_remainder.json`:
/// the records whose attack art `#214` defers to the flash-only branch.
pub fn load_receipt_enemy_ids(path: &Path) -> Result<BTreeSet<i64>, String> {
    let meta = fs::symlink_metadata(path)
        .map_err(|error| format!("cannot inspect receipts {}: {error}", path.display()))?;
    if meta.file_type().is_symlink() {
        return Err(format!(
            "refusing symbolic link receipts {}",
            path.display()
        ));
    }
    if !meta.is_file() {
        return Err(format!("receipts {} is not a regular file", path.display()));
    }
    let text = fs::read_to_string(path)
        .map_err(|error| format!("cannot read receipts {}: {error}", path.display()))?;
    let parsed: Value = serde_json::from_str(&text)
        .map_err(|error| format!("invalid JSON in receipts {}: {error}", path.display()))?;
    let receipts = parsed
        .as_object()
        .and_then(|obj| obj.get("receipts"))
        .and_then(Value::as_array)
        .ok_or_else(|| format!("receipts {} missing `receipts` array", path.display()))?;
    if receipts.is_empty() {
        return Err(format!(
            "receipts {} has no receipt entries",
            path.display()
        ));
    }
    let mut ids = BTreeSet::new();
    for (index, entry) in receipts.iter().enumerate() {
        let enemy_ids = entry
            .as_object()
            .and_then(|obj| obj.get("enemy_ids"))
            .and_then(Value::as_array)
            .ok_or_else(|| {
                format!(
                    "receipts {} entry {index} missing `enemy_ids` array",
                    path.display()
                )
            })?;
        for raw_id in enemy_ids {
            let id = json_whole_i64(raw_id).ok_or_else(|| {
                format!(
                    "receipts {} entry {index} has non-integer enemy id {raw_id}",
                    path.display()
                )
            })?;
            ids.insert(id);
        }
    }
    if ids.is_empty() {
        return Err(format!("receipts {} lists no enemy ids", path.display()));
    }
    Ok(ids)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FlashAttackHost {
    Godot,
    Bevy,
}

fn is_lower_sha256_hex(value: Option<&Value>) -> Option<&str> {
    let hex = value.and_then(Value::as_str)?;
    (hex.len() == 64 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))).then_some(hex)
}

/// Evaluate the Godot driver's JSON `report` against `expected` receipt enemy
/// ids and `attacks` required flash-only attacks. Returns an empty list on pass.
#[must_use]
pub fn verdict(report: &Value, expected: &BTreeSet<i64>, attacks: usize) -> Vec<String> {
    evaluate_verdict(report, expected, attacks, FlashAttackHost::Godot)
}

/// Evaluate the Bevy host's JSON `report` against `expected` receipt enemy ids
/// and `attacks` required flash-only attacks. Returns an empty list on pass.
#[must_use]
pub fn bevy_verdict(report: &Value, expected: &BTreeSet<i64>, attacks: usize) -> Vec<String> {
    evaluate_verdict(report, expected, attacks, FlashAttackHost::Bevy)
}

fn evaluate_verdict(
    report: &Value,
    expected: &BTreeSet<i64>,
    attacks: usize,
    host: FlashAttackHost,
) -> Vec<String> {
    let mut failures = Vec::new();
    let Some(obj) = report.as_object() else {
        failures.push("report is not a JSON object".to_owned());
        return failures;
    };

    let complete = obj.get("complete").and_then(Value::as_bool) == Some(true);
    if !complete {
        let reason = obj
            .get("reason")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("no reason given");
        failures.push(format!("incomplete: {reason}"));
    }

    match host {
        FlashAttackHost::Godot => {
            if obj.get("orphan_monitor_alive").and_then(Value::as_bool) != Some(true) {
                failures.push("the orphan-node monitor did not count a test orphan".to_owned());
            }
        }
        FlashAttackHost::Bevy => {
            if obj.contains_key("orphan_monitor_alive") {
                failures.push("bevy report must not spoof Godot orphan_monitor_alive".to_owned());
            }
            if obj.get("host").and_then(Value::as_str) != Some("bevy") {
                failures.push("report host is not bevy".to_owned());
            }
            if obj.get("telemetry_flat").and_then(Value::as_bool) != Some(true) {
                failures.push("bevy host telemetry drifted across frames".to_owned());
            }
            if !obj.get("adapter").is_some_and(Value::is_object) {
                failures.push("missing Bevy GPU adapter receipt".to_owned());
            }
        }
    }

    let mut idle = BTreeMap::new();
    match obj.get("idle") {
        Some(Value::Array(items)) => {
            for item in items {
                let (Some(fighter), Some(id), Some(children)) = (
                    json_whole_i64(&item["fighter"]).filter(|n| *n >= 0),
                    json_whole_i64(&item["enemy_id"]).filter(|n| *n >= 0),
                    json_whole_i64(&item["children"]).filter(|n| *n >= 0),
                ) else {
                    failures.push("invalid idle body identity or child count".to_owned());
                    continue;
                };
                if item.get("attack") != Some(&Value::Null)
                    || parse_rgba(&item["tint"]) != Some(WHITE)
                {
                    failures.push(format!(
                        "fighter {fighter} was not idle before the first attack"
                    ));
                }
                if idle.insert(fighter, (id, children)).is_some() {
                    failures.push(format!("duplicate idle fighter {fighter}"));
                }
            }
        }
        None | Some(Value::Null) if !complete => {}
        _ => failures.push("idle is not an array".to_owned()),
    }

    let started: &[Value] = match obj.get("attacks") {
        None | Some(Value::Null) => &[],
        Some(Value::Array(items)) => items.as_slice(),
        Some(_) => {
            failures.push("attacks is not an array".to_owned());
            &[]
        }
    };

    let flashes = started
        .iter()
        .filter(|item| {
            item.as_object()
                .and_then(|entry| entry.get("attack"))
                .and_then(Value::as_str)
                == Some("flash")
        })
        .count();
    if flashes < attacks {
        failures.push(format!("{flashes} flash attacks, not {attacks}"));
    }

    let mut last_tick = 0;
    let mut seen = BTreeSet::new();
    for item in started {
        let Some(entry) = item.as_object() else {
            failures.push(format!("attack entry is not an object: {item}"));
            continue;
        };
        let tick_disp = format_json_scalar(entry.get("tick"));
        let fighter_num = entry.get("fighter").and_then(json_whole_i64);
        let fighter_disp = format_json_scalar(entry.get("fighter"));
        let enemy_num = entry.get("enemy_id").and_then(json_whole_i64);
        let enemy_disp = format_json_scalar(entry.get("enemy_id"));
        let where_text = format!("tick {tick_disp} fighter {fighter_disp} enemy {enemy_disp}");

        let attack_kind = entry.get("attack").and_then(Value::as_str);
        if attack_kind != Some("flash") {
            let kind_disp = format_json_scalar(entry.get("attack"));
            failures.push(format!(
                "{where_text}: drew a {kind_disp} attack, not the flash branch"
            ));
        }

        if enemy_num.is_none_or(|id| !expected.contains(&id)) {
            failures.push(format!(
                "{where_text}: enemy {enemy_disp} is not a receipt enemy"
            ));
        } else if fighter_num.and_then(|f| idle.get(&f)).map(|&(id, _)| id) != enemy_num {
            failures.push(format!(
                "{where_text}: fighter does not match the idle roster"
            ));
        }

        if attack_kind == Some("flash") {
            match (entry.get("tick").and_then(json_whole_i64), fighter_num) {
                (Some(tick), Some(fighter))
                    if tick > 0 && tick >= last_tick && seen.insert((tick, fighter)) =>
                {
                    last_tick = tick;
                }
                _ => failures.push(format!("{where_text}: invalid or repeated flash start")),
            }
            if host == FlashAttackHost::Godot
                && entry.get("orphans").and_then(json_whole_i64) != Some(0)
            {
                failures.push(format!("{where_text}: missing or nonzero orphan count"));
            }
            match entry.get("tint").and_then(parse_rgba) {
                Some(tint) if tint == WHITE => {
                    failures.push(format!(
                        "{where_text}: the flash attack left the body untinted"
                    ));
                }
                Some(_) => {}
                None => {
                    failures.push(format!(
                        "{where_text}: invalid flash tint {}",
                        format_json_scalar(entry.get("tint"))
                    ));
                }
            }
        }

        let got_children = entry.get("children").and_then(json_whole_i64);
        let idle_children = fighter_num
            .and_then(|f| idle.get(&f))
            .map(|&(_, children)| children);
        if got_children.is_none() || got_children != idle_children {
            let got_disp = format_json_scalar(entry.get("children"));
            let idle_disp = idle_children.map_or_else(|| "None".to_owned(), |v| v.to_string());
            failures.push(format!(
                "{where_text}: {got_disp} children, idle {idle_disp}"
            ));
        }
    }

    match host {
        FlashAttackHost::Godot => {
            for key in ["orphans_battle_start", "orphans_max", "orphans_end"] {
                if !complete && key == "orphans_end" {
                    continue;
                }
                let raw = obj.get(key);
                if raw.and_then(json_whole_i64) != Some(0) {
                    let actual = format_json_scalar(raw);
                    failures.push(format!("{key} = {actual}, not 0"));
                }
            }
        }
        FlashAttackHost::Bevy => {
            if complete {
                let captures = obj.get("captures").and_then(Value::as_object);
                let mut hashes = BTreeMap::new();
                for label in ["idle", "flash", "final"] {
                    let digest = captures
                        .and_then(|c| c.get(label))
                        .and_then(Value::as_object)
                        .and_then(|entry| is_lower_sha256_hex(entry.get("rgb_sha256")));
                    match digest {
                        Some(hex) => {
                            hashes.insert(label, hex);
                        }
                        None => {
                            failures.push(format!("missing or invalid {label} capture rgb_sha256"))
                        }
                    }
                }
                if let (Some(idle), Some(flash)) = (hashes.get("idle"), hashes.get("flash"))
                    && idle == flash
                {
                    failures.push("flash capture rgb_sha256 matches idle capture".to_owned());
                }
            }
        }
    }

    let final_bodies: &[Value] = match obj.get("final") {
        None | Some(Value::Null) => &[],
        Some(Value::Array(items)) => items.as_slice(),
        Some(_) => {
            failures.push("final is not an array".to_owned());
            &[]
        }
    };

    let mut cleaned = BTreeSet::new();
    for enemy_val in final_bodies {
        let Some(enemy) = enemy_val.as_object() else {
            failures.push(format!("final body entry is not an object: {enemy_val}"));
            continue;
        };
        let fighter_num = enemy.get("fighter").and_then(json_whole_i64);
        let fighter_disp = format_json_scalar(enemy.get("fighter"));
        let where_text = format!("after cleanup fighter {fighter_disp}");

        if let Some(fighter) = fighter_num
            && (!cleaned.insert(fighter)
                || idle.get(&fighter).map(|&(id, _)| id)
                    != enemy.get("enemy_id").and_then(json_whole_i64))
        {
            failures.push(format!(
                "{where_text}: fighter does not match the idle roster"
            ));
        }
        if enemy.get("attack") != Some(&Value::Null) {
            let attack_disp = format_json_scalar(enemy.get("attack"));
            failures.push(format!("{where_text}: still in a {attack_disp} attack"));
        }

        let tint_raw = enemy.get("tint");
        if tint_raw.and_then(parse_rgba) != Some(WHITE) {
            let tint_disp = match tint_raw.and_then(parse_rgba) {
                Some(rgba) => format_rgba(rgba),
                None => format_json_scalar(tint_raw),
            };
            failures.push(format!(
                "{where_text}: tint {tint_disp}, not {}",
                format_rgba(WHITE)
            ));
        }

        let got_children = enemy.get("children").and_then(json_whole_i64);
        let idle_children = fighter_num
            .and_then(|f| idle.get(&f))
            .map(|&(_, children)| children);
        if got_children.is_none() || got_children != idle_children {
            let got_disp = format_json_scalar(enemy.get("children"));
            let idle_disp = idle_children.map_or_else(|| "None".to_owned(), |v| v.to_string());
            failures.push(format!(
                "{where_text}: {got_disp} children, idle {idle_disp}"
            ));
        }
    }

    if complete && final_bodies.is_empty() {
        failures.push("no enemy body observed after cleanup".to_owned());
    } else if complete && !idle.keys().copied().eq(cleaned) {
        failures.push("enemy roster changed during cleanup".to_owned());
    }

    failures
}

/// Count how many attack records in `report` took the `"flash"` branch.
#[must_use]
pub fn flash_attack_count(report: Option<&Value>) -> usize {
    report
        .and_then(Value::as_object)
        .and_then(|obj| obj.get("attacks"))
        .and_then(Value::as_array)
        .map_or(0, |items| {
            items
                .iter()
                .filter(|item| {
                    item.as_object()
                        .and_then(|entry| entry.get("attack"))
                        .and_then(Value::as_str)
                        == Some("flash")
                })
                .count()
        })
}

/// Build a fresh set of PSIV selectors for this case while preserving
/// unrelated host variables. No player settings, tape or lock markers cross.
pub fn build_case_env(
    inherited: &BTreeMap<String, String>,
    formation: u16,
    saves: &Path,
    report: &Path,
    pack: &Path,
    attacks: usize,
) -> Result<BTreeMap<String, String>, String> {
    let saves_str = path_utf8(saves, "PSIV_SAVE_DIR")?;
    let report_str = path_utf8(report, "PSIV_FLASH_REPORT")?;
    let pack_str = path_utf8(pack, "PSIV_RUNTIME_PACK")?;

    let mut env = BTreeMap::new();
    for (key, value) in inherited {
        if key.starts_with("PSIV_") {
            continue;
        }
        env.insert(key.clone(), value.clone());
    }
    env.insert("PSIV_DEBUG_BATTLE_WINDOW".to_owned(), "top".to_owned());
    env.insert(
        "PSIV_DEBUG_BATTLE_FORMATION".to_owned(),
        format!("{formation:x}"),
    );
    env.insert("PSIV_DEBUG_ROUTE".to_owned(), "1".to_owned());
    env.insert("PSIV_SAVE_DIR".to_owned(), saves_str);
    env.insert("PSIV_FLASH_ATTACKS".to_owned(), attacks.to_string());
    env.insert("PSIV_FLASH_REPORT".to_owned(), report_str);
    env.insert("PSIV_RUNTIME_PACK".to_owned(), pack_str);
    Ok(env)
}

fn path_utf8(path: &Path, label: &str) -> Result<String, String> {
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| format!("{label} path is not valid UTF-8: {}", path.display()))
}

/// Default receipt directory `<root>/build/flash-attack/<YYYYmmddTHHMMSSZ>-<short_sha>`.
#[must_use]
pub fn default_receipt_dir(root: &Path, provenance: &GitProvenance, when: SystemTime) -> PathBuf {
    root.join("build").join("flash-attack").join(format!(
        "{}-{}",
        utc_stamp(when),
        provenance.short_sha
    ))
}

/// Per-case verdict recorded in `receipt.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CaseVerdict {
    pub case: String,
    pub formation: String,
    /// Absent if the case was refused before launch or executed on Bevy.
    pub godot_exit: Option<i32>,
    /// Exit code from `psiv-bevy-preview flash-attack`, absent on Godot runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_exit: Option<i32>,
    pub seconds: f64,
    pub flash_attacks: usize,
    /// SHA-256 digests of verified PNG capture files on Bevy runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub captures_sha256: Option<BTreeMap<String, String>>,
    pub failures: Vec<String>,
    pub pass: bool,
}

/// Complete receipt serialized to `<receipt_dir>/receipt.json`.
#[derive(Debug, Clone, PartialEq)]
pub struct FlashAttackReceipt {
    pub backend: CaptureBackendKind,
    pub git: GitProvenance,
    pub attacks: usize,
    pub interrupted: Option<String>,
    pub run_root: Option<RunRootRecord>,
    pub bevy: Option<Value>,
    pub cases: Vec<CaseVerdict>,
}

impl FlashAttackReceipt {
    pub(super) fn interrupt(&mut self, reason: String) {
        self.interrupted.get_or_insert(reason);
    }

    /// Whether the run completed without interruption and every case passed.
    #[must_use]
    pub fn all_passed(&self) -> bool {
        self.interrupted.is_none()
            && !self.cases.is_empty()
            && self.cases.iter().all(|case| case.pass)
    }

    /// Number of cases that passed.
    #[must_use]
    pub fn passed_count(&self) -> usize {
        self.cases.iter().filter(|case| case.pass).count()
    }

    /// Encode to the JSON object shape emitted by `tools/verify_native_flash_attack.py`
    /// for Godot (adding `interrupted` only on signal/cancellation), or the Bevy
    /// extension with `backend: "bevy"`, `bevy` provenance, and omitted `run_root`.
    pub fn to_json(&self) -> Result<Value, String> {
        for case in &self.cases {
            if !case.seconds.is_finite() || case.seconds < 0.0 {
                return Err(format!(
                    "non-finite seconds for case {}: {}",
                    case.case, case.seconds
                ));
            }
        }
        match self.backend {
            CaptureBackendKind::Godot => {
                if self.run_root.is_none() {
                    return Err(
                        "godot flash-attack receipt requires run_root provenance".to_owned()
                    );
                }
                if self.bevy.is_some() {
                    return Err(
                        "godot flash-attack receipt must not carry bevy provenance".to_owned()
                    );
                }
            }
            CaptureBackendKind::Bevy => {
                if self.bevy.is_none() {
                    return Err("bevy flash-attack receipt requires bevy provenance".to_owned());
                }
                if self.run_root.is_some() {
                    return Err(
                        "bevy flash-attack receipt must not carry godot run_root provenance"
                            .to_owned(),
                    );
                }
            }
        }
        let mut object = Map::new();
        if self.backend == CaptureBackendKind::Bevy {
            object.insert(
                "backend".into(),
                Value::String(self.backend.as_str().to_owned()),
            );
        }
        object.insert(
            "candidate_sha".into(),
            self.git
                .candidate_sha
                .as_ref()
                .map_or(Value::Null, |sha| Value::String(sha.clone())),
        );
        object.insert(
            "short_sha".into(),
            Value::String(self.git.short_sha.clone()),
        );
        object.insert(
            "dirty".into(),
            self.git.dirty.map_or(Value::Null, Value::Bool),
        );
        object.insert(
            "dirty_paths".into(),
            Value::Array(
                self.git
                    .dirty_paths
                    .iter()
                    .cloned()
                    .map(Value::String)
                    .collect(),
            ),
        );
        if let Some(git_error) = &self.git.git_error {
            object.insert("git_error".into(), Value::String(git_error.clone()));
        }
        object.insert("attacks".into(), Value::from(self.attacks));
        if let Some(reason) = &self.interrupted {
            object.insert("interrupted".into(), Value::String(reason.clone()));
        }
        if let Some(run_root) = &self.run_root {
            let run_root_json = run_root
                .to_json()
                .map_err(|error| format!("cannot encode run_root record: {error}"))?;
            object.insert("run_root".into(), run_root_json);
        }
        if let Some(bevy) = &self.bevy {
            object.insert("bevy".into(), bevy.clone());
        }
        let cases_json = serde_json::to_value(&self.cases)
            .map_err(|error| format!("cannot encode cases: {error}"))?;
        object.insert("cases".into(), cases_json);
        Ok(Value::Object(object))
    }

    /// Pretty-printed JSON with trailing newline matching `receipt.json`.
    pub fn to_pretty_json_line(&self) -> Result<String, String> {
        let value = self.to_json()?;
        let mut text = serde_json::to_string_pretty(&value)
            .map_err(|error| format!("cannot serialize receipt.json: {error}"))?;
        text.push('\n');
        Ok(text)
    }
}

/// Atomically publish `<receipt_dir>/receipt.json`.
pub fn write_receipt(receipt_dir: &Path, receipt: &FlashAttackReceipt) -> Result<PathBuf, String> {
    let payload = receipt.to_pretty_json_line()?;
    write_json_atomic(receipt_dir, "receipt.json", &payload)
}

/// Format one case's stdout line matching `tools/verify_native_flash_attack.py`.
#[must_use]
pub fn format_case_line(case: &CaseVerdict) -> String {
    let status = if case.pass { "PASS" } else { "FAIL" };
    let mut line = format!(
        "{:<10} {status} formation {} {} flash attacks, {} s",
        case.case, case.formation, case.flash_attacks, case.seconds
    );
    for failure in &case.failures {
        line.push_str("\n  ");
        line.push_str(failure);
    }
    line
}

/// Format the final summary line matching `tools/verify_native_flash_attack.py`.
#[must_use]
pub fn format_summary_line(
    receipt: &FlashAttackReceipt,
    receipt_dir: &Path,
    root: &Path,
) -> String {
    format!(
        "flash attack: {}/{} cases pass; receipt={}",
        receipt.passed_count(),
        receipt.cases.len(),
        display_path(receipt_dir, root)
    )
}

/// Format the interruption summary line when stopped mid-run.
#[must_use]
pub fn format_interrupted_line(
    reason: &str,
    completed: usize,
    planned: usize,
    receipt_dir: &Path,
    root: &Path,
) -> String {
    format!(
        "flash attack: interrupted ({reason}); {completed}/{planned} cases finished; receipt={}",
        display_path(receipt_dir, root)
    )
}
