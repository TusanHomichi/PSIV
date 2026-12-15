//! Grouping, timing, worker-count, launch schedule, and environment rules.
//!
//! Pairs with identical clone environments replay one deterministic Godot run,
//! so they share one launch (`LaunchGroup`) whose capture schedule saves each
//! pair's frame at its own tick. Launches are ordered longest-first so parallel
//! workers minimize makespan while preserving table order on ties.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use crate::godot::GodotCommandOptions;

use super::flags::{
    CertifyFlags, DEFAULT_JOBS, LAUNCH_BASE_ENV, QUIT_MARGIN, STRIPPED_INHERITED_ENV_KEYS,
    TIMEOUT_BASE_S, TIMEOUT_TICK_DIVISOR,
};
use super::types::{Pair, Region, validate_clone_env_entry, validate_pair_name, validate_pairs};

/// One pair's scheduling input: name, normalized clone environment, and shot tick.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureTask {
    pub name: String,
    pub env: BTreeMap<String, String>,
    pub tick: u64,
}

impl CaptureTask {
    /// Build a validated capture task from a pair in the plan table.
    pub fn from_pair(pair: &Pair<'_>) -> Result<Self, String> {
        pair.validate()?;
        Ok(Self {
            name: pair.name.to_owned(),
            env: pair.env_map()?,
            tick: pair.tick,
        })
    }
}

/// One `(pair, tick)` entry scheduled inside a [`LaunchGroup`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduledItem {
    pub pair: String,
    pub tick: u64,
}

/// One entry written to `<group>-schedule.json` (`PSIV_DEBUG_SHOT_SCHEDULE`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduleEntry {
    pub tick: u64,
    pub shot: PathBuf,
    pub state: PathBuf,
}

impl ScheduleEntry {
    /// Serialize to `{"tick": N, "shot": "...", "state": "..."}`.
    pub fn to_json(&self) -> Result<Value, String> {
        let shot = path_utf8(&self.shot, "capture shot path")?;
        let state = path_utf8(&self.state, "capture state path")?;
        serde_json::to_value(psiv_data::capture::ShotScheduleEntry {
            tick: self.tick,
            shot: shot.to_owned(),
            state: Some(state.to_owned()),
        })
        .map_err(|error| format!("cannot serialize capture schedule: {error}"))
    }
}

/// Per-launch receipt artifact paths derived from a group name and receipt directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchPaths {
    pub schedule: PathBuf,
    pub saves: PathBuf,
    pub run_log: PathBuf,
    pub godot_log: PathBuf,
}

/// One Godot launch: named for its first pair in table order, the environment
/// its pairs share, and their `(pair, tick)` captures in ascending tick order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchGroup {
    pub name: String,
    pub env: BTreeMap<String, String>,
    pub items: Vec<ScheduledItem>,
}

impl LaunchGroup {
    /// The highest scheduled tick in this launch.
    #[must_use]
    pub fn last_tick(&self) -> u64 {
        self.items.last().map_or(0, |item| item.tick)
    }

    /// `--quit-after` frame count for this launch (`last_tick + QUIT_MARGIN`).
    pub fn quit_after(&self) -> Result<u64, String> {
        quit_after_ticks(self.last_tick())
    }

    /// Timeout budget in seconds for this launch.
    #[must_use]
    pub fn timeout_s(&self) -> u64 {
        capture_timeout_s(self.last_tick())
    }

    /// Receipt-relative schedule, save directory, and log paths for this launch.
    #[must_use]
    pub fn paths(&self, receipt: &Path) -> LaunchPaths {
        LaunchPaths {
            schedule: receipt.join(format!("{}-schedule.json", self.name)),
            saves: receipt.join(format!("{}-saves", self.name)),
            run_log: receipt.join(format!("{}-run.log", self.name)),
            godot_log: receipt.join(format!("{}-godot.log", self.name)),
        }
    }

