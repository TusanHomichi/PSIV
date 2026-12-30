//! Scene lifecycle from the shell's side: installing a transcribed scene with
//! its cast, the input seams the renderer reports, and the ending and
//! cleared-game latch.

use psiv_core::{
    ActorRef, EventIndex, FieldMap, GameState, Party, PixelPos, Scene, SceneInput, SceneRunner,
    ScriptedActor, StepFrames, runner_for, scene_for,
};

use crate::Runtime;

impl Runtime {
    /// Validates and registers a data-defined scene program for `program.event_id`,
    /// overriding any compiled retail scene with the same event index or adding
    /// a new custom event index (#793).
    pub(crate) fn register_data_scene(
        &mut self,
        program: &psiv_data::DataSceneProgram,
    ) -> Result<(), crate::DataSceneLoadError> {
        let compiled = crate::compile_data_scene(program, &self.data)?;
        self.scene_overrides.insert(compiled.event, compiled.ops);
        Ok(())
    }

    /// Parses, validates, and registers a JSON data-defined scene program (#793).
    #[cfg(test)]
    pub(crate) fn register_data_scene_json(
        &mut self,
        json: &str,
    ) -> Result<(), crate::DataSceneLoadError> {
        let compiled = crate::compile_data_scene_json(json, &self.data)?;
        self.scene_overrides.insert(compiled.event, compiled.ops);
        Ok(())
    }

    /// Removes a previously registered data-driven scene override for `event`,
    /// restoring compiled retail dispatch if one exists.
    #[cfg(test)]
    pub(crate) fn clear_data_scene_override(&mut self, event: EventIndex) -> bool {
        self.scene_overrides.remove(&event).is_some()
    }

    /// Installs a scene (checking registered data-driven overrides first, then
    /// the compiled retail registry) and parks the field until its runner
    /// produces a completion input. The renderer is notified separately by
    /// the caller because the source of a scene matters to its diagnostics.
    pub(crate) fn install_scene(&mut self, event: EventIndex) -> bool {
        if self.scene.is_some() {
            return false;
        }
        if let Some(ops) = self.scene_overrides.get(&event).cloned() {
            let cast = self.build_cast();
            let runner = SceneRunner::from_owned(ops, cast, self.party.leader().step_frames());
            return self.finish_install_runner(runner, event);
        }
        let Some(scene) = scene_for(event) else {
            return false;
        };
        self.install_runner(scene, event)
    }

    /// The pack's `HuntersGuildData`, typed for the core's rules.
    pub(crate) fn guild_jobs(&self) -> Option<psiv_core::GuildJobs> {
        let guild = self.data.guild()?;
        let job = |row: usize| psiv_core::GuildJob::from_row(guild.rows[row], guild.money[row]);
        Some(std::array::from_fn(job))
    }

    /// The pack's `loc_72182` and `loc_721B8`, typed for the core's scene.
    pub(crate) fn fifth_table(&self) -> Option<psiv_core::FifthTable> {
        let table = self.data.fifth()?;
        let row = |r: psiv_data::FifthRowRecord| psiv_core::FifthRow {
            x: i32::from(r.x),
            y: i32::from(r.y),
            who: psiv_core::CharId(r.character),
            first_line: u16::from(r.first_line),
            picked: u16::from(r.picked_flag),
        };
        Some(psiv_core::FifthTable {
            rows: table.rows.map(row),
            records: table.records.map(psiv_core::CharId),
        })
    }

    /// Runs the scene runner once with what a tick reads off the runtime: the
    /// live layout a belt op reads (`GetChunkAndCollision`), taken from the
    /// runtime's own fields so the runner can borrow `game` mutably, and the
    /// field RNG stream, lent for the call and taken back with its draws.
    pub(crate) fn step_scene<R>(
        &mut self,
        run: impl FnOnce(
            &mut SceneRunner,
            &FieldMap,
            &mut GameState,
            &dyn Fn(PixelPos) -> Option<u16>,
        ) -> R,
    ) -> Option<R> {
        let runner = self.scene.as_mut()?;
        let record = self.data.map(psiv_data::MapId(self.map.id().0));
        let live = &self.effects;
        let probe = |at: PixelPos| record.and_then(|r| crate::scene_map::live_chunk(r, live, at));
        runner.lend_rng(self.rng.clone());
        let out = run(runner, &self.map, &mut self.game, &probe);
        if let Some(rng) = runner.take_rng() {
            self.rng = rng;
        }
        Some(out)
    }

