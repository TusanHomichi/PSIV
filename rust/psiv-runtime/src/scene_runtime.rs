//! Scene execution and translation into runtime events.

use psiv_core::{
    ActorRef, Direction, Driver, Input, MapId, Npc, NpcId, ONE_PIXEL, PixelPos, SceneEffect,
    SceneInput, SceneOp, WarpTrigger,
};

use crate::{Runtime, RuntimeEvent};

impl Runtime {
    /// Retail's persistent `$FFFFECEC`, for diagnostics and presentation
    /// restore seams. Reading it does not consume it.
    #[must_use]
    pub fn saved_sound_index(&self) -> u8 {
        self.saved_sound_index
    }

    /// Record the player's latest dialogue choice. A subsequent scene branch
    /// consumes it; if the scene is already waiting, release that gate now.
    pub(crate) fn dialogue_choice(&mut self, yes: bool) {
        if self.scene_scope.choice_pending {
            self.scene_input = SceneInput::Choice(yes);
            self.scene_scope.choice_pending = false;
            self.dialogue_answer = None;
        } else {
            self.dialogue_answer = Some(yes);
        }
    }

    /// One tick of a running scene: feed any pending input, translate the
    /// effects, close out the scene when the runner finishes.
    pub(crate) fn scene_tick(&mut self, input: Input) -> Vec<RuntimeEvent> {
        // A cutscene that returned zero is past its last op: the cartridge is
        // in `GameMode_LoadFieldMap`, and the scene only waits out its frames.
        if self.scene_tail.is_some() {
            return self.tick_scene_tail();
        }
        let camera_arrived = self
            .scene
            .as_ref()
            .is_some_and(psiv_core::SceneRunner::is_waiting_for_camera)
            && self.camera_glide.is_none();
        // A camera completion belongs to the blocked op. Keep any unrelated
        // pending input for the next op rather than swallowing it here.
        let scene_input = if camera_arrived {
            SceneInput::CameraArrived
        } else {
            let pending = std::mem::take(&mut self.scene_input);
            if pending == SceneInput::None && input == Input::Action {
                SceneInput::EndingContinue
            } else {
                pending
            }
        };
        let mut events = Vec::new();
        if self
            .scene
            .as_ref()
            .is_some_and(psiv_core::SceneRunner::runs_barrier_beams)
        {
            self.tick_barrier_beams(false);
        }
        self.tick_quake(&mut events);
        self.tick_profound_darkness_loop(&mut events);
        if self.garuberk_eye_frames > 0 {
            if self.frames & 1 == 0 {
                let updates = &mut self.effects.updates;
                updates.tile_art_frame =
                    crate::map_updates::step_tile_dma_ping_pong(&mut updates.counters, 3);
            }
            self.garuberk_eye_frames -= 1;
        }
        if let Some(npc) = self.running_object_routine() {
            self.tick_scene_object(npc, &mut events);
        }
        if self
            .scene
            .as_ref()
            .is_some_and(psiv_core::SceneRunner::awaits_credits)
        {
            let done = match (
                self.scene_scope.credits.as_mut(),
                self.data.ending_credits(),
            ) {
                (Some(credits), Some(assets)) => {
                    let (cram, _) = self.effects.cram_and_cycle_index();
                    credits.tick(self.frames, assets, cram)
                }
                _ => true,
            };
            if done && let Some(runner) = self.scene.as_mut() {
                runner.release_credits();
            }
        }
        let Some(effects) = self.step_scene_validated(&mut events, |runner, map, game, probe| {
            runner.tick_with(map, game, scene_input, Some(probe))
        }) else {
            return events;
        };
        let mut finished = self.scene.as_ref().is_some_and(|r| r.is_finished());
        let mut arrived_npcs = Vec::new();
        if !self.apply_scene_effects(effects, &mut events, &mut arrived_npcs) {
            return events;
        }
        // Empty pans cost no frame; any other camera wait starts a glide.
        while self.camera_glide.is_none()
            && self
                .scene
                .as_ref()
                .is_some_and(|r| r.is_waiting_for_camera())
        {
            let Some(effects) = self
                .step_scene_validated(&mut events, |runner, map, game, probe| {
                    runner.release_empty_pan(map, game, Some(probe))
                })
            else {
                return events;
            };
            finished = self.scene.as_ref().is_some_and(|r| r.is_finished());
            if !self.apply_scene_effects(effects, &mut events, &mut arrived_npcs) {
                return events;
            }
        }
        self.sync_static_object_npcs(&arrived_npcs);
        self.tick_scene_camera();
        if finished {
            self.resume_party_from_scene(&mut events);
            if !self.begin_cutscene_return(&mut events) {
                self.end_scene(&mut events);
            }
        }
        events
    }

