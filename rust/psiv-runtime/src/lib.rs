//! The bridge between the pack schema (`psiv-data`) and the field engine
//! (`psiv-core`), plus the game shell that owns map changes.
//!
//! `psiv-core` knows no schema and `psiv-data` knows no rules; this crate is
//! the only place the two meet. `psiv-godot` drives a [`Session`] — one joypad
//! byte per frame in, a [`Frame`] of events and signals out — and never touches
//! either lower layer directly.

#![forbid(unsafe_code)]
#![warn(missing_docs)]
#![deny(clippy::float_arithmetic)]

mod battle_interim;
mod battle_lifecycle;
mod boss_battles;
mod bridge;
mod camera;
mod camp;
mod cram;
pub use cram::{CramView, TEXT_COLOUR_SLOT};
mod credits;
pub use credits::EndingCreditsView;
mod battle_load;
pub use battle_load::BattleLoadView;
mod battle_entry;
mod data_scene;
pub use data_scene::{
    CompiledDataScene, DataSceneLoadError, compile_data_scene, compile_data_scene_json,
    compile_data_scene_with_battle, validate_data_scene_with_spans,
};
mod dialogue;
mod effects;
mod encounters;
pub use battle_entry::{EventBattleBand, encounter_music, event_battle_music};
mod events;
#[cfg(test)]
mod field_entry_tests;
mod field_objects;
mod field_status;
mod field_tick;
mod field_triggers;
mod loot;
mod map_updates;
pub mod mod_runtime;
mod quake;
pub use map_updates::{MapUpdateView, ScrollWrite, UnsupportedMapUpdate};
pub use mod_runtime::{
    AiProviderCallback, DamageProviderCallback, HookCallback, HookContext, HookContextError,
    HookOutcome, HookPayload, MAX_MOD_DIAGNOSTICS, MAX_PENDING_COMMANDS, PsivBattleAdapter,
    PsivModCommand, PsivModRuntime, PsivModRuntimeBuilder, PsivProvider, PsivScriptOp,
    RewardsProviderCallback,
};
#[cfg(test)]
mod loot_tests;
pub use field_status::FieldNotice;
pub use loot::{LootResult, LootState, can_discard_loot};
#[cfg(test)]
mod field_status_tests;
mod geometry;
mod item_action;
mod map_change;
mod map_load_adjust;
pub use map_change::LoadedMap;
pub use map_load_adjust::{FieldLoad, adjust_field_load};
mod new_game;
mod pad;
mod progression;
pub use progression::ProgressionRepair;
#[cfg(test)]
mod runtime_guard_tests;
mod runtime_seams;
mod save;
mod save_txn;
mod scene_control;
mod scene_map;
#[cfg(test)]
mod scene_map_tests;
mod scene_return;
#[cfg(test)]
mod scene_return_tests;
mod scene_runtime;
mod session;
mod shop;
#[cfg(test)]
mod suites;
pub mod tape;
#[cfg(test)]
pub(crate) mod test_pack;
pub mod tools;
mod travel;
#[cfg(test)]
mod travel_tests;
pub use travel::{CampTravelMenu, ESCAPIPE, HINAS, RYUKA, TELEPIPE, start_cell};
mod vehicle;
mod view;
#[cfg(test)]
mod wander_animation_tests;
pub use bridge::{BridgeError, field_map, field_map_entered, field_map_patched};
pub use camp::{
    CampAbility, CampAbilityKind, CampCharacter, CampEquipResult, CampItem, CampState,
    CampUseResult,
};
pub use dialogue::glue::{NpcDialogueOpen, SceneDialogueOpen};
pub use dialogue::{DialogueAction, DialogueChoiceView, DialogueSignal, DialogueView};
pub use effects::{EffectOutcome, evaluate as evaluate_map_effects};
pub use encounters::{
    EncounterClock, EncounterTable, FOOT_MASK, GRACE_STEPS, GROUP_MASK, VEHICLE_MASK, battle_data,
    formation_record,
};
pub use events::{BattleAnimationEvent, BattleSoundEvent, BattleTimeline, RuntimeEvent};
pub use pad::{Button, Pad};
pub use save::{
    LiveSessionSnapshot, RuntimeSaveError, SaveSlotSummary, SaveStore, SessionSaveError,
};
pub use session::{
    Activity, AttackView, BATTLE_DWELL_FRAMES, BattleBeat, BattleFrame, BattleIdentity,
    BattleStart, BattleView, BeatView, BootSessionConfig, CampPage, CampSaveFailure, CampView,
    CommandMenuView, CursorMemory, DamageView, DestinationPhase, DestinationView, EnemyStatus,
    FALLBACK_SPAWN, FieldNoticeOpened, Frame, FrameMode, Fusion, FusionPiece,
    GAME_OVER_FADE_FRAMES, GameOverFrame, GrowingWindow, JobBoardView, MACRO_ACTIONS, MacroDraft,
    MacroEntryView, MacroSlotState, MacroSlotView, MenuPage, MenuRow, MenuView, MessageKind,
    ModSmokeReport, OrderDraft, PartyStatus, RETAIL_DISMISS_HOLD_FRAMES, ROOT_OPTIONS, RetailPace,
    Routed, SHOP_CONFIRM_ROWS, SHOP_MENU_ROWS, SYSTEM_OPTIONS, SceneStart, Session, SessionStamp,
    ShopCounterView, ShopOwnedItem, ShopPage, ShopStock, ShopView, SkillEntry, SkillSlotView,
    Start, StripView, TOWN_PAGE_ROWS, TargetKind, TeardownView, TechniqueEntry, TelepipeMode,
    TitleEntry, TitleErase, TitleFailure, TitleFrame, TitlePhase, TitleView, TitleWindow,
    WindowRecord, WindowRect, WindowTeardown, WorldMapView, battle_dwell_frames, camp_fixture,
    camp_travel_fixture, encounter_entry_fixture, run_mod_smoke_test, scene_fixture,
    town_page_rows,
};
pub use shop::{InnOpening, ShopBuyResult, ShopSellResult};
pub use view::ObjectMotion;

