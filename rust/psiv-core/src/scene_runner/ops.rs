//! The op interpreter: one [`SceneOp`] per call.
//!
//! Split from `scene_runner.rs` (the 1,000-line rule), which keeps the
//! runner's state, blocking and tick loop. Every op's retail meaning is cited
//! on the [`SceneOp`] variant in `scene.rs`.

use super::{Blocked, SceneRunner, pixel_cell};
use crate::scene::{
    ActorRef, Axis, DialogueId, DialogueSource, MoneyTest, SavedByte, SceneEffect, SceneFault,
    SceneOp, ScriptedActor,
};
use crate::state::{CharId, GameState, PARTY_SLOTS};

impl SceneRunner {
    /// Runs one op. Returns a fault instead of advancing when it cannot.
    pub(super) fn step_op(
        &mut self,
        map: &crate::map::FieldMap,
        op: &SceneOp,
        state: &mut GameState,
        effects: &mut Vec<SceneEffect>,
    ) -> Option<SceneFault> {
        self.step_op_inner(map, op, state, effects).err()
    }

    fn actor_or_fault(&self, actor: ActorRef) -> Result<&ScriptedActor, SceneFault> {
        self.actor(actor).ok_or(SceneFault::UnknownActor { actor })
    }

    fn actor_mut_or_fault(&mut self, actor: ActorRef) -> Result<&mut ScriptedActor, SceneFault> {
        self.actor_mut(actor)
            .ok_or(SceneFault::UnknownActor { actor })
    }

    fn check_ok(fault: Option<SceneFault>) -> Result<(), SceneFault> {
        match fault {
            Some(fault) => Err(fault),
            None => Ok(()),
        }
    }

