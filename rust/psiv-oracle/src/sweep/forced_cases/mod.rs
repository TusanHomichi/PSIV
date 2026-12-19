//! Forced-capture recipes: one `psiv-oracle force` capture and one fixture per case.
//!
//! Shared machinery for `arc`, `zelan`, `air_castle`, `endgame`, `event_bosses`,
//! and the Motavia sweep (`jobs`). Every command argv is constructed solely in
//! this module (`capture_argv` and `extract_argv`).

mod runner;

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::force::runs::DEFAULT_RAM_MAP_JSON_REL;
use crate::force::{read_text_lf, sha256};
use crate::host_binary::repo_root;
use crate::paths::join_rel;

pub use runner::{
    CommandResult, CommandRunner, ProcessCommandRunner, command, command_with, run_case,
    run_case_with, run_cases, run_cli, utc_now_iso,
};

/// Repository-relative root of committed battle replay fixtures.
pub const FIXTURE_ROOT_REL: &str = "rust/psiv-core/src/battle/replay_fixtures";

/// Return the path to the running `psiv-oracle` executable for argv vectors.
#[must_use]
pub fn oracle_exe() -> String {
    std::env::current_exe()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| "psiv-oracle".to_owned())
}

/// Default `repeats` count for a `Case`.
const fn default_repeats() -> i64 {
    900
}

/// Default `durable` flag for a `Case`.
const fn default_durable() -> bool {
    true
}

/// Default `policy` string for a `Case`.
fn default_policy() -> String {
    "attack".to_owned()
}

/// One committed fixture and the capture it comes from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Case {
    pub name: String,
    #[serde(default)]
    pub note: String,
    /// The enemy ability the capture must show; `None` for a capture kept for
    /// a scripted turn the log files under no ability.
    #[serde(default)]
    pub ability: Option<i64>,
    /// `--max-rounds` of the capture (0 = whole battle).
    pub rounds: i64,
    /// Rounds the fixture keeps when fewer than `rounds`.
    #[serde(default)]
    pub keep: Option<i64>,
    #[serde(default)]
    pub formation: Option<i64>,
    #[serde(default)]
    pub event: Option<i64>,
    #[serde(default)]
    pub delay: i64,
    /// Party-fixture body: `rounds` of commands and optional `defaults` /
    /// `party` / `characters` / `inventory` / `repeat_last`.
    #[serde(default)]
    pub script: Option<Value>,
    /// For an ability whose arm clears `$24(a4)` before the log can see it: the
    /// enemy id its reload seats.
    #[serde(default)]
    pub seated: Option<i64>,
    /// Further abilities the same capture must show.
    #[serde(default)]
    pub also: Vec<i64>,
    #[serde(default = "default_repeats")]
    pub repeats: i64,
    #[serde(default = "default_durable")]
    pub durable: bool,
    #[serde(default)]
    pub augment_cells: bool,
    #[serde(default)]
    pub damage: bool,
    #[serde(default)]
    pub allowed: Option<Vec<i64>>,
    #[serde(default)]
    pub max_delay: Option<i64>,
    #[serde(default)]
    pub vehicle: Option<i64>,
    #[serde(default = "default_policy")]
    pub policy: String,
    #[serde(default)]
    pub base_tape: Option<String>,
    #[serde(default)]
    pub data_dir: Option<String>,
    #[serde(default)]
    pub ram_map: Option<String>,
}

impl Case {
    /// Construct a minimal `Case` with defaults matching Python's dataclass.
    #[must_use]
    pub fn new(
        name: impl Into<String>,
        note: impl Into<String>,
        ability: Option<i64>,
        rounds: i64,
    ) -> Self {
        Self {
            name: name.into(),
            note: note.into(),
            ability,
            rounds,
            keep: None,
            formation: None,
            event: None,
            delay: 0,
            script: None,
            seated: None,
            also: Vec::new(),
            repeats: 900,
            durable: true,
            augment_cells: false,
            damage: false,
            allowed: None,
            max_delay: None,
            vehicle: None,
            policy: "attack".to_owned(),
            base_tape: None,
            data_dir: None,
            ram_map: None,
        }
    }

