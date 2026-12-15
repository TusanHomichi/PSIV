//! Field sprite playback between session frames. The presentation tick runs
//! even under menus. Only scene object routines use the activity gate.
//! Sampling records sequence changes even on ticks nobody rasterizes.

use std::collections::BTreeMap;

use psiv_core::{
    ActorRef, Input, MemberView, ObjectOp, PARTY_SLOTS, PresentationOp, SceneOp, ScriptedActor,
};
use psiv_runtime::{
    Activity, Frame, FrameMode, NpcDialogueOpen, Routed, Runtime, RuntimeEvent, Session,
};

use crate::field::FieldSpriteOrder;
use crate::field::actors::{
    BeamPose, TemporarySheetLookup, TemporarySheets, beam_frame, beam_pose, observe_rewritten_npcs,
};
use crate::scene::{SceneVisuals, TemporaryObject};
use crate::sprites::{
    MapObject, SpriteSequences, map_objects, mapping_frame, member_sheet, motion_pixel_position,
    npc_pixel_position, sequence_frame, sequence_name,
};

/// One party slot. Changing the character or sheet alone does
/// not change the sequence's phase.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Playback {
    name: &'static str,
    start: u64,
    age: u64,
    pub anchor: (i32, i32),
}

impl Playback {
    // FieldObj_Move resets on a new sequence. FieldObj_UpdateStatus
    // rewinds on *every* frozen tick, including the last one before thaw.
    fn select(&mut self, tick: u64, name: &'static str, frozen: bool, anchor: (i32, i32)) {
        if self.name != name || frozen {
            self.name = name;
            self.start = tick;
        }
        self.age = tick - self.start;
        self.anchor = anchor;
    }

    fn member(
        &mut self,
        tick: u64,
        walking: bool,
        member: MemberView,
        actor: Option<&ScriptedActor>,
        frames: psiv_core::StepFrames,
        frozen: bool,
    ) {
        // Followers share the leader's walk flag, including held landings.
        // A scene can replace any one slot independently.
        let (name, anchor) = match actor {
            Some(actor) => (
                sequence_name(actor.is_walking(), actor.facing),
                npc_pixel_position(actor.cell, actor.render_offset_16ths(frames)),
            ),
            None => (
                sequence_name(walking, member.facing),
                npc_pixel_position(member.cell, member.render_offset_16ths),
            ),
        };
        self.select(tick, name, frozen, anchor);
    }

    #[must_use]
    pub fn frame(&self, sequences: &SpriteSequences) -> i32 {
        sequence_frame(sequences, self.name, self.age, false)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pose {
    Idle,
    Motion {
        sequence: &'static str,
        mapping_sequence: &'static str,
        mapping: Option<u8>,
    },
    Cast(Option<(u16, u8)>),
    Beam(BeamPose),
}

/// A map object's initial placement and the changes since its last rebuild.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NpcPlayback {
    pub object: MapObject,
    turned: Option<&'static str>,
    pose: Pose,
    tick: u64,
    /// Last anchor actually assigned to this node, retained until a rebuild.
    pub anchor: (i32, i32),
}

impl NpcPlayback {
    /// Only a cast member or moving routine updates the existing node.
    /// At rest the assigned anchor survives even after a scene returns.
    #[must_use]
    pub fn moved_to(&self) -> Option<(i32, i32)> {
        matches!(self.pose, Pose::Cast(_) | Pose::Motion { .. }).then_some(self.anchor)
    }

    fn cast(&mut self, actor: &ScriptedActor, frames: psiv_core::StepFrames) {
        self.turned = Some(sequence_name(actor.is_walking(), actor.facing));
        self.pose = Pose::Cast(actor.animation.as_ref().map(|a| (a.word, a.index)));
        self.anchor = npc_pixel_position(actor.cell, actor.render_offset_16ths(frames));
    }

    #[must_use]
    pub fn visible(&self) -> bool {
        !matches!(self.pose, Pose::Beam(BeamPose { visible: false, .. }))
    }

