//! Turn a tape's RNG trace and RAM log into a replay fixture for `psiv-core`.
//!
//! Direct port of `oracle/fixture/`.

pub mod assembly;
pub mod cli;
pub mod commands;
pub mod enemies;
pub mod errors;
pub mod logs;
pub mod observations;
pub mod player_state;
pub mod roles;
pub mod rolls;
pub mod state;
pub mod vehicle;

pub use assembly::{
    ActionRecord, COMMAND_TARGET_COLUMNS, Fixture, FixtureMeta, Formation, HpPatchNote, NO_TARGET,
    Outcome, Provenance, RollRow, RollTable, RoundRecord, build_fixture,
};
pub use cli::run_cli;
pub use commands::{
    ActionCommand, CommandEntry, ItemSource, action_command, command_entry, inventory_at,
};
pub use enemies::{
    AbilityReading, KINDS, ability_column, ability_used, ability_was_cleared, kind_of,
};
pub use errors::FixtureError;
pub use logs::{
    Log, RamMap, RamMapField, header_lines, load_ram_map, load_rows, portable_basename,
    provenance_lines, sha256,
};
pub use observations::{
    ActionEffects, ActionTarget, DAMAGE_STORED, EFFECT_FIELDS, ENEMY_NAMES, EnemyStart,
    HIT_FLAG_VALUES, HIT_FLAGS, HP_COLUMNS, NOT_TARGETED, ORDER_ENTRIES, PARTY_IDS, PARTY_NAMES,
    PartyMember, ROLL_COLUMNS, RawActionRecord, STATUS_EFFECT_BITS, action_effects, action_record,
    action_windows, battle_start, compact_leaf_arrays, decided_frame, enemies_loaded, enemy_slots,
    hit_flag_column, hit_flags, hp_column, pass_frame, round_frames, round_tail_frames, side_of,
    stat_block, turn_order, victory_declared, wiped_out,
};
pub use player_state::attach_start_ram;
pub use roles::{
    ANIMATION_HIT_PASS_NAMES, CallLabel, PARTY_SIDE_MAX, animation_hit_pass_actors,
    hit_pass_labels, label_calls, resolved_targets,
};
pub use rolls::{
    DAMAGE_RUN, HIT_NOT_TARGETED, M16, RollColumnReport, group_by_frame, roll_column_report,
    roll_high_word, roll_low_word, rolls_in_window,
};
pub use state::{RoundStateEntry, round_end_frame, round_state};
pub use vehicle::{
    SavedVehicleColumns, SavedVehicleRecord, VEHICLE_FIGHTER_ID, VEHICLE_HP_COLUMN,
    VEHICLE_INDEX_COLUMN, VehicleSection, hp_columns, vehicle_of,
};

/// The frame `--battle-*` defaults bracket: the first basement battle of tape
/// 07, as `docs/battle/BATTLE_MEASUREMENTS.md` "Battle ground truth" records it.
pub const BATTLE_FIRST: i64 = 24794;
pub const BATTLE_LAST: i64 = 30428;
