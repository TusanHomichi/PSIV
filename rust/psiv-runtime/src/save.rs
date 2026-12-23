//! Runtime file I/O and the store a [`Session`](crate::Session) saves through.
//!
//! The title's CONTINUE loads a validated retail-shaped slot, rebuilds
//! GameState, evaluates map effects, and constructs a runtime at its saved
//! map/cell; the camp's SAVE writes the same shape. Both go through
//! [`SaveStore`], which is constructed with the run's directory: the shell
//! owns the directory policy (`PSIV_SAVE_DIR`, and the refusal of a scripted
//! run that names none), the runtime never guesses one, and the `PSIV_LOAD_SLOT`
//! boot path reaches the same validation for isolated debug runs.

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use psiv_core::battle::Lcg41;
use psiv_core::{
    Cell, Direction, GameState, Party, RetailLocation, RetailSave, RetailSlot, SceneInput,
    StepFrames,
};
use psiv_data::GameData;

use super::bridge::{build_bespoke, build_wander, clear_bespoke_entry_flags};
use super::{BridgeError, Runtime, SceneScope};
use crate::geometry::{camera_for_record, driver_of};

/// An error while reading, writing or constructing a runtime save.
#[derive(Debug)]
pub enum RuntimeSaveError {
    /// The filesystem rejected the save directory or file.
    Io(std::io::Error),
    /// The file was not a valid retail-shaped slot.
    Format(psiv_core::SaveError),
    /// The saved map could not be constructed by the runtime bridge.
    Runtime(BridgeError),
    /// The retail pixel position is not representable by the 16-pixel core
    /// movement grid.
    InvalidPosition {
        /// The saved or requested x pixel coordinate.
        x: u16,
        /// The saved or requested y pixel coordinate.
        y: u16,
    },
    /// The per-slot `slot_N.mod_state.json` sidecar could not be read,
    /// validated, or written.
    ModState(psiv_data::mods::ModStateFileError),
}

impl fmt::Display for RuntimeSaveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RuntimeSaveError::Io(error) => write!(f, "save file I/O failed: {error}"),
            RuntimeSaveError::Format(error) => write!(f, "save file format failed: {error}"),
            RuntimeSaveError::Runtime(error) => write!(f, "saved runtime could not start: {error}"),
            RuntimeSaveError::InvalidPosition { x, y } => {
                write!(
                    f,
                    "saved position ({x}, {y}) is not aligned to a 16-pixel cell"
                )
            }
            RuntimeSaveError::ModState(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for RuntimeSaveError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            RuntimeSaveError::Io(error) => Some(error),
            RuntimeSaveError::Format(error) => Some(error),
            RuntimeSaveError::Runtime(error) => Some(error),
            RuntimeSaveError::InvalidPosition { .. } => None,
            RuntimeSaveError::ModState(error) => Some(error),
        }
    }
}

impl From<psiv_data::mods::ModStateFileError> for RuntimeSaveError {
    fn from(error: psiv_data::mods::ModStateFileError) -> RuntimeSaveError {
        RuntimeSaveError::ModState(error)
    }
}

impl From<std::io::Error> for RuntimeSaveError {
    fn from(error: std::io::Error) -> RuntimeSaveError {
        RuntimeSaveError::Io(error)
    }
}

impl From<psiv_core::SaveError> for RuntimeSaveError {
    fn from(error: psiv_core::SaveError) -> RuntimeSaveError {
        RuntimeSaveError::Format(error)
    }
}

impl From<BridgeError> for RuntimeSaveError {
    fn from(error: BridgeError) -> RuntimeSaveError {
        RuntimeSaveError::Runtime(error)
    }
}

/// Builds a normal runtime from a `GameState` that has already been chosen by
/// either new-game initialization or a loaded save.
#[derive(Debug, Clone, Copy)]
pub(super) struct RuntimePlacement {
    map_id: u16,
    spawn: Cell,
    facing: Direction,
    step_frames: StepFrames,
    world_index: u16,
    map_index_2: u16,
}

impl RuntimePlacement {
    pub(super) const fn new(
        map_id: u16,
        spawn: Cell,
        facing: Direction,
        step_frames: StepFrames,
        world_index: u16,
        map_index_2: u16,
    ) -> RuntimePlacement {
        RuntimePlacement {
            map_id,
            spawn,
            facing,
            step_frames,
            world_index,
            map_index_2,
        }
    }
}

