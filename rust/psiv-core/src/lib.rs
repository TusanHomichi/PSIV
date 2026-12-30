//! Deterministic game core: `State + Input -> State + Effects`.
//!
//! See `docs/RUNTIME_DESIGN.md`. This crate owns field, battle, event, party
//! and persistence rules. It has no dependencies, does no I/O, knows nothing
//! about serde, Godot, or the pack format, and never touches a float — the
//! original is a 68000, and floats are how a reimplementation drifts off its
//! oracle.
//!
//! # The model
//!
//! Position lives on the 16-pixel collision-cell grid exactly as
//! `GetChunkAndCollision` models it. Movement is whole cell-steps carrying an
//! integer animation progress the renderer interpolates. The blocking set is
//! the cartridge's: types 8 (solid), 9 (water), `$A` (sand), `$B` (ice),
//! `$C` (shop). Type 1 (map change) does not block — the walker steps onto it
//! and the transition fires on arrival. Transitions come from the cartridge's
//! two tables, which fire under different conditions; see [`WarpTrigger`].
//!
//! Most maps are bounded rooms whose edges stop the walker. The two overworlds
//! are globes: see [`Topology`].
//!
//! Collision grids are supplied by the caller and never treated as immutable
//! cartridge truth. The overworlds' event-flag-gated `layout_patches` are
//! applied by the runtime before the map is built. `GameState` owns the event
//! flags; the movement layer consumes the resulting grid.
//!
//! # Usage
//!
//! ```
//! use psiv_core::{
//!     Cell, CollisionGrid, Direction, Effect, FieldMap, FieldState, Input, MapId,
//!     StepFrames, Warp, WarpTrigger,
//! };
//!
//! let mut grid = CollisionGrid::filled(8, 8, 0x0)?;
//! grid.set(Cell::new(4, 0), 0x1)?; // a doorway
//!
//! let door = Warp::door(Cell::new(4, 0), MapId(0x13), Cell::new(2, 6), Direction::Up);
//! let map = FieldMap::new(MapId(0x05), grid, vec![door], vec![])?;
//!
//! let mut state = FieldState::new(&map, Cell::new(4, 1), Direction::Up, StepFrames::default())?;
//!
//! let mut effects = Vec::new();
//! for _ in 0..StepFrames::default().get() {
//!     effects.extend(state.tick(&map, Input::Direction(Direction::Up)));
//! }
//! assert_eq!(
//!     effects,
//!     vec![
//!         Effect::StepCompleted { cell: Cell::new(4, 0) },
//!         Effect::Warp {
//!             from: Cell::new(4, 0),
//!             trigger: WarpTrigger::MapChange,
//!             target_map: MapId(0x13),
//!             target_cell: Cell::new(2, 6),
//!             facing: Direction::Up,
//!             alignment: None,
//!         },
//!     ],
//! );
//! # Ok::<(), psiv_core::MapError>(())
//! ```
//!
//! # Determinism
//!
//! The same `(state, map, input sequence)` always yields the same state and the
//! same effect log. Random draws use explicit deterministic state; nothing
//! reads a wall clock or obtains external entropy. Ordered lookups go
//! through `Vec` and `BTreeMap` so iteration order can never leak into
//! behaviour.

#![forbid(unsafe_code)]
#![warn(missing_docs)]
// The cartridge is a 68000. A float anywhere in the core is a fidelity bug, so
// the compiler enforces their absence rather than a code-review habit.
#![deny(clippy::float_arithmetic)]

pub mod battle;
mod bespoke;
mod camera;
mod chest;
mod collision;
mod eclipse_torch;
mod error;
mod field;
mod field_healing;
pub use field_healing::field_healing;
mod field_status;
pub use field_status::{FieldStatusClock, FieldStatusResult};
mod geom;
mod inventory;
mod map;
mod map_load;
mod mod_state;
pub mod palette;
mod party;
mod replay;
mod roster;
mod save;
mod scene;
mod scene_presentation;
mod scene_runner;
mod scene_types;
mod scenes;
mod state;
mod trigger;
mod trigger_custom;
mod trigger_table;
pub mod vehicle;
mod wander;

