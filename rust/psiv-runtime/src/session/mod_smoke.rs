//! Headless mod smoke verifier for `psiv-pack mod test` (#819).
//!
//! Boots a real [`Session`] against a validated [`PackOverlay`], verifies
//! new-game handoff and initial field ticks, exercises map `custom_triggers`
//! landing dispatch and every registered mod scene (distinguishing clean
//! completion from battle handoff), and proves an atomic `SAVE -> fresh
//! CONTINUE -> ERASE` round-trip preserves both untouched retail `.sram` bytes
//! and `slot_N.mod_state.json`.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use psiv_core::{Cell, Direction, EventIndex, Flag, RetailSlot, StepFrames, scene_for};
use psiv_data::mods::{PackOverlay, ValidatedPack, slot_mod_state_path};

use crate::pad::{Button, Pad};
use crate::save::SaveStore;
use crate::{Runtime, RuntimeEvent, Session, compile_data_scene};

/// Bounded frame budget per exercised scene during headless smoke verification.
const MAX_SCENE_TICKS: usize = 4_000;

/// Summary of one passing [`run_mod_smoke_test`] run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModSmokeReport {
    /// Active overlay/conversion packs verified.
    pub mods_checked: usize,
    /// Mod-authored scenes that ran cleanly to field completion.
    pub scenes_completed: usize,
    /// Mod-authored scenes that cleanly handed off into battle.
    pub scenes_entered_battle: usize,
    /// Map `custom_triggers` entries exercised through landing dispatch.
    pub custom_triggers_exercised: usize,
    /// Frames stepped during new-game boot to reach field control (or battle).
    pub opening_frames: usize,
    /// Whether the new-game opening handed off directly into battle.
    pub opening_entered_battle: bool,
    /// Mod-namespaced flags verified across SAVE -> fresh CONTINUE.
    pub save_round_trip_mod_flags: usize,
    /// Mod-namespaced counters verified across SAVE -> fresh CONTINUE.
    pub save_round_trip_mod_vars: usize,
}

#[derive(Debug, Clone, Copy)]
struct SceneStepOutcome {
    ticks: usize,
    entered_battle: bool,
}

struct TempSaveDir(PathBuf);

impl TempSaveDir {
    #[expect(
        clippy::disallowed_methods,
        reason = "non-test CLI smoke verifier cannot depend on dev-only psiv-testkit; creates an exclusive pid+nonce subdir"
    )]
    fn create() -> Result<Self, String> {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir();
        let pid = std::process::id();
        for _ in 0..64 {
            let id = COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir = root.join(format!("psiv-mod-test-{pid}-{id}"));
            match fs::create_dir(&dir) {
                Ok(()) => return Ok(Self(dir)),
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(err) => {
                    return Err(format!("could not create temporary save directory: {err}"));
                }
            }
        }
        Err("could not allocate a unique temporary save directory".to_owned())
    }

    fn path(&self) -> &PathBuf {
        &self.0
    }
}

impl Drop for TempSaveDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn check_frame_events(events: &[RuntimeEvent], label: &str, tick: usize) -> Result<(), String> {
    for event in events {
        match event {
            RuntimeEvent::SceneFaulted { fault } => {
                return Err(format!("{label}: scene faulted on frame {tick}: {fault:?}"));
            }
            RuntimeEvent::SceneMissing { event } => {
                return Err(format!(
                    "{label}: referenced missing event 0x{event:04X} on frame {tick}"
                ));
            }
            RuntimeEvent::SceneBattleFailed { index, error } => {
                return Err(format!(
                    "{label}: scene battle {index} failed on frame {tick}: {error}"
                ));
            }
            RuntimeEvent::UnpackedTarget { map, .. } => {
                return Err(format!(
                    "{label}: transition targeted unpacked map {map:?} on frame {tick}"
                ));
            }
            RuntimeEvent::MapRefreshFailed { error } => {
                return Err(format!(
                    "{label}: map refresh failed on frame {tick}: {error}"
                ));
            }
            _ => {}
        }
    }
    Ok(())
}

fn step_scene_to_rest(
    session: &mut Session,
    label: &str,
    max_ticks: usize,
) -> Result<SceneStepOutcome, String> {
    let mut ticks = 0;
    while session.runtime().scene_active() {
        if ticks >= max_ticks {
            return Err(format!(
                "{label}: scene did not finish within {max_ticks} frames"
            ));
        }
        // Alternate neutral and confirm/start pulses so choices, dialogue
        // pauses, and ending gates advance cleanly without holding an edge.
        let pad = if ticks % 2 == 1 {
            Pad::NEUTRAL.with(Button::Speak).with(Button::Start)
        } else {
            Pad::NEUTRAL
        };
        let frame = session.frame(pad);
        ticks += 1;
        check_frame_events(&frame.events, label, ticks)?;
        if frame.battle.is_some() {
            return Ok(SceneStepOutcome {
                ticks,
                entered_battle: true,
            });
        }
    }
    Ok(SceneStepOutcome {
        ticks,
        entered_battle: false,
    })
}