pub(super) fn construct_runtime(
    data: Arc<GameData>,
    placement: RuntimePlacement,
    mut game: GameState,
    followers: usize,
) -> Result<Runtime, BridgeError> {
    let record = data
        .map(psiv_data::MapId(placement.map_id))
        .ok_or(BridgeError::NotPacked(placement.map_id))?;
    let saved_sound_index = crate::map_change::adjusted_map_music(
        psiv_core::MapId(placement.map_id),
        record.music.id,
        &game,
        0,
    )
    .unwrap_or(0);
    // The message box is part of the runtime, not a second step a caller can
    // forget: the dialogue comes from the loaded data, and data without it
    // (a synthetic pack built from parts) is refused here, where the error can
    // name the problem instead of failing on the first window a scene opens.
    let dialogue_pack = data
        .dialogue()
        .ok_or_else(|| BridgeError::Rejected("pack has no dialogue set".to_owned()))?;
    let effects = super::effects::evaluate(record, &mut game);
    let map = crate::bridge::field_map_entered(record, &effects, &game)?;
    clear_bespoke_entry_flags(&mut game, record);
    let party = Party::new(
        &map,
        placement.spawn,
        placement.facing,
        placement.step_frames,
        followers,
    )
    .map_err(|error| BridgeError::Rejected(error.to_string()))?;
    let wander = build_wander(&map, record)?;
    let bespoke = build_bespoke(&map, record)?;
    let camera = camera_for_record(driver_of(party.leader()), &map, record)
        .map_err(BridgeError::Rejected)?;
    let mut runtime = Runtime {
        data,
        map,
        party,
        game,
        saved_world_index: placement.world_index,
        saved_map_index_2: placement.map_index_2,
        dungeon_exit_index: 0,
        pending_travel: None,
        teleport_tail: None,
        loot: None,
        scene: None,
        scene_input: SceneInput::None,
        scene_scope: SceneScope::default(),
        scene_created_field_objects: false,
        talk_facings: std::collections::BTreeMap::new(),
        scene_event: psiv_core::EventIndex(0),
        dialogue_answer: None,
        dialogue: super::dialogue::DialogueRunner::with_pack(dialogue_pack),
        dialogue_close: None,
        scene_panel_sprites: false,
        quake: None,
        game_cleared: false,
        game_over: false,
        field_status: super::field_status::FieldStatus::default(),
        prev_standing: None,
        wander,
        bespoke,
        eclipse_torch: Default::default(),
        rng: Lcg41::default(),
        battle_rng_mode: psiv_core::BattleRngMode::RetailFeel,
        fair_rng: psiv_core::FairRng::default(),
        seeded_rng: psiv_core::SeededRng::default(),
        field_suspended: false,
        frames: 0,
        camera,
        scene_warmup: false,
        scene_triggers_pending: true,
        offscreen: Vec::new(),
        battles: None,
        battle: None,
        prepared_battle: None,
        battle_field_refresh_pending: false,
        scene_battle: None,
        battle_entry: None,
        effects,
        vehicle: None,
        scene_walk_in: None,
        saved_sound_index,
        map_load_flags: 0,
        saved_party_slots: None,
        camera_glide: None,
        scene_returned: None,
        scene_tail: None,
        garuberk_eye_frames: 0,
        scene_overrides: Default::default(),
        fired_custom_triggers: Default::default(),
        suppress_retail_triggers: false,
    };
    runtime.sync_vehicle_selector()?;
    runtime.apply_travel_entry();
    Ok(runtime)
}

/// A save operation the session refused before it reached a file.
#[derive(Debug)]
pub enum SessionSaveError {
    /// The session has no store: the shell's directory policy refused to guess
    /// one, and a runtime never falls back to a repository default.
    NoDirectory,
    /// The store's own operation failed.
    Save(RuntimeSaveError),
}

impl fmt::Display for SessionSaveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SessionSaveError::NoDirectory => {
                write!(f, "the session has no save directory for this run")
            }
            SessionSaveError::Save(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for SessionSaveError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            SessionSaveError::NoDirectory => None,
            SessionSaveError::Save(error) => Some(error),
        }
    }
}

impl From<RuntimeSaveError> for SessionSaveError {
    fn from(error: RuntimeSaveError) -> SessionSaveError {
        SessionSaveError::Save(error)
    }
}

/// An opaque in-memory live runtime snapshot (`SRAM` bytes + mod-namespaced
/// state) captured by [`Session::snapshot_live_state`] and restored by
/// [`Start::from_live_snapshot`] across `--dev` hot reloads without exposing
/// runtime mutators across the S6 boundary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveSessionSnapshot {
    sram: Vec<u8>,
    mod_state: psiv_core::ModState,
}

