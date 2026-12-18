//! Certified presentation plan, typed pair/recipe definitions, grouping,
//! timing, worker-count rules, verification helpers, native Rust execution,
//! provenance/receipts, and production CLI orchestration (`#887`).
//!
//! This module owns the checked static data, deterministic scheduling/verdict
//! rules, composable execution layer (oracle preparation, Xvfb/configured
//! displays, isolated Godot launches, worker pool, PNG comparison, and
//! exit-leak scanning), and the `psiv-native-verify certify` command.

pub mod admission;
pub mod bevy;
pub mod bevy_execute;
pub mod cli;
pub mod display;
pub mod execute;
pub mod flags;
pub mod orchestrate;
pub mod plan;
#[cfg(all(unix, any(test, not(target_os = "linux"))))]
pub(crate) mod portable;
pub mod provenance;
pub mod recipes;
pub mod runner;
pub mod schedule;
pub mod types;
pub mod verify;

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::{Map, Value, json};

pub use admission::{
    GATE_BINARY_ENV, GateAdmission, HEAVY_LOCK_CLASS_ENV, HEAVY_LOCK_HELD_ENV,
    HEAVY_LOCK_SLOTS_ENV, ORACLE_HOST_ENV, PDEATHSIG_SUBCOMMAND, build_extension_build_command,
    build_godot_lock_command, build_pdeathsig_command, build_xvfb_config_with_trampoline,
    query_godot_slots, query_heavy_lock_path, resolve_gate_admission, resolve_repo_root,
    resolve_tool, run_pdeathsig_trampoline,
};
pub use bevy::{
    BEVY_BACKEND_NAME, BEVY_CAPTURE_BINARY, BEVY_HOST_ENV, BEVY_LIVE_PLANES_PATH,
    BEVY_REQUIRED_ADAPTER_BACKEND, BEVY_REQUIRED_ADAPTER_DEVICE_TYPE,
    BEVY_STRIPPED_INHERITED_ENV_KEYS, BEVY_TARGET_DIR_ENV, BevyAdapterReceipt, BevyCaptureReceipt,
    BevyGroupLaunchOutput, BevyGroupProvenance, BevyHostReceipt, BevyLaunchRequest,
    BevyPairCapture, BevyReceiptProvenance, CARGO_TARGET_DIR_ENV, CaptureBackendKind,
    ValidatedBevyCapture, ValidatedBevyReceipt, build_bevy_launch_env, capture_bevy_launch_group,
    capture_bevy_launch_group_cancellable, capture_bevy_launch_group_supervised,
    default_bevy_host_path, has_explicit_bevy_host, resolve_bevy_host, resolve_bevy_target_dir,
    resolve_runtime_pack, validate_bevy_host_receipt,
};
pub use bevy_execute::{
    BevyCaptureRunResult, BevyExecutionConfig, BevyExecutionOutcome, evaluate_bevy_prepared_pairs,
    execute_bevy_plan, execute_bevy_plan_with_oracle, run_bevy_capture_groups_with,
};
pub use cli::{
    CERTIFY_USAGE, CertifyAction, CertifyArgs, OracleOption, ProgressMode, parse_certify_args,
};
#[cfg(target_os = "linux")]
pub use display::exec_with_parent_death_signal;
pub use display::{
    DisplayLease, DisplayMode, DisplayProvider, ModeDisplayProvider, XVFB_TERMINATE_TIMEOUT,
    XvfbConfig, acquire_displays, acquire_displays_with, spawn_xvfb, spawn_xvfb_cancellable,
};
pub use execute::{
    CaptureRunResult, ExecutionConfig, ExecutionOutcome, PreparedPair, evaluate_prepared_pairs,
    execute_plan, execute_plan_with_oracle, prepare_oracle_frames_with, run_capture_groups_with,
};
pub use flags::{
    CERTIFY_FLAGS_JSON, CERTIFY_FLAGS_PATH, COMPARE_RELATIVE_PATH, CertifyFlags, DEFAULT_JOBS,
    LAUNCH_BASE_ENV, ORACLE_CORE, ORACLE_RAM_MAP, QUIT_MARGIN, RESERVED_LAUNCH_ENV_KEYS,
    RETAIL_HEIGHT, RETAIL_WIDTH, ROM, SINGLE_SHOT_ENV_KEYS, STRIPPED_INHERITED_ENV_KEYS,
    TIMEOUT_BASE_S, TIMEOUT_TICK_DIVISOR, XVFB_START_S,
};
pub use orchestrate::{HandoffMode, run_certify};
pub use plan::{
    ENDING_ENV, OPENING_ENV, PAIRS, PREEMPTIVE_ENV, SCENE_ENV, find_pair, list_line, select_pairs,
};
pub use provenance::{
    CertifyReceipt, GitProvenance, collect_git_provenance, display_path, receipt_dir, utc_stamp,
    write_receipt,
};
pub use recipes::RECIPES;
pub use runner::{
    CaptureComparison, CompareBackend, ExecutionError, ExitLeakBackend, GroupLaunchOutput,
    LaunchRequest, LaunchTimeout, OracleBackend, PairCapture, TIMEOUT_EXIT_CODE,
    capture_launch_group, capture_launch_group_cancellable, compare_capture,
    regenerate_oracle_with_command, regenerate_oracle_with_command_cancellable, scan_exit_leaks,
};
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
    BevyCapturedPair, BevyPairCaptureReport, CapturedPair, EXACT_ZERO_RMSE, PairCaptureReport,
    PairVerdict, evaluate_bevy_pair, evaluate_pair, is_exact_zero_rmse, parse_rmse,
    resolve_oracle_frame, verify_oracle_bytes, verify_oracle_file,
};

/// A validated certification plan pairing selected pairs, bundled capture flags,
/// and their scheduled launch groups for either host.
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
        object.insert("single_shot_env_keys".into(), json!(SINGLE_SHOT_ENV_KEYS));
        object.insert(
            "stripped_inherited_env_keys".into(),
            json!(STRIPPED_INHERITED_ENV_KEYS),
        );
        object.insert("launch_base_env".into(), json!(base_env));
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