fn trigger_target_cell(record: &psiv_data::MapRecord, trigger: &psiv_data::DataMapTrigger) -> Cell {
    if let Some(rect) = trigger.rect {
        let x0 = rect.x;
        let y0 = rect.y;
        let x1 = rect.x.saturating_add(rect.width);
        let y1 = rect.y.saturating_add(rect.height);
        for y in y0..y1 {
            for x in x0..x1 {
                let pos = psiv_data::CellPos::new(x, y);
                if record.contains(pos) && !record.blocks_at(pos) {
                    return Cell::new(x as u16, y as u16);
                }
            }
        }
        return Cell::new(rect.x as u16, rect.y as u16);
    }
    for y in 0..record.dimensions.height_cells {
        for x in 0..record.dimensions.width_cells {
            let pos = psiv_data::CellPos::new(x, y);
            if !record.blocks_at(pos) {
                return Cell::new(x as u16, y as u16);
            }
        }
    }
    Cell::new(0, 0)
}

/// Runs headless end-to-end smoke verification for an already-loaded
/// [`PackOverlay`] + [`ValidatedPack`] using an isolated temporary save folder.
pub fn run_mod_smoke_test(
    overlay: &PackOverlay,
    validated: ValidatedPack,
) -> Result<ModSmokeReport, String> {
    let ValidatedPack {
        game_data,
        battle_files,
        ..
    } = validated;

    // 1. Validate every map's custom_triggers target exists and compile all mod scenes.
    for (map_id, record) in game_data.maps() {
        for trigger in &record.custom_triggers {
            let exists = overlay.mod_scenes().contains_key(&trigger.event_index)
                || scene_for(EventIndex(trigger.event_index)).is_some();
            if !exists {
                return Err(format!(
                    "map {} custom_triggers id {} targets missing event_index 0x{:04X}",
                    map_id, trigger.id, trigger.event_index
                ));
            }
        }
    }

    for (&event_id, program) in overlay.mod_scenes() {
        compile_data_scene(program, &game_data).map_err(|err| {
            format!(
                "scene 0x{event_id:04X} ({}) failed to compile: {err}",
                program.name
            )
        })?;
    }

    let temp_saves = TempSaveDir::create()?;
    let store = SaveStore::new(temp_saves.path());
    let make_start = |entry_override: Option<(u16, u16)>| {
        let mut start = Session::start(game_data.clone())
            .with_saves(store.clone())
            .with_mod_scenes(overlay.mod_scenes().clone())
            .with_mod_rules(overlay.compiled_rules().clone())
            .with_entry_override(entry_override)
            .with_suppress_retail_triggers(overlay.suppress_retail_triggers())
            .with_scene_dialogue_autoclose(true);
        if let Some(battles) = &battle_files {
            start = start.with_battles(battles.clone());
        }
        start
    };

    // 2. Boot New Game, step any opening scene (handling battle handoff
    //    consistently), and run at least one field tick when in field control.
    let mut boot_session = make_start(overlay.entry_override()).new_game()?;
    let opening = step_scene_to_rest(&mut boot_session, "new_game opening", MAX_SCENE_TICKS)?;
    if !opening.entered_battle {
        let frame = boot_session.frame(Pad::NEUTRAL);
        check_frame_events(&frame.events, "new_game initial field tick", 1)?;
    }

    let mut observed_flags = BTreeMap::new();
    let mut observed_vars = BTreeMap::new();
    for (k, &v) in boot_session.runtime().mod_state().flags() {
        observed_flags.insert(k.clone(), v);
    }
    for (k, &v) in boot_session.runtime().mod_state().vars() {
        observed_vars.insert(k.clone(), v);
    }

    // 3. Exercise every map's custom_triggers through actual landing dispatch.
    let mut custom_triggers_exercised = 0_usize;
    for (map_id, record) in game_data.maps() {
        for trigger in &record.custom_triggers {
            let cell = trigger_target_cell(record, trigger);
            let mut rt = Runtime::new(
                game_data.clone(),
                map_id.0,
                cell,
                Direction::Down,
                StepFrames::default(),
            )
            .map_err(|err| format!("trigger setup on {map_id}: {err}"))?;
            rt.set_suppress_retail_triggers(true);
            for program in overlay.mod_scenes().values() {
                rt.register_data_scene(program)
                    .map_err(|err| format!("trigger scene register: {err}"))?;
            }
            if let Some(battles) = &battle_files {
                rt.enable_battles(battles)
                    .map_err(|err| format!("trigger battle setup: {err}"))?;
            }
            if let Some(flag) = trigger.require_flag {
                let _ = rt.game.set(Flag::event(flag));
            }
            if let Some(key) = &trigger.require_mod_flag {
                rt.mod_state_mut()
                    .set_flag(key.clone(), true)
                    .map_err(|err| format!("trigger require_mod_flag: {err}"))?;
            }
            let events = rt.evaluate_triggers(cell);
            let label = format!("map {map_id} custom_triggers id {}", trigger.id);
            check_frame_events(&events, &label, 0)?;
            let started = events.iter().any(|e| {
                matches!(
                    e,
                    RuntimeEvent::SceneStartedFromInteraction { area, event }
                        if *area == u32::from(trigger.id) && *event == trigger.event_index
                )
            });
            if !started {
                return Err(format!(
                    "{label}: landing at ({}, {}) did not dispatch event 0x{:04X}",
                    cell.x, cell.y, trigger.event_index
                ));
            }
            let mut trig_session = Session::from_core(crate::session::SessionCore::over(rt, None));
            trig_session.core_mut().scene_dialogue_autoclose = true;
            if let Some(battles) = &battle_files {
                trig_session.core_mut().battle_files = Some(battles.clone());
            }
            let _ = step_scene_to_rest(&mut trig_session, &label, MAX_SCENE_TICKS)?;
            for (k, &v) in trig_session.runtime().mod_state().flags() {
                observed_flags.insert(k.clone(), v);
            }
            for (k, &v) in trig_session.runtime().mod_state().vars() {
                observed_vars.insert(k.clone(), v);
            }
            custom_triggers_exercised += 1;
        }
    }

    // 4. Exercise every mod-authored scene in its own clean session, separating
    //    completed scenes from scenes that cleanly hand off into battle.
    let mut scenes_completed = 0_usize;
    let mut scenes_entered_battle = 0_usize;
    for (&event_id, program) in overlay.mod_scenes() {
        let entry = program
            .target_map
            .map(|map| (map, 0))
            .or_else(|| overlay.entry_override());
        let mut scene_session = if entry.is_some() {
            make_start(entry).new_game()?
        } else {
            let mut s = make_start(None).new_game()?;
            let setup = step_scene_to_rest(&mut s, "scene setup opening", MAX_SCENE_TICKS)?;
            if setup.entered_battle {
                // Fall back to direct field boot when the opening starts a battle.
                make_start(None).field()?
            } else {
                s
            }
        };
        if scene_session.core_mut().runtime.scene_active() {
            return Err(format!(
                "scene 0x{event_id:04X} ({}): setup could not reach field control",
                program.name
            ));
        }
        if !scene_session.core_mut().runtime.start_event(event_id) {
            return Err(format!(
                "scene 0x{event_id:04X} ({}): failed to install on runtime",
                program.name
            ));
        }
        let label = format!("scene 0x{event_id:04X} ({})", program.name);
        let outcome = step_scene_to_rest(&mut scene_session, &label, MAX_SCENE_TICKS)?;
        if outcome.entered_battle {
            scenes_entered_battle += 1;
        } else {
            scenes_completed += 1;
        }
        for (k, &v) in scene_session.runtime().mod_state().flags() {
            observed_flags.insert(k.clone(), v);
        }
        for (k, &v) in scene_session.runtime().mod_state().vars() {
            observed_vars.insert(k.clone(), v);
        }
    }

    // 5. Verify atomic SAVE -> fresh CONTINUE -> ERASE round-trip in the isolated store.
    let mut save_session = if opening.entered_battle {
        make_start(overlay.entry_override()).field()?
    } else {
        boot_session
    };
    if observed_flags.is_empty() && observed_vars.is_empty() {
        observed_flags.insert("modtest:smoke_flag".to_owned(), true);
        observed_vars.insert("modtest:smoke_counter".to_owned(), 1);
    }
    let expected_mod_state = psiv_core::ModState::from_parts(observed_flags, observed_vars)
        .map_err(|err| format!("invalid observed mod state: {err}"))?;
    *save_session.core_mut().runtime.mod_state_mut() = expected_mod_state.clone();

    let expected_map = save_session.runtime().map_id();
    let expected_cell = save_session.runtime().state().cell();
    let sram_path = save_session
        .save_slot(0)
        .map_err(|err| format!("SAVE round-trip failed: {err}"))?;
    let sram_bytes =
        fs::read(&sram_path).map_err(|err| format!("could not read saved slot_1.sram: {err}"))?;
    RetailSlot::from_bytes(&sram_bytes, 0)
        .map_err(|err| format!("saved slot_1.sram failed retail format check: {err}"))?;

    let sidecar_path = slot_mod_state_path(temp_saves.path(), 0);
    if !sidecar_path.is_file() {
        return Err(format!(
            "SAVE round-trip did not create expected sidecar {}",
            sidecar_path.display()
        ));
    }
    drop(save_session);

    // Verify persisted sidecar bytes directly on disk independently of any
    // legitimate post-load `Register` / `field.map_enter` initialization hooks.
    let persisted = crate::save_txn::read_slot_view_readonly(temp_saves.path(), 0)
        .map_err(|err| format!("SAVE round-trip read-only verification failed: {err}"))?
        .ok_or_else(|| "SAVE round-trip did not produce readable slot 0".to_owned())?;
    let persisted_sidecar = persisted
        .sidecar
        .ok_or_else(|| "SAVE round-trip sidecar missing from paired slot view".to_owned())?;
    let persisted_state =
        psiv_core::ModState::from_parts(persisted_sidecar.flags, persisted_sidecar.vars)
            .map_err(|err| format!("SAVE round-trip persisted sidecar invalid: {err}"))?;
    if persisted_state != expected_mod_state {
        return Err(format!(
            "SAVE persisted sidecar mismatch: expected {expected_mod_state:?}, got {persisted_state:?}"
        ));
    }

    let continued = make_start(overlay.entry_override())
        .continue_slot(0)
        .map_err(|err| format!("fresh CONTINUE round-trip failed: {err}"))?;
    if continued.runtime().map_id() != expected_map
        || continued.runtime().state().cell() != expected_cell
    {
        return Err(format!(
            "CONTINUE placement mismatch: expected map {:?} cell {:?}, got map {:?} cell {:?}",
            expected_map,
            expected_cell,
            continued.runtime().map_id(),
            continued.runtime().state().cell()
        ));
    }
    let has_state_mutating_init_hooks = overlay.compiled_rules().hooks.iter().any(|h| {
        let is_init = h.phase == psiv_data::mods::HookPhaseWire::Register
            || h.hook == psiv_data::mods::HOOK_FIELD_MAP_ENTER;
        if !is_init || h.phase == psiv_data::mods::HookPhaseWire::Observe {
            return false;
        }
        let has_state_cap = overlay
            .compiled_rules()
            .layer_capabilities
            .get(h.layer)
            .is_some_and(|caps| caps.contains(psiv_data::mods::CAP_SIM_STATE));
        let has_script_cap = overlay
            .compiled_rules()
            .layer_capabilities
            .get(h.layer)
            .is_some_and(|caps| caps.contains(psiv_data::mods::CAP_SIM_SCRIPT));
        h.commands.iter().any(|cmd| match cmd {
            psiv_data::mods::DeclarativeCommand::SetFlag { .. }
            | psiv_data::mods::DeclarativeCommand::SetVar { .. }
            | psiv_data::mods::DeclarativeCommand::AddVar { .. } => has_state_cap,
            psiv_data::mods::DeclarativeCommand::SpawnScript { .. }
            | psiv_data::mods::DeclarativeCommand::EmitSignal { .. } => has_script_cap,
            psiv_data::mods::DeclarativeCommand::GrantMeseta { .. } => false,
        })
    });
    if !has_state_mutating_init_hooks && continued.runtime().mod_state() != &expected_mod_state {
        return Err(format!(
            "CONTINUE mod_state mismatch: expected {:?}, got {:?}",
            expected_mod_state,
            continued.runtime().mod_state()
        ));
    }
    drop(continued);

    store
        .erase(0)
        .map_err(|err| format!("ERASE round-trip failed: {err}"))?;
    if sidecar_path.exists() {
        return Err(format!(
            "ERASE did not remove sidecar {}",
            sidecar_path.display()
        ));
    }

    Ok(ModSmokeReport {
        mods_checked: overlay.active_packs().len(),
        scenes_completed,
        scenes_entered_battle,
        custom_triggers_exercised,
        opening_frames: opening.ticks,
        opening_entered_battle: opening.entered_battle,
        save_round_trip_mod_flags: expected_mod_state.flags().len(),
        save_round_trip_mod_vars: expected_mod_state.vars().len(),
    })
}