use bridge::char_id_by_symbol;

use psiv_core::battle::{Battle, BattleRngMode, FairRng, Lcg41, Rng2, Rolls, RoundRng, SeededRng};
use psiv_core::{
    BespokeSet, Camera, Cell, CharId, Direction, EventIndex, FieldMap, Flag, GameState,
    PARTY_SLOTS, Party, SceneInput, SceneRunner, StepFrames, WanderSet,
};
use psiv_data::GameData;

/// The game shell: pack data, the current engine map, and the field state.
///
/// This is the engine's state, not a game. **No crate outside this one can
/// build a `Runtime` or change one**: every constructor is crate-private, every
/// method that takes `&mut self` is crate-private with it, and the only public
/// way to a game is a [`Session`] — one pad per frame in
/// ([`Session::frame`]), views out. The constructors a session starts over are
/// [`Session::start`] and its `start_*` methods
/// (`rust/psiv-runtime/src/session/start.rs`).
///
/// A shell that tries to build its own runtime and drive the field fails to
/// compile:
///
/// ```compile_fail
/// # fn shell(pack: std::path::PathBuf) {
/// let data = psiv_data::GameData::load(&pack).unwrap();
/// let mut runtime = psiv_runtime::Runtime::new(
///     data,
///     0x13,
///     psiv_core::Cell::new(48, 19),
///     psiv_core::Direction::Down,
///     psiv_core::StepFrames::default(),
/// )
/// .unwrap();
/// runtime.tick(psiv_core::Input::Neutral);
/// # }
/// ```
///
/// The same file cannot reach a mutator through a session's read-only runtime
/// either; the two `compile_fail` cases on [`Session`]'s module cover that
/// half.
pub struct Runtime {
    /// The pack, shared: a front-door rebuild and a slot probe reuse it.
    data: std::sync::Arc<GameData>,
    map: FieldMap,
    party: Party,
    game: GameState,
    /// Retail's saved world selector. The current runtime has one namespace,
    /// but a load/save cycle must not erase the word.
    saved_world_index: u16,
    /// Retail's saved secondary-map selector, retained across the same seam.
    saved_map_index_2: u16,
    dungeon_exit_index: u8,
    pending_travel: Option<travel::PendingTravel>,
    /// A teleport's fade-out and load, from the menu's exit to control.
    teleport_tail: Option<travel::TeleportTail>,
    loot: Option<loot::PendingLoot>,
    scene: Option<SceneRunner>,
    scene_input: SceneInput,
    scene_scope: SceneScope,
    /// The shell can retain created actors after the scene returns.
    scene_created_field_objects: bool,
    /// Last direct talk turn, which can differ from a later shop interaction.
    talk_facings: std::collections::BTreeMap<usize, Direction>,
    scene_event: EventIndex,
    dialogue_answer: Option<bool>,
    /// The message box: the retail text loop, its clock and its signals.
    dialogue: dialogue::DialogueRunner,
    dialogue_close: Option<dialogue::close::DialogueClose>,
    /// The cartridge's cutscene-panel byte, which a scene's
    /// `SetRenderSpritesInCutscene` writes and a dialogue close or the scene's
    /// end clears. With it up, a high-bit cutscene's dialogue takes the panel
    /// layout and the shell hides the field sprites.
    scene_panel_sprites: bool,
    /// The earthquake's camera shake, while it runs.
    quake: Option<quake::Quake>,
    /// The retail ending's cleared-game flag, latched when `Cutscene_Ending`
    /// passes its final Start gate. `psiv_core` models the same byte in the
    /// common SRAM header (`$200035`): the session writes it at the latch and
    /// the slot writer carries it, so a CONTINUE of the final save reads it.
    game_cleared: bool,
    game_over: bool,
    field_status: field_status::FieldStatus,
    prev_standing: Option<u8>,
    /// The map's transcribed random-wander objects, rebuilt per map load.
    wander: WanderSet,
    /// The map's post-wave-7 bespoke routines, rebuilt in the same map-object
    /// order as [`Runtime::wander`].
    bespoke: BespokeSet,
    eclipse_torch: std::collections::BTreeMap<usize, psiv_core::EclipseTorchObject>,
    /// The one shared seed, ticked once per frame like the cartridge's
    /// vblank call; wander decisions draw from the same stream, as retail's
    /// FieldObj_GetRandomMove shares UpdateRNGSeed with encounter rolls.
    rng: Lcg41,
    /// Selectable battle PRNG strategy (`RetailFeel`, `Fair`, or `Seeded`).
    battle_rng_mode: BattleRngMode,
    /// Stateful anti-streak shuffle bag when `battle_rng_mode` is `Fair`.
    fair_rng: FairRng,
    /// Stateful dedicated LCG when `battle_rng_mode` is `Seeded`.
    seeded_rng: SeededRng,
    /// The cartridge suspends field-object updates while a window is up
    /// (proven by the oracle's RNG census: 2 calls/frame in field, 1 in a
    /// menu). The renderer sets this while dialogue is open.
    field_suspended: bool,
    /// `Main_Frame_Count`: ticks since the runtime started, wrapped to the
    /// word the cartridge keeps. `Rng2` mixes it into every battle roll.
    frames: u16,
    /// The field camera. Not presentation: it decides which objects are on
    /// screen, and `FieldObj_OnScreenTest` freezes the ones that are not, so
    /// its position reaches the shared RNG stream through the rolls those
    /// objects do or do not draw.
    camera: Camera,
    /// Set when a scene has just been created and has not run an op yet.
    ///
    /// A trigger does not enter the event mode itself — it sets
    /// `Game_Mode_Index`, and the mode dispatcher picks the new mode up on the
    /// *following* frame, which it spends entering. So a scene's first op runs
    /// two frames after the landing that fired it, not one. Tape 02 measures
    /// exactly that: the trigger fires at 7874 and Alys turns at 7876.
    scene_warmup: bool,
    /// Map load and event return re-enter FieldRoutine_Controls, whose
    /// RunEvents check precedes movement input even without a new step.
    scene_triggers_pending: bool,
    /// `offscreen_flag` (`$12`) per object, refreshed every field frame.
    ///
    /// `FieldObj_OnScreenTest` writes it at the top of every object's routine
    /// from the sprite position the *previous* frame computed, so it is a frame
    /// old by construction and is stored rather than recomputed on demand.
    offscreen: Vec<bool>,
    /// Battle data + encounter tables, present once [`Runtime::enable_battles`]
    /// has run. `None` means encounters never roll — a pre-battle pack.
    battles: Option<BattleSet>,
    /// A battle in progress. Field input is ignored while this is `Some`.
    battle: Option<Battle>,
    prepared_battle: Option<(session::BattleStart, psiv_core::battle::PreparedBattle)>,
    /// Battle return reloads map data without initializing live field objects.
    battle_field_refresh_pending: bool,
    /// The event battle that owns the current scene block, if any.
    scene_battle: Option<u16>,
    /// An event battle's entry, from the scene's request to the roll.
    battle_entry: Option<battle_entry::BattleEntry>,
    /// The current map's evaluated MapDataManager outcome — dialogue
    /// overrides, the active layout variant, and the surfaced gaps.
    effects: EffectOutcome,
    /// Mounted field state; `None` means `Vehicle_Index == 0`.
    vehicle: Option<psiv_core::VehicleState>,
    /// The party slot a running scene seated off the trail: it walks in once
    /// the scene hands the party back ([`psiv_core::Party::walk_in`]).
    scene_walk_in: Option<usize>,
    /// Persistent `$FFFFECEC` (`Saved_Sound_Index`) used by retail scene and
    /// field-load comparisons. Godot owns playback, not this branch decision.
    saved_sound_index: u8,
    /// Retail's `Map_Load_Flags` (`$FFFFEC4E`): the one-shot bits a scene writes
    /// for the next map load, and the object/vehicle test that load runs.
    /// It is not saved, and each load routine consumes it the way the
    /// cartridge's tail does (`rust/psiv-runtime/src/map_change.rs`).
    map_load_flags: u8,
    /// Retail's transient `Saved_Char_ID_Mem_1/_5` bridge. It is outside
    /// `GameState` and the SRAM payload: scenes use it between dispatches.
    /// `slot_bytes` carries it in the native header while it is pending and
    /// `slot_runtime_with_mods` reads it back, so a CONTINUE between the scenes restores
    /// the parked party.
    saved_party_slots: Option<[Option<CharId>; PARTY_SLOTS]>,
    /// An `Event_MoveCamera` pan in flight: target camera position in pixels
    /// and speed in px/frame. Ticked every frame until arrival, scene or not,
    /// so a scene that ends mid-pan still delivers the camera.
    camera_glide: Option<CameraGlide>,
    /// The value the running scene's `Return` produced (`d0`), read when it
    /// finishes (`scene_return.rs`).
    scene_returned: Option<u16>,
    /// A zero-returning cutscene's field reload, counting down to control.
    scene_tail: Option<scene_return::ReturnTail>,
    /// Remaining frames of `PresentationOp::GaruberkEyeArtCycle` (`loc_6F91E` /
    /// `loc_6F9BC`), stepping `effects.updates.tile_art_frame` on even frames.
    garuberk_eye_frames: u16,
    /// Internal data-driven scene overrides and custom event registrations
    /// (#793). Checked before the compiled retail registry on event dispatch.
    scene_overrides: std::collections::BTreeMap<EventIndex, std::sync::Arc<[psiv_core::SceneOp]>>,
    /// Runtime-scoped `(map_id, trigger_id)` set for `DataMapTrigger` entries
    /// with `once: true` (when `set_flag` is omitted or in addition to it).
    fired_custom_triggers: std::collections::BTreeSet<(u16, u16)>,
    /// Campaign-mode switch from `mod.json` `game.psiv.suppress_retail_triggers`:
    /// suppresses compiled retail field triggers across all maps.
    suppress_retail_triggers: bool,
    /// Deterministic mod runtime (`kit-expr`, `kit-runtime`, `kit-script`,
    /// `kit-state` per-module state). Inert when no mod rules are loaded.
    mod_runtime: mod_runtime::PsivModRuntime,
}

