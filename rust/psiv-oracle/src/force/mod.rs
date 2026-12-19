//! Force a chosen formation into a battle and capture it with the oracle.
//!
//! Direct port of `oracle/force/`.

pub mod capture;
pub mod cli;
pub mod draw;
pub mod durable;
pub mod errors;
pub mod pack;
pub mod phases;
pub mod runs;
pub mod scout;
pub mod script;
pub mod script_capture;
pub mod script_menu;
pub mod selectors;

pub use crate::tape::{
    PRESS_FRAMES, PROBE_REPEATS, RELEASE_FRAMES, Step, TAIL_FRAMES, compose, emit_tape,
    expand_tape, policy_steps, tape_frames, trim_tape,
};
pub use capture::{
    Capture, PartyHp, Rewards, ability_uses, battle_shape, cap_rounds, classify, enemies_at,
    enemy_slots, matches, party_names, read_capture,
};
pub use cli::{ForceArgs, USAGE, parse_args, run_cli, run_cli_with};
pub use draw::{Draw, GROUP_ENTRIES, find_draw, patch_specs};
pub use durable::{
    DURABLE_HP, Durable, DurableReport, MEMBERS, VEHICLE_CELLS, align_to_capture,
    forced_start_frame, plan_patch, verify as verify_durable,
};
pub use errors::ForceError;
pub use pack::{
    EVENT_BASE, EXTRA_CELLS, EnemyAi, EnemyRecord, EnemySlotSummary, FieldLayout, FieldMeta,
    FormationEnemyRef, FormationRecord, MapBinding, Pack, PositionGrid, cell_from_row, describe,
    field_layout, parse_event, parse_formation, parse_int_auto, patch_spec, to_fixture_map,
};
pub use phases::{
    CaptureParams, PlanFacts, ProbeParams, build_report, capture_phase, event_probe, plan,
    probe_phase, run, run_with,
};
pub use runs::{
    DEFAULT_DATA_DIR_REL, DEFAULT_RAM_MAP_JSON_REL, DEFAULT_RAM_MAP_TSV_REL, DEFAULT_TAPE_REL,
    GROUPS, OracleRequest, OracleRunner, ProcessOracleRunner, Run, RunOptions, battle_window,
    by_frame, hp_of, read_rows, read_text_lf, seed_of, sha256, sha256_bytes,
};
pub use scout::{
    SCOUT_GROUPS, SELECTOR_CELLS, ScoutFacts, ScriptStateSnapshot, scout_with, write_scout_cache,
};
pub use selectors::{
    DEZO_MAP_INDEX, MOTA_BATTLE_BG_INDEX, MOTA_MAP_INDEX, REGION_DEFAULT_VEHICLE, REGION_VEHICLES,
    Selector, VEHICLE_INDEX_FIRST, VEHICLE_INDEX_LAST, VEHICLE_NAMES, VEHICLE_TABLES,
    check_vehicle, check_vehicle_for_group, choose_selector, event_selector, region_vehicle,
    selector_for_group, vehicle_name,
};