    pub(crate) const fn beam(&self) -> Option<BeamPose> {
        match self.pose {
            Pose::Beam(beam) => Some(beam),
            _ => None,
        }
    }

    pub(crate) const fn motion_mapping(&self) -> Option<(&'static str, u8)> {
        match self.pose {
            Pose::Motion {
                mapping_sequence,
                mapping: Some(index),
                ..
            } => Some((mapping_sequence, index)),
            _ => None,
        }
    }

    /// Selects the strip frame for this NPC's current pose, returning `None`
    /// when a runtime-tracked `FieldObj_Animate2` mapping (beam, scene cast
    /// mapping, or wanderer motion mapping) is absent from `sequences`.
    ///
    /// The debug camp receipt can pin an ordinary or routine-motion node;
    /// explicit scene mappings and the beam routine always take precedence.
    #[must_use]
    pub fn try_frame(&self, sequences: &SpriteSequences, receipt: Option<i32>) -> Option<i32> {
        let tick = self.tick;
        let idle = self.turned.unwrap_or(&self.object.idle);
        match self.pose {
            // FieldObj_Animate2 (ps4.asm:88830-88855, 99234) selects a
            // mapping directly, independent of walk_down's durations.
            Pose::Beam(beam) => beam_frame(sequences, beam.mapping),
            Pose::Cast(Some((word, index))) => {
                mapping_frame(sequences, &format!("walk_facing_0x{word:02X}"), index)
            }
            Pose::Cast(None) => Some(sequence_frame(sequences, idle, tick, false)),
            Pose::Motion {
                mapping_sequence,
                mapping: Some(index),
                ..
            } => receipt.or_else(|| mapping_frame(sequences, mapping_sequence, index)),
            Pose::Motion {
                sequence,
                mapping: None,
                ..
            } => Some(receipt.unwrap_or_else(|| sequence_frame(sequences, sequence, tick, false))),
            Pose::Idle => {
                Some(receipt.unwrap_or_else(|| sequence_frame(sequences, idle, tick, false)))
            }
        }
    }

    /// The debug camp receipt can pin an ordinary or routine-motion node.
    /// Explicit scene mappings and the beam routine always take precedence.
    /// Prefer [`Self::try_frame`] when missing tracked mappings must fail
    /// closed rather than defaulting to `0`.
    #[must_use]
    pub fn frame(&self, sequences: &SpriteSequences, receipt: Option<i32>) -> i32 {
        self.try_frame(sequences, receipt).unwrap_or(0)
    }
}

/// Presentation history for one continuous run. Start at tick zero with
/// [`Self::enter_field`], then [`Self::begin_tick`] before every
/// [`Session::frame`] and [`Self::observe`] afterwards, even when skipping
/// a draw. A shell pause makes neither call.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct FieldAnimation {
    /// Screen effects that advance on the same clock as field sprites.
    pub display: crate::display::FieldDisplay,
    tick: u64,
    leader_sheet: u8,
    party: [Playback; PARTY_SLOTS],
    member_count: usize,
    cast: Vec<ScriptedActor>,
    npcs: BTreeMap<usize, NpcPlayback>,
    order: FieldSpriteOrder,
    stepped: bool,
    pub(crate) field_reloaded: bool,
    /// Faults leave the shell's scene visibility in place.
    pub(crate) faulted: bool,
    /// WindowCreate and DrawPortrait survive the normal scene reset.
    pub(crate) scene_window: bool,
    /// True if a scene started unobserved or emitted a presentation op that
    /// alters cutscene planes, map visibility or actor presentation before
    /// `FieldReload` or `SceneEnded`.
    pub(crate) scene_presentation_dirty: bool,
    /// True if `enter_field` or `reload_field` saw `Runtime::scene_created_field_objects()`
    /// already set on this map (missing prior creation history).
    pub(crate) scene_objects_unobserved: bool,
    /// `CreateFieldObject` and `ObjectOp::Spawn` ops observed since map entry or
    /// `FieldReload`.
    pub(crate) scene_creations_seen: u64,
    /// All temporary-object mutations observed since map entry or `FieldReload`.
    pub(crate) temporary_ops_seen: u64,
    /// True after a `FieldReload` cleared all temporary objects on this map.
    pub(crate) field_reloaded_since_creation: bool,
    /// Scene resets (`SceneEnded` without prior `FieldReload`, or `FieldReload`)
    /// observed since map entry or reload.
    pub(crate) scene_resets_seen: u64,
    /// Monotonic count of field-object reloads (`MapChanged` or `FieldReload`)
    /// observed since `enter_field`/`reload_field`.
    pub(crate) field_reloads_seen: u64,
}