    /// Hands the party back to the field at the scene's last scripted
    /// positions.
    pub(crate) fn resume_party_from_scene(&mut self, events: &mut Vec<RuntimeEvent>) {
        let actors: Vec<_> = (0..self.party.len())
            .filter_map(|slot| self.scene_party_actor(slot).cloned())
            .collect();
        if let Err(error) = self.party.resume_scripted(&self.map, &actors) {
            events.push(RuntimeEvent::MapRefreshFailed {
                error: error.to_string(),
            });
        }
        if let Some(slot) = self.scene_walk_in.take() {
            self.party.walk_in(slot);
        }
    }

    /// The scene is over: the runner and its scene-only state go, and the
    /// field takes the next frame.
    pub(crate) fn end_scene(&mut self, events: &mut Vec<RuntimeEvent>) {
        self.clear_scene_state();
        self.scene_triggers_pending = true;
        events.push(RuntimeEvent::SceneEnded);
    }

    /// The scene broke: it stops where it was, with everything it held, and
    /// the field gets control back. Its triggers are not re-armed, so the
    /// same fault does not fire again on the next frame.
    pub(crate) fn fault_scene(
        &mut self,
        fault: psiv_core::SceneFault,
        events: &mut Vec<RuntimeEvent>,
    ) {
        self.clear_scene_state();
        events.push(RuntimeEvent::SceneFaulted { fault });
    }

    /// The fields a scene's start clears for the scene it installs, and its
    /// end or fault clears for the field.
    pub(crate) fn reset_scene_scope(&mut self) {
        self.scene_scope = crate::SceneScope::default();
    }

    /// The runner and every piece of scene-only state go, on an ending and on
    /// a fault alike.
    pub(crate) fn clear_scene_state(&mut self) {
        if self.scene_scope.profound_darkness.is_some() {
            self.effects.updates.vertical_scroll = false;
            self.effects.updates.scroll_writes.clear();
        }
        self.scene = None;
        self.reset_scene_scope();
        self.scene_panel_sprites = false;
        self.garuberk_eye_frames = 0;
        self.quake = None;
        self.dialogue_close = None;
        self.effects.cram.clear_scene_flash();
        // Control goes back with the display on: the routine the cartridge
        // hands it to fades in itself, and the scenes that end dark are
        // listed in `psiv_core`'s `scenes::dark_display` census (#653).
        self.effects.cram.enable_display();
    }

    /// The camera latch, driven by the scripted leader.
    ///
    /// Retail scene walks move the real `Character_1` object, so the field
    /// camera follows them exactly as it follows player walking. The clone's
    /// scripted actors are a parallel cast, so the latch has to be fed their
    /// position explicitly — otherwise the party strolls off a frozen screen.
    /// A scene camera lock (`SetFollowMode` bit 2) or an in-flight
    /// `Event_MoveCamera` pan owns the camera instead, and a scripted teleport
    /// (`PlaceActor`, a map load) reseats rather than chasing the jump as a
    /// one-frame velocity.
    fn scene_leader_driver(&self) -> Option<Driver> {
        let actor = self.scene_party_actor(0)?;
        let (ox, oy) = actor.render_offset_16ths(self.party.leader().step_frames());
        let at = PixelPos::from_cell(actor.cell);
        Some(Driver {
            x: (at.x + ox) * ONE_PIXEL,
            y: (at.y + oy) * ONE_PIXEL,
        })
    }

    /// Re-baselines the follow camera's driver on the scripted leader so an
    /// explicit camera op (`Event_MoveCamera` / `SetCameraPos`) on a walk's
    /// arrival frame does not replay that final step's velocity (#291).
    fn reseat_scene_camera_driver(&mut self) {
        if let Some(driver) = self.scene_leader_driver() {
            self.camera.reseat(driver);
        }
    }

    fn tick_scene_camera(&mut self) {
        if self.scene_scope.camera_locked {
            return;
        }
        let Some(driver) = self.scene_leader_driver() else {
            return;
        };
        if self.camera_glide.is_some()
            || self.scene_scope.profound_darkness.is_some()
            || self
                .scene
                .as_ref()
                .is_some_and(psiv_core::SceneRunner::holds_static_camera)
        {
            // Pan, `loc_55D78`, or `Event_MoveObjectStatic` holds the camera.
            self.camera.reseat(driver);
            return;
        }
        let (last_x, last_y) = self.camera.driver_position();
        let jumped = (driver.x - last_x).abs() > 16 * ONE_PIXEL
            || (driver.y - last_y).abs() > 16 * ONE_PIXEL;
        if jumped {
            self.camera.reseat(driver);
        } else {
            self.camera.tick(driver);
        }
    }