impl LiveSessionSnapshot {
    pub(crate) fn new(sram: Vec<u8>, mod_state: psiv_core::ModState) -> Self {
        Self { sram, mod_state }
    }

    pub(crate) fn sram(&self) -> &[u8] {
        &self.sram
    }

    pub(crate) fn mod_state(&self) -> &psiv_core::ModState {
        &self.mod_state
    }
}

/// Read-only summary of one validated retail save slot, derived directly from
/// its existing `.sram` bytes and file metadata without changing the binary
/// format or validation rules.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaveSlotSummary {
    /// Whether this slot holds a valid retail save (`true` when present).
    pub occupied: bool,
    /// Leader character id (`Current_Party_Slot_1`), if seated.
    pub leader_char: Option<u8>,
    /// Leader display name decoded from the saved character record (or fallback).
    pub leader_name: String,
    /// Leader level from `Character_Stats` (`0` if unseated).
    pub leader_level: u16,
    /// Saved field map id (`$F404`).
    pub map_id: u16,
    /// Saved map symbol/label from the loaded pack.
    pub map_symbol: String,
    /// Saved meseta (`Current_Money`).
    pub meseta: u32,
    /// File modification timestamp in Unix epoch seconds, when readable.
    pub modified_secs: Option<u64>,
}

/// The one save store a session owns: the run directory the shell resolved.
///
/// Every slot read, write and erase a session performs goes through this
/// store, so the shell's policy (`rust/psiv-shell/src/save_dir.rs`) is the only
/// place a directory can come from: a run that named none gets no store, and
/// the session refuses the operation instead of touching a default path.
#[derive(Debug, Clone)]
pub struct SaveStore {
    directory: PathBuf,
    mod_profile: Option<psiv_data::mods::ModProfile>,
}

impl SaveStore {
    /// A store over `directory`, the run directory the caller resolved.
    #[must_use]
    pub fn new(directory: impl Into<PathBuf>) -> SaveStore {
        SaveStore {
            directory: directory.into(),
            mod_profile: None,
        }
    }

    /// Attaches the active mod profile so saves write a `mod_profile.json`
    /// sidecar alongside `slot_N.sram` without altering `.sram` bytes.
    #[must_use]
    pub fn with_mod_profile(mut self, profile: psiv_data::mods::ModProfile) -> SaveStore {
        self.mod_profile = Some(profile);
        self
    }

    /// The active mod profile attached to this store, if any.
    #[must_use]
    pub fn mod_profile(&self) -> Option<&psiv_data::mods::ModProfile> {
        self.mod_profile.as_ref()
    }

    /// The directory every operation goes to.
    #[must_use]
    pub fn directory(&self) -> &Path {
        &self.directory
    }

    /// Probes the three visible slots over a shared pack without building full
    /// runtimes.
    ///
    /// Runs the same file, checksum, decode, alignment, map-existence, bounds,
    /// and vehicle-selector checks CONTINUE relies on; no save bytes are
    /// written, repaired, or reserialized by the probe.
    pub(crate) fn slots_of(&self, data: &Arc<GameData>) -> [bool; 3] {
        self.slot_summaries(data).map(|slot| slot.is_some())
    }

    /// Probes the three visible slots and returns read-only summaries for every
    /// valid occupied slot without altering `.sram` bytes or validation rules.
    #[must_use]
    pub fn slot_summaries(&self, data: &GameData) -> [Option<SaveSlotSummary>; 3] {
        std::array::from_fn(|slot| self.probe_slot_summary(data, slot))
    }

    /// Which visible slots hold an erasable file on disk (either a valid
    /// retail `.sram` or a corrupt/orphaned `slot_N.mod_state.json`), so the
    /// title's ERASE DATA can always clear a slot with a damaged sidecar.
    #[must_use]
    pub fn erasable_slots(&self) -> [bool; 3] {
        std::array::from_fn(|slot| {
            let sram_present = Runtime::slot_path(&self.directory, slot)
                .ok()
                .and_then(|path| std::fs::read(path).ok())
                .and_then(|bytes| RetailSlot::from_bytes(&bytes, slot).ok())
                .is_some();
            let sidecar_present =
                psiv_data::mods::slot_mod_state_path(&self.directory, slot).exists();
            let txn_present = crate::save_txn::has_txn_file(&self.directory, slot);
            sram_present || sidecar_present || txn_present
        })
    }

