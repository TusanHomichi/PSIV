//! Certified presentation plan, typed pair/recipe definitions, grouping,
//! timing, worker-count rules, and verification helpers (`#887`).
//!
//! This module owns the checked static data and deterministic scheduling/verdict
//! rules ported from `tools/certify.py` and `tools/certify_workers.py`. Process
//! orchestration (builds, heavy-lock acquisition, Xvfb, Godot, oracle host, and
//! `presentation-rmse` subprocess execution) lives in the caller.

pub mod flags;
pub mod plan;
pub mod recipes;
pub mod schedule;
pub mod types;
pub mod verify;

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::{Map, Value, json};

pub use flags::{
    CERTIFY_FLAGS_JSON, CERTIFY_FLAGS_PATH, COMPARE_RELATIVE_PATH, CertifyFlags, DEFAULT_JOBS,
    LAUNCH_BASE_ENV, ORACLE_CORE, ORACLE_RAM_MAP, QUIT_MARGIN, RESERVED_LAUNCH_ENV_KEYS,
    RETAIL_HEIGHT, RETAIL_WIDTH, ROM, SINGLE_SHOT_ENV_KEYS, STRIPPED_INHERITED_ENV_KEYS,
    TIMEOUT_BASE_S, TIMEOUT_TICK_DIVISOR, XVFB_START_S,
};
pub use plan::{
    ENDING_ENV, OPENING_ENV, PAIRS, PREEMPTIVE_ENV, SCENE_ENV, find_pair, list_line, select_pairs,
};
pub use recipes::RECIPES;
pub use schedule::{
    CaptureTask, LaunchGroup, LaunchPaths, ScheduleEntry, ScheduledItem, build_launch_env,
    capture_timeout_s, compare_args, group_pairs, group_tasks, job_count, quit_after_ticks,
    resolve_held_workers, validate_display_name, worker_count,
};
pub use types::{
    Pair, ParsedRamPatch, Recipe, Region, is_valid_sha256_hex, parse_oracle_frame_number,
    parse_ram_patch, validate_clone_env_entry, validate_env_entries, validate_pair_name,
    validate_pairs, validate_sha256_hex,
};
pub use verify::{
    CapturedPair, EXACT_ZERO_RMSE, PairCaptureReport, PairVerdict, evaluate_pair,
    is_exact_zero_rmse, parse_rmse, resolve_oracle_frame, verify_oracle_bytes, verify_oracle_file,
};

use types::{env_to_json, strings_to_json};

/// A validated certification plan pairing selected pairs, bundled capture flags,
/// and their scheduled Godot launch groups.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CertificationPlan<'a> {
    pub pairs: Vec<Pair<'a>>,
    pub flags: CertifyFlags,
    pub groups: Vec<LaunchGroup>,
}

impl CertificationPlan<'static> {
    /// Build and validate the full 62-pair certification plan using bundled flags.
    pub fn full() -> Result<Self, String> {
        Self::for_selection(&[])
    }

    /// Build and validate a certification plan for `only` (or all pairs when empty).
    pub fn for_selection(only: &[&str]) -> Result<Self, String> {
        let pairs = select_pairs(PAIRS, only)?;
        let flags = CertifyFlags::bundled()?;
        Self::from_pairs(pairs, flags)
    }
}

impl<'a> CertificationPlan<'a> {
    /// Build and validate a certification plan from arbitrary pairs and flags.
    pub fn from_pairs(pairs: Vec<Pair<'a>>, flags: CertifyFlags) -> Result<Self, String> {
        validate_pairs(&pairs)?;
        let groups = group_pairs(&pairs)?;
        Ok(Self {
            pairs,
            flags,
            groups,
        })
    }

    /// Planned worker count for this plan under `requested` and `slot_cap`.
    pub fn worker_count(&self, requested: Option<usize>, slot_cap: usize) -> Result<usize, String> {
        worker_count(requested, slot_cap, self.groups.len())
    }