    /// A scene's map load: `RefreshMap` (`ps4.asm:121767`) at a start given in
    /// eight-pixel units, with the `Map_Load_Flags` bits the scene cleared,
    /// then the runner is recast for the new map's objects and its map-load
    /// barrier released.
    fn scene_load_map(
        &mut self,
        (map, prev_map, start_x, start_y): (u16, u16, u16, u16),
        facing: psiv_core::Direction,
        clear_load_flags: u8,
        events: &mut Vec<RuntimeEvent>,
    ) -> bool {
        // Start words are 8px units; the standing shift applies on Y, as
        // everywhere in the pack. A scene's load is `RefreshMap`, whose
        // object-keeping bit is 3, and the op carries the `bclr`/`bset`
        // writes the scene made around it.
        let cell = crate::start_cell(start_x, start_y);
        let shown = self.effects.cram.view().words;
        let keep_objects = (self.map_load_flags & !clear_load_flags)
            & crate::map_change::LOAD_FLAG_REFRESH_KEEP_OBJECTS
            != 0;
        match self.change_map_refresh(MapId(map), cell, facing, prev_map, clear_load_flags) {
            Ok(loaded) => {
                // A scene's map reload replaces VDP planes and resets scroll mode
                // (`$07A132`: `move.w #$8B00, (a6)` before Termi's `RefreshMap`).
                self.scene_scope.credits = None;
                if !keep_objects {
                    let cast = self.build_cast();
                    if let Some(runner) = self.scene.as_mut() {
                        runner.recast(cast);
                    }
                }
                self.hold_palette_for_fade_in(shown);
                events.push(loaded.event(WarpTrigger::MapChange));
            }
            Err(crate::BridgeError::MapEntryCancelled(_)) => {
                // Abort the blocked scene cleanly so post-load ops never run on
                // the old map and no fake `UnpackedTarget` / `MapLoaded` fires.
                self.scene_input = SceneInput::None;
                self.clear_scene_state();
                return false;
            }
            Err(_) => {
                self.scene_scope.credits = None;
                events.push(RuntimeEvent::UnpackedTarget { map: MapId(map) });
            }
        }
        // Whether the target was accepted or rejected, release the
        // interpreter's map-load barrier. A rejected target is then
        // allowed to report its own missing-actor fault instead of
        // hanging a scene forever.
        self.scene_input = SceneInput::MapLoaded;
        true
    }

    /// After a scene's map load: when the scene's next op is
    /// `Pal_VariableFadeIn`, the CRAM keeps `shown`, the words uploaded
    /// before the load, and the fade-in takes the new map's words from the
    /// buffer (`crate::cram`). Retail shows no frame of them lit (#612).
    pub(crate) fn hold_palette_for_fade_in(
        &mut self,
        shown: [u16; psiv_core::palette::PALETTE_WORDS],
    ) {
        if self
            .scene
            .as_ref()
            .is_some_and(psiv_core::SceneRunner::fades_in_after_map_load)
        {
            self.effects.cram.hold_for_fade_in(shown);
        }
    }