    /// Validate all structural invariants of a `Case`.
    pub fn check(&self) -> Result<(), String> {
        if self.name.is_empty()
            || self.name == "."
            || self.name == ".."
            || self.name.contains('/')
            || self.name.contains('\\')
            || Path::new(&self.name).file_name().and_then(|s| s.to_str())
                != Some(self.name.as_str())
        {
            return Err("case names must be basenames".to_owned());
        }
        if self.formation.is_some() == self.event.is_some() {
            return Err("case needs exactly one formation or event".to_owned());
        }
        let kept = self.kept();
        if self.rounds < 0
            || self.keep.is_some_and(|k| k <= 0)
            || (self.rounds > 0 && !(1 <= kept && kept <= self.rounds))
        {
            return Err(
                "case needs nonnegative rounds (0 = whole battle); bounded keep must be 1..rounds"
                    .to_owned(),
            );
        }
        if self.delay < 0 || self.max_delay.is_some_and(|m| m < self.delay) {
            return Err("case delay range must be nonnegative and ordered".to_owned());
        }
        if self.event.is_some()
            && self.script.is_some()
            && self.max_delay.is_some_and(|m| m != self.delay)
        {
            return Err(
                "scripted event delays do not reliably shift rolls; lengthen rounds or change commands"
                    .to_owned(),
            );
        }
        Ok(())
    }

    /// Number of rounds the extracted fixture keeps.
    #[must_use]
    pub fn kept(&self) -> i64 {
        self.keep.unwrap_or(self.rounds)
    }

    /// Every ability the kept rounds must show (empty for a `seated` or
    /// ability-free case).
    #[must_use]
    pub fn required(&self) -> Vec<i64> {
        if self.seated.is_some() {
            return Vec::new();
        }
        let Some(ability) = self.ability else {
            return Vec::new();
        };
        let mut out = Vec::with_capacity(1 + self.also.len());
        out.push(ability);
        out.extend_from_slice(&self.also);
        out
    }
}

/// The `defend` command map for each named party slot.
#[must_use]
pub fn defend(slots: &[i64]) -> serde_json::Map<String, Value> {
    let mut map = serde_json::Map::new();
    for &slot in slots {
        map.insert(slot.to_string(), json!({ "command": "defend" }));
    }
    map
}

/// Helper to merge a base command map with `defend` slots.
#[must_use]
pub fn round_with_defend(
    mut commands: serde_json::Map<String, Value>,
    defend_slots: &[i64],
) -> Value {
    for &slot in defend_slots {
        commands.insert(slot.to_string(), json!({ "command": "defend" }));
    }
    Value::Object(commands)
}