    /// Per-pair shot and state paths in schedule order.
    #[must_use]
    pub fn schedule_entries(&self, receipt: &Path) -> Vec<ScheduleEntry> {
        self.items
            .iter()
            .map(|item| ScheduleEntry {
                tick: item.tick,
                shot: receipt.join(format!("{}-t{}.png", item.pair, item.tick)),
                state: receipt.join(format!("{}-state.json", item.pair)),
            })
            .collect()
    }

    /// JSON array written to `<group>-schedule.json`.
    pub fn schedule_json(&self, receipt: &Path) -> Result<Value, String> {
        let entries = self
            .schedule_entries(receipt)
            .iter()
            .map(ScheduleEntry::to_json)
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Value::Array(entries))
    }

    /// Exactly the bytes both capture backends pass to the host.
    pub(super) fn schedule_bytes(&self, receipt: &Path) -> Result<Vec<u8>, String> {
        let mut bytes = serde_json::to_vec_pretty(&self.schedule_json(receipt)?)
            .map_err(|e| format!("cannot serialize capture schedule: {e}"))?;
        bytes.push(b'\n');
        Ok(bytes)
    }

    /// Godot command arguments for this launch (excluding prefix `timeout` and binary).
    pub fn godot_args(&self, receipt: &Path, flags: &CertifyFlags) -> Result<Vec<String>, String> {
        let paths = self.paths(receipt);
        let godot_log = path_utf8(&paths.godot_log, "Godot log path")?;
        let quit_after = self.quit_after()?;
        let mut args = Vec::with_capacity(4 + flags.godot_flags.len());
        args.push("--log-file".to_owned());
        args.push(godot_log.to_owned());
        args.extend(flags.godot_flags.iter().cloned());
        args.push("--quit-after".to_owned());
        args.push(quit_after.to_string());
        Ok(args)
    }

    /// Timeout prefix arguments (`["timeout", "<N>s"]`) matching `tools/certify.py`.
    #[must_use]
    pub fn timeout_prefix(&self) -> [String; 2] {
        ["timeout".to_owned(), format!("{}s", self.timeout_s())]
    }

    /// Build [`GodotCommandOptions`] (`timeout <N>s` prefix, `--log-file`,
    /// bundled capture flags, `--quit-after`, and optional worker `project`)
    /// ready for [`crate::godot::godot_command`].
    pub fn godot_command_options(
        &self,
        receipt: &Path,
        flags: &CertifyFlags,
        project: Option<&Path>,
    ) -> Result<GodotCommandOptions, String> {
        let mut options = GodotCommandOptions::new()
            .with_prefix(self.timeout_prefix())
            .with_args(self.godot_args(receipt, flags)?);
        if let Some(project) = project {
            options = options.with_project(project);
        }
        Ok(options)
    }

    /// Serialize this launch group to canonical JSON.
    pub fn to_json(&self) -> Result<Value, String> {
        let last_tick = self.last_tick();
        let quit_after = quit_after_ticks(last_tick)?;
        let items = self
            .items
            .iter()
            .map(|item| json!({ "pair": item.pair, "tick": item.tick }))
            .collect();
        let mut object = Map::new();
        object.insert("name".into(), Value::String(self.name.clone()));
        object.insert("env".into(), json!(&self.env));
        object.insert("items".into(), Value::Array(items));
        object.insert("last_tick".into(), Value::from(last_tick));
        object.insert("quit_after".into(), Value::from(quit_after));
        object.insert(
            "timeout_s".into(),
            Value::from(capture_timeout_s(last_tick)),
        );
        Ok(Value::Object(object))
    }
}