    /// Runs one scene interpreter pass and atomically rolls back + faults the
    /// scene if any mod-state op pushed combined `(flags, vars, modules)` over
    /// [`kit_state::StateLimits::default`].
    pub(crate) fn step_scene_validated(
        &mut self,
        events: &mut Vec<crate::RuntimeEvent>,
        run: impl FnOnce(
            &mut SceneRunner,
            &FieldMap,
            &mut GameState,
            &dyn Fn(PixelPos) -> Option<u16>,
        ) -> Vec<psiv_core::SceneEffect>,
    ) -> Option<Vec<psiv_core::SceneEffect>> {
        let prev_mod_state = self
            .scene
            .as_ref()
            .is_some_and(SceneRunner::has_mod_state_ops)
            .then(|| self.game.mod_state().clone());
        let effects = self.step_scene(run)?;
        if let Some(prev) = prev_mod_state
            && self.game.mod_state() != &prev
            && crate::mod_runtime::validate_combined_mod_state(
                self.game.mod_state(),
                self.mod_runtime.modules(),
            )
            .is_err()
        {
            *self.game.mod_state_mut() = prev;
            self.fault_scene(psiv_core::SceneFault::BadWrite, events);
            return None;
        }
        Some(effects)
    }

    /// Starts `scene` as event `event`. The registry lookup above and a
    /// test's own scene share this one setup.
    pub(crate) fn install_runner(&mut self, scene: &'static Scene, event: EventIndex) -> bool {
        let cast = self.build_cast();
        // The runner walks with the party's own step timing, so scripted-walk
        // interpolation (renderer, camera driver) shares one clock with field
        // walking.
        let Ok(runner) = runner_for(scene, cast, self.party.leader().step_frames()) else {
            return false;
        };
        self.finish_install_runner(runner, event)
    }

    fn finish_install_runner(&mut self, mut runner: SceneRunner, event: EventIndex) -> bool {
        if let Some(jobs) = self.guild_jobs() {
            runner.set_guild_jobs(jobs);
        }
        if let Some(table) = self.fifth_table() {
            runner.set_fifth_table(table);
        }
        self.scene = Some(runner);
        self.dialogue.release_held_page();
        self.scene_event = event;
        // Entry indices are relative to whichever tree the scene points the
        // dialogue system at; a new scene starts on the map's own binding.
        self.reset_scene_scope();
        self.scene_input = SceneInput::None;
        self.scene_returned = None;
        self.scene_tail = None;
        self.scene_warmup = true;
        true
    }

    /// The cast a scene may address: every party member (by slot and by
    /// character through the runner alias) plus every map object by index.
    pub(crate) fn build_cast(&self) -> Vec<ScriptedActor> {
        let mut cast = Vec::new();
        for (slot, member) in self.party.members().iter().enumerate() {
            // Mounted, `Character_1` is the machine: the leader stands where
            // it does, and a scene reads the machine's cell and facing.
            let (cell, facing) = match self.vehicle.as_ref() {
                Some(vehicle) if slot == 0 => (vehicle.cell(), vehicle.facing()),
                _ => (member.cell, member.facing),
            };
            cast.push(ScriptedActor::new(
                ActorRef::PartyMember(slot),
                cell,
                facing,
            ));
        }
        for (i, npc) in self.map.npcs().iter().enumerate() {
            cast.push(ScriptedActor::with_offset(
                ActorRef::Npc(i),
                npc.cell,
                npc.facing,
                npc.offset,
            ));
        }
        self.party.seed_scripted(&mut cast);
        cast
    }