    fn probe_slot_summary(&self, data: &GameData, slot: usize) -> Option<SaveSlotSummary> {
        data.dialogue()?;
        let path = Runtime::slot_path(&self.directory, slot).ok()?;
        let view = crate::save_txn::read_slot_view_readonly(&self.directory, slot).ok()??;
        let encoded = RetailSlot::from_bytes(&view.sram_bytes, slot).ok()?;
        let save = encoded.decode().ok()?;
        let cell = saved_cell(save.location).ok()?;
        let record = data.map(psiv_data::MapId(save.location.map_index))?;
        if u32::from(cell.x) >= record.dimensions.width_cells
            || u32::from(cell.y) >= record.dimensions.height_cells
        {
            return None;
        }
        if save.snapshot.vehicle_index > psiv_core::VEHICLE_INDEX_MAX {
            return None;
        }
        let leader_raw = save.snapshot.party[0];
        let leader_char = (leader_raw != psiv_core::CharId::EMPTY).then_some(leader_raw);
        let leader_stats = leader_char
            .and_then(|id| save.snapshot.characters.get(usize::from(id)))
            .and_then(Option::as_ref);
        let leader_level = leader_stats.map_or(0, |stats| stats.level);
        let decoded_name = leader_stats
            .map(psiv_core::battle::Stats::display_name)
            .unwrap_or_default();
        let trimmed = decoded_name.trim();
        let leader_name = if !trimmed.is_empty() {
            trimmed.to_owned()
        } else if let Some(id) = leader_char {
            format!("Char #{id}")
        } else {
            "Party".to_owned()
        };
        let modified_secs = std::fs::metadata(&path)
            .ok()
            .and_then(|meta| meta.modified().ok())
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|dur| dur.as_secs());
        Some(SaveSlotSummary {
            occupied: true,
            leader_char,
            leader_name,
            leader_level,
            map_id: save.location.map_index,
            map_symbol: record.label(),
            meseta: save.snapshot.money,
            modified_secs,
        })
    }

    /// Loads one visible slot: the title's CONTINUE.
    pub(crate) fn load(
        &self,
        data: Arc<GameData>,
        slot: usize,
        step_frames: StepFrames,
    ) -> Result<Runtime, RuntimeSaveError> {
        Runtime::load_slot(data, &self.directory, slot, step_frames)
    }

    /// Writes one visible slot: the camp's SAVE.
    ///
    /// When the store carries a [`psiv_data::mods::ModProfile`], also updates
    /// the directory's `mod_profile.json` sidecar atomically; `.sram` bytes
    /// remain untouched retail format.
    pub(crate) fn write(
        &self,
        runtime: &Runtime,
        slot: usize,
    ) -> Result<PathBuf, RuntimeSaveError> {
        let path = runtime.save_slot(&self.directory, slot)?;
        if let Some(profile) = &self.mod_profile {
            profile
                .write_to_dir(&self.directory)
                .map_err(|error| std::io::Error::other(error.to_string()))?;
        }
        Ok(path)
    }

    /// Performs the title's destructive ERASE DATA for one visible slot.
    pub fn erase(&self, slot: usize) -> Result<PathBuf, RuntimeSaveError> {
        Runtime::erase_slot(&self.directory, slot)
    }

    /// Whether any slot file in this store carries retail's `Game_Cleared_Flag`.
    #[must_use]
    pub(crate) fn game_cleared(&self) -> bool {
        Runtime::directory_game_cleared(&self.directory)
    }

    /// Writes retail's `Game_Cleared_Flag` into the common header of every
    /// slot file that exists, when `Cutscene_Ending` latches it: retail's own
    /// SRAM write at `ps4.asm:159099`, without waiting for a SAVE. A
    /// directory with no slot files writes nothing.
    pub(crate) fn mark_game_cleared(&self) -> Result<(), RuntimeSaveError> {
        for slot in 0..psiv_core::RETAIL_SLOT_COUNT {
            let path = Runtime::slot_path(&self.directory, slot)?;
            let Ok(bytes) = std::fs::read(&path) else {
                continue;
            };
            let Ok(encoded) = RetailSlot::from_bytes(&bytes, slot) else {
                continue;
            };
            if !encoded.game_cleared() {
                write_save_atomic(&path, encoded.mark_game_cleared().as_bytes())?;
            }
        }
        Ok(())
    }
}

impl Runtime {
    /// Returns the deterministic disk path for a visible save slot.
    pub fn slot_path(directory: &Path, slot: usize) -> Result<PathBuf, RuntimeSaveError> {
        validate_slot(slot)?;
        Ok(directory.join(format!("slot_{}.sram", slot + 1)))
    }

