//! Field sprite playback between session frames. The presentation tick runs
//! even under menus. Only scene object routines use the activity gate.
//! Sampling records sequence changes even on ticks nobody rasterizes.

use std::collections::BTreeMap;

use psiv_core::{ActorRef, Input, MemberView, PARTY_SLOTS, PresentationOp, SceneOp, ScriptedActor};
use psiv_runtime::{
    Activity, Frame, FrameMode, NpcDialogueOpen, Routed, Runtime, RuntimeEvent, Session,
};

use crate::scene::{SceneVisuals, TemporaryObject};
use crate::sprites::{
    MapObject, SpriteSequences, map_objects, mapping_frame, member_sheet, motion_pixel_position,
    npc_pixel_position, sequence_frame, sequence_name,
};

/// One party or vehicle slot. Changing the character or sheet alone does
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
    Motion(&'static str),
    Cast(Option<(u16, u8)>),
    Beam { visible: bool, mapping: u8 },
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
        matches!(self.pose, Pose::Cast(_) | Pose::Motion(_)).then_some(self.anchor)
    }

    fn cast(&mut self, actor: &ScriptedActor, frames: psiv_core::StepFrames) {
        self.turned = Some(sequence_name(actor.is_walking(), actor.facing));
        self.pose = Pose::Cast(actor.animation.as_ref().map(|a| (a.word, a.index)));
        self.anchor = npc_pixel_position(actor.cell, actor.render_offset_16ths(frames));
    }

    #[must_use]
    pub fn visible(&self) -> bool {
        !matches!(self.pose, Pose::Beam { visible: false, .. })
    }

    /// The debug camp receipt can pin an ordinary node. Explicit scene
    /// mappings and the beam routine always take precedence.
    #[must_use]
    pub fn frame(&self, sequences: &SpriteSequences, receipt: Option<i32>) -> i32 {
        let tick = self.tick;
        let idle = self.turned.unwrap_or(&self.object.idle);
        match self.pose {
            // FieldObj_Animate2 (ps4.asm:88830-88855, 99234) selects a
            // mapping directly, independent of walk_down's durations.
            Pose::Beam { mapping, .. } => {
                mapping_frame(sequences, "walk_down", mapping).unwrap_or(0)
            }
            Pose::Cast(Some((word, index))) => {
                mapping_frame(sequences, &format!("walk_facing_0x{word:02X}"), index).unwrap_or(0)
            }
            Pose::Cast(None) => sequence_frame(sequences, idle, tick, false),
            Pose::Motion(name) => {
                receipt.unwrap_or_else(|| sequence_frame(sequences, name, tick, false))
            }
            Pose::Idle => receipt.unwrap_or_else(|| sequence_frame(sequences, idle, tick, false)),
        }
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
    party: [Playback; PARTY_SLOTS],
    member_count: usize,
    cast: Vec<ScriptedActor>,
    vehicle: Playback,
    npcs: BTreeMap<usize, NpcPlayback>,
    stepped: bool,
    field_reloaded: bool,
    /// Faults leave the shell's scene visibility in place.
    pub(crate) faulted: bool,
    /// WindowCreate and DrawPortrait survive the normal scene reset.
    pub(crate) scene_window: bool,
}