/// Build the `psiv-oracle force ...` argv vector for `case`.
pub fn capture_argv(case: &Case, work: &Path, scout: Option<&Path>) -> Result<Vec<String>, String> {
    case.check()?;
    let mut argv = vec![oracle_exe(), "force".to_owned()];
    if let Some(event) = case.event {
        argv.push("--event".to_owned());
        argv.push(event.to_string());
    } else if let Some(formation) = case.formation {
        argv.push("--formation".to_owned());
        argv.push(format!("0x{formation:X}"));
    }
    let out = work.join(&case.name);
    argv.extend([
        "--max-rounds".to_owned(),
        case.rounds.to_string(),
        "--delay".to_owned(),
        case.delay.to_string(),
        "--out".to_owned(),
        out.to_string_lossy().into_owned(),
    ]);
    if case.durable {
        argv.push("--durable".to_owned());
    }
    if let Some(vehicle) = case.vehicle {
        argv.push("--vehicle".to_owned());
        argv.push(vehicle.to_string());
    }
    if let Some(ref base_tape) = case.base_tape {
        argv.push("--base-tape".to_owned());
        argv.push(base_tape.clone());
    }
    if let Some(ref data_dir) = case.data_dir {
        argv.push("--data-dir".to_owned());
        argv.push(data_dir.clone());
    }
    if let Some(ref ram_map) = case.ram_map {
        argv.push("--ram-map".to_owned());
        argv.push(ram_map.clone());
    }
    argv.extend([
        "--policy".to_owned(),
        case.policy.clone(),
        "--repeats".to_owned(),
        case.repeats.to_string(),
    ]);
    for ability in case.required() {
        argv.push("--require-ability".to_owned());
        argv.push(format!("0x{ability:X}"));
    }
    let Some(ref script) = case.script else {
        let scout_path = scout
            .map(Path::to_path_buf)
            .unwrap_or_else(|| work.join("scout.json"));
        argv.push("--scout".to_owned());
        argv.push(scout_path.to_string_lossy().into_owned());
        return Ok(argv);
    };

    let scout_path = scout
        .map(Path::to_path_buf)
        .unwrap_or_else(|| work.join("script-scout.json"));
    let scout_text = read_text_lf(&scout_path).map_err(|err| err.to_string())?;
    let facts: Value = serde_json::from_str(&scout_text)
        .map_err(|err| format!("parsing {}: {err}", scout_path.display()))?;
    let state_path = facts
        .get("script_state")
        .and_then(|s| s.get("path"))
        .and_then(Value::as_str)
        .ok_or_else(|| format!("{}: missing script_state.path", scout_path.display()))?;
    let expected_sha = facts
        .get("script_state")
        .and_then(|s| s.get("sha256"))
        .and_then(Value::as_str)
        .ok_or_else(|| format!("{}: missing script_state.sha256", scout_path.display()))?;
    let raw = fs::read(state_path).map_err(|err| format!("reading {state_path}: {err}"))?;
    if crate::force::sha256_bytes(&raw) != expected_sha {
        return Err(format!(
            "{}: the cached script state changed",
            scout_path.display()
        ));
    }
    fs::create_dir_all(&out).map_err(|err| format!("creating {}: {err}", out.display()))?;
    let commands_path = out.join("commands.json");
    let repeat_last = script
        .get("repeat_last")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let rounds = script
        .get("rounds")
        .cloned()
        .ok_or_else(|| "script missing 'rounds'".to_owned())?;
    let mut commands_text = serde_json::to_string_pretty(&json!({
        "rounds": rounds,
        "repeat_last": repeat_last,
    }))
    .map_err(|err| format!("serializing commands.json: {err}"))?;
    commands_text.push('\n');
    fs::write(&commands_path, commands_text)
        .map_err(|err| format!("writing {}: {err}", commands_path.display()))?;

    let battle_first = facts
        .get("battle_first")
        .and_then(Value::as_i64)
        .ok_or_else(|| format!("{}: missing battle_first", scout_path.display()))?;
    argv.extend([
        "--scout".to_owned(),
        scout_path.to_string_lossy().into_owned(),
        "--party-script".to_owned(),
        commands_path.to_string_lossy().into_owned(),
    ]);
    for spec in super::party_fixture::patches(script, &raw, battle_first + 1)? {
        argv.push("--ram-patch".to_owned());
        argv.push(spec);
    }
    Ok(argv)
}