    /// The exact retail-shaped slot bytes the ordinary writer persists.
    /// Read-only: native replay compares a chapter boundary without performing
    /// a SAVE action or introducing a second encoding path. It marks
    /// `Game_Cleared_Flag` from this runtime's latch only; the device-wide
    /// stickiness across a directory's slots belongs to [`Runtime::save_slot`],
    /// the only caller that knows the other files.
    ///
    /// # Errors
    /// A slot outside the three visible rows or an unrepresentable position.
    pub fn slot_bytes(&self, slot: usize) -> Result<Vec<u8>, RuntimeSaveError> {
        validate_slot(slot)?;
        let cell = self.vehicle_cell().unwrap_or_else(|| self.state().cell());
        let (char_x, char_y) = cell_pixels(cell)?;
        let save = RetailSave {
            snapshot: self.game.snapshot(),
            location: RetailLocation {
                // World_Index is the high byte of the retail word; the second
                // map word now follows ordinary warps and explicit scene loads.
                world_index: self.saved_world_index,
                map_index_2: self.saved_map_index_2,
                map_index: self.map.id().0,
                char_x,
                char_y,
            },
        };
        let mut encoded = RetailSlot::encode(&save, slot)?
            .with_dungeon_exit(self.dungeon_exit_index)
            .with_saved_party_slots(self.saved_party_slots);
        if self.game_cleared {
            encoded = encoded.mark_game_cleared();
        }
        Ok(encoded.as_bytes().to_vec())
    }

    /// Writes the current state to a retail-shaped slot file.
    ///
    /// `directory` is the caller's run directory, never a repository default:
    /// the Godot shell resolves `PSIV_SAVE_DIR` for it and refuses a scripted
    /// run without that variable (`rust/psiv-shell/src/save_dir.rs`), while
    /// tests pass a temporary directory without changing runtime state.
    ///
    /// Read-only on the runtime (`&self`), which is why it is public under the
    /// S6 boundary: a caller holding a session's `&Runtime` may record the game
    /// it is looking at — the campaign runner writes each chapter's boundary
    /// save this way — but cannot change it.
    pub fn save_slot(&self, directory: &Path, slot: usize) -> Result<PathBuf, RuntimeSaveError> {
        validate_slot(slot)?;
        let mut bytes = self.slot_bytes(slot)?;
        // `Game_Cleared_Flag` is a common-header byte: sticky across every
        // slot, as the one device's header is (only InitSRAM clears it).
        if !self.game_cleared && Self::directory_game_cleared(directory) {
            bytes = RetailSlot::from_bytes(&bytes, slot)?
                .mark_game_cleared()
                .as_bytes()
                .to_vec();
        }
        let sidecar = if self.game.mod_state().is_empty() {
            None
        } else {
            Some(psiv_data::mods::ModSaveStateFile::new(
                self.game.mod_state().flags().clone(),
                self.game.mod_state().vars().clone(),
            )?)
        };
        crate::save_txn::commit_slot_transaction(directory, slot, &bytes, sidecar.as_ref())
    }

    /// Whether any slot file in `directory` carries the cleared-game byte.
    fn directory_game_cleared(directory: &Path) -> bool {
        (0..psiv_core::RETAIL_SLOT_COUNT).any(|slot| {
            Self::slot_path(directory, slot)
                .ok()
                .and_then(|path| std::fs::read(path).ok())
                .is_some_and(|bytes| RetailSlot::cleared_in_bytes(&bytes))
        })
    }

    /// Loads a slot and constructs the same runtime seam the title continue
    /// path will use once a title screen exists.
    pub(crate) fn load_slot(
        data: impl Into<Arc<GameData>>,
        directory: &Path,
        slot: usize,
        step_frames: StepFrames,
    ) -> Result<Runtime, RuntimeSaveError> {
        let path = Self::slot_path(directory, slot)?;
        crate::save_txn::recover_slot_transaction(directory, slot)?;
        let mut runtime = slot_runtime(&data.into(), &std::fs::read(path)?, slot, step_frames)?;
        if let Some(sidecar) = psiv_data::mods::read_slot_mod_state(directory, slot)? {
            let mod_state = psiv_core::ModState::from_parts(sidecar.flags, sidecar.vars)
                .map_err(|err| psiv_data::mods::ModStateFileError::InvalidKey(err.to_string()))?;
            *runtime.game.mod_state_mut() = mod_state;
        }
        Ok(runtime)
    }