    pub(crate) fn translate_scene_effect(
        &mut self,
        effect: SceneEffect,
        events: &mut Vec<RuntimeEvent>,
    ) {
        match effect {
            SceneEffect::DialogueOpen(id) => {
                self.dialogue_answer = None;
                events.push(RuntimeEvent::SceneDialogue { entry: id.0 });
            }
            SceneEffect::SystemLineOpen(line) => {
                self.dialogue_answer = None;
                events.push(RuntimeEvent::SceneSystemLine { line });
            }
            SceneEffect::DialogueOpenFromNpc { actor } => {
                let entry = match actor {
                    ActorRef::Npc(i) => self
                        .map_record()
                        .and_then(|r| r.npcs.get(i))
                        .map(|n| n.dialogue_id),
                    _ => None,
                };
                match entry {
                    Some(entry) => events.push(RuntimeEvent::SceneDialogue { entry }),
                    // A missing binding is a data defect; resume the scene so
                    // it cannot hang, and say so.
                    None => self.scene_input = SceneInput::DialogueClosed,
                }
            }
            SceneEffect::DialogueResume => events.push(RuntimeEvent::SceneDialogueResume),
            SceneEffect::ResumePortrait { portrait } => {
                self.dialogue.patch_resume_portrait(portrait);
            }
            SceneEffect::ChoiceRequested => {
                if let Some(answer) = self.dialogue_answer.take() {
                    self.scene_input = SceneInput::Choice(answer);
                } else {
                    self.scene_scope.choice_pending = true;
                    events.push(RuntimeEvent::SceneChoiceRequested);
                }
            }
            // The battle starts at the end of its entry (`battle_entry`).
            SceneEffect::BattleRequested { index } => {
                events.push(self.begin_battle_entry(index));
            }
            SceneEffect::ObjectRoutineStarted { npc_index, routine } => {
                self.wander.remove(npc_index);
                if let Some(kind) = psiv_core::scene_routine_kind(routine) {
                    self.bespoke.install(npc_index, kind);
                } else {
                    // A routine no scene table names would hold the scene
                    // forever; clear the slot so it ends, and say so.
                    self.bespoke.remove(npc_index);
                    let _ = self.map.set_npc_active(npc_index, false);
                    events.push(RuntimeEvent::NpcsDespawned {
                        first: npc_index,
                        count: 1,
                    });
                }
            }
            // `move.w #routine, (a4)` with the scene carrying on: the routine
            // word is the object's id from now on (the visibility test and
            // the renderer read it), and its routine runs with the others.
            SceneEffect::ObjectRoutineSet { npc_index, routine } => {
                self.wander.remove(npc_index);
                let _ = self.map.set_npc_id(npc_index, psiv_core::NpcId(routine));
                if let Some(kind) = psiv_core::scene_routine_kind(routine) {
                    self.bespoke.install(npc_index, kind);
                } else {
                    self.bespoke.remove(npc_index);
                }
            }
            SceneEffect::ObjectSpawned {
                slot,
                routine,
                cell,
                solid,
            } => {
                let mut object = Npc::new(NpcId(routine), cell, Direction::Down);
                object.interactable = solid;
                object.talkable = solid;
                match self.map.place_object(slot, object) {
                    Ok(()) => {
                        // A fresh object replaces the previous routine in this slot.
                        self.wander.remove(slot);
                        self.bespoke.remove(slot);
                    }
                    Err(error) => events.push(RuntimeEvent::MapRefreshFailed {
                        error: error.to_string(),
                    }),
                }
            }
            SceneEffect::NpcDespawned { npc_index, count } => {
                self.eclipse_torch
                    .retain(|slot, _| !(npc_index..npc_index + count).contains(slot));
                for i in npc_index..npc_index + count {
                    let _ = self.map.set_npc_active(i, false);
                    self.invalidate_object_motion(i);
                }
                events.push(RuntimeEvent::NpcsDespawned {
                    first: npc_index,
                    count,
                });
            }
            SceneEffect::NpcRestored { npc_index, facing } => {
                let _ = self.map.set_npc_active(npc_index, true);
                let _ = self.map.set_npc_facing(npc_index, facing);
                self.invalidate_object_motion(npc_index);
                events.push(RuntimeEvent::NpcRestored { index: npc_index });
            }
            SceneEffect::PartyMemberWalksIn { slot } => self.scene_walk_in = Some(slot),
            SceneEffect::NpcDialogueSet {
                npc_index,
                dialogue_id,
            } => {
                self.effects
                    .dialogue_overrides
                    .insert(npc_index, dialogue_id);
            }
            SceneEffect::NpcPromoted { npc, .. } => {
                let _ = self.map.set_npc_active(npc, false);
                self.invalidate_object_motion(npc);
                events.push(RuntimeEvent::NpcsDespawned {
                    first: npc,
                    count: 1,
                });
                events.push(RuntimeEvent::PartyChanged);
            }
            SceneEffect::PartySlotsSaved { slots } => {
                self.saved_party_slots = Some(slots);
            }
            SceneEffect::PartySlotsRestored => {
                let Some(slots) = self.saved_party_slots.take() else {
                    events.push(RuntimeEvent::SceneFaulted {
                        fault: psiv_core::SceneFault::BadWrite,
                    });
                    return;
                };
                self.game.set_party(slots);
                self.resize_party();
                events.push(RuntimeEvent::PartyChanged);
            }
            SceneEffect::PartyChanged | SceneEffect::CharSlotCopied { .. } => {
                self.resize_party();
                // A scene may name a character immediately after joining it
                // (the Rika cutscene does exactly that), so the cast must
                // grow refs with the party — but positions the script has
                // already staged survive: sync, don't recast.
                let cast = self.build_cast();
                if let Some(runner) = self.scene.as_mut() {
                    runner.sync_cast(cast);
                }
                events.push(RuntimeEvent::PartyChanged);
            }
            SceneEffect::InventoryChanged => events.push(RuntimeEvent::InventoryChanged),
            SceneEffect::MapChunksRestored { chunks } => {
                match self.restore_scene_map_chunks(&chunks) {
                    Ok(()) => events.push(RuntimeEvent::MapRefreshed),
                    Err(error) => events.push(RuntimeEvent::MapRefreshFailed {
                        error: error.to_string(),
                    }),
                }
            }
            SceneEffect::MapChunksWritten { chunks } => {
                match self.write_scene_map_chunks(&chunks) {
                    Ok(()) => events.push(RuntimeEvent::MapRefreshed),
                    Err(error) => {
                        events.push(RuntimeEvent::MapRefreshFailed {
                            error: error.to_string(),
                        });
                        self.fault_scene(psiv_core::SceneFault::BadWrite, events);
                    }
                }
            }
            SceneEffect::MapLayoutReplaced { fg, bg } => {
                match self.replace_scene_map_layout(fg, bg) {
                    Ok(()) => events.push(RuntimeEvent::MapRefreshed),
                    Err(error) => {
                        events.push(RuntimeEvent::MapRefreshFailed {
                            error: error.to_string(),
                        });
                        self.fault_scene(psiv_core::SceneFault::BadWrite, events);
                    }
                }
            }
            SceneEffect::ChunkDefinitionCopied {
                source_addr,
                dest_addr,
                words,
            } => match self.copy_scene_chunk_definition(source_addr, dest_addr, words) {
                Ok(()) => events.push(RuntimeEvent::MapRefreshed),
                Err(error) => {
                    events.push(RuntimeEvent::MapRefreshFailed {
                        error: error.to_string(),
                    });
                    self.fault_scene(psiv_core::SceneFault::BadWrite, events);
                }
            },
            SceneEffect::VehicleChanged { index } => {
                if self.set_vehicle_index(index).is_err() {
                    self.fault_scene(psiv_core::SceneFault::BadWrite, events);
                    return;
                }
                events.push(RuntimeEvent::VehicleChanged {
                    index,
                    scene_sets_music: self.getting_off_scene_active(),
                });
            }
            SceneEffect::VehicleBoardingAligned {
                index,
                cell,
                pan_camera,
            } => {
                let actors: Vec<_> = (0..self.party.len())
                    .filter_map(|slot| self.scene_party_actor(slot).cloned())
                    .collect();
                if let Err(error) = self.party.resume_scripted(&self.map, &actors) {
                    events.push(RuntimeEvent::MapRefreshFailed {
                        error: error.to_string(),
                    });
                    return;
                }
                let Some(body) = psiv_core::VehicleState::new(
                    &self.map,
                    index,
                    cell,
                    self.party.leader().facing(),
                ) else {
                    events.push(RuntimeEvent::SceneFaulted {
                        fault: psiv_core::SceneFault::BadWrite,
                    });
                    return;
                };
                self.scene_scope.boarding_body = Some(body);
                if pan_camera {
                    // The object update preceding Event_MoveCamera leaves the
                    // camera's driver at the new sprite position. Otherwise
                    // the first normal scene-camera tick after the glide would
                    // misread the snap as a fresh 16-pixel walking velocity.
                    self.camera.reseat(psiv_core::Driver::at_cell(cell));
                    for op in [
                        psiv_core::PresentationOp::ClearHeldInput,
                        psiv_core::PresentationOp::RebuildSprites,
                    ] {
                        events.push(RuntimeEvent::ScenePresentation {
                            panel_dialogue_mode: self.panel_dialogue_mode(),
                            op: SceneOp::Presentation(op),
                        });
                    }
                    let at = psiv_core::PixelPos::from_cell(cell);
                    self.scene_move_camera_boarding(at.x, at.y);
                }
            }
            SceneEffect::RosterChanged { who } => {
                events.push(RuntimeEvent::RosterChanged { who });
            }
            SceneEffect::MapRequested {
                op: SceneOp::TakeMapTransition,
            } => {
                self.take_scene_map_transition(events);
            }
            SceneEffect::MapRequested {
                op:
                    SceneOp::LoadMap {
                        map,
                        prev_map,
                        start_x,
                        start_y,
                        facing,
                        clear_load_flags,
                        ..
                    },
            } => {
                self.scene_load_map(
                    (map, prev_map, start_x, start_y),
                    facing,
                    clear_load_flags,
                    events,
                );
            }
            // The ship's flight legs read a table by the current map or by the
            // chosen world: `loc_64B02` (takeoff), `loc_64B34` (transit) and
            // `loc_64B5A` (landing, and Cancel's return), `ps4.asm:134540-134610`.
            // A key the table has no row for is a scene fault, never a silent
            // no-op: the cartridge's search would run off the table's end.
            SceneEffect::MapRequested {
                op: SceneOp::LoadFlightMap { leg },
            } => {
                let current = self.map.id().0;
                let world = self.world_index();
                match psiv_core::flight_target(leg, current, world) {
                    Some(target) => {
                        // `Field_Map_Index_2` becomes the map being left, or
                        // `$FFFF` when Cancel reloads the same map
                        // (`ps4.asm:133700`).
                        let prev_map = if target.previous_is_current {
                            current
                        } else {
                            0xFFFF
                        };
                        if !self.scene_load_map(
                            (target.map, prev_map, target.start_x, target.start_y),
                            psiv_core::Direction::Down,
                            0x08,
                            events,
                        ) {
                            return;
                        }
                        if matches!(
                            leg,
                            psiv_core::FlightLeg::Takeoff | psiv_core::FlightLeg::Transit
                        ) {
                            self.effects.cram.flight_ship(
                                self.data.scene_palettes(),
                                self.game.is_set(psiv_core::Flag::event(0x80)),
                            );
                        }
                        if leg != psiv_core::FlightLeg::Return {
                            self.scene_scope.camera_locked = true;
                            self.scene_input = SceneInput::None;
                            if let Some(runner) = self.scene.as_mut() {
                                runner.delay_frames(target.refresh_frames(leg));
                            }
                        }
                    }
                    None => {
                        events.push(RuntimeEvent::SceneFaulted {
                            fault: psiv_core::SceneFault::NoFlightTarget {
                                leg,
                                map: current,
                                world,
                            },
                        });
                        if let Some(runner) = self.scene.as_mut() {
                            runner.abort();
                        }
                    }
                }
            }
            // The scene's own `move.b #n, (World_Index).w`.
            SceneEffect::WorldIndexSet { world } => self.set_world_index(world),
            // MapDataManager effects are load-time work, not a live rebuild on
            // every flag write. The next map load evaluates the new flag and
            // applies the pack's Igglanova despawn gate.
            SceneEffect::FlagChanged { .. } => {}
            SceneEffect::Faulted(fault) => events.push(RuntimeEvent::SceneFaulted { fault }),
            // Presentation is already sequenced by SceneRunner. Preserve the
            // effect's position in this tick's Vec so the shell sees the
            // same choreography and timing as the interpreter produced.
            // Camera ops are consumed here as well: the camera is runtime
            // state (it feeds the RNG stream through the on-screen tests), so
            // a headless run must pan exactly like a rendered one.
            SceneEffect::Presentation { op } => {
                self.dialogue.scene_panel_op(&op);
                // The palette's one writer applies every palette record on
                // the frame the scene emits it; a variable fade answers with
                // the frames it spends.
                let record = self.data.map(psiv_data::MapId(self.map.id().0));
                let (cram, cycle_index) = self.effects.cram_and_cycle_index();
                let palette_frames = cram.apply(
                    &op,
                    self.frames,
                    self.data.scene_palettes(),
                    record,
                    cycle_index,
                );
                if let Some(frames) = palette_frames
                    && let Some(runner) = self.scene.as_mut()
                {
                    runner.release_palette(frames);
                }
                match &op {
                    SceneOp::CreateFieldObject { .. }
                    | SceneOp::Object(psiv_core::ObjectOp::Spawn { .. }) => {
                        self.scene_created_field_objects = true;
                    }
                    SceneOp::InitVramAndCram => {
                        self.scene_scope.credits = None;
                    }
                    SceneOp::Presentation(psiv_core::PresentationOp::EndingCreditsAssets {
                        ..
                    }) => {
                        if let Some(assets) = self.data.ending_credits() {
                            for palette in &assets.palettes {
                                self.effects
                                    .cram
                                    .write_slice(palette.start_word, &palette.words);
                            }
                            self.scene_scope.credits =
                                Some(crate::credits::EndingCredits::new(assets));
                        }
                    }
                    SceneOp::Presentation(
                        stage @ psiv_core::PresentationOp::EndingCreditsStage { .. },
                    ) => {
                        let done = match (
                            self.scene_scope.credits.as_mut(),
                            self.data.ending_credits(),
                        ) {
                            (Some(credits), Some(assets)) => {
                                let (cram, cycle_index) = self.effects.cram_and_cycle_index();
                                credits.begin_stage(
                                    stage.clone(),
                                    self.frames,
                                    assets,
                                    cram,
                                    cycle_index,
                                )
                            }
                            _ => true,
                        };
                        if done && let Some(runner) = self.scene.as_mut() {
                            runner.release_credits();
                        }
                    }
                    &SceneOp::CreateEclipseTorch(spawn) => {
                        self.eclipse_torch
                            .insert(spawn.slot, psiv_core::EclipseTorchObject::new(spawn));
                    }
                    SceneOp::CommitDestination => {
                        if let Some(world) = self.scene_scope.destination_world.take() {
                            self.set_world_index(world);
                        }
                    }
                    SceneOp::Presentation(psiv_core::PresentationOp::UpdateFieldObjects) => {
                        self.update_visibility();
                        self.tick_field_objects();
                    }
                    // The window and portrait a scene's text left up
                    // (`Runtime::open_scene_dialogue`) go with it.
                    SceneOp::Presentation(psiv_core::PresentationOp::WindowDestroy { .. }) => {
                        self.dialogue.release_held_page()
                    }
                    &SceneOp::Presentation(psiv_core::PresentationOp::BarrierBeamUpdates {
                        reveal,
                        ..
                    }) => {
                        self.tick_barrier_beams(reveal);
                    }
                    SceneOp::FlightPlanet => {
                        self.effects
                            .cram
                            .flight_planet(self.data.scene_palettes(), self.world_index());
                        // Tape 35: loc_643B8 background 18, loc_644AE
                        // sprites 2/4, RunText2 3/2 CPU frames, after the
                        // `InitVramAndCram` before it spent its own 15/13
                        // (#637). d4=1 means zero per-character waits.
                        let frames = if self.map.id().0 == 0 { 23 } else { 24 };
                        if let Some(runner) = self.scene.as_mut() {
                            runner.delay_frames(frames);
                        }
                    }
                    SceneOp::FlightPan => {
                        // loc_5ABDC pans only Y. RefreshMap seats the camera
                        // at start_y*8-$58; the subject adds $100 before the
                        // helper's twelve-bit mask, giving 128 two-pixel steps.
                        let (x, y) = self.camera.raw();
                        self.camera_glide = Some(crate::CameraGlide {
                            target_x: (x >> 16) & 0xFFF,
                            target_y: ((y >> 16) + 0x100) & 0xFFF,
                            speed: 2,
                        });
                        self.step_camera_glide();
                    }
                    &SceneOp::PlayMusicIfSavedDifferent { id } => {
                        // All three boarding events compare the persistent
                        // word, then write Sound_Index and Saved_Sound_Index
                        // in that order only when the saved byte differs.
                        if self.saved_sound_index != id {
                            self.saved_sound_index = id;
                            for chosen in [SceneOp::PlaySound(id), SceneOp::SetSavedMusic(id)] {
                                events.push(RuntimeEvent::ScenePresentation {
                                    panel_dialogue_mode: self.panel_dialogue_mode(),
                                    op: chosen,
                                });
                            }
                        }
                        events.push(RuntimeEvent::SceneMusicRetained);
                        return;
                    }
                    &SceneOp::SetSavedMusic(id) => self.saved_sound_index = id,
                    SceneOp::GetOff(psiv_core::GetOffOp::PlayMapMusic) => {
                        self.dismount_music(events);
                    }
                    &SceneOp::SetCameraPos { x, y } => {
                        self.set_camera(x, y);
                        self.reseat_scene_camera_driver();
                    }
                    &SceneOp::Presentation(psiv_core::PresentationOp::Quake {
                        frames,
                        opening,
                    }) => self.quake = Some(crate::quake::Quake::new(frames, opening)),
                    &SceneOp::Presentation(
                        psiv_core::PresentationOp::ProfoundDarknessFlashLoop {
                            passes,
                            initial_countdown,
                        },
                    ) => {
                        events.push(RuntimeEvent::ScenePresentation {
                            panel_dialogue_mode: self.panel_dialogue_mode(),
                            op,
                        });
                        self.start_profound_darkness_loop(passes, initial_countdown, events);
                        return;
                    }
                    &SceneOp::Presentation(psiv_core::PresentationOp::GaruberkEyeArtCycle {
                        frames,
                    }) => self.garuberk_eye_frames = frames,
                    &SceneOp::PanCamera { subject, speed } => {
                        let at = match subject {
                            psiv_core::CameraSubject::At { x, y } => Some(PixelPos { x, y }),
                            psiv_core::CameraSubject::Actor(actor) => self
                                .scene
                                .as_ref()
                                .and_then(|runner| runner.actor(actor))
                                .map(psiv_core::ScriptedActor::pixel_pos),
                            psiv_core::CameraSubject::ActorX { actor, y } => self
                                .scene
                                .as_ref()
                                .and_then(|runner| runner.actor(actor))
                                .map(|walker| PixelPos {
                                    x: walker.pixel_pos().x,
                                    y,
                                }),
                            psiv_core::CameraSubject::ActorShifted { actor, dx } => self
                                .scene
                                .as_ref()
                                .and_then(|runner| runner.actor(actor))
                                .map(|walker| {
                                    let at = walker.pixel_pos();
                                    PixelPos {
                                        x: at.x + dx,
                                        y: at.y,
                                    }
                                }),
                        };
                        // An actor the cast lacks has nowhere to pan to, and
                        // with no glide the runner's wait releases at once.
                        if let Some(at) = at {
                            self.scene_pan_camera(at.x, at.y, i32::from(speed));
                            if self.camera_glide.is_none() {
                                self.reseat_scene_camera_driver();
                            }
                        }
                    }
                    // Bit 2 hands the camera to the scene (the opening's
                    // walk off the screen edge); the scripted-leader follow
                    // in `tick_scene_camera` honours it.
                    &SceneOp::SetFollowMode(bits) => {
                        self.scene_scope.camera_locked = bits & 0b100 != 0;
                    }
                    // `DialogueTreesToRAM` changes which tree the scene's
                    // dialogue entries and its panel text index into. The
                    // renderer needs it for the panel text; the runtime needs
                    // it to resolve a scene dialogue's own entry, and entry
                    // ids are only meaningful against the current tree.
                    &SceneOp::SetDialogueTree(rom_addr) => {
                        self.scene_scope.tree_address = Some(rom_addr);
                        self.scene_scope.tree_id = None;
                    }
                    &SceneOp::SetDialogueTreeById(tree) => {
                        self.scene_scope.tree_id = Some(tree);
                        self.scene_scope.tree_address = None;
                    }
                    &SceneOp::SetRenderSpritesInCutscene(enabled) => {
                        self.scene_panel_sprites = enabled;
                    }
                    // The scene's own `bset`/`bclr` writes on `Map_Load_Flags`
                    // (`$FFFFEC4E`). The next map load reads them: bit 3 spares
                    // the objects and the vehicle through a `RefreshMap`, and
                    // bits 0/2 through a `GameMode_LoadFieldMap`
                    // (`rust/psiv-runtime/src/map_change.rs`).
                    &SceneOp::SetMapLoadFlags { set, clear } => {
                        self.map_load_flags = (self.map_load_flags | set) & !clear;
                    }
                    // One frame of `SceneOp::DriftNpcs`: the object's
                    // whole-pixel position after `FieldObj_UpdatePosition`
                    // (`$04501C`) added its step constants. Written to the
                    // field map so occupancy, collision and the renderer
                    // follow the drift at the cartridge's rate.
                    &SceneOp::Presentation(psiv_core::PresentationOp::NpcPixelPosition {
                        npc,
                        x,
                        y,
                    }) => {
                        let _ = self.map.set_npc_pixel_position(npc, x, y);
                        self.invalidate_object_motion(npc);
                    }
                    _ => {}
                }
                events.push(RuntimeEvent::ScenePresentation {
                    panel_dialogue_mode: self.panel_dialogue_mode(),
                    op,
                });
            }
            SceneEffect::GameCleared => {
                self.game_cleared = true;
            }
            // A scripted facing is written straight into the field object slot
            // by the cartridge, so it has to reach the map's own record and not
            // only the scene's actor list.
            SceneEffect::ActorFaced {
                actor: ActorRef::Npc(index),
                facing,
            } => {
                let _ = self.map.set_npc_facing(index, facing);
                self.clear_object_animation(index);
            }
            // Scripted movement has two consumers: the runner's actor list for
            // interpolation, and the live FieldMap for collision/comparator
            // reads. The old bridge handled facing but dropped both movement
            // edges, so a scene NPC appeared to walk only in the renderer and
            // landed back at its old map cell. Land on the map at the start
            // edge as retail's destination write does, and assert the arrival
            // again when the runner reaches it.
            SceneEffect::ActorMoveStarted {
                actor: ActorRef::Npc(index),
                to,
            }
            | SceneEffect::ActorArrived {
                actor: ActorRef::Npc(index),
                at: to,
            }
            | SceneEffect::ActorPlaced {
                actor: ActorRef::Npc(index),
                at: to,
            } => {
                let _ = self.map.set_npc_cell(index, to);
                self.invalidate_object_motion(index);
            }
            // Party/character objects are represented by the scene cast for
            // now; their authoritative live positions are rebuilt by the
            // party driver. Presentation ops and their arrivals need no other
            // runtime action.
            SceneEffect::ActorFaced {
                actor: ActorRef::PartyMember(_) | ActorRef::Character(_),
                ..
            }
            | SceneEffect::ActorMoveStarted {
                actor: ActorRef::PartyMember(_) | ActorRef::Character(_),
                ..
            }
            | SceneEffect::ActorArrived {
                actor: ActorRef::PartyMember(_) | ActorRef::Character(_),
                ..
            }
            | SceneEffect::ActorPlaced {
                actor: ActorRef::PartyMember(_) | ActorRef::Character(_),
                ..
            } => {}
            // The scene's `d0` is read when it finishes (`scene_return.rs`),
            // the purse is already written to `GameState`, and `Finished` is
            // handled by `scene_tick` through `is_finished`.
            SceneEffect::Returned { value } => self.scene_returned = Some(value),
            SceneEffect::MoneyChanged { .. } | SceneEffect::Finished => {}
            // The runner emits `MapRequested` for exactly the three ops
            // handled above. Any other op is a runner bug, and it must not be
            // swallowed: the scene would wait on the map-load barrier forever.
            SceneEffect::MapRequested { .. } => {
                events.push(RuntimeEvent::SceneFaulted {
                    fault: psiv_core::SceneFault::BadWrite,
                });
                if let Some(runner) = self.scene.as_mut() {
                    runner.abort();
                }
            }
        }
    }
}

#[cfg(test)]
#[path = "scene_runtime_tests.rs"]
mod boarding_sound_tests;