/// Group capture tasks into Godot launches: one [`LaunchGroup`] per distinct
/// `env`, items sorted by ascending tick (stable on ties), groups sorted by
/// descending `last_tick` (stable on table order ties).
pub fn group_tasks(tasks: &[CaptureTask]) -> Result<Vec<LaunchGroup>, String> {
    let mut seen_names = BTreeSet::new();
    let mut env_indices: BTreeMap<BTreeMap<String, String>, usize> = BTreeMap::new();
    let mut buckets: Vec<(String, BTreeMap<String, String>, Vec<ScheduledItem>)> = Vec::new();
    for task in tasks {
        validate_pair_name(&task.name)?;
        if task.tick == 0 {
            return Err(format!(
                "capture task {:?} tick must be positive",
                task.name
            ));
        }
        if !seen_names.insert(task.name.as_str()) {
            return Err(format!("duplicate capture task {:?}", task.name));
        }
        for (key, value) in &task.env {
            validate_clone_env_entry(key, value)?;
        }
        if let Some(&index) = env_indices.get(&task.env) {
            buckets[index].2.push(ScheduledItem {
                pair: task.name.clone(),
                tick: task.tick,
            });
        } else {
            let index = buckets.len();
            env_indices.insert(task.env.clone(), index);
            buckets.push((
                task.name.clone(),
                task.env.clone(),
                vec![ScheduledItem {
                    pair: task.name.clone(),
                    tick: task.tick,
                }],
            ));
        }
    }
    let mut groups: Vec<LaunchGroup> = buckets
        .into_iter()
        .map(|(name, env, mut items)| {
            items.sort_by_key(|item| item.tick);
            LaunchGroup { name, env, items }
        })
        .collect();
    groups.sort_by_key(|group| Reverse(group.last_tick()));
    Ok(groups)
}