    /// Performs the retail title's destructive erase for one visible slot.
    ///
    /// The selected file's interleaved common header survives; only its
    /// physical payload is zeroed, matching `loc_64DC0` on the shared SRAM
    /// device. The directory is the caller's run directory — the Godot shell
    /// resolves `PSIV_SAVE_DIR` for it (`rust/psiv-shell/src/save_dir.rs`) and
    /// refuses a scripted run without that variable — so an erase never falls
    /// back to a repository default.
    pub(crate) fn erase_slot(directory: &Path, slot: usize) -> Result<PathBuf, RuntimeSaveError> {
        let path = Self::slot_path(directory, slot)?;
        // Only discard a genuinely corrupt journal (`InvalidData`) during
        // explicit destructive ERASE; propagate transient I/O errors intact so
        // recovery metadata for an in-flight commit is never lost.
        let handled_txn = match crate::save_txn::recover_slot_transaction(directory, slot) {
            Ok(recovered) => recovered,
            Err(RuntimeSaveError::Io(err)) if err.kind() == std::io::ErrorKind::InvalidData => {
                crate::save_txn::remove_txn_file(directory, slot)?;
                true
            }
            Err(err) => return Err(err),
        };
        match std::fs::read(&path) {
            Ok(bytes) => {
                let erased = RetailSlot::erase_physical_payload(&bytes, slot)?;
                crate::save_txn::commit_slot_transaction(directory, slot, erased.as_bytes(), None)
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                let sidecar = psiv_data::mods::slot_mod_state_path(directory, slot);
                match std::fs::remove_file(&sidecar) {
                    Ok(()) => Ok(sidecar),
                    Err(remove_err) if remove_err.kind() == std::io::ErrorKind::NotFound => {
                        if handled_txn {
                            Ok(crate::save_txn::txn_path(directory, slot))
                        } else {
                            Err(RuntimeSaveError::Io(err))
                        }
                    }
                    Err(remove_err) => Err(RuntimeSaveError::Io(remove_err)),
                }
            }
            Err(err) => Err(RuntimeSaveError::Io(err)),
        }
    }

    /// Mod-namespaced flags and counters held beside retail [`GameState`].
    #[must_use]
    pub fn mod_state(&self) -> &psiv_core::ModState {
        self.game.mod_state()
    }

    /// Mutable access to mod-namespaced state (crate-private to preserve the S6 boundary).
    pub(crate) fn mod_state_mut(&mut self) -> &mut psiv_core::ModState {
        self.game.mod_state_mut()
    }

    /// Sets campaign-mode retail trigger suppression (`mod.json`
    /// `game.psiv.suppress_retail_triggers`).
    pub(crate) fn set_suppress_retail_triggers(&mut self, suppress: bool) {
        self.suppress_retail_triggers = suppress;
    }

    /// Whether campaign-mode retail trigger suppression is active on this runtime.
    #[must_use]
    pub const fn suppress_retail_triggers(&self) -> bool {
        self.suppress_retail_triggers
    }

    /// Constructs a runtime from an already decoded retail save.
    pub(crate) fn from_save(
        data: impl Into<Arc<GameData>>,
        save: RetailSave,
        step_frames: StepFrames,
    ) -> Result<Runtime, RuntimeSaveError> {
        let cell = saved_cell(save.location)?;
        let game = GameState::from_snapshot(&save.snapshot);
        let followers = game.party_len().saturating_sub(1);
        construct_runtime(
            data.into(),
            RuntimePlacement::new(
                save.location.map_index,
                cell,
                // Retail does not persist facing in the save range. The title
                // load path supplies map state, so Down is the explicit interim
                // default until a title-facing seam is decoded.
                Direction::Down,
                step_frames,
                save.location.world_index,
                save.location.map_index_2,
            ),
            game,
            followers,
        )
        .map_err(RuntimeSaveError::Runtime)
    }
}

/// Builds the runtime a slot's own bytes describe.
///
/// One path for both readers of a slot file — the title's CONTINUE, which has a
/// directory, and `Session::start(...).from_slot_bytes`, which has the bytes —
/// so a slot a run resumes from and a slot a player continues from are the same
/// game.
pub(super) fn slot_runtime(
    data: &Arc<GameData>,
    bytes: &[u8],
    slot: usize,
    step_frames: StepFrames,
) -> Result<Runtime, RuntimeSaveError> {
    let encoded = RetailSlot::from_bytes(bytes, slot)?;
    let mut runtime = Runtime::from_save(Arc::clone(data), encoded.decode()?, step_frames)?;
    runtime.game_cleared = encoded.game_cleared();
    runtime.saved_party_slots = encoded.saved_party_slots();
    // Positive map bytes and explicit place-entry selectors already
    // reconstruct the exit. Only inherited maps need native metadata.
    if runtime
        .data
        .map(psiv_data::MapId(runtime.map.id().0))
        .is_some_and(|record| record.flags.dungeon_teleport_index.is_none())
        && let Some(index) = encoded.dungeon_exit()
        && (index == 0
            || runtime
                .data
                .travel()
                .is_some_and(|travel| travel.dungeons.iter().any(|exit| exit.index == index)))
    {
        runtime.dungeon_exit_index = index;
    }
    Ok(runtime)
}