/// Build the `psiv-oracle fixture ...` argv vector for `case`.
pub fn extract_argv(
    case: &Case,
    work: &Path,
    out: &Path,
    report: Option<&Value>,
) -> Result<Vec<String>, String> {
    let loaded_report: Value;
    let report = match report {
        Some(r) => r,
        None => {
            let path = work.join(&case.name).join("report.json");
            let text = read_text_lf(&path).map_err(|err| err.to_string())?;
            loaded_report = serde_json::from_str(&text)
                .map_err(|err| format!("parsing {}: {err}", path.display()))?;
            &loaded_report
        }
    };
    let req_str = |key: &str| -> Result<String, String> {
        report
            .get(key)
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| format!("report missing string {key}"))
    };
    let req_int = |key: &str| -> Result<i64, String> {
        report
            .get(key)
            .and_then(Value::as_i64)
            .ok_or_else(|| format!("report missing integer {key}"))
    };
    let mut argv = vec![
        oracle_exe(),
        "fixture".to_owned(),
        "--trace".to_owned(),
        req_str("trace")?,
        "--log".to_owned(),
        req_str("log")?,
        "--out".to_owned(),
        out.to_string_lossy().into_owned(),
        "--tape".to_owned(),
        req_str("tape")?,
        "--battle-first".to_owned(),
        req_int("battle_first")?.to_string(),
        "--battle-last".to_owned(),
        req_int("battle_last")?.to_string(),
        "--max-rounds".to_owned(),
        case.kept().to_string(),
        "--minified".to_owned(),
    ];
    if let Some(script_ram_map) = report.get("script_ram_map").and_then(Value::as_str)
        && !script_ram_map.is_empty()
    {
        argv.extend([
            "--ram-map".to_owned(),
            script_ram_map.to_owned(),
            "--start-ram".to_owned(),
            req_str("start_ram")?,
            "--start-ram-sha256".to_owned(),
            req_str("start_ram_sha256")?,
        ]);
    } else {
        let default_map = case.ram_map.clone().unwrap_or_else(|| {
            join_rel(&repo_root(), DEFAULT_RAM_MAP_JSON_REL)
                .to_string_lossy()
                .into_owned()
        });
        argv.extend(["--ram-map".to_owned(), default_map]);
    }
    if let Some(durable) = report.get("durable").filter(|v| !v.is_null())
        && let Some(hp) = durable.get("hp").and_then(Value::as_i64)
    {
        argv.extend(["--hp-patch".to_owned(), hp.to_string()]);
    }
    if let Some(event) = case.event {
        argv.extend(["--event-battle".to_owned(), event.to_string()]);
    }
    Ok(argv)
}

/// The kept rounds that end with `enemy` in a slot it did not start in.
#[must_use]
pub fn seated_in(fixture: &Value, enemy: i64) -> Vec<i64> {
    let mut start: BTreeMap<i64, i64> = BTreeMap::new();
    if let Some(enemies) = fixture
        .get("formation")
        .and_then(|f| f.get("enemies"))
        .and_then(Value::as_array)
    {
        for entry in enemies {
            if let (Some(id), Some(enemy_id)) = (
                entry.get("id").and_then(Value::as_i64),
                entry.get("enemy_id").and_then(Value::as_i64),
            ) {
                start.insert(id, enemy_id);
            }
        }
    }
    let mut found = std::collections::BTreeSet::new();
    if let Some(rounds) = fixture.get("rounds").and_then(Value::as_array) {
        for round in rounds {
            let Some(round_no) = round.get("round").and_then(Value::as_i64) else {
                continue;
            };
            if let Some(states) = round.get("state_after").and_then(Value::as_array) {
                for state in states {
                    let Some(id) = state.get("id").and_then(Value::as_i64) else {
                        continue;
                    };
                    if id > 5
                        && state.get("enemy_id").and_then(Value::as_i64) == Some(enemy)
                        && start.get(&id) != Some(&enemy)
                    {
                        found.insert(round_no);
                    }
                }
            }
        }
    }
    found.into_iter().collect()
}

/// The kept rounds in which an enemy action ran `ability`.
#[must_use]
pub fn used_in(fixture: &Value, ability: i64) -> Vec<i64> {
    let mut found = std::collections::BTreeSet::new();
    if let Some(rounds) = fixture.get("rounds").and_then(Value::as_array) {
        for round in rounds {
            let Some(round_no) = round.get("round").and_then(Value::as_i64) else {
                continue;
            };
            if let Some(actions) = round.get("actions").and_then(Value::as_array) {
                for action in actions {
                    if action
                        .get("actor")
                        .and_then(Value::as_i64)
                        .is_some_and(|a| a > 5)
                        && action.get("ability").and_then(Value::as_i64) == Some(ability)
                    {
                        found.insert(round_no);
                    }
                }
            }
        }
    }
    found.into_iter().collect()
}

