//! The field-mode frame tick: the per-frame order of `Main_Frame_Count`, the
//! shared RNG, movement effects, trigger and encounter rolls, and the object
//! and camera updates.

use psiv_core::battle::{Rng2, Rolls};
use psiv_core::{Effect, Input, MapId};

use crate::encounters::{EncounterClock, FOOT_MASK};
use crate::geometry::driver_of;
use crate::{BridgeError, Runtime, RuntimeEvent};

impl Runtime {
    /// Advances one tick and resolves any map change.
    pub(crate) fn tick(&mut self, input: Input) -> Vec<RuntimeEvent> {
        // A lag frame: the 68000 is still decompressing a dialogue portrait,
        // and the VInt skips the frame count and the seed (`DialogueRunner::
        // lag_frame`). No mode runs either.
        if self.dialogue.lag_frame() {
            return Vec::new();
        }
        // A battle's entry owns the frame: no mode but its own runs,
        // and it counts only the frames the cartridge counts.
        if let Some(events) = self.tick_battle_entry() {
            return events;
        }
        // `Main_Frame_Count` first, then the vblank tick: the cartridge
        // stirs the one seed every frame in every game mode (VInt handler,
        // ps4.asm:617) — scenes included.
        self.frames = self.frames.wrapping_add(1);
        self.rng.step();
        // A scene's palette loop runs one body per frame, with this frame's
        // `Main_Frame_Count` (`crate::cram`).
        let (cram, cycle_index) = self.effects.cram_and_cycle_index();
        cram.tick(self.frames, cycle_index);
        if self.game_over || self.field_notice().is_some() || self.loot.is_some() {
            return Vec::new();
        }
        // A battle owns the frame: the field is parked exactly as
        // GameMode_Battle parks it, and the shell drives rounds through
        // [`Runtime::battle_round`].
        if self.battle.is_some() {
            return Vec::new();
        }
        if self.battle_field_refresh_pending {
            return self.return_to_field();
        }
        // A teleport's fade-out and load: no field mode runs (`travel.rs`).
        if self.teleport_tail.is_some() {
            return self.tick_teleport();
        }
        let mut dialogue_events = Vec::new();
        if self.tick_dialogue_close(&mut dialogue_events) {
            return dialogue_events;
        }
        self.tick_camera_glide();
        if self.scene.is_some() {
            // The frame the mode dispatcher spends entering event mode.
            if self.scene_warmup {
                self.scene_warmup = false;
                return Vec::new();
            }
            let motion_frame = self
                .scene
                .as_ref()
                .is_some_and(psiv_core::SceneRunner::completes_map_update_loop);
            let mut events = dialogue_events;
            events.extend(self.scene_tick(input));
            if !self.field_suspended {
                let policy = self.scene.as_ref().map_or(
                    psiv_core::SceneUpdatePolicy::VIntOnly,
                    psiv_core::SceneRunner::update_policy,
                );
                match policy {
                    psiv_core::SceneUpdatePolicy::MainUpdates => {
                        // Retail `DoMainUpdatesLoop` (`$05A73C`): `Field_UpdateObjects`
                        // before `RunMapUpdates` (`ps4.asm:120971-120982`).
                        self.update_visibility();
                        self.tick_field_objects();
                        self.run_map_updates();
                    }
                    psiv_core::SceneUpdatePolicy::MapOnly => {
                        self.run_map_updates();
                        // Unmigrated `Event_EclipseTorchUsed` (`$07044C`) still uses
                        // `SceneOp::Wait(80)` until `#698`/`#470`; keep stepping active
                        // `$338` objects without running general `Field_UpdateObjects`.
                        self.tick_eclipse_torch();
                    }
                    psiv_core::SceneUpdatePolicy::VIntOnly if motion_frame => {
                        self.run_map_updates();
                        self.tick_eclipse_torch();
                    }
                    psiv_core::SceneUpdatePolicy::VIntOnly => {}
                }
            }
            return events;
        }
        // The field-mode tick: GameMode_Field opens with an unconditional
        // UpdateRNGSeed before dispatching (ps4.asm:107638). It vanishes
        // while a window is up because window loops never return to the
        // mode dispatcher — hence the suspension gate, which also parks the
        // wander draws further down. docs/field/NPC_WANDER.md, "per-frame tick
        // structure".
        let tick_budget = if !self.field_suspended {
            self.rng.step();
            if self.mod_runtime.is_active() {
                match self.mod_runtime.on_field_tick_pre(
                    self.map.id().0,
                    self.frames,
                    &mut self.game,
                ) {
                    Some(remaining) => Some(remaining),
                    None => return Vec::new(),
                }
            } else {
                None
            }
        } else {
            None
        };
        let events = self.tick_field_body(input);
        if let Some(remaining) = tick_budget {
            self.mod_runtime.on_field_tick_post(
                self.map.id().0,
                self.frames,
                remaining,
                &mut self.game,
            );
        }
        events
    }