    /// Serialize the entire plan (constants, flags, pairs, and scheduled groups)
    /// into a deterministic JSON object.
    pub fn to_json(&self) -> Result<Value, String> {
        let base_env: BTreeMap<String, String> = LAUNCH_BASE_ENV
            .iter()
            .map(|&(k, v)| (k.to_owned(), v.to_owned()))
            .collect();
        let pairs = self
            .pairs
            .iter()
            .map(Pair::to_json)
            .collect::<Result<Vec<_>, _>>()?;
        let groups = self
            .groups
            .iter()
            .map(LaunchGroup::to_json)
            .collect::<Result<Vec<_>, _>>()?;

        let mut object = Map::new();
        object.insert("rom".into(), Value::String(ROM.to_owned()));
        object.insert("oracle_core".into(), Value::String(ORACLE_CORE.to_owned()));
        object.insert(
            "oracle_ram_map".into(),
            Value::String(ORACLE_RAM_MAP.to_owned()),
        );
        object.insert(
            "compare_relative_path".into(),
            Value::String(COMPARE_RELATIVE_PATH.to_owned()),
        );
        object.insert("quit_margin".into(), Value::from(QUIT_MARGIN));
        object.insert("timeout_base_s".into(), Value::from(TIMEOUT_BASE_S));
        object.insert(
            "timeout_tick_divisor".into(),
            Value::from(TIMEOUT_TICK_DIVISOR),
        );
        object.insert("xvfb_start_s".into(), Value::from(XVFB_START_S));
        object.insert("default_jobs".into(), Value::from(DEFAULT_JOBS));
        object.insert(
            "single_shot_env_keys".into(),
            strings_to_json(&SINGLE_SHOT_ENV_KEYS),
        );
        object.insert(
            "stripped_inherited_env_keys".into(),
            strings_to_json(&STRIPPED_INHERITED_ENV_KEYS),
        );
        object.insert("launch_base_env".into(), env_to_json(&base_env));
        object.insert("flags".into(), self.flags.to_json());
        object.insert("pairs".into(), Value::Array(pairs));
        object.insert("groups".into(), Value::Array(groups));
        Ok(Value::Object(object))
    }
}

/// Optional JSON bridge operations (`certification-plan`, `certification-job-count`,
/// `certification-verify-oracle`) keyed by the suffix after `"certification"`.
pub fn exchange(operation: &str, request: &Value) -> Result<Value, String> {
    match operation {
        "-plan" => {
            let only = match request.get("only") {
                None | Some(Value::Null) => Vec::new(),
                Some(Value::Array(items)) => items
                    .iter()
                    .map(|item| {
                        item.as_str().ok_or_else(|| {
                            "certification `only` entries must be strings".to_owned()
                        })
                    })
                    .collect::<Result<Vec<_>, _>>()?,
                Some(_) => {
                    return Err("certification `only` must be an array of strings".to_owned());
                }
            };
            CertificationPlan::for_selection(&only)?.to_json()
        }
        "-job-count" => {
            let slot_cap_u64 = request
                .get("slot_cap")
                .and_then(Value::as_u64)
                .ok_or_else(|| "certification job-count requires integer `slot_cap`".to_owned())?;
            let slot_cap = usize::try_from(slot_cap_u64)
                .map_err(|_| "slot_cap exceeds platform usize".to_owned())?;
            let requested = match request.get("requested") {
                None | Some(Value::Null) => None,
                Some(value) => {
                    let n = value.as_u64().ok_or_else(|| {
                        "certification `requested` must be a non-negative integer".to_owned()
                    })?;
                    Some(
                        usize::try_from(n)
                            .map_err(|_| "requested jobs exceeds platform usize".to_owned())?,
                    )
                }
            };
            let jobs = job_count(requested, slot_cap)?;
            match request.get("launches") {
                None | Some(Value::Null) => Ok(json!({"jobs": jobs})),
                Some(value) => {
                    let launches_u64 = value.as_u64().ok_or_else(|| {
                        "certification `launches` must be a non-negative integer".to_owned()
                    })?;
                    let launches = usize::try_from(launches_u64)
                        .map_err(|_| "launches exceeds platform usize".to_owned())?;
                    let workers = worker_count(requested, slot_cap, launches)?;
                    Ok(json!({"jobs": jobs, "workers": workers}))
                }
            }
        }
        "-verify-oracle" => {
            let path = request
                .get("path")
                .and_then(Value::as_str)
                .ok_or_else(|| "certification verify-oracle requires `path`".to_owned())?;
            let expected = request
                .get("expected_sha256")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    "certification verify-oracle requires `expected_sha256`".to_owned()
                })?;
            let actual = verify_oracle_file(Path::new(path), expected)?;
            Ok(json!({"pass": true, "sha256": actual}))
        }
        _ => Err("unknown certification operation".to_owned()),
    }
}