    /// Hands the running scene the bytes at `(a0)` and `-$2(a0)` around
    /// `Saved_Dialogue_Addr` that the dialogue just closed on
    /// (`BranchIfSavedDialogueByte`).
    pub(crate) fn sync_dialogue_stop_byte(&mut self) {
        let byte = self.dialogue.stop_byte();
        let last = self.dialogue.last_byte();
        if let Some(runner) = self.scene.as_mut() {
            runner.set_dialogue_stop_byte(byte);
            runner.set_dialogue_last_byte(last);
        }
    }

    /// Whether a scene is running (cinema mode, input ownership).
    #[must_use]
    pub fn scene_active(&self) -> bool {
        self.scene.is_some()
    }

    /// The running scene's actors, for the renderer to draw at their scripted
    /// positions — with live step state, so walks render as walks. Empty when
    /// no scene runs.
    #[must_use]
    pub fn scene_actors(&self) -> &[ScriptedActor] {
        self.scene.as_ref().map(|r| r.actors()).unwrap_or(&[])
    }

    /// The object a running scene's `RunObjectRoutine` waits on, which its
    /// routine (and only it) moves each frame.
    #[must_use]
    pub fn running_object_routine(&self) -> Option<usize> {
        self.scene
            .as_ref()
            .and_then(SceneRunner::running_object_routine)
    }

    /// The scene actors the renderer places: the cast, less an object a
    /// `RunObjectRoutine` handed to its routine. That object's routine moves
    /// it ([`Runtime::object_motions`]), and the cast's copy, frozen where
    /// the scene started, must not draw over it.
    #[must_use]
    pub fn scene_actor_draws(&self) -> Vec<ScriptedActor> {
        let Some(runner) = self.scene.as_ref() else {
            return Vec::new();
        };
        let routine = self.running_object_routine();
        runner
            .actors()
            .iter()
            .filter(|actor| routine.is_none_or(|npc| actor.actor != ActorRef::Npc(npc)))
            .cloned()
            .collect()
    }

    /// The step timing scene walks interpolate with.
    #[must_use]
    pub fn step_frames(&self) -> StepFrames {
        self.party.leader().step_frames()
    }

    /// Translates `effects`, recording arrived map NPCs for static-object sync.
    /// Returns `false` if translating an effect ended or faulted the scene.
    pub(crate) fn apply_scene_effects(
        &mut self,
        effects: Vec<psiv_core::SceneEffect>,
        events: &mut Vec<crate::RuntimeEvent>,
        arrived_npcs: &mut Vec<usize>,
    ) -> bool {
        for effect in effects {
            if let psiv_core::SceneEffect::ActorArrived {
                actor: ActorRef::Npc(index),
                ..
            } = effect
            {
                arrived_npcs.push(index);
            }
            self.translate_scene_effect(effect, events);
            if self.scene.is_none() {
                return false;
            }
        }
        true
    }

    /// Synchronizes live `FieldMap` NPC pixel positions and facings with the
    /// scene cast while `Event_MoveObjectStatic` (`$05AA46`) is active so map
    /// reads match rendered positions instead of jumping to the destination on
    /// `ActorMoveStarted`, while leaving non-scene wanderers untouched.
    pub(crate) fn sync_static_object_npcs(&mut self, arrived_npcs: &[usize]) {
        let Some(static_target) = self
            .scene
            .as_ref()
            .and_then(SceneRunner::static_object_actor)
        else {
            return;
        };
        let frames = self.step_frames();
        let updates: Vec<(usize, i32, i32, psiv_core::Direction)> = self
            .scene_actors()
            .iter()
            .filter_map(|actor| {
                let ActorRef::Npc(index) = actor.actor else {
                    return None;
                };
                if !actor.is_walking()
                    && actor.actor != static_target
                    && !arrived_npcs.contains(&index)
                {
                    return None;
                }
                let origin = psiv_core::PixelPos::from_cell(actor.cell);
                let (dx, dy) = actor.render_offset_16ths(frames);
                Some((index, origin.x + dx, origin.y + dy, actor.facing))
            })
            .collect();
        for (index, x, y, facing) in updates {
            let _ = self.map.set_npc_pixel_position(index, x, y);
            let _ = self.map.set_npc_facing(index, facing);
            self.invalidate_object_motion(index);
        }
    }