/// Scene-scoped state cleared both when a new scene installs
/// ([`Runtime::reset_scene_scope`]) and when a scene ends or faults.
#[derive(Default)]
struct SceneScope {
    /// A menu answer, committed by the scene after its teardown.
    destination_world: Option<u8>,
    /// Scene-only body drawn after the boarding object's replacement and
    /// before the blocking camera pan permits `Vehicle_Index` to be written.
    boarding_body: Option<psiv_core::VehicleState>,
    /// `SetFollowMode` bit 2: the scene has locked the camera (the walk
    /// off-screen in the opening). Cleared when a scene installs or ends.
    camera_locked: bool,
    /// The tree a running scene's dialogue entries index into, from its
    /// `SetDialogueTree` (`$53F00`) op. `None` means the map's own binding.
    tree_address: Option<u32>,
    /// Direct 1-based dialogue tree override from `SetDialogueTreeById` for
    /// data-driven/total-conversion scenes without Genesis ROM addresses.
    tree_id: Option<u8>,
    choice_pending: bool,
    /// `Cutscene_Ending`'s credits planes, scroll state and command runner.
    credits: Option<credits::EndingCredits>,
    /// `Cutscene_ProfoundDarkness`'s 600-pass `loc_78ECE` flash/scroll loop.
    profound_darkness: Option<map_updates::ProfoundDarknessLoop>,
}