/// Each required ability's rounds, or `None` when one is missing. A `seated`
/// case is keyed by the seated enemy instead.
#[must_use]
pub fn observed(case: &Case, fixture: &Value) -> Option<BTreeMap<i64, Vec<i64>>> {
    if let Some(seated) = case.seated {
        let rounds = seated_in(fixture, seated);
        if rounds.is_empty() {
            return None;
        }
        let mut out = BTreeMap::new();
        out.insert(seated, rounds);
        return Some(out);
    }
    if case.ability.is_none() {
        return Some(BTreeMap::new());
    }
    let mut found = BTreeMap::new();
    for ability in case.required() {
        let rounds = used_in(fixture, ability);
        if rounds.is_empty() {
            return None;
        }
        found.insert(ability, rounds);
    }
    Some(found)
}

/// Markdown summary table of committed captures.
pub fn captures_table(cases: &[Case], work: &Path, fixtures: &Path) -> Result<String, String> {
    let mut rows = vec![
        "| fixture | battle | enemy abilities observed (rounds) | rounds kept | outcome | trace sha256 |"
            .to_owned(),
        "|---|---|---|---|---|---|".to_owned(),
    ];
    for case in cases {
        let path = fixtures.join(format!("{}.json", case.name));
        let mut report_path = work.join(&case.name).join("report.json");
        let receipt_path = work.join(format!("{}.receipt.json", case.name));
        if receipt_path.exists() {
            let text = read_text_lf(&receipt_path).map_err(|err| err.to_string())?;
            let receipt: Value = serde_json::from_str(&text)
                .map_err(|err| format!("parsing {}: {err}", receipt_path.display()))?;
            if receipt.get("status").and_then(Value::as_str) == Some("captured")
                && let Some(rp) = receipt.get("report").and_then(Value::as_str)
            {
                report_path = PathBuf::from(rp);
            }
        }
        if !path.exists() || !report_path.exists() {
            continue;
        }
        let fixture_text = read_text_lf(&path).map_err(|err| err.to_string())?;
        let fixture: Value = serde_json::from_str(&fixture_text)
            .map_err(|err| format!("parsing {}: {err}", path.display()))?;
        let report_text = read_text_lf(&report_path).map_err(|err| err.to_string())?;
        let report: Value = serde_json::from_str(&report_text)
            .map_err(|err| format!("parsing {}: {err}", report_path.display()))?;
        let battle = match case.event {
            Some(ev) => format!("event {ev}"),
            None => format!("`${:X}`", case.formation.unwrap_or(0)),
        };
        let mut seen: BTreeMap<i64, std::collections::BTreeSet<i64>> = BTreeMap::new();
        let rounds = fixture
            .get("rounds")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        for round in rounds {
            let round_no = round.get("round").and_then(Value::as_i64).unwrap_or(0);
            if let Some(actions) = round.get("actions").and_then(Value::as_array) {
                for action in actions {
                    if action
                        .get("actor")
                        .and_then(Value::as_i64)
                        .is_some_and(|a| a > 5)
                        && let Some(ability) = action.get("ability").and_then(Value::as_i64)
                        && ability != 0
                    {
                        seen.entry(ability).or_default().insert(round_no);
                    }
                }
            }
        }
        let shown = if seen.is_empty() {
            "-".to_owned()
        } else {
            seen.into_iter()
                .map(|(ability, rset)| {
                    let rs: Vec<String> = rset.into_iter().map(|r| r.to_string()).collect();
                    format!("`${ability:02X}` ({})", rs.join(", "))
                })
                .collect::<Vec<_>>()
                .join(", ")
        };
        let outcome = fixture.get("outcome").and_then(Value::as_object);
        let verdict = ["victory", "defeat", "truncated"]
            .into_iter()
            .find(|&key| {
                outcome
                    .and_then(|o| o.get(key))
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
            })
            .unwrap_or("-");
        let trace_sha = report
            .get("trace_sha256")
            .and_then(Value::as_str)
            .unwrap_or("");
        let trace_short: String = trace_sha.chars().take(12).collect();
        rows.push(format!(
            "| `{}` | {battle} | {shown} | {} | {verdict} | {trace_short} |",
            case.name,
            rounds.len()
        ));
    }
    Ok(rows.join("\n"))
}