    fn step_op_inner(
        &mut self,
        map: &crate::map::FieldMap,
        op: &SceneOp,
        state: &mut GameState,
        effects: &mut Vec<SceneEffect>,
    ) -> Result<(), SceneFault> {
        match *op {
            SceneOp::CommitDestination => {
                effects.push(SceneEffect::Presentation { op: op.clone() });
                self.pc += 1;
            }
            SceneOp::FlightPlanet => {
                effects.push(SceneEffect::Presentation { op: op.clone() });
                self.pc += 1;
                self.blocked = Blocked::Map;
            }
            SceneOp::FlightPan | SceneOp::PanCamera { .. } => {
                effects.push(SceneEffect::Presentation { op: op.clone() });
                self.pc += 1;
                self.blocked = Blocked::Camera;
            }
            SceneOp::MoveActor { actor, to } => {
                return Self::check_ok(self.start_actor_move(actor, to, false, effects));
            }
            SceneOp::SetActorAnimation {
                actor,
                ref animation,
            } => {
                Self::check_ok(self.select_actor_animation(actor, animation.clone()))?;
                self.pc += 1;
            }
            SceneOp::Face { actor, facing } => {
                let walker = self.actor_mut_or_fault(actor)?;
                walker.facing = facing;
                walker.animation = None;
                effects.push(SceneEffect::ActorFaced { actor, facing });
                self.pc += 1;
            }
            SceneOp::RunDialogue { source, window } => {
                self.dialogue_window = window;
                let dialogue = match source {
                    DialogueSource::Entry(id) => id,
                    DialogueSource::System(_) => DialogueId(u16::MAX),
                    DialogueSource::NpcDialogueId(actor) => {
                        // The entry index lives on the field object. The engine
                        // does not carry object dialogue ids, so it reports the
                        // source and lets the runtime read the map record.
                        self.actor_or_fault(actor)?;
                        DialogueId(u16::MAX)
                    }
                };
                effects.push(match source {
                    DialogueSource::Entry(_) => SceneEffect::DialogueOpen(dialogue),
                    DialogueSource::NpcDialogueId(actor) => {
                        SceneEffect::DialogueOpenFromNpc { actor }
                    }
                    DialogueSource::System(line) => SceneEffect::SystemLineOpen(line),
                });
                self.blocked = Blocked::Dialogue;
                self.pc += 1;
            }
            SceneOp::RunDialogueResume | SceneOp::RunDialogueResumeWithWindow(_) => {
                if let SceneOp::RunDialogueResumeWithWindow(window) = *op {
                    self.dialogue_window = window;
                }
                effects.push(SceneEffect::DialogueResume);
                self.blocked = Blocked::Dialogue;
                self.pc += 1;
            }
            SceneOp::AddMoney { amount } => {
                state.add_money(amount);
                effects.push(SceneEffect::MoneyChanged {
                    total: state.money(),
                });
                self.pc += 1;
            }
            SceneOp::RunObjectRoutine { npc_index, routine } => {
                effects.push(SceneEffect::ObjectRoutineStarted { npc_index, routine });
                self.blocked = Blocked::ObjectRoutine(npc_index);
                self.pc += 1;
            }
            SceneOp::SetObjectRoutine { npc_index, routine } => {
                effects.push(SceneEffect::ObjectRoutineSet { npc_index, routine });
                self.pc += 1;
            }
            SceneOp::SubtractMoney { amount } => {
                state.set_money(state.money().wrapping_sub(amount));
                effects.push(SceneEffect::MoneyChanged {
                    total: state.money(),
                });
                self.pc += 1;
            }
            SceneOp::BranchIfMoneyBelow {
                amount,
                test,
                if_below,
                if_not,
            } => {
                let below = match test {
                    MoneyTest::SignOfDifference => {
                        state.money().wrapping_sub(amount) & 0x8000_0000 != 0
                    }
                    MoneyTest::Unsigned => state.money() < amount,
                };
                let target = if below { if_below } else { if_not };
                return Self::check_ok(self.jump_to(target));
            }
            SceneOp::BranchIfInventoryFull { if_full, if_not } => {
                let target = if state.inventory().is_full() {
                    if_full
                } else {
                    if_not
                };
                return Self::check_ok(self.jump_to(target));
            }
            SceneOp::BranchOnRngLow2 { targets } => {
                let rng = self.rng.as_mut().ok_or(SceneFault::NoRng)?;
                let target = targets[usize::from(rng.step() & 3)];
                return Self::check_ok(self.jump_to(target));
            }
            SceneOp::SetVehicleIndex { index } => {
                state.set_vehicle_index(index);
                effects.push(SceneEffect::VehicleChanged { index });
                self.pc += 1;
            }
            SceneOp::AddItem { item } => {
                if state.inventory_mut().add(item).is_err() {
                    return Err(SceneFault::BadWrite);
                }
                effects.push(SceneEffect::InventoryChanged);
                self.pc += 1;
            }
            SceneOp::RestorePartyHp { amount } => {
                let members = state.party_members();
                for who in members {
                    if let Some(stats) = state.roster_mut().get_mut(who) {
                        stats.curr_hp = stats.curr_hp.saturating_add(amount).min(stats.max_hp);
                        stats.status = 0;
                    }
                    effects.push(SceneEffect::RosterChanged { who });
                }
                self.pc += 1;
            }
            SceneOp::ConfigureCharacter {
                who,
                equipment,
                restore_hp_tp,
            } => {
                if let Some(stats) = state.roster_mut().get_mut(who) {
                    stats.equipment = equipment;
                    if restore_hp_tp {
                        stats.curr_hp = stats.max_hp;
                        stats.curr_tp = stats.max_tp;
                    }
                }
                effects.push(SceneEffect::RosterChanged { who });
                self.pc += 1;
            }
            SceneOp::SetCharacterEquipment { who, slots } => {
                if let Some(stats) = state.roster_mut().get_mut(who) {
                    for (target, replacement) in stats.equipment.iter_mut().zip(slots) {
                        if let Some(item) = replacement {
                            *target = item;
                        }
                    }
                }
                effects.push(SceneEffect::RosterChanged { who });
                self.pc += 1;
            }
            SceneOp::ClearCharacterStatus { who } => {
                if let Some(stats) = state.roster_mut().get_mut(who) {
                    stats.status = 0;
                }
                effects.push(SceneEffect::RosterChanged { who });
                self.pc += 1;
            }
            SceneOp::PromoteNpcToChar {
                npc,
                char_id,
                slot,
                art_tile,
                facing,
            } => {
                Self::check_ok(
                    self.promote_npc_to_char(npc, char_id, slot, art_tile, facing, state, effects),
                )?;
                self.pc += 1;
            }
            SceneOp::StartBattle(index) => {
                effects.push(SceneEffect::BattleRequested { index });
                self.blocked = Blocked::Battle;
                self.pc += 1;
            }
            SceneOp::LoadMap { .. }
            | SceneOp::LoadFlightMap { .. }
            | SceneOp::TakeMapTransition => {
                effects.push(SceneEffect::MapRequested { op: op.clone() });
                self.pc += 1;
                // The runtime must load the new map and recast the runner
                // before any following op can name a map-local NPC. Retail
                // returns to the event routine only after RefreshMap has
                // rebuilt those objects; keeping this edge explicit prevents
                // a scene from driving the old map's object list for one
                // accidental tick.
                self.blocked = Blocked::Map;
            }
            SceneOp::MoveActorTo { actor, x, y, wait } => {
                return Self::check_ok(self.start_actor_move(
                    actor,
                    pixel_cell(x, y),
                    wait,
                    effects,
                ));
            }
            SceneOp::MoveActorToActor {
                actor,
                target,
                wait,
            } => {
                let to = self.actor_or_fault(target)?.cell;
                return Self::check_ok(self.start_actor_move(actor, to, wait, effects));
            }
            SceneOp::MoveActorToActorAxis {
                actor,
                target,
                axis,
                wait,
            } => {
                let target_cell = self.actor_or_fault(target)?.cell;
                let mut to = self.actor_or_fault(actor)?.cell;
                match axis {
                    Axis::X => to.x = target_cell.x,
                    Axis::Y => to.y = target_cell.y,
                }
                return Self::check_ok(self.start_actor_move(actor, to, wait, effects));
            }
            SceneOp::MoveActorOffset {
                actor,
                dx,
                dy,
                wait,
            } => {
                let walker = self.actor_or_fault(actor)?;
                let x = (i32::from(walker.cell.x) + dx.div_euclid(crate::geom::CELL_PIXELS))
                    .clamp(0, i32::from(u16::MAX)) as u16;
                let y = (i32::from(walker.cell.y) + dy.div_euclid(crate::geom::CELL_PIXELS))
                    .clamp(0, i32::from(u16::MAX)) as u16;
                let to = crate::geom::Cell::new(x, y);
                return Self::check_ok(self.start_actor_move(actor, to, wait, effects));
            }
            SceneOp::MoveActorCommand {
                actor,
                command,
                wait,
            } => {
                Self::check_ok(self.move_actor_command(
                    map,
                    actor,
                    command,
                    wait,
                    op.clone(),
                    effects,
                ))?;
            }
            SceneOp::FaceOppositeOf { actor, of } => {
                let facing = self.actor_or_fault(of)?.facing.opposite();
                let walker = self.actor_mut_or_fault(actor)?;
                walker.facing = facing;
                effects.push(SceneEffect::ActorFaced { actor, facing });
                self.pc += 1;
            }
            SceneOp::PlaceActor { actor, x, y } => {
                let walker = self.actor_mut_or_fault(actor)?;
                // An absolute write to `$30`/`$34`: replaces any prior sub-cell
                // slide while preserving the new coordinate's own sub-cell pixel
                // remainder (e.g. Demi at `($1E8, $1C0)` in `Cutscene_ZioDefeated`).
                walker.place_at_pixel((x, y));
                walker.target = None;
                walker.step = None;
                let cell = walker.cell;
                if let ActorRef::Npc(npc) = actor {
                    self.overlay_npc_pixel(npc, (x, y));
                }
                effects.push(SceneEffect::ActorPlaced { actor, at: cell });
                self.pc += 1;
            }
            SceneOp::SetActorDest { actor, x, y } => {
                return Self::check_ok(self.start_actor_move(
                    actor,
                    pixel_cell(x, y),
                    false,
                    effects,
                ));
            }
            SceneOp::MoveObjectStatic { actor, x, y } => {
                return Self::check_ok(self.start_static_object_move(
                    map,
                    actor,
                    pixel_cell(x, y),
                    effects,
                ));
            }
            SceneOp::RestoreMapChunks { ref chunks } => {
                let chunks = chunks.clone();
                effects.push(SceneEffect::MapChunksRestored { chunks });
                self.pc += 1;
            }
            SceneOp::WriteActorMapChunks { actor, ref chunks } => {
                let walker = self.actor_or_fault(actor)?;
                let position = crate::PixelPos::from_cell(walker.cell);
                let mut writes = Vec::with_capacity(chunks.len());
                for &(dx, dy, id) in chunks.as_ref() {
                    let x = position.x + dx;
                    let y = position.y + dy;
                    if x < 0 || y < 0 {
                        return Err(SceneFault::BadWrite);
                    }
                    writes.push(((x / 32) as u32, (y / 32) as u32, id));
                }
                effects.push(SceneEffect::MapChunksWritten { chunks: writes });
                self.pc += 1;
            }
            SceneOp::WriteMapChunks { ref chunks } => {
                effects.push(SceneEffect::MapChunksWritten {
                    chunks: chunks.to_vec(),
                });
                self.pc += 1;
            }
            SceneOp::ReplaceMapLayout { fg, bg } => {
                effects.push(SceneEffect::MapLayoutReplaced { fg, bg });
                self.pc += 1;
            }
            SceneOp::CopyChunkDefinition {
                source_addr,
                dest_addr,
                words,
            } => {
                effects.push(SceneEffect::ChunkDefinitionCopied {
                    source_addr,
                    dest_addr,
                    words,
                });
                self.pc += 1;
            }
            SceneOp::Return(value) => {
                effects.push(SceneEffect::Returned { value });
                effects.push(SceneEffect::Finished);
                self.blocked = Blocked::Done;
            }
            SceneOp::BranchDialogueEnd { if_ended } => {
                if if_ended > self.scene.len() {
                    return Err(SceneFault::BadJump { target: if_ended });
                }
                return Self::check_ok(if self.dialogue_ended {
                    self.jump_to(if_ended)
                } else {
                    self.skip_by(0)
                });
            }
            SceneOp::BranchIfActorGreater {
                a,
                b,
                axis,
                if_greater,
                if_not,
            } => {
                let first = self.actor_or_fault(a)?;
                let second = self.actor_or_fault(b)?;
                let greater = match axis {
                    Axis::X => first.cell.x > second.cell.x,
                    Axis::Y => first.cell.y > second.cell.y,
                };
                let target = if greater { if_greater } else { if_not };
                return Self::check_ok(self.jump_to(target));
            }
            // The three-way `trap #1` exchanges the two character OBJECTS —
            // positions and walk state travel with the object contents, which
            // is how `Event_GameStart` puts Alys (and her doorstep position)
            // in front after the party-slot rewrite.
            SceneOp::SwapCharSlots { a, b } => {
                let ia = self
                    .actors
                    .iter()
                    .position(|x| x.actor == ActorRef::PartyMember(a));
                let ib = self
                    .actors
                    .iter()
                    .position(|x| x.actor == ActorRef::PartyMember(b));
                if let (Some(ia), Some(ib)) = (ia, ib) {
                    self.actors.swap(ia, ib);
                    let name = self.actors[ia].actor;
                    self.actors[ia].actor = self.actors[ib].actor;
                    self.actors[ib].actor = name;
                }
                effects.push(SceneEffect::Presentation { op: op.clone() });
                self.pc += 1;
            }
            SceneOp::OverlapCharacters => {
                let leader = self.actor_or_fault(ActorRef::PartyMember(0))?;
                let (cell, facing) = (leader.cell, leader.facing);
                for slot in 1..PARTY_SLOTS {
                    if let Some(actor) = self.actor_mut(ActorRef::PartyMember(slot)) {
                        *actor = ScriptedActor::new(ActorRef::PartyMember(slot), cell, facing);
                    }
                }
                effects.push(SceneEffect::Presentation { op: op.clone() });
                self.pc += 1;
            }
            SceneOp::AlignVehicleBoarding { index } => {
                let leader_cell = self.actor_or_fault(ActorRef::PartyMember(0))?.cell;
                let snap = crate::vehicle::boarding_snap(leader_cell);
                for slot in 0..PARTY_SLOTS {
                    if let Some(actor) = self.actor_mut(ActorRef::PartyMember(slot)) {
                        actor.park(snap.cell, actor.facing);
                    }
                }
                effects.push(SceneEffect::VehicleBoardingAligned {
                    index,
                    cell: snap.cell,
                    pan_camera: snap.pan_camera,
                });
                self.pc += 1;
                if snap.pan_camera {
                    self.blocked = Blocked::Camera;
                }
            }
            SceneOp::ReloadMapPalette
            | SceneOp::LoadPalette { .. }
            | SceneOp::LoadArt { .. }
            | SceneOp::SetCameraPos { .. }
            | SceneOp::LoadTitleImage { .. }
            | SceneOp::SetTextColour { .. }
            | SceneOp::DrawTextToPlane { .. }
            | SceneOp::IntroTextFadeUp
            | SceneOp::IntroTextFadeDown
            | SceneOp::PlaySound(_)
            | SceneOp::PlayMusicIfSavedDifferent { .. }
            | SceneOp::SetSavedMusic(_)
            | SceneOp::SetDialogueTree(_)
            | SceneOp::SetDialogueTreeById(_)
            | SceneOp::SetRenderSpritesInCutscene(_) => {
                effects.push(SceneEffect::Presentation { op: op.clone() });
                self.pc += 1;
            }
            SceneOp::SetStepOffset(value) => {
                self.set_step_offset(value);
                effects.push(SceneEffect::Presentation { op: op.clone() });
                self.pc += 1;
            }
            // Bit 0 turns the party follow chain off, bit 1 flips walk
            // ordering to Y-first; the camera-lock bit stays a runtime
            // concern, so the op is consumed here AND forwarded.
            SceneOp::SetFollowMode(bits) => {
                self.follow_chain = bits & 0b1 == 0;
                self.y_first = bits & 0b10 != 0;
                effects.push(SceneEffect::Presentation { op: op.clone() });
                self.pc += 1;
            }
            SceneOp::RecoverStats => {
                state.recover_stats();
                for who in state.party_members() {
                    effects.push(SceneEffect::RosterChanged { who });
                }
                effects.push(SceneEffect::Presentation { op: op.clone() });
                self.pc += 1;
            }
            SceneOp::MarkGameCleared => {
                effects.push(SceneEffect::GameCleared);
                self.pc += 1;
            }
            // `DMAPlanes_VInt` (`$041678`) and its one-plane forms queue the
            // DMA, then end in `VInt_Prepare`: one frame, no map or object
            // update (`scenes/dma_census.rs` ties each op to such a call).
            SceneOp::DmaPlanes => {
                effects.push(SceneEffect::Presentation { op: op.clone() });
                self.pc += 1;
                self.blocked = Blocked::Ticks(1);
            }
            SceneOp::WaitFrames(frames) | SceneOp::StepFieldObject { frames, .. } => {
                effects.push(SceneEffect::Presentation { op: op.clone() });
                self.pc += 1;
                if frames > 0 {
                    self.blocked = Blocked::Ticks(frames);
                }
            }
            SceneOp::SetFlag { flag, value } => {
                if state.write(flag, value).is_err() {
                    return Err(SceneFault::BadWrite);
                }
                effects.push(SceneEffect::FlagChanged { flag, value });
                self.pc += 1;
            }
            SceneOp::ModState(ref op) => return self.run_mod_state_op(op, state),
            SceneOp::LearnTechnique {
                character,
                technique,
            } => {
                let who = CharId(character);
                let written = state.roster_mut().get_mut(who).is_some_and(|member| {
                    if let Some(slot) = member.techniques.last_mut() {
                        *slot = technique;
                        true
                    } else {
                        false
                    }
                });
                if !written {
                    return Err(SceneFault::BadWrite);
                }
                effects.push(SceneEffect::RosterChanged { who });
                self.pc += 1;
            }
            SceneOp::JoinParty { slot, who } => {
                let Ok(displaced) = state.join_party(slot, who) else {
                    return Err(SceneFault::BadWrite);
                };
                if let Some(prev) = displaced
                    && prev != who
                {
                    state.remove_from_macros(prev);
                }
                state.add_to_macros(who);
                effects.push(SceneEffect::PartyChanged);
                self.pc += 1;
            }
            SceneOp::RemovePartyMember { who } => {
                let slots = state.party();
                let remove_at = slots
                    .iter()
                    .position(|member| *member == Some(who))
                    .ok_or(SceneFault::BadWrite)?;
                for slot in remove_at..slots.len().saturating_sub(1) {
                    if state.set_party_slot(slot, slots[slot + 1]).is_err() {
                        return Err(SceneFault::BadWrite);
                    }
                }
                if state.set_party_slot(slots.len() - 1, None).is_err() {
                    return Err(SceneFault::BadWrite);
                }
                state.remove_from_macros(who);
                effects.push(SceneEffect::PartyChanged);
                self.pc += 1;
            }
            SceneOp::SetParty { slots } => {
                state.set_party(slots);
                effects.push(SceneEffect::PartyChanged);
                self.pc += 1;
            }
            SceneOp::SavePartySlots => {
                effects.push(SceneEffect::PartySlotsSaved {
                    slots: state.party(),
                });
                self.pc += 1;
            }
            SceneOp::RestorePartySlots => {
                effects.push(SceneEffect::PartySlotsRestored);
                self.pc += 1;
            }
            SceneOp::DespawnNpc { npc_index, count } => {
                effects.push(SceneEffect::NpcDespawned { npc_index, count });
                self.pc += 1;
            }
            SceneOp::SetNpcDialogue {
                npc_index,
                dialogue_id,
            } => {
                effects.push(SceneEffect::NpcDialogueSet {
                    npc_index,
                    dialogue_id,
                });
                self.pc += 1;
            }
            SceneOp::Wait(ticks) | SceneOp::WaitMainUpdates(ticks) => {
                self.pc += 1;
                if ticks > 0 {
                    self.blocked = Blocked::Ticks(ticks);
                }
            }
            SceneOp::WaitForActor { actor } => {
                let walking = self.actor_or_fault(actor)?.is_walking();
                self.pc += 1;
                if walking {
                    self.blocked = Blocked::Actor(actor);
                }
            }
            SceneOp::WaitForStart => {
                effects.push(SceneEffect::Presentation { op: op.clone() });
                self.pc += 1;
                self.blocked = Blocked::EndingContinue;
            }
            SceneOp::BranchFlag {
                flag,
                if_set,
                if_clear,
            } => {
                let target = if state.is_set(flag) { if_set } else { if_clear };
                return Self::check_ok(self.jump_to(target));
            }
            SceneOp::BranchChoice { if_yes, if_no } => {
                if if_yes > self.scene.len() || if_no > self.scene.len() {
                    return Err(SceneFault::BadJump {
                        target: if_yes.max(if_no),
                    });
                }
                effects.push(SceneEffect::ChoiceRequested);
                self.blocked = Blocked::Choice;
            }
            SceneOp::BranchIfVehicle {
                if_mounted,
                if_on_foot,
            } => {
                let target = if state.vehicle_index() == 0 {
                    if_on_foot
                } else {
                    if_mounted
                };
                return Self::check_ok(self.jump_to(target));
            }
            SceneOp::BranchIfAligned {
                a,
                b,
                axis,
                if_aligned,
                if_not,
            } => {
                let first = self.actor_or_fault(a)?;
                let second = self.actor_or_fault(b)?;
                let aligned = match axis {
                    Axis::X => first.cell.x == second.cell.x,
                    Axis::Y => first.cell.y == second.cell.y,
                };
                let target = if aligned { if_aligned } else { if_not };
                return Self::check_ok(self.jump_to(target));
            }
            SceneOp::BranchIfActorCoord {
                actor,
                axis,
                cmp,
                value,
                if_true,
                if_false,
            } => {
                let coordinate = self
                    .coordinate_word(actor, axis)
                    .ok_or(SceneFault::UnknownActor { actor })?;
                let target = if cmp.holds(coordinate, value) {
                    if_true
                } else {
                    if_false
                };
                return Self::check_ok(self.jump_to(target));
            }
            SceneOp::BranchIfSavedDialogueByte {
                at,
                value,
                if_equal,
                if_not,
            } => {
                let byte = match at {
                    SavedByte::Next => self.dialogue_stop_byte,
                    SavedByte::Last => self.dialogue_last_byte,
                };
                let target = if byte == Some(value) {
                    if_equal
                } else {
                    if_not
                };
                return Self::check_ok(self.jump_to(target));
            }
            SceneOp::StepObjectAlongFacing {
                actor,
                backwards,
                frames,
            } => {
                self.actor_or_fault(actor)?;
                self.start_step(actor, backwards, frames, effects);
                self.pc += 1;
                if frames > 0 {
                    self.blocked = Blocked::Ticks(frames);
                }
            }
            SceneOp::DriftNpcs { ref drifts, frames } => {
                if let Some(actor) = self.start_drift(drifts, frames) {
                    return Err(SceneFault::UnknownActor { actor });
                }
                self.pc += 1;
                if frames > 0 {
                    self.blocked = Blocked::Ticks(frames);
                }
            }
            SceneOp::CopyCharSlot { from, to } => {
                // Object-level, not party-level: no GameState write here. The
                // 32-word `trap #1` copy carries the object's position too.
                let source = self
                    .actor(ActorRef::PartyMember(from))
                    .map(|a| (a.cell, a.facing));
                if let Some((cell, facing)) = source {
                    match self.actor_mut(ActorRef::PartyMember(to)) {
                        Some(dest) => dest.park(cell, facing),
                        None => self.actors.push(ScriptedActor::new(
                            ActorRef::PartyMember(to),
                            cell,
                            facing,
                        )),
                    }
                }
                effects.push(SceneEffect::CharSlotCopied { from, to });
                self.pc += 1;
            }
            SceneOp::SetArtTile { actor, .. } => {
                self.actor_or_fault(actor)?;
                effects.push(SceneEffect::Presentation { op: op.clone() });
                self.pc += 1;
            }
            SceneOp::RemoveItem { item } => {
                let _ = state.inventory_mut().take_unchecked(item);
                effects.push(SceneEffect::InventoryChanged);
                effects.push(SceneEffect::Presentation { op: op.clone() });
                self.pc += 1;
            }
            SceneOp::Presentation(
                crate::PresentationOp::FadeToRed { lines: delay }
                | crate::PresentationOp::FadeFromRed { lines: delay },
            ) => {
                effects.push(SceneEffect::Presentation { op: op.clone() });
                self.pc += 1;
                self.blocked = Blocked::Ticks(8 * (u16::from(delay) + 1));
            }
            // `VDP_EnableDisplay`'s `VInt_Prepare`: one frame, no map update.
            SceneOp::Presentation(crate::PresentationOp::EnableDisplay) => {
                effects.push(SceneEffect::Presentation { op: op.clone() });
                self.pc += 1;
                self.blocked = Blocked::Ticks(1);
            }
            SceneOp::Presentation(crate::PresentationOp::BarrierBeamUpdates { frames, .. }) => {
                effects.push(SceneEffect::Presentation { op: op.clone() });
                self.pc += 1;
                if frames > 0 {
                    self.blocked = Blocked::Ticks(frames);
                }
            }
            // The barrier ramp, the engine light, Rykros's cycle and the Le
            // Roof colour loops wait inside their loops (`VInt_Prepare` only,
            // so no map update): the op blocks for every frame the cartridge
            // spends in it ([`crate::PresentationOp::palette_loop_frames`]).
            SceneOp::Presentation(
                ref palette @ (crate::PresentationOp::PaletteRampFromTable { .. }
                | crate::PresentationOp::PaletteCycleFromTable { .. }
                | crate::PresentationOp::RykrosPaletteCycle { .. }
                | crate::PresentationOp::CounterPaletteCycle { .. }
                | crate::PresentationOp::PaletteGrowIn { .. }
                | crate::PresentationOp::ProfoundDarknessFlashLoop { .. }),
            ) => {
                let frames = palette.palette_loop_frames().unwrap_or(0);
                effects.push(SceneEffect::Presentation {
                    op: SceneOp::Presentation(palette.clone()),
                });
                self.pc += 1;
                if frames > 0 {
                    self.blocked = Blocked::Ticks(frames);
                }
            }
            SceneOp::InitVramAndCram => self.init_vram_and_cram(effects),
            // A fade's length depends on the palette, an ending eighth-frame
            // loop's on it and the frame count. The runtime holds both: it
            // answers with [`SceneRunner::release_palette`].
            SceneOp::FadeIn
            | SceneOp::FadeOut
            | SceneOp::Presentation(
                crate::PresentationOp::VariablePaletteFade { .. }
                | crate::PresentationOp::TwoLinePaletteFade { .. }
                | crate::PresentationOp::EndingStaffRollFadeOut { .. }
                | crate::PresentationOp::EndingStaffRollFadeIn { .. }
                | crate::PresentationOp::EndingCreditsPaletteRamp { .. },
            ) => {
                effects.push(SceneEffect::Presentation { op: op.clone() });
                self.pc += 1;
                self.blocked = Blocked::Palette;
            }
            SceneOp::Presentation(crate::PresentationOp::EndingCreditsStage { .. }) => {
                effects.push(SceneEffect::Presentation { op: op.clone() });
                self.pc += 1;
                self.blocked = Blocked::Credits;
            }
            SceneOp::Presentation(crate::PresentationOp::AddMacro { slot }) => {
                if let Ok(id) = u8::try_from(slot) {
                    state.add_to_macros(CharId(id));
                }
                effects.push(SceneEffect::Presentation { op: op.clone() });
                self.pc += 1;
            }
            SceneOp::PanelCreate(_)
            | SceneOp::PanelDestroyLast
            | SceneOp::PanelDestroyAll
            | SceneOp::CreateFieldObject { .. }
            | SceneOp::CreateEclipseTorch(_)
            | SceneOp::ObjectAnimation { .. }
            | SceneOp::Presentation(_)
            | SceneOp::SetMapLoadFlags { .. } => {
                effects.push(SceneEffect::Presentation { op: op.clone() });
                self.pc += 1;
            }
            SceneOp::FifthCharacter(fifth) => {
                return Self::check_ok(self.fifth_op(fifth, state, effects));
            }
            SceneOp::Rocky(rocky) => {
                return Self::check_ok(self.rocky_op(rocky, state, effects));
            }
            SceneOp::GetOff(get_off) => {
                return Self::check_ok(self.get_off_op(get_off, effects));
            }
            SceneOp::Wreckage(wreckage) => {
                return Self::check_ok(self.wreckage_op(wreckage, state, effects));
            }
            SceneOp::Guild(guild) => {
                Self::check_ok(self.guild_op(guild, state, effects))?;
            }
            SceneOp::JobBoard(step) => {
                effects.push(SceneEffect::Presentation { op: op.clone() });
                self.pc += 1;
                use crate::scene::JobBoardStep as Step;
                match step {
                    Step::Hold => self.blocked = Blocked::JobBoardHold,
                    Step::ShowList | Step::Choose | Step::Linger => {
                        self.blocked = Blocked::JobBoard;
                    }
                    Step::Begin | Step::Boxes | Step::Close => {}
                }
            }
            SceneOp::DestinationMenu { cancel_skip, .. } => {
                // The pc stays on this op: the answer decides where the scene
                // resumes (`unblock`), the way `BranchChoice`'s does, so the
                // cancel arm is bounds-checked here. The request travels as
                // the op itself; the session opens the menu.
                let target = self.pc + 1 + usize::from(cancel_skip);
                if target > self.scene.len() {
                    return Err(SceneFault::BadJump { target });
                }
                effects.push(SceneEffect::Presentation { op: op.clone() });
                self.blocked = Blocked::Destination;
            }
            SceneOp::SetWorldIndex { world } => {
                effects.push(SceneEffect::WorldIndexSet { world });
                self.pc += 1;
            }
            SceneOp::SkipUnlessMap { ref maps, skip } => {
                let skip = if maps.contains(&self.map_id) { 0 } else { skip };
                return Self::check_ok(self.skip_by(usize::from(skip)));
            }
            SceneOp::SkipOps { count } => {
                return Self::check_ok(self.skip_by(usize::from(count)));
            }
            SceneOp::Jump(to) => {
                return Self::check_ok(self.jump_to(to));
            }
            SceneOp::ToggleFlag { .. }
            | SceneOp::BranchIfPartyMember { .. }
            | SceneOp::FaceParty { .. }
            | SceneOp::Object(_)
            | SceneOp::SetCharacterSkill { .. }
            | SceneOp::Ride(_)
            | SceneOp::Item(_)
            | SceneOp::PlacePartyY { .. } => {
                return Self::check_ok(self.step_mechanic_op(op, state, effects));
            }
            SceneOp::End => {
                effects.push(SceneEffect::Finished);
                self.blocked = Blocked::Done;
            }
        }
        Ok(())
    }