/// An `Event_MoveCamera` pan in flight (`camera.rs`): twelve-bit targets,
/// X before Y.
#[derive(Debug, Clone, Copy)]
struct CameraGlide {
    target_x: i32,
    target_y: i32,
    speed: i32,
}

/// Everything encounters need, converted from the pack once.
struct BattleSet {
    /// Shared with the battle menu, which reads it every round.
    data: std::sync::Arc<psiv_core::battle::BattleData>,
    table: EncounterTable,
    clock: EncounterClock,
    /// The camp's records, character display names included.
    camp: camp::CampCatalog,
    loot: std::collections::BTreeMap<u8, loot::LootItem>,
    /// Event battle index -> boss formation. Boss records have no normal id.
    boss_formations: std::collections::BTreeMap<u16, psiv_core::battle::FormationRecord>,
    /// Enemy id -> retail attack-object presentation record.
    enemy_animations: std::collections::BTreeMap<u16, psiv_data::EnemyAnimation>,
}

/// Battle roll dispatcher borrowing only the RNG fields of [`Runtime`].
pub(crate) enum BattleRolls<'a> {
    Retail(Rng2<'a>),
    RetailRound(RoundRng<'a>),
    Fair(&'a mut FairRng),
    Seeded(&'a mut SeededRng),
}

impl Rolls for BattleRolls<'_> {
    fn next_roll(&mut self) -> u16 {
        match self {
            Self::Retail(r) => r.next_roll(),
            Self::RetailRound(r) => r.next_roll(),
            Self::Fair(r) => r.next_roll(),
            Self::Seeded(r) => r.next_roll(),
        }
    }

    fn advance_action(&mut self) {
        match self {
            Self::Retail(r) => r.advance_action(),
            Self::RetailRound(r) => r.advance_action(),
            Self::Fair(r) => r.advance_action(),
            Self::Seeded(r) => r.advance_action(),
        }
    }
}

pub(crate) fn select_battle_rolls<'a>(
    mode: BattleRngMode,
    lcg: &'a mut Lcg41,
    frames: u16,
    fair: &'a mut FairRng,
    seeded: &'a mut SeededRng,
    round: bool,
) -> BattleRolls<'a> {
    match mode {
        BattleRngMode::RetailFeel => {
            if round {
                BattleRolls::RetailRound(RoundRng::with_surrogate(lcg, frames))
            } else {
                BattleRolls::Retail(Rng2::with_surrogate(lcg, frames))
            }
        }
        BattleRngMode::Fair => BattleRolls::Fair(fair),
        BattleRngMode::Seeded(_) => BattleRolls::Seeded(seeded),
    }
}