    /// The live object behind a party slot, also used by Character(id) ops.
    #[must_use]
    pub fn scene_party_actor(&self, slot: usize) -> Option<&ScriptedActor> {
        self.scene.as_ref()?.actor(ActorRef::PartyMember(slot))
    }

    /// Whether party slot `slot`'s field sprite holds its sequence's first
    /// frame. Every character object runs `FieldObj_UpdateStatus` before
    /// `FieldObj_Animate` (`FieldObj_ChazMain` and its siblings): with status
    /// bit 1 (paralysed) or bit 2 (dead) set it rewinds `mappings_idx` to 0
    /// and `mappings_duration` to 6 every frame, so the walk never advances.
    /// A conveyor belt sets bit 2 for its carry ([`SceneRunner::belt_freezes`]).
    #[must_use]
    pub fn member_walk_frozen(&self, slot: usize) -> bool {
        use psiv_core::battle::status::{DEAD, PARALYZED};
        let status = self
            .game
            .party_slot(slot)
            .and_then(|id| self.game.roster().get(id))
            .map_or(0, |stats| stats.status);
        status & (DEAD | PARALYZED) != 0
            || self
                .scene
                .as_ref()
                .is_some_and(|runner| runner.belt_freezes(slot))
    }

    /// Rebuilds the walking party to match the game state's composition,
    /// stacked at the leader's cell exactly as retail stacks on entry.
    pub(crate) fn resize_party(&mut self) {
        let followers = self.game.party_len().saturating_sub(1);
        if followers + 1 == self.party.len() {
            return;
        }
        let cell = self.party.leader().cell();
        let facing = self.party.leader().facing();
        let frames = self.party.leader().step_frames();
        if let Ok(party) = Party::new(&self.map, cell, facing, frames, followers) {
            self.party = party;
        }
    }

    /// Rebuilds the walking party stacked on `cell` facing `facing`: every
    /// character object on one position, as a dismount leaves them (see
    /// [`Runtime::set_vehicle_index`]).
    pub(crate) fn stack_party_at(&mut self, cell: psiv_core::Cell, facing: psiv_core::Direction) {
        let followers = self.game.party_len().saturating_sub(1);
        let frames = self.party.leader().step_frames();
        if let Ok(party) = Party::new(&self.map, cell, facing, frames, followers) {
            self.party = party;
        }
    }

    /// Starts an event's scene directly — the `$F6` dialogue path (the
    /// principal's briefing). Returns whether a transcribed scene began.
    pub(crate) fn start_event(&mut self, event: u16) -> bool {
        self.install_scene(EventIndex(event))
    }

    /// Original event index while the scene is active; bit 15 distinguishes
    /// panel cutscenes from ordinary field events in the text renderer.
    #[must_use]
    pub fn scene_event(&self) -> Option<EventIndex> {
        self.scene.as_ref().map(|_| self.scene_event)
    }

    /// The active scene's selected text-window routine, including resumes.
    #[must_use]
    pub fn scene_dialogue_window(&self) -> Option<psiv_core::DialogueWindow> {
        self.scene.as_ref().map(SceneRunner::dialogue_window)
    }

    /// The renderer reports the scene-requested dialogue window has closed.
    pub(crate) fn dialogue_closed(&mut self) {
        self.return_from_dialogue(true);
    }

    /// The renderer reached FF, with no suspended F7 cursor left to resume.
    pub(crate) fn dialogue_ended(&mut self) {
        self.return_from_dialogue(false);
    }

    /// True while the ending waits for its final Start press, the state in
    /// which the session passes a Start pad through as field input.
    #[must_use]
    pub fn awaiting_ending_start(&self) -> bool {
        self.scene
            .as_ref()
            .is_some_and(psiv_core::SceneRunner::awaiting_ending_start)
    }

    /// Returns whether the retail ending has latched the cleared-game state.
    #[must_use]
    pub fn game_cleared(&self) -> bool {
        self.game_cleared
    }
}