    /// Inner field tick body shared across triggers, vehicle movement, notices,
    /// and on-foot stepping so every non-cancelled path flows through the single
    /// `on_field_tick_post` exit in [`Self::tick`].
    fn tick_field_body(&mut self, input: Input) -> Vec<RuntimeEvent> {
        if self.scene_triggers_pending && !self.field_suspended {
            self.scene_triggers_pending = false;
            let events = self.evaluate_triggers(self.state().cell());
            if !events.is_empty() {
                return events;
            }
        }
        if self.vehicle.is_some() {
            let events = self.tick_vehicle(input);
            if !self.field_suspended
                && self.scene.is_none()
                && !events.iter().any(|e| {
                    matches!(
                        e,
                        RuntimeEvent::MapChanged { .. } | RuntimeEvent::EncounterRolled { .. }
                    )
                })
            {
                self.run_map_updates();
            }
            return events;
        }
        let mut events = Vec::new();
        let (mut landed, field_effects) = match self.field_status.pending.take() {
            Some((cell, effects)) => (Some(cell), effects),
            None => (None, self.party.tick(&self.map, input)),
        };
        if std::mem::take(&mut self.field_status.flash_after_notices) {
            events.push(RuntimeEvent::FieldPoisonFlash);
        }
        let mut map_changed = false;
        let mut interaction_started = false;
        let mut triggers_run = false;
        let mut field_effects = field_effects.into_iter();
        while let Some(effect) = field_effects.next() {
            match effect {
                Effect::StepCompleted { cell } => {
                    landed = Some(cell);
                    events.push(RuntimeEvent::StepCompleted { cell });
                    self.update_field_status(cell, &mut events);
                    if self.field_notice().is_some() {
                        self.field_status.pending = Some((cell, field_effects.collect()));
                        return events;
                    }
                    // RunEvents owns the opened elevator tile before the
                    // ordinary collision/warp path can report it unmapped.
                    if self.elevator_at(cell)
                        && self.run_landing_triggers(cell, &mut triggers_run, &mut events)
                    {
                        return events;
                    }
                }
                Effect::Warp {
                    trigger,
                    target_map,
                    target_cell,
                    facing,
                    alignment,
                    ..
                } => {
                    // On foot `FieldRoutine_Controls` runs `RunEvents` before
                    // `RunMapTransitions` (`ps4.asm:116768-116773`), and a
                    // scene it starts ends the frame: a trigger on a warp cell
                    // (the Hangar's Landale row, `$2B`) wins over the warp.
                    if let Some(cell) = landed
                        && self.run_landing_triggers(cell, &mut triggers_run, &mut events)
                    {
                        return events;
                    }
                    match self.change_map_aligned(target_map, target_cell, facing, alignment) {
                        Ok(loaded) => {
                            map_changed = true;
                            events.push(loaded.event(trigger));
                        }
                        Err(BridgeError::NotPacked(id)) => {
                            events.push(RuntimeEvent::UnpackedTarget { map: MapId(id) });
                        }
                        Err(BridgeError::MapEntryCancelled(_)) => {}
                        // Any other bridge failure on a packed map is a defect the
                        // pack's own validation should have caught; surface it the
                        // same way rather than panicking mid-game.
                        Err(_) => events.push(RuntimeEvent::UnpackedTarget { map: target_map }),
                    }
                }
                Effect::WarpUnmapped { cell } => {
                    // On foot `FieldRoutine_Controls` runs `RunEvents` before
                    // `RunMapTransitions` (`ps4.asm:116768-116773`), so a
                    // trigger on a type-1 cell (e.g. Mota Spaceport's boarding
                    // row, Garuberk Tower doors, or The Edge's final row)
                    // starts its scene and never reaches `MapTransTile_MapChange`.
                    if let Some(landed_cell) = landed
                        && self.run_landing_triggers(landed_cell, &mut triggers_run, &mut events)
                    {
                        return events;
                    }
                    events.push(RuntimeEvent::WarpUnmapped { cell });
                }
                Effect::Interact {
                    npc_index,
                    cell,
                    reach,
                } => {
                    interaction_started = true;
                    if !self.start_map_interaction(&mut events)
                        && !self.start_chest_interaction(npc_index)
                        && !self.start_npc_talk_event(npc_index, &mut events)
                    {
                        events.push(RuntimeEvent::Interact {
                            npc_index,
                            cell,
                            reach,
                        });
                    }
                }
                Effect::InteractNothing { facing } => {
                    interaction_started = true;
                    if !self.start_map_interaction(&mut events) {
                        events.push(RuntimeEvent::InteractNothing { facing });
                    }
                }
            }
        }

        // Trigger evaluation on landing, exactly like the cartridge's
        // RunEvents (`ps4.asm:116768-116773`): per rest-frame after a step,
        // before the player moves again, skipped when a transition already
        // changed the map. When RunEvents starts a scene, retail branches
        // directly past RunMapTransitions, RunRandomBattles, Field_UpdateObjects
        // and camera updates.
        if let Some(cell) = landed
            && !map_changed
            && !interaction_started
            && self.run_landing_triggers(cell, &mut triggers_run, &mut events)
        {
            return events;
        }

        // RunRandomBattles ($05784E): only on a landing that neither changed
        // the map nor started a scene, on a map whose binding rolls at all,
        // and never standing on/next to transition tiles. Ten free steps,
        // then seed-word & $1F == 0 fires — one extra LCG draw per rolling
        // step, exactly the cartridge's extra call.
        if let Some(cell) = landed
            && !map_changed
            && self.scene.is_none()
            && self.loot.is_none()
            && let Some(set) = self.battles.as_mut()
            && set.table.enabled(self.map.id().0)
            && self.effects.updates.random_battles != Some(false)
            && !EncounterClock::suppressed(&self.map, cell)
            && set.clock.step()
            && self.rng.next_roll() & FOOT_MASK == 0
        {
            // The formation pick is UpdateRNGSeed2's: same seed, other mixer.
            let mut rng2 = Rng2::with_surrogate(&mut self.rng, self.frames);
            if let Some(formation) = set.table.select(self.map.id().0, cell, &mut rng2) {
                let formation = formation.id;
                events.push(self.begin_encounter_entry(formation));
            }
        }

        // Every object's routine opens with the visibility test, whether or not
        // it wanders, so the flags are refreshed unconditionally.
        self.update_visibility();
        // Wander and bespoke draws are conditional consumers of the same
        // stream — an idle NPC whose countdown expires rolls once; most frames
        // none do.
        // This runs before the camera's own tick because the cartridge's
        // visibility test reads sprite positions written the frame before.
        if !self.field_suspended {
            self.tick_field_objects();
        }
        // Object latches use the party's post-movement position and the prior
        // sprite threshold; map updates adjust those counters before commit.
        self.camera.latch_driver(driver_of(self.party.leader()));
        // Retail FieldRoutine_Controls: objects, AnimateTiles, RunMapUpdates,
        // camera commit. Transition/scene/battle/input dispatch frames skip it
        // (ps4.asm:116755-116798); menus/dialogue never call the retail table.
        if !self.field_suspended
            && !map_changed
            && !interaction_started
            && self.scene.is_none()
            && !events
                .iter()
                .any(|e| matches!(e, RuntimeEvent::EncounterRolled { .. }))
        {
            self.run_map_updates();
        }
        self.camera.commit_driver();
        events
    }

    /// Runs `RunEvents` at most once per on-foot landing frame. Returns `true`
    /// when a trigger started a scene, which ends `FieldRoutine_Controls`
    /// before `RunMapTransitions`, `RunRandomBattles`, `Field_UpdateObjects`,
    /// and camera updates (`ps4.asm:116768-116773`).
    fn run_landing_triggers(
        &mut self,
        cell: psiv_core::Cell,
        triggers_run: &mut bool,
        events: &mut Vec<RuntimeEvent>,
    ) -> bool {
        if *triggers_run {
            return false;
        }
        *triggers_run = true;
        events.extend(self.evaluate_triggers(cell));
        if self.scene_active() {
            // `party.tick` already applied this step's final pixel delta at the
            // top of the frame; commit the matching camera step so the scene
            // starts seated on the landed cell (as retail does on the frame
            // before `RunEvents`) while ending `FieldRoutine_Controls`
            // (`ps4.asm:116768-116773`) before random battles, object updates,
            // and map updates.
            self.camera.tick(driver_of(self.party.leader()));
            return true;
        }
        false
    }
}