impl Runtime {
    /// Selects the battle RNG mode (`RetailFeel`, `Fair`, or `Seeded(seed)`).
    ///
    /// Re-applying the already-active mode and seed is a no-op so unrelated live
    /// settings updates do not rewind an in-progress `Seeded` stream.
    pub(crate) fn set_battle_rng(&mut self, mode: BattleRngMode) {
        if self.battle_rng_mode == mode {
            return;
        }
        self.battle_rng_mode = mode;
        if let BattleRngMode::Seeded(seed) = mode {
            self.seeded_rng = SeededRng::new(seed);
        }
    }

    /// Starts on `map_id` at `spawn`, facing `facing`.
    pub(crate) fn new(
        data: impl Into<std::sync::Arc<GameData>>,
        map_id: u16,
        spawn: Cell,
        facing: Direction,
        step_frames: StepFrames,
    ) -> Result<Runtime, BridgeError> {
        Self::new_with_rules(data, map_id, spawn, facing, step_frames, 0, None)
    }

    /// Starts on `map_id` at `spawn`, facing `facing`, installing compiled mod
    /// rules and resetting transient runtime state BEFORE map initialization.
    pub(crate) fn new_with_rules(
        data: impl Into<std::sync::Arc<GameData>>,
        map_id: u16,
        spawn: Cell,
        facing: Direction,
        step_frames: StepFrames,
        spawn_index: u16,
        mod_rules: Option<&psiv_data::mods::CompiledRules>,
    ) -> Result<Runtime, BridgeError> {
        let data = data.into();
        // Seed persistent state FIRST: map effects are evaluated against the
        // flag state at load, exactly the cartridge's MapDataManager order.
        let mut game = data
            .new_game()
            .map(new_game::initial_state)
            .unwrap_or_default();
        // This constructor starts after the opening; discard its transient
        // Chaz/Alys cast before applying the first-control summary below.
        game.set_party([None; PARTY_SLOTS]);
        if let Some(start) = data.manifest().game_start.as_ref() {
            for flag in &start.event_flags_set {
                let _ = game.set(Flag::event(*flag));
            }
            // The pack emits extended ids already in the combined $100..
            // space Flag::event models, so no offset is applied here.
            for flag in &start.extended_event_flags_set {
                let _ = game.set(Flag::event(*flag));
            }
            for flag in &start.town_flags_set {
                let _ = game.set(Flag::town(*flag));
            }
            for flag in &start.chest_flags_set {
                let _ = game.set(Flag::chest(*flag));
            }
            for (slot, symbol) in start.party.iter().enumerate() {
                if let Some(id) = char_id_by_symbol(&data, symbol) {
                    let _ = game.set_party_slot(slot, Some(CharId(id)));
                }
            }
        } else {
            let _ = game.set_party_slot(0, Some(CharId(0)));
        }

        // MapDataManager's walk is stateful: flag_clear writes land mid-walk
        // so later gates see them. Construction is shared with loaded saves;
        // the loaded snapshot and mod rules must reach this point before map
        // effects run.
        save::construct_runtime_with_mods(
            data,
            save::RuntimePlacement::new(map_id, spawn, facing, step_frames, 0, 0)
                .with_spawn_index(spawn_index),
            game,
            0,
            mod_rules,
            std::collections::BTreeMap::new(),
        )
    }
}

// Hot per-frame runtime event enum: measured 64-bit Linux size is 80 B.
const _: () = assert!(std::mem::size_of::<RuntimeEvent>() <= 80);