    fn run_mod_state_op(
        &mut self,
        op: &crate::ModStateOp,
        state: &mut GameState,
    ) -> Result<(), SceneFault> {
        match op {
            crate::ModStateOp::SetFlag { key, value } => {
                if state.set_mod_flag(key.as_ref(), *value).is_err() {
                    return Err(SceneFault::BadWrite);
                }
                self.pc += 1;
                Ok(())
            }
            crate::ModStateOp::SetVar { key, value } => {
                if state.set_mod_var(key.as_ref(), *value).is_err() {
                    return Err(SceneFault::BadWrite);
                }
                self.pc += 1;
                Ok(())
            }
            crate::ModStateOp::AddVar { key, delta } => {
                if state.add_mod_var(key.as_ref(), *delta).is_err() {
                    return Err(SceneFault::BadWrite);
                }
                self.pc += 1;
                Ok(())
            }
            crate::ModStateOp::BranchFlag {
                key,
                if_set,
                if_clear,
            } => {
                let target = if state.mod_flag(key) {
                    *if_set
                } else {
                    *if_clear
                };
                Self::check_ok(self.jump_to(target))
            }
            crate::ModStateOp::BranchVar {
                key,
                cmp,
                value,
                if_true,
                if_false,
            } => {
                let target = if cmp.matches(state.mod_var(key), *value) {
                    *if_true
                } else {
                    *if_false
                };
                Self::check_ok(self.jump_to(target))
            }
        }
    }
}

// Hot scene interpreter types: keep size bounded on 64-bit targets so new
// variants cannot silently bloat compiled scene slices or per-tick effect queues.
// Measured 64-bit Linux sizes: SceneOp = 56 B, SceneEffect = 64 B.
const _: () = assert!(std::mem::size_of::<SceneOp>() <= 56);
const _: () = assert!(std::mem::size_of::<SceneEffect>() <= 64);