/// A software draw borrows the session and the history sampled together.
pub struct AnimatedField<'a> {
    pub(crate) session: &'a Session,
    pub(crate) animation: &'a FieldAnimation,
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
        if session.title().is_none() {
            self.display.game_start();
        }
        self.reload_field(session)
    }

    /// A mod reload replaces the runtime without replaying the title wipe.
    pub fn reload_field<'a>(&'a mut self, session: &'a Session) -> AnimatedField<'a> {
        self.field_reloaded = false;
        self.scene_window = false;
        self.faulted = false;
        self.rebuild(session.runtime());
        self.sample(session, None)
    }

    fn rebuild(&mut self, runtime: &Runtime) {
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
        if frame.mode == FrameMode::Title {
            return frame
                .title
                .as_ref()?
                .entered
                .as_ref()
                .map(|_| self.enter_field(session));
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
            self.event(runtime, event);
        }
        self.routed(runtime, &frame.routed);
        for event in &frame.events {
            self.event(runtime, event);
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
        Some(self.sample(session, frame.field_input))
    }

    /// Returns whether the shell should rebuild its map nodes. A zero-return
    /// scene already reloaded under black before SceneEnded.
    pub fn event(&mut self, runtime: &Runtime, event: &RuntimeEvent) -> bool {
        self.display.event(runtime.cram().live, event);
        let rebuild = match event {
            RuntimeEvent::StepCompleted { .. } => {
                self.stepped = true;
                false
            }
            RuntimeEvent::MapChanged { .. } | RuntimeEvent::MapRefreshed => true,
            RuntimeEvent::NpcRestored { index } => !self.npcs.contains_key(index),
            RuntimeEvent::SceneFaulted { .. } => {
                self.faulted = true;
                false
            }
            RuntimeEvent::SceneEnded => {
                let reset = !std::mem::take(&mut self.field_reloaded);
                if reset {
                    self.faulted = false;
                }
                reset
            }
            RuntimeEvent::ScenePresentation {
                op: SceneOp::Presentation(op),
                ..
            } => match op {
                PresentationOp::FieldReload { .. } => {
                    self.field_reloaded = true;
                    self.faulted = false;
                    true
                }
                PresentationOp::WindowCreate { .. } | PresentationOp::DrawPortrait { .. } => {
                    self.scene_window = true;
                    false
                }
                PresentationOp::WindowDestroy { .. } => {
                    self.scene_window = false;
                    false
                }
                PresentationOp::ReloadMapChunks | PresentationOp::RebuildSprites => true,
                _ => false,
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
        let runtime = session.runtime();
        // A window-owned tick has no input even during a step. On a
        // landing the step is over but a held direction bridges the gap.
        let walking = input.is_some_and(|input| {
            runtime.state().is_stepping() || (self.stepped && input.direction().is_some())
        });
        let members = runtime.members();
        self.member_count = members.len();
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
        if let Some(vehicle) = runtime.vehicle_draw_state()
            && runtime
                .data()
                .vehicle_sheet_for_map(runtime.map_id().0, vehicle.index())
                .is_some()
        {
            self.vehicle.select(
                self.tick,
                sequence_name(vehicle.is_moving(), vehicle.facing()),
                false,
                npc_pixel_position(vehicle.cell(), vehicle.render_offset_16ths()),
            );
        }
        self.sample_npcs(runtime);
        AnimatedField {
            session,
            animation: self,
        }
    }

    fn sample_npcs(&mut self, runtime: &Runtime) {
        let motions = runtime.object_motions();
        for (&slot, npc) in &mut self.npcs {
            npc.tick = self.tick;
            if let Some((visible, mapping)) = runtime.bespoke_actors().iter().find_map(|actor| {
                (actor.npc_index() == slot).then_some(())?;
                Some((actor.beam_draw()?.0, actor.beam_mapping()?))
            }) {
                npc.pose = Pose::Beam { visible, mapping };
            } else if let Some(motion) = motions.iter().find(|m| m.npc_index == slot) {
                let offset = runtime
                    .map()
                    .npcs()
                    .get(slot)
                    .map_or((0, 0), crate::sprites::npc_offset);
                npc.anchor = motion_pixel_position(motion.cell, offset, motion.offset_16ths);
                npc.pose = Pose::Motion(sequence_name(motion.stepping, motion.facing));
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
                && !matches!(npc.pose, Pose::Beam { .. })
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

    #[must_use]
    pub fn vehicle(&self) -> &Playback {
        &self.vehicle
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
        let facing = object
            .facing_word
            .map(|word| format!("walk_facing_0x{word:02X}"));
        let selected = facing
            .as_deref()
            .filter(|name| sequences.contains_key(*name))
            .or_else(|| {
                object
                    .walk_dir
                    .map(|dir| sequence_name(object.is_walking(), dir))
                    .filter(|name| sequences.contains_key(*name))
            })
            .or_else(|| {
                actor
                    .filter(|_| object.destination.is_none())
                    .map(|actor| sequence_name(actor.is_walking(), actor.facing))
                    .filter(|name| sequences.contains_key(*name))
            });
        let (name, age) = match (selected, playback) {
            (Some(name), _) => (name, self.tick),
            (None, Some(name)) => (name, object.elapsed),
            (None, None) => ("idle_down", self.tick),
        };
        sequence_frame(sequences, name, age, once)
    }

    pub fn objects(&self) -> impl Iterator<Item = &MapObject> {
        self.npcs.values().map(|npc| &npc.object)
    }

    #[must_use]
    pub fn npc(&self, slot: usize) -> Option<&NpcPlayback> {
        self.npcs.get(&slot)
    }
}

#[cfg(test)]
mod tests;