/// Debug-only presentation pin for the deterministic tape-22 camp receipt
/// fixture (`PSIV_DEBUG_CAMP=1`).
///
/// Tape-22's frozen camp receipt retains object 0's walk-down frame 1
/// (`NPCType2_cb8a59c5`, tile `$287` on CRAM line 3) even though movement is
/// suspended and the runtime keeps no such phase. Ordinary gameplay never
/// enables this pin; routine-driven objects under camp stay withheld unless
/// the caller explicitly opts into this debug fixture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DebugCampReceiptPin(());

impl DebugCampReceiptPin {
    /// Tape-22's top-center SAT entry is object 0, tile `0x287`, on palette
    /// line 3: the sheet the map record already names for it.
    pub const SHEET: &'static str = "NPCType2_cb8a59c5";
    /// Piata map `$13`.
    pub const MAP: u16 = 0x13;
    /// Map object slot 0.
    pub const OBJECT_INDEX: usize = 0;
    /// Walk-down frame 1 retained when tape 22 opened camp mid-wander.
    pub const FRAME: i32 = 1;

    /// Opt into the tape-22 debug camp receipt fixture pin.
    #[must_use]
    pub const fn tape_22() -> Self {
        Self(())
    }

    /// The pinned strip frame for `(map_id, camp_open, field_suspended, index, sheet)`
    /// under this debug fixture, or `None` outside an open suspended camp or
    /// for any other map, object or sheet.
    #[must_use]
    pub fn frame(
        self,
        map_id: u16,
        camp_open: bool,
        field_suspended: bool,
        index: usize,
        sheet: &str,
    ) -> Option<i32> {
        (camp_open
            && field_suspended
            && map_id == Self::MAP
            && index == Self::OBJECT_INDEX
            && sheet == Self::SHEET)
            .then_some(Self::FRAME)
    }
}

/// A software draw borrows the session and the history sampled together.
pub struct AnimatedField<'a> {
    pub(crate) session: &'a Session,
    pub(crate) animation: &'a FieldAnimation,
    pub(crate) debug_camp_receipt: Option<DebugCampReceiptPin>,
}

impl AnimatedField<'_> {
    /// Explicitly opt this single draw into the tape-22 debug camp receipt
    /// fixture pin (`PSIV_DEBUG_CAMP=1`). Ordinary gameplay and unknown
    /// routine motion never inherit a fixture pin.
    #[must_use]
    pub const fn with_debug_camp_receipt(mut self, pin: DebugCampReceiptPin) -> Self {
        self.debug_camp_receipt = Some(pin);
        self
    }
}

impl FieldAnimation {
    #[must_use]
    pub fn tick(&self) -> u64 {
        self.tick
    }

    /// Once per unpaused presentation step, before debug hooks or input.
    /// Sessionless fixtures tick their scene actors unconditionally.
    pub fn begin_tick(&mut self, scene: &mut SceneVisuals, activity: Option<Activity>) {
        self.display.begin_tick();
        self.tick += 1;
        self.stepped = false;
        scene.tick(activity);
    }

    /// Initial field or a new runtime. The shell's clock and party nodes
    /// survive a title handoff or hot reload.
    pub fn enter_field<'a>(&'a mut self, session: &'a Session) -> AnimatedField<'a> {
        self.enter_field_with_sync(session, 0, 0)
    }