/// Validate `pairs` and group them into scheduled Godot launches.
pub fn group_pairs(pairs: &[Pair<'_>]) -> Result<Vec<LaunchGroup>, String> {
    validate_pairs(pairs)?;
    let tasks = pairs
        .iter()
        .map(|pair| {
            Ok(CaptureTask {
                name: pair.name.to_owned(),
                env: pair.env_map()?,
                tick: pair.tick,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    group_tasks(&tasks)
}

/// `--quit-after` frame count for a positive `last_tick` (`last_tick + QUIT_MARGIN`).
pub fn quit_after_ticks(last_tick: u64) -> Result<u64, String> {
    if last_tick == 0 {
        return Err("launch last_tick must be positive".to_owned());
    }
    last_tick
        .checked_add(QUIT_MARGIN)
        .ok_or_else(|| "launch quit_after tick overflow".to_owned())
}

/// Seconds a capture to `tick` may take before it is called hung.
///
/// Exact integer equivalent of `int(TIMEOUT_BASE_S + (tick + QUIT_MARGIN) * 0.25)`
/// with no intermediate overflow.
#[must_use]
pub const fn capture_timeout_s(tick: u64) -> u64 {
    TIMEOUT_BASE_S
        + (tick / TIMEOUT_TICK_DIVISOR)
        + ((tick % TIMEOUT_TICK_DIVISOR) + QUIT_MARGIN) / TIMEOUT_TICK_DIVISOR
}

/// Worker count before capping by launch count: `requested` (default
/// `min(DEFAULT_JOBS, slot_cap)`), or an error when `slot_cap == 0` or
/// `requested` is outside `1..=slot_cap`.
pub fn job_count(requested: Option<usize>, slot_cap: usize) -> Result<usize, String> {
    if slot_cap == 0 {
        return Err("the godot slot cap must be at least 1".to_owned());
    }
    match requested {
        None => Ok(DEFAULT_JOBS.min(slot_cap)),
        Some(jobs) if (1..=slot_cap).contains(&jobs) => Ok(jobs),
        Some(jobs) => Err(format!(
            "--jobs {jobs}: the godot slot cap is {slot_cap} (PSIV_GODOT_SLOTS raises it)"
        )),
    }
}

/// Planned worker count for `launches` launches, validating `requested` against
/// `slot_cap` first and then capping at `launches` so no idle worker starts.
pub fn worker_count(
    requested: Option<usize>,
    slot_cap: usize,
    launches: usize,
) -> Result<usize, String> {
    Ok(job_count(requested, slot_cap)?.min(launches))
}

/// Effective worker count once heavy-lock slots are held and per-worker Godot
/// projects have been prepared (`tools/certify.py` & `tools/certify_workers.py`).
pub fn resolve_held_workers(
    planned_jobs: usize,
    launches: usize,
    held_slots: usize,
    projects: usize,
) -> Result<usize, String> {
    if launches == 0 {
        return Ok(0);
    }
    if planned_jobs == 0 {
        return Err("planned workers must be at least 1 when launches exist".to_owned());
    }
    if held_slots == 0 {
        return Err("held Godot slots must be at least 1 when launches exist".to_owned());
    }
    let workers = planned_jobs.min(launches).min(held_slots);
    if projects < workers {
        return Err(format!(
            "{workers} workers need {workers} projects, not {projects}"
        ));
    }
    Ok(workers)
}

/// Validate an Xvfb `DISPLAY` string (`:<digits>`).
pub fn validate_display_name(display: &str) -> Result<(), String> {
    let valid = display
        .strip_prefix(':')
        .is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()));
    if valid {
        Ok(())
    } else {
        Err(format!("invalid Xvfb display {display:?}: expected :<num>"))
    }
}

/// Construct the sanitized environment for one Godot capture launch.
///
/// Strips `XAUTHORITY`, `PSIV_SETTINGS` (keeping scheduled captures
/// verification-neutral), and single-shot selectors from `inherited`, applies
/// software-GL/scene-tick/save/schedule variables and `group_env`, and pins
/// `PSIV_RUNTIME_PACK` last so a caller override never reaches the capture.
pub fn build_launch_env(
    inherited: &BTreeMap<String, String>,
    group_env: &BTreeMap<String, String>,
    display: &str,
    saves: &Path,
    schedule: &Path,
    runtime_pack: &Path,
) -> Result<BTreeMap<String, String>, String> {
    validate_display_name(display)?;
    let saves_str = path_utf8(saves, "save directory")?;
    let schedule_str = path_utf8(schedule, "schedule path")?;
    let pack_str = path_utf8(runtime_pack, "runtime pack path")?;

    let mut env = BTreeMap::new();
    for (key, value) in inherited {
        if !STRIPPED_INHERITED_ENV_KEYS.contains(&key.as_str()) {
            env.insert(key.clone(), value.clone());
        }
    }
    env.insert("DISPLAY".to_owned(), display.to_owned());
    for (key, value) in LAUNCH_BASE_ENV {
        env.insert(key.to_owned(), value.to_owned());
    }
    env.insert("PSIV_SAVE_DIR".to_owned(), saves_str.to_owned());
    env.insert(
        "PSIV_DEBUG_SHOT_SCHEDULE".to_owned(),
        schedule_str.to_owned(),
    );
    for (key, value) in group_env {
        validate_clone_env_entry(key, value)?;
        env.insert(key.clone(), value.clone());
    }
    // The run root's pack, resolved once: a caller's override would win over
    // `res://../runtime-pack` in the game (`rust/psiv-godot/src/lib.rs`).
    env.insert("PSIV_RUNTIME_PACK".to_owned(), pack_str.to_owned());
    Ok(env)
}

/// Build CLI arguments passed to `presentation-rmse` (`rust/psiv-compare`).
pub fn compare_args(
    shot: &Path,
    oracle_frame: &Path,
    region: Option<Region>,
) -> Result<Vec<String>, String> {
    let shot_str = path_utf8(shot, "capture shot path")?;
    let frame_str = path_utf8(oracle_frame, "oracle frame path")?;
    let mut args = Vec::with_capacity(if region.is_some() { 4 } else { 2 });
    if let Some(crop) = region {
        crop.validate()?;
        args.push("--region".to_owned());
        args.push(crop.cli_arg());
    }
    args.push(shot_str.to_owned());
    args.push(frame_str.to_owned());
    Ok(args)
}

fn path_utf8<'a>(path: &'a Path, label: &str) -> Result<&'a str, String> {
    path.to_str()
        .ok_or_else(|| format!("{label} is not UTF-8: {}", path.display()))
}