/// Read common `Case` objects, accepting the legacy flat party-case body.
pub fn load_cases(path: &Path) -> Result<Vec<Case>, String> {
    let text = read_text_lf(path).map_err(|err| err.to_string())?;
    let items: Vec<Value> =
        serde_json::from_str(&text).map_err(|err| format!("parsing {}: {err}", path.display()))?;
    let mut cases = Vec::with_capacity(items.len());
    let mut names = std::collections::BTreeSet::new();
    for source in items {
        let Some(mut row) = source.as_object().cloned() else {
            return Err("case entry must be a JSON object".to_owned());
        };
        row.entry("note".to_owned())
            .or_insert_with(|| Value::String(String::new()));
        row.entry("ability".to_owned()).or_insert(Value::Null);
        if let Some(rounds_val) = row.get("rounds").filter(|v| v.is_array()).cloned() {
            let mut script = serde_json::Map::new();
            script.insert("rounds".to_owned(), rounds_val);
            for key in ["defaults", "party", "characters", "inventory"] {
                if let Some(val) = row.remove(key) {
                    script.insert(key.to_owned(), val);
                }
            }
            script.insert("repeat_last".to_owned(), Value::Bool(false));
            let len = script["rounds"].as_array().map(Vec::len).unwrap_or(0) as i64;
            row.insert("script".to_owned(), Value::Object(script));
            row.insert("rounds".to_owned(), Value::from(len));
            row.insert("durable".to_owned(), Value::Bool(false));
        }
        if let Some(first_delay) = row.remove("first_delay") {
            row.insert("delay".to_owned(), first_delay);
        }
        let case: Case = serde_json::from_value(Value::Object(row))
            .map_err(|err| format!("invalid case: {err}"))?;
        case.check()?;
        if !names.insert(case.name.clone()) {
            return Err("case names must be distinct".to_owned());
        }
        cases.push(case);
    }
    Ok(cases)
}

/// Validate an extracted fixture against `case`'s acceptance predicates.
pub fn validate(case: &Case, fixture: &Value) -> Result<(), String> {
    if observed(case, fixture).is_none() {
        return Err("required enemy ability or seated enemy absent in kept rounds".to_owned());
    }
    if let Some(ref script) = case.script {
        let mut sliced = script.clone();
        if case.kept() > 0
            && let Some(rounds) = sliced.get("rounds").and_then(Value::as_array)
        {
            let keep = case.kept() as usize;
            let limited: Vec<Value> = rounds.iter().take(keep).cloned().collect();
            if let Some(obj) = sliced.as_object_mut() {
                obj.insert("rounds".to_owned(), Value::Array(limited));
            }
        }
        super::party_fixture::require_executed(&sliced, fixture)?;
    }
    if case.damage
        && case
            .required()
            .into_iter()
            .any(|ability| super::capture_checks::observed_rounds(fixture, ability).is_empty())
    {
        return Err("required damage ability absent in kept rounds".to_owned());
    }
    if let Some(ref allowed) = case.allowed {
        let set: std::collections::BTreeSet<i64> = allowed.iter().copied().collect();
        if !super::capture_checks::out_of_lane(fixture, &set).is_empty() {
            return Err("kept rounds include an ability outside the case's set".to_owned());
        }
    }
    Ok(())
}

/// Compute a deterministic SHA-256 fingerprint for a `Case`.
pub(super) fn case_fingerprint(case: &Case) -> Result<String, String> {
    let val = serde_json::to_value(case).map_err(|err| format!("serializing case: {err}"))?;
    let bytes = serde_json::to_vec(&val).map_err(|err| format!("serializing case: {err}"))?;
    Ok(crate::force::sha256_bytes(&bytes))
}

pub(super) fn verify_file_hash(report: &Value, key: &str) -> Result<(), String> {
    let path_str = report
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("report missing {key}"))?;
    let expected = report
        .get(format!("{key}_sha256"))
        .and_then(Value::as_str)
        .ok_or_else(|| format!("report missing {key}_sha256"))?;
    let actual = sha256(Path::new(path_str)).map_err(|err| err.to_string())?;
    if actual != expected {
        return Err(format!("capture {key} hash changed: {path_str}"));
    }
    Ok(())
}