    /// Initial field or a new runtime when also maintaining [`SceneVisuals`]
    /// (including rewritten NPC playback start ticks) against packed temporary
    /// sheets.
    pub fn enter_field_with_scene<'a>(
        &'a mut self,
        session: &'a Session,
        scene: &mut SceneVisuals,
        sheets: &impl TemporarySheetLookup,
    ) -> AnimatedField<'a> {
        if session.title().is_none() {
            self.display.game_start();
        }
        self.reload_field_with_scene(session, scene, sheets)
    }

    fn enter_field_with_sync<'a>(
        &'a mut self,
        session: &'a Session,
        reloads_seen: u64,
        resets_seen: u64,
    ) -> AnimatedField<'a> {
        if session.title().is_none() {
            self.display.game_start();
        }
        self.reload_field_with_sync(session, reloads_seen, resets_seen)
    }

    /// A mod reload replaces the runtime without replaying the title wipe.
    pub fn reload_field<'a>(&'a mut self, session: &'a Session) -> AnimatedField<'a> {
        self.reload_field_with_sync(session, 0, 0)
    }

    /// A mod reload replacing the runtime while also observing [`SceneVisuals`]
    /// against packed temporary sheets.
    pub fn reload_field_with_scene<'a>(
        &'a mut self,
        session: &'a Session,
        scene: &mut SceneVisuals,
        sheets: &impl TemporarySheetLookup,
    ) -> AnimatedField<'a> {
        self.reset_field_history(session, scene.reloads_seen(), scene.resets_seen());
        self.sample_with_scene(session, None, scene, sheets)
    }

    fn reload_field_with_sync<'a>(
        &'a mut self,
        session: &'a Session,
        reloads_seen: u64,
        resets_seen: u64,
    ) -> AnimatedField<'a> {
        self.reset_field_history(session, reloads_seen, resets_seen);
        self.sample(session, None)
    }

    fn reset_field_history(&mut self, session: &Session, reloads_seen: u64, resets_seen: u64) {
        self.field_reloaded = false;
        self.scene_window = false;
        self.faulted = false;
        self.scene_presentation_dirty = session.runtime().scene_active();
        self.scene_objects_unobserved = session.runtime().scene_created_field_objects();
        self.scene_creations_seen = 0;
        self.temporary_ops_seen = 0;
        self.field_reloaded_since_creation = false;
        self.scene_resets_seen = resets_seen;
        self.field_reloads_seen = reloads_seen;
        self.rebuild(session.runtime());
    }

    /// Character sheet last selected by the field. A battle fixture may
    /// replace the party while the field keeps its original leader.
    pub fn leader_sheet(&self) -> u8 {
        self.leader_sheet
    }

    fn observe_leader(&mut self, runtime: &Runtime) {
        self.leader_sheet = runtime.game().party_slot(0).map_or(0, |id| id.0);
    }

    fn rebuild(&mut self, runtime: &Runtime) {
        self.observe_leader(runtime);
        self.order.rebuild_npcs();
        self.npcs = map_objects(runtime)
            .into_iter()
            .map(|object| {
                (
                    object.index,
                    NpcPlayback {
                        anchor: object.anchor,
                        object,
                        turned: None,
                        tick: self.tick,
                        pose: Pose::Idle,
                    },
                )
            })
            .collect();
    }

    /// Headless counterpart of the shell's ordered dispatch. A shell with
    /// other effects interleaved calls [`Self::event`], [`Self::routed`] and
    /// [`Self::sample`] at the corresponding points instead.
    pub fn observe<'a>(
        &'a mut self,
        session: &'a Session,
        frame: &Frame,
    ) -> Option<AnimatedField<'a>> {
        self.observe_inner::<TemporarySheets>(session, frame, None)
    }

    /// Headless counterpart of the shell's ordered dispatch when also updating
    /// [`SceneVisuals`] for scene-created temporary objects, loaded art,
    /// despawns, reloads, scene resets and rewritten NPC playback clocks.
    pub fn observe_with_scene<'a>(
        &'a mut self,
        session: &'a Session,
        frame: &Frame,
        scene: &mut SceneVisuals,
        sheets: &impl TemporarySheetLookup,
    ) -> Option<AnimatedField<'a>> {
        self.observe_inner(session, frame, Some((scene, sheets)))
    }

    fn observe_inner<'a, S: TemporarySheetLookup>(
        &'a mut self,
        session: &'a Session,
        frame: &Frame,
        mut scene: Option<(&mut SceneVisuals, &S)>,
    ) -> Option<AnimatedField<'a>> {
        if frame.mode == FrameMode::Title {
            frame.title.as_ref()?.entered.as_ref()?;
            return Some(match scene {
                Some((scene, sheets)) => {
                    scene.reload_field_objects();
                    scene.reset_scene();
                    self.enter_field_with_scene(session, scene, sheets)
                }
                None => self.enter_field_with_sync(session, 0, 0),
            });
        }
        if frame.mode == FrameMode::GameOver {
            if let Some(fade) = &frame.game_over {
                self.display.game_over(fade);
            }
            return None;
        }
        let runtime = session.runtime();
        if let Some(start) = &frame.scene_started
            && start.started
        {
            self.display.scene_start(start.event, runtime.cram().live);
        }
        for event in &frame.menu_events {
            let rebuild = self.event(runtime, event);
            if let Some((scene, _)) = scene.as_mut() {
                scene.observe_event(event, rebuild);
            }
        }
        self.routed(runtime, &frame.routed);
        for event in &frame.events {
            let rebuild = self.event(runtime, event);
            if let Some((scene, _)) = scene.as_mut() {
                scene.observe_event(event, rebuild);
            }
        }
        let loading = if matches!(frame.mode, FrameMode::Field | FrameMode::Battle) {
            self.display.battle_entry(runtime).is_some()
        } else {
            runtime.battle_load_view().is_some()
        };
        if let Some(fade) = &frame.game_over {
            self.display.game_over(fade);
        }
        if session.battle_active()
            || loading
            || session.game_over_active()
            || frame.game_over.is_some()
        {
            return None;
        }
        Some(match scene {
            Some((scene, sheets)) => {
                self.sample_with_scene(session, frame.field_input, scene, sheets)
            }
            None => self.sample(session, frame.field_input),
        })
    }

    /// Returns whether the shell should rebuild its map nodes. A zero-return
    /// scene already reloaded under black before SceneEnded.
    pub fn event(&mut self, runtime: &Runtime, event: &RuntimeEvent) -> bool {
        self.display.event(runtime.cram().live, event);
        let rebuild = match event {
            RuntimeEvent::PartyChanged | RuntimeEvent::RosterChanged { .. } => {
                self.observe_leader(runtime);
                false
            }
            RuntimeEvent::StepCompleted { .. } => {
                // Vehicle landings share the event but never advance the hidden party.
                self.stepped = runtime.vehicle_draw_state().is_none();
                false
            }
            RuntimeEvent::MapChanged { .. } => {
                self.field_reloaded = false;
                self.scene_objects_unobserved = false;
                self.scene_creations_seen = 0;
                self.temporary_ops_seen = 0;
                self.field_reloaded_since_creation = false;
                self.scene_resets_seen = 0;
                self.field_reloads_seen += 1;
                true
            }
            RuntimeEvent::MapRefreshed => true,
            RuntimeEvent::NpcRestored { index } => !self.npcs.contains_key(index),
            RuntimeEvent::NpcsDespawned { .. } => {
                self.temporary_ops_seen += 1;
                false
            }
            RuntimeEvent::SceneFaulted { .. } => {
                self.faulted = true;
                false
            }
            RuntimeEvent::SceneEnded => {
                let reset = !std::mem::take(&mut self.field_reloaded);
                self.scene_presentation_dirty = false;
                if reset {
                    self.faulted = false;
                    self.scene_resets_seen += 1;
                }
                reset
            }
            RuntimeEvent::ScenePresentation { op, .. } => match op {
                SceneOp::JobBoard(_)
                | SceneOp::PlaySound(_)
                | SceneOp::SetDialogueTree(_)
                | SceneOp::SetDialogueTreeById(_)
                | SceneOp::WaitFrames(_)
                | SceneOp::Presentation(PresentationOp::PlaceNameWindow) => false,
                SceneOp::CreateFieldObject { .. } | SceneOp::Object(ObjectOp::Spawn { .. }) => {
                    self.scene_presentation_dirty = true;
                    self.scene_creations_seen += 1;
                    self.temporary_ops_seen += 1;
                    self.field_reloaded_since_creation = false;
                    false
                }
                SceneOp::ObjectAnimation { .. } | SceneOp::StepFieldObject { .. } => {
                    self.scene_presentation_dirty = true;
                    self.temporary_ops_seen += 1;
                    false
                }
                SceneOp::Presentation(op) => match op {
                    PresentationOp::FieldReload { .. } => {
                        self.field_reloaded = true;
                        self.faulted = false;
                        self.scene_presentation_dirty = false;
                        self.scene_objects_unobserved = false;
                        self.scene_creations_seen = 0;
                        self.temporary_ops_seen = 0;
                        self.field_reloaded_since_creation = true;
                        self.scene_resets_seen = 1;
                        self.field_reloads_seen += 1;
                        true
                    }
                    PresentationOp::WindowCreate { .. } | PresentationOp::DrawPortrait { .. } => {
                        self.scene_window = true;
                        self.scene_presentation_dirty = true;
                        false
                    }
                    PresentationOp::WindowDestroy { .. } => {
                        self.scene_window = false;
                        false
                    }
                    PresentationOp::ReloadMapChunks | PresentationOp::RebuildSprites => {
                        self.scene_presentation_dirty = true;
                        true
                    }
                    PresentationOp::SetObjectDestination { .. }
                    | PresentationOp::WalkObject { .. }
                    | PresentationOp::DriftObject { .. }
                    | PresentationOp::SetObjectFacingWord { .. } => {
                        self.scene_presentation_dirty = true;
                        self.temporary_ops_seen += 1;
                        false
                    }
                    _ => {
                        self.scene_presentation_dirty = true;
                        false
                    }
                },
                _ => {
                    self.scene_presentation_dirty = true;
                    false
                }
            },
            _ => false,
        };
        if rebuild {
            self.rebuild(runtime);
        }
        rebuild
    }

    /// A direct talk turns a node only if its dialogue opened. A shop may
    /// change the live facing without turning the sprite.
    pub fn routed(&mut self, runtime: &Runtime, routed: &[Routed]) {
        for item in routed {
            if let Routed::Talk {
                npc_index,
                outcome: NpcDialogueOpen::Opened,
                ..
            } = item
                && let Some(toward) = runtime.talk_facing(*npc_index)
                && let Some(npc) = self.npcs.get_mut(npc_index)
            {
                npc.turned = Some(sequence_name(false, toward));
            }
        }
    }

    /// Select all poses after dispatch, before any optional drawing.
    pub fn sample<'a>(
        &'a mut self,
        session: &'a Session,
        input: Option<Input>,
    ) -> AnimatedField<'a> {
        self.sample_poses(session, input);
        AnimatedField {
            session,
            animation: self,
            debug_camp_receipt: None,
        }
    }

    /// Select all poses after dispatch and observe rewritten NPC playback start
    /// ticks and dynamic temporary-node tie-order slots for this simulation
    /// step, before any optional drawing.
    pub fn sample_with_scene<'a>(
        &'a mut self,
        session: &'a Session,
        input: Option<Input>,
        scene: &mut SceneVisuals,
        sheets: &impl TemporarySheetLookup,
    ) -> AnimatedField<'a> {
        self.sample_poses(session, input);
        observe_rewritten_npcs(session, self, scene, sheets);
        AnimatedField {
            session,
            animation: self,
            debug_camp_receipt: None,
        }
    }

    /// Borrows an already-observed field snapshot immutably for repeatable
    /// clock-free software rendering ([`crate::presenter::PresentationState`]).
    #[must_use]
    pub(crate) fn animated_field_from_ref<'a>(&'a self, session: &'a Session) -> AnimatedField<'a> {
        AnimatedField {
            session,
            animation: self,
            debug_camp_receipt: None,
        }
    }

    fn sample_poses(&mut self, session: &Session, input: Option<Input>) {
        let runtime = session.runtime();
        self.observe_leader(runtime);
        // A window-owned tick has no input even during a step. On a
        // landing the step is over but a held direction bridges the gap.
        let walking = input.is_some_and(|input| {
            runtime.state().is_stepping() || (self.stepped && input.direction().is_some())
        });
        let members = runtime.members();
        self.member_count = members.len();
        self.order.sync_followers(self.member_count);
        for (slot, member) in members.into_iter().enumerate() {
            if slot == 0 || member_sheet(runtime, slot).is_some() {
                self.party[slot].member(
                    self.tick,
                    walking,
                    member,
                    runtime.scene_party_actor(slot),
                    runtime.step_frames(),
                    runtime.member_walk_frozen(slot),
                );
            }
        }
        self.sample_npcs(runtime);
    }

    fn sample_npcs(&mut self, runtime: &Runtime) {
        let motions = runtime.object_motions();
        for (&slot, npc) in &mut self.npcs {
            npc.tick = self.tick;
            if let Some(Ok(beam)) = beam_pose(runtime, slot) {
                npc.pose = Pose::Beam(beam);
            } else if let Some(motion) = motions.iter().find(|m| m.npc_index == slot) {
                let offset = runtime
                    .map()
                    .npcs()
                    .get(slot)
                    .map_or((0, 0), crate::sprites::npc_offset);
                npc.anchor = motion_pixel_position(motion.cell, offset, motion.offset_16ths);
                npc.pose = Pose::Motion {
                    sequence: sequence_name(motion.stepping, motion.facing),
                    mapping_sequence: sequence_name(true, motion.facing),
                    mapping: motion.mapping,
                };
            } else {
                if runtime.map().chest_at_slot(slot).is_some()
                    && let Some(chest) = runtime.map().npcs().get(slot)
                {
                    npc.turned = Some(sequence_name(false, chest.facing));
                }
                npc.pose = Pose::Idle;
            }
        }
        self.cast = runtime.scene_actor_draws();
        for actor in &self.cast {
            if let ActorRef::Npc(slot) = actor.actor
                && let Some(npc) = self.npcs.get_mut(&slot)
                && !matches!(npc.pose, Pose::Beam(_))
            {
                npc.cast(actor, runtime.step_frames());
            }
        }
    }

    #[must_use]
    pub fn members(&self) -> &[Playback] {
        &self.party[..self.member_count]
    }

    /// The same cast drives both map sprites and temporary art.
    #[must_use]
    pub fn cast_actor(&self, slot: usize) -> Option<&ScriptedActor> {
        self.cast
            .iter()
            .find(|actor| actor.actor == ActorRef::Npc(slot))
    }

    /// Temporary art prefers an explicit facing, then a scripted walk,
    /// then the matching cast member. Only authored playback uses the
    /// activity-gated object age, including play-once sequences.
    #[must_use]
    pub fn temporary_frame(
        &self,
        object: &TemporaryObject,
        actor: Option<&ScriptedActor>,
        sequences: &SpriteSequences,
        playback: Option<&str>,
        once: bool,
    ) -> i32 {
        crate::field::temporary::temporary_frame(
            object, actor, sequences, playback, once, self.tick,
        )
    }

    pub fn objects(&self) -> impl Iterator<Item = &MapObject> {
        self.npcs.values().map(|npc| &npc.object)
    }

    #[must_use]
    pub fn npc(&self, slot: usize) -> Option<&NpcPlayback> {
        self.npcs.get(&slot)
    }

    /// Records that the shell actually allocated or reused
    /// `temporary_nodes[slot]` on a draw (`Field::ensure_temporary_node`),
    /// preserving its child-list rank across subsequent reuses and map rebuilds.
    pub fn observe_temporary_node(&mut self, slot: usize) {
        self.order.ensure_temporary_node(slot);
    }

    /// Observed field sprite tie-order state for `psiv-godot`'s `Field` tree
    /// (`y_sort_enabled = true`).
    #[must_use]
    pub fn sprite_order(&self) -> &FieldSpriteOrder {
        &self.order
    }
}

#[cfg(test)]
mod tests;