pub use battle::{BattleRngMode, FairRng, SeededRng};
pub use bespoke::{
    BespokeActor, BespokeContext, BespokeFlag, BespokeFlags, BespokeKind, BespokeRandom,
    BespokeSet, FollowTarget, PATTERN_48F36, PATTERN_49128, PATTERN_ESPER_GUARD,
    PATTERN_ESPER_GUARD_SECOND, PATTERN_MUSK_GUARD, PATTERN_TYPE5, PATTERN_TYPE17, PATTERN_TYPE35,
    PATTERN_TYPE36, scene_routine_kind,
};
pub use camera::{
    Camera, CameraBounds, CameraEdges, CameraGates, CameraPlane, Driver, HOME_X, HOME_Y, ONE_PIXEL,
    SCREEN_HEIGHT, SCREEN_WIDTH, SPRITE_ORIGIN, THRESHOLD_X, THRESHOLD_Y, on_screen,
    type_tests_visibility,
};
pub use chest::{CHEST_OPEN_FACING, CHEST_SHUT_FACING, Chest, ChestContents, ChestOutcome};
pub use collision::{CollisionGrid, CollisionType, MAX_COLLISION_VALUE};
pub use eclipse_torch::{EclipseTorchObject, EclipseTorchSequence, EclipseTorchSpawn};
pub use error::MapError;
pub use field::{
    Effect, FieldState, Input, InteractReach, SUBCELL_UNITS, StepFrames, TALK_RANGE_PX,
};
pub use geom::{CELL_PIXELS, Cell, CellRect, Direction};
pub use inventory::{EMPTY, INVENTORY_SLOTS, Inventory};
pub use map::{FieldMap, MapId, Npc, NpcId, SubCellOffset, Topology, Warp, WarpTrigger};
pub use map_load::{apply_map_load, flag_clears_for_entry};
pub use mod_state::{ModKeyError, ModState, ModStateOp, ModVarCmp, validate_mod_key};
pub use palette::palette_cycle_writes;
pub use party::{MAX_PARTY_MEMBERS, MemberView, Party};
pub use replay::{
    Buttons, COLUMNS, Column, Coverage, DiffReport, Divergence, FrameSample, OBJECT_COLUMN_KINDS,
    OBJECT_ID_LOADED, OBJECT_SLOTS, ObjectSample, OracleLog, ReplayRow, Tape, TapeError, TapeFrame,
    TapeStep, all_modelled_columns, csv_header, facing_value, modelled_columns, object_column,
    object_columns,
};
pub use roster::{
    CHARACTER_COUNT, CharacterRoster, DEAD_STATUS_MASK, EXPERIENCE_CAP, REUNION_FLAG,
};
pub use save::{
    RETAIL_HEADER_LOGICAL_BYTES, RETAIL_HEADER_PHYSICAL_BYTES, RETAIL_PAYLOAD_BYTES,
    RETAIL_SLOT_COUNT, RETAIL_SLOT_FILE_BYTES, RETAIL_SLOT_STRIDE_BYTES, RetailLocation,
    RetailSave, RetailSlot, SaveError,
};
pub use scene::{
    ActorAnimation, ActorRef, Axis, DialogueId, DialogueSource, DialogueWindow, MoneyTest,
    OP_BUDGET_PER_TICK, SavedByte, SceneEffect, SceneFault, SceneInput, SceneOp,
    SceneValidationError, ScriptedActor, validate_scene_ops,
};
pub use scene_presentation::{
    CameraSubject, CounterCycle, CreditsPlane, PaletteBuffer, PaletteHold, PaletteSource,
    PresentationAsset, PresentationOp,
};
pub use scene_runner::drift::{CoordCmp, NpcDrift};
pub use scene_runner::{Scene, SceneRunner, SceneUpdatePolicy, runner_for};
pub use scene_types::{
    GetOffOp, GuildOp, ItemOp, JobBoardStep, ObjectOp, RideOp, RockyOp, SystemLine,
};
pub use scenes::fifth_character::{FifthRow, FifthTable};
pub use scenes::hunters_guild::{
    GuildArrival, GuildChoice, GuildJob, GuildJobs, GuildLine, JobColour, JobRow,
    choice as guild_choice, dispatch as guild_dispatch, job_row,
};
pub use scenes::{
    DESTINATION_DEFAULT_MASK, DESTINATION_FLAG_TABLE, DestinationMask, FlightLeg, FlightTarget,
    SCENE_METADATA, SCENES, SPACEPORT_MAPS, SceneMeta, SceneRefs, WORLD_AIR_CASTLE, WORLD_COUNT,
    WORLD_DEZOLIS, WORLD_KURAN, WORLD_MOTAVIA, WORLD_RYKROS, WORLD_ZELAN, destination_mask_byte,
    destination_worlds, field_reload_is_proxy, field_reload_rows, flight_target, missing_panel_ids,
    panel_create_ids, scene_for,
};
pub use state::{CharId, Flag, FlagBank, GameState, PARTY_SLOTS};
pub use state::{
    MACRO_COMMANDS, MACRO_COUNT, MacroCommand, MacroRecord, StateSnapshot, VEHICLE_COUNT,
    VEHICLE_RECORD_BYTES, VehicleRecord,
};
pub use trigger::{
    AxisPredicate, Condition, CustomTrigger, EventIndex, PixelPos, PositionPredicate, Trigger,
    TriggerContext, TriggerResult, evaluate_list,
};
pub use trigger_table::TRIGGERS;
pub use vehicle::{
    BoardingSnap, DEFAULT_STEP_OFFSET, VEHICLE_BOARDING_FLAGS, VEHICLE_INDEX_MAX,
    VEHICLE_INDEX_MIN, VehicleEffect, VehicleProfile, VehicleState, battle_member,
    battle_member_with_hp, boarding_flags, boarding_snap, can_cross, can_enter,
    directional_collision, dismount_allowed, encounter_suppressed, profile, standing_collision,
};
pub use wander::{
    Leash, WANDER_STEP_FRAMES, WanderAnimation, WanderKind, WanderSet, WanderSpeed, WanderState,
    Wanderer,
};