fn validate_slot(slot: usize) -> Result<(), RuntimeSaveError> {
    if slot < psiv_core::RETAIL_SLOT_COUNT {
        Ok(())
    } else {
        Err(RuntimeSaveError::Format(
            psiv_core::SaveError::InvalidSlot {
                slot,
                slots: psiv_core::RETAIL_SLOT_COUNT,
            },
        ))
    }
}

fn cell_pixels(cell: Cell) -> Result<(u16, u16), RuntimeSaveError> {
    let x = cell
        .x
        .checked_mul(16)
        .ok_or(RuntimeSaveError::InvalidPosition {
            x: cell.x,
            y: cell.y,
        })?;
    let y = cell
        .y
        .checked_mul(16)
        .ok_or(RuntimeSaveError::InvalidPosition {
            x: cell.x,
            y: cell.y,
        })?;
    Ok((x, y))
}

fn saved_cell(location: RetailLocation) -> Result<Cell, RuntimeSaveError> {
    if !location.char_x.is_multiple_of(16) || !location.char_y.is_multiple_of(16) {
        return Err(RuntimeSaveError::InvalidPosition {
            x: location.char_x,
            y: location.char_y,
        });
    }
    Ok(Cell::new(location.char_x / 16, location.char_y / 16))
}

/// Writes `bytes` to a sibling temp file, flushes to disk with `sync_all`,
/// and atomically renames over `path`, so a crash or power loss mid-save
/// never truncates or corrupts an existing slot file.
fn write_save_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);
    loop {
        let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
        let tmp = path.with_extension(format!("sram.tmp.{}.{seq}", std::process::id()));
        match write_save_via(path, &tmp, bytes) {
            // A previous process may have left its staging file behind.
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists && tmp.exists() => {
                continue;
            }
            result => return result,
        }
    }
}

fn write_save_via(path: &Path, tmp: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;

    // Only clean up a file we created. A pre-existing name may even be a
    // link to an unrelated slot in a different directory.
    let mut file = std::fs::File::create_new(tmp)?;
    let write_result = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    if let Err(error) = write_result {
        let _ = std::fs::remove_file(tmp);
        return Err(error);
    }
    if let Err(error) = std::fs::rename(tmp, path) {
        let _ = std::fs::remove_file(tmp);
        return Err(error);
    }
    Ok(())
}

#[cfg(test)]
mod atomic_write_tests {
    use super::write_save_atomic;

    #[test]
    fn preexisting_temp_link_cannot_truncate_another_save() {
        let dir = psiv_testkit::scratch_dir("atomic-save-link");
        let slot = dir.join("slot_1.sram");
        let other = dir.join("slot_2.sram");
        let tmp = dir.join("slot_1.sram.tmp");
        std::fs::write(&slot, b"existing save").unwrap();
        std::fs::write(&other, b"another save").unwrap();
        std::fs::hard_link(&other, &tmp).unwrap();

        let result = super::write_save_via(&slot, &tmp, b"new save");
        assert_eq!(std::fs::read(&other).unwrap(), b"another save");
        assert_eq!(std::fs::read(&slot).unwrap(), b"existing save");
        assert_eq!(std::fs::read(&tmp).unwrap(), b"another save");
        assert_eq!(
            result.unwrap_err().kind(),
            std::io::ErrorKind::AlreadyExists
        );
    }

    #[test]
    fn atomic_save_overwrites_cleanly_without_leaving_temp_files() {
        let dir = psiv_testkit::scratch_dir("atomic-save");
        let slot = dir.join("slot_1.sram");

        write_save_atomic(&slot, b"first-save").unwrap();
        assert_eq!(std::fs::read(&slot).unwrap(), b"first-save");

        write_save_atomic(&slot, b"second-save").unwrap();
        assert_eq!(std::fs::read(&slot).unwrap(), b"second-save");

        let entries: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(entries, vec![std::ffi::OsString::from("slot_1.sram")]);
    }

    #[test]
    fn slots_of_probes_valid_and_invalid_slots_without_building_runtimes() {
        let pack_dir = psiv_testkit::runtime_pack_dir();
        if !pack_dir.join("manifest.json").is_file() {
            return;
        }
        let data = std::sync::Arc::new(psiv_data::GameData::load(&pack_dir).unwrap());
        let piata = data.map(psiv_data::MapId(0x010)).unwrap();
        let dir = psiv_testkit::scratch_dir("slots-of-probe");
        let store = super::SaveStore::new(&dir);

        assert_eq!(store.slots_of(&data), [false, false, false]);

        let mut base_save = psiv_core::RetailSave {
            snapshot: psiv_core::GameState::new().snapshot(),
            location: psiv_core::RetailLocation {
                world_index: 0,
                map_index_2: 0x010,
                map_index: 0x010,
                char_x: 16,
                char_y: 16,
            },
        };
        // Slot 0: valid save.
        let valid = psiv_core::RetailSlot::encode(&base_save, 0).unwrap();
        write_save_atomic(&dir.join("slot_1.sram"), valid.as_bytes()).unwrap();
        assert_eq!(store.slots_of(&data), [true, false, false]);

        // Slot 1: unknown map id -> rejected.
        base_save.location.map_index = 0xFFFF;
        let bad_map = psiv_core::RetailSlot::encode(&base_save, 1).unwrap();
        write_save_atomic(&dir.join("slot_2.sram"), bad_map.as_bytes()).unwrap();

        // Slot 2: out-of-bounds cell -> rejected.
        base_save.location.map_index = 0x010;
        base_save.location.char_x = (piata.dimensions.width_cells as u16) * 16;
        let oob = psiv_core::RetailSlot::encode(&base_save, 2).unwrap();
        write_save_atomic(&dir.join("slot_3.sram"), oob.as_bytes()).unwrap();
        assert_eq!(store.slots_of(&data), [true, false, false]);

        // Slot 2: unaligned pixel -> rejected.
        base_save.location.char_x = 17;
        let unaligned = psiv_core::RetailSlot::encode(&base_save, 2).unwrap();
        write_save_atomic(&dir.join("slot_3.sram"), unaligned.as_bytes()).unwrap();
        assert_eq!(store.slots_of(&data), [true, false, false]);

        // Slot 2: invalid vehicle_index -> rejected.
        base_save.location.char_x = 16;
        base_save.snapshot.vehicle_index = psiv_core::VEHICLE_INDEX_MAX + 1;
        let bad_vehicle = psiv_core::RetailSlot::encode(&base_save, 2).unwrap();
        write_save_atomic(&dir.join("slot_3.sram"), bad_vehicle.as_bytes()).unwrap();
        assert_eq!(store.slots_of(&data), [true, false, false]);

        // Slot 2: valid vehicle_index -> accepted.
        base_save.snapshot.vehicle_index = 0;
        let ok_slot2 = psiv_core::RetailSlot::encode(&base_save, 2).unwrap();
        write_save_atomic(&dir.join("slot_3.sram"), ok_slot2.as_bytes()).unwrap();
        assert_eq!(store.slots_of(&data), [true, false, true]);
    }

    #[test]
    fn save_slot_summaries_decode_existing_sram_and_expose_on_title_session() {
        let sandbox = psiv_testkit::sandbox_pack();
        let data = psiv_data::GameData::load(&sandbox).expect("sandbox pack loads");
        let dir = psiv_testkit::scratch_dir("slot-summaries-sandbox");
        let store = super::SaveStore::new(&dir);

        let mut session = crate::Session::start(data.clone())
            .with_saves(store.clone())
            .field()
            .expect("field boot");
        session.set_text_speed(psiv_data::TextSpeed::Fast);
        assert_eq!(session.text_speed(), psiv_data::TextSpeed::Fast);

        // Save slot 0 via existing retail writer; zero format changes.
        session.save_slot(0).expect("save slot 0");
        let raw_bytes = std::fs::read(dir.join("slot_1.sram")).unwrap();
        assert_eq!(raw_bytes.len(), psiv_core::RETAIL_SLOT_FILE_BYTES);

        let summaries = store.slot_summaries(&data);
        let first = summaries[0].as_ref().expect("slot 0 summary");
        assert!(first.occupied);
        assert_eq!(first.map_id, session.runtime().map_id().0);
        assert!(!first.map_symbol.is_empty());
        assert_eq!(first.meseta, session.runtime().game().money());
        assert!(first.modified_secs.is_some());
        assert!(summaries[1].is_none());
        assert!(summaries[2].is_none());

        // Power on into title: title_slot_summaries exposes cached summaries cleanly.
        let title_session = crate::Session::start(data)
            .with_saves(store)
            .power_on()
            .expect("power on");
        let title_summaries = title_session.title_slot_summaries();
        assert_eq!(title_summaries[0].as_ref(), Some(first));
        assert!(title_summaries[1].is_none());
        assert!(title_summaries[2].is_none());
    }
}
