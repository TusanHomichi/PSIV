//! The scene runner: executing a [`SceneOp`] list deterministically.
//!
//! Split from `scene.rs`, which owns the vocabulary; this file owns the
//! machine. Why scripted actor motion reuses the ordinary movement model is in
//! `scene_runner/actor.rs`.
//!
//! # Blocking
//!
//! The runner executes ops until it reaches one that blocks — a wait, a
//! dialogue, a choice, or the end. Everything non-blocking in between runs in
//! the same tick, which is what makes a "set three flags and move the camera"
//! run of ops take one tick rather than three.
//!
//! Dialogue is the interesting one: the runner emits
//! [`SceneEffect::DialogueOpen`] and then stops advancing until the runtime
//! reports the window closed with [`SceneInput::DialogueClosed`]. The engine
//! neither draws nor times the window; it only knows the script is waiting.

use std::sync::Arc;

use crate::error::MapError;
use crate::field::StepFrames;
use crate::geom::Cell;
use crate::map::FieldMap;
use crate::scene::{
    ActorRef, OP_BUDGET_PER_TICK, RideOp, SceneEffect, SceneFault, SceneInput, SceneOp,
    ScriptedActor,
};
use crate::trigger::PixelPos;
pub(crate) mod actor;
#[cfg(test)]
mod belt_freeze_tests;
#[cfg(test)]
mod dominators_tests;
pub(crate) mod drift;
#[cfg(test)]
mod drift_tests;
mod fifth;
mod flow;
mod get_off;
mod guild;
#[cfg(test)]
mod map_update_tests;
mod mechanics;
#[cfg(test)]
mod mechanics_tests;
mod ops;
mod rocky;
mod wreckage;

use crate::state::{CharId, GameState, PARTY_SLOTS};

/// The cell a pixel position names, undoing the standing-cell shift. The
/// division floors, as the cartridge's `lsr`/`asr` on the word does, so object
/// row zero (`y` in `-16..=-1`) is row 0 with a non-negative slide.
fn pixel_cell(x: i32, y: i32) -> Cell {
    let cx = x
        .div_euclid(crate::geom::CELL_PIXELS)
        .clamp(0, i32::from(u16::MAX));
    let cy = (y.div_euclid(crate::geom::CELL_PIXELS) + 1).clamp(0, i32::from(u16::MAX));
    Cell::new(cx as u16, cy as u16)
}

/// Which retail per-frame update calls a blocked scene frame runs (#470, #573).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SceneUpdatePolicy {
    /// `VInt_Prepare` / `VInt_PrepareLoop`: neither `Field_UpdateObjects` nor
    /// `RunMapUpdates`.
    VIntOnly,
    /// `DoMapUpdateLoop` / `Event_StepObject`: `RunMapUpdates`, without
    /// `Field_UpdateObjects`.
    MapOnly,
    /// `DoMainUpdatesLoop`: `Field_UpdateObjects` followed by `RunMapUpdates`.
    MainUpdates,
}

impl SceneUpdatePolicy {
    /// Whether this policy calls `RunMapUpdates` (`$054938`).
    #[must_use]
    pub const fn runs_map_updates(self) -> bool {
        matches!(self, Self::MapOnly | Self::MainUpdates)
    }

    /// Whether this policy calls `Field_UpdateObjects` (`$0447D8`).
    #[must_use]
    pub const fn runs_field_object_updates(self) -> bool {
        matches!(self, Self::MainUpdates)
    }
}

/// Phase of an active [`SceneOp::MoveObjectStatic`] (`Event_MoveObjectStatic`,
/// `$05AA46`) loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StaticMoveStage {
    /// An earlier actor walk already advanced on this frame (e.g.
    /// `Event_MoveCharacter`'s arrival frame); preserve that frame and begin
    /// `Event_MoveObjectStatic` pass 1 on the next tick.
    Pending,
    /// Running `Field_UpdateObjects`, `RunMapUpdates`, and `VInt_Prepare` with
    /// a static camera while the target actor moves toward its destination.
    Moving,
    /// Final pass where `curr == dest` became true; holds that frame's
    /// `VInt_Prepare` before the next op executes on the following tick.
    Arrived,
}

/// What the runner is waiting for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Blocked {
    No,
    Ticks(u16),
    Actor(ActorRef),
    StaticObject {
        actor: ActorRef,
        stage: StaticMoveStage,
    },
    Dialogue,
    EndingContinue,
    Choice,
    Destination,
    JobBoard,
    /// `DoMapUpdate_JoypadLoop`: the same wait, with map updates.
    JobBoardHold,
    Battle,
    Map,
    Camera,
    /// A `Pal_VariableFadeIn`/`Out` whose length the runtime has not yet
    /// measured from the palette it holds.
    Palette,
    /// An `EndingCreditsStage` scroll loop driven tick by tick by the runtime.
    Credits,
    /// A `RunObjectRoutine` object still on the map.
    ObjectRoutine(usize),
    /// `loc_71E74`: until every party object has stopped.
    PartyAtRest,
    /// A conveyor op waiting for the end of its tick, when the layout scan
    /// turns it into a walk.
    Belt,
    Done,
}

/// Backing storage for a [`SceneRunner`]'s op list: zero-allocation `'static`
/// slice for compiled retail scenes, or shared owned slice for dynamically
/// loaded data scenes.
#[derive(Debug, Clone, PartialEq, Eq)]
enum SceneOps {
    Static(&'static [SceneOp]),
    Owned(Arc<[SceneOp]>),
}

impl SceneOps {
    fn as_slice(&self) -> &[SceneOp] {
        match self {
            Self::Static(ops) => ops,
            Self::Owned(ops) => ops,
        }
    }

    fn get(&self, index: usize) -> Option<&SceneOp> {
        self.as_slice().get(index)
    }

    fn len(&self) -> usize {
        self.as_slice().len()
    }
}

/// Runs one scene.
///
/// Construct it with the scene's op list and its cast, then [`SceneRunner::tick`]
/// once per frame until [`SceneRunner::is_finished`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SceneRunner {
    scene: SceneOps,
    pc: usize,
    actors: Vec<ScriptedActor>,
    party_slots: [Option<CharId>; PARTY_SLOTS],
    blocked: Blocked,
    dialogue_ended: bool,
    /// The row the guild's board last answered; `None` is Cancel.
    job_pick: Option<u8>,
    /// The row `Event_PickingFifthCharacter` is indexing.
    fifth_row: usize,
    /// The pack's tables for `Event_PickingFifthCharacter`
    /// ([`SceneRunner::set_fifth_table`]).
    fifth_table: Option<crate::scenes::fifth_character::FifthTable>,
    /// `loc_72156`'s answer: the party slot and table row of the friend along.
    fifth_leaver: (usize, usize),
    /// The row `Event_HuntersGuild` is indexing.
    guild_row: usize,
    /// The pack's table, which the runtime hands over ([`SceneRunner::set_guild_jobs`]).
    guild_jobs: Option<crate::scenes::hunters_guild::GuildJobs>,
    dialogue_window: crate::scene::DialogueWindow,
    step_frames: StepFrames,
    /// Active `FieldObj_Step_Offset` (`$FFFFECE0`) pace for party actors, when
    /// changed by [`SceneOp::SetStepOffset`] (#337).
    party_step_pace: Option<StepFrames>,
    /// The retail follow chain: party followers trail the member ahead of
    /// them through scripted walks. `SetFollowMode` bit 0 turns it off for
    /// independently scripted party moves (the wake-up in the opening).
    follow_chain: bool,
    /// `SetFollowMode` bit 1 (`Char_Move_Flags`): close the Y gap before the
    /// X gap. Retail's default is X-first (`FieldObj_GetAutoInput`,
    /// `ps4.asm:93232`).
    y_first: bool,
    /// The id of the map the scene is running on, as of the last tick: what
    /// `SkipUnlessMap` tests (`Field_Map_Index`).
    map_id: u16,
    /// `loc_4587A`'s answer at the leader, refreshed every tick
    /// ([`crate::GetOffOp::BranchIfBlocked`]).
    dismount_clear: bool,
    /// Every map object's pixel position, refreshed from the map each tick and
    /// overlaid with the positions this scene has drifted
    /// (`SceneOp::BranchIfActorCoord` reads it).
    npc_pixels: Vec<(i32, i32)>,
    /// Where this scene's `DriftNpcs` last left each object, by map index.
    drifted: Vec<(usize, (i32, i32))>,
    /// The `DriftNpcs` in progress.
    drift: Option<drift::DriftRun>,
    /// The `StepObjectAlongFacing` in progress.
    step: Option<drift::StepRun>,
    /// The byte under `Saved_Dialogue_Addr` as of the last dialogue the
    /// runtime closed (`BranchIfSavedDialogueByte`).
    dialogue_stop_byte: Option<u8>,
    /// The byte two before it, the last the text ran
    /// (`SavedByte::Last`).
    dialogue_last_byte: Option<u8>,
    /// The `RideOp::Platform` in progress.
    ride: Option<mechanics::RideRun>,
    /// The `RideOp::Conveyor` in progress.
    belt: Option<mechanics::BeltRun>,
    /// The field's RNG stream, lent for the tick ([`SceneRunner::lend_rng`]).
    rng: Option<crate::battle::Lcg41>,
    /// The current `InitVramAndCram`'s `PalFadeOut_ClrSpriteTbl` has run:
    /// the op's remainder is next.
    init_faded_out: bool,
    /// Whether any actor stepped in the top loop of the current `tick_with`,
    /// so `MoveObjectStatic` keeps that arrival frame separate from pass 1.
    actor_ticked_this_frame: bool,
}

impl SceneRunner {
    /// Starts a scene with its cast.
    ///
    /// The cast is explicit rather than discovered so a scene's actors have
    /// defined starting positions even before their first `MoveActor`.
    #[must_use]
    pub fn new(
        scene: &'static [SceneOp],
        cast: Vec<ScriptedActor>,
        step_frames: StepFrames,
    ) -> SceneRunner {
        Self::with_ops(SceneOps::Static(scene), cast, step_frames)
    }

    /// Starts a dynamically loaded (data-defined) scene from a shared owned op
    /// buffer, using the exact same runner state machine as compiled scenes.
    #[must_use]
    pub fn from_owned(
        scene: Arc<[SceneOp]>,
        cast: Vec<ScriptedActor>,
        step_frames: StepFrames,
    ) -> SceneRunner {
        Self::with_ops(SceneOps::Owned(scene), cast, step_frames)
    }

    /// Starts a dynamically loaded scene from an owned `Vec<SceneOp>`.
    #[must_use]
    pub fn from_vec(
        scene: Vec<SceneOp>,
        cast: Vec<ScriptedActor>,
        step_frames: StepFrames,
    ) -> SceneRunner {
        Self::from_owned(Arc::from(scene), cast, step_frames)
    }

    fn with_ops(scene: SceneOps, cast: Vec<ScriptedActor>, step_frames: StepFrames) -> SceneRunner {
        SceneRunner {
            scene,
            pc: 0,
            actors: cast,
            party_slots: [None; PARTY_SLOTS],
            blocked: Blocked::No,
            job_pick: None,
            fifth_row: 0,
            fifth_leaver: (0, 0),
            fifth_table: None,
            guild_row: 0,
            guild_jobs: None,
            dialogue_ended: false,
            dialogue_window: crate::scene::DialogueWindow::Standard,
            step_frames,
            party_step_pace: None,
            follow_chain: true,
            y_first: false,
            map_id: 0,
            dismount_clear: false,
            npc_pixels: Vec::new(),
            drifted: Vec::new(),
            drift: None,
            step: None,
            dialogue_stop_byte: None,
            dialogue_last_byte: None,
            ride: None,
            belt: None,
            rng: None,
            init_faded_out: false,
            actor_ticked_this_frame: false,
        }
    }

    /// Whether the scene has ended or faulted.
    #[must_use]
    pub fn is_finished(&self) -> bool {
        self.blocked == Blocked::Done
    }

    /// Ends the scene where it stands. The runtime uses it when an op's request
    /// cannot be honoured and the fault has already been reported; the next
    /// tick closes the scene out as for any finished one.
    pub fn abort(&mut self) {
        self.blocked = Blocked::Done;
    }

    /// Ends a camera wait within the frame, for a [`SceneOp::PanCamera`] whose
    /// target the camera already stands on: `Event_MoveCamera` exits both its
    /// loops before their first frame. Actors do not move again; the ops after
    /// the pan run now.
    pub fn release_empty_pan(
        &mut self,
        map: &FieldMap,
        state: &mut GameState,
        chunks: Option<&dyn Fn(PixelPos) -> Option<u16>>,
    ) -> Vec<SceneEffect> {
        let mut effects = Vec::new();
        if self.blocked == Blocked::Camera {
            self.blocked = Blocked::No;
            self.run(map, state, &mut effects);
            self.resolve_belt(map, chunks, &mut effects);
        }
        effects
    }

    /// Whether this boarding scene is waiting for the runtime's camera glide.
    #[must_use]
    pub fn is_waiting_for_camera(&self) -> bool {
        self.blocked == Blocked::Camera
    }

    /// Whether this tick belongs to `Event_MoveObjectStatic` (`$05AA46`),
    /// which runs `Field_UpdateObjects` and `RunMapUpdates` without calling
    /// the field camera-update helpers.
    #[must_use]
    pub fn holds_static_camera(&self) -> bool {
        matches!(
            self.blocked,
            Blocked::StaticObject {
                stage: StaticMoveStage::Moving | StaticMoveStage::Arrived,
                ..
            }
        )
    }

    /// The actor currently gated by an active [`SceneOp::MoveObjectStatic`]
    /// (`Pending`, `Moving`, or `Arrived`), so the runtime keeps live `FieldMap`
    /// NPC positions synchronized with the stepped scene cast.
    #[must_use]
    pub fn static_object_actor(&self) -> Option<ActorRef> {
        match self.blocked {
            Blocked::StaticObject { actor, .. } => Some(actor),
            _ => None,
        }
    }

    /// Whether `Cutscene_Ending` waits at its final Start gate: `WaitForStart`
    /// presented and not yet released.
    #[must_use]
    pub fn awaiting_ending_start(&self) -> bool {
        self.blocked == Blocked::EndingContinue
    }

    /// Motion/drift-loop frames update the map before testing completion,
    /// including the final frame that unblocks into dialogue or ends the scene
    /// (ps4.asm:121117-121146,121484-121514).
    #[must_use]
    pub fn completes_map_update_loop(&self) -> bool {
        matches!(self.blocked, Blocked::Actor(_) | Blocked::Camera) || self.drift.is_some()
    }

    /// Whether this frame belongs to the beam routines' object-update loop.
    #[must_use]
    pub fn runs_barrier_beams(&self) -> bool {
        matches!(self.blocked, Blocked::Actor(_))
            || (matches!(self.blocked, Blocked::Ticks(n) if n > 1)
                && !self.init_faded_out
                && self
                    .pc
                    .checked_sub(1)
                    .and_then(|pc| self.scene.get(pc))
                    .is_some_and(|op| {
                        matches!(
                            op,
                            SceneOp::Presentation(crate::PresentationOp::BarrierBeamUpdates { .. })
                        )
                    }))
    }

    /// Which retail update loop the post-tick block runs on this frame.
    ///
    /// Drift frames are captured before the tick by `completes_map_update_loop`,
    /// so installing a drift does not add a map update before its first object
    /// update. `DoMainUpdatesLoop` (`WaitMainUpdates`) runs both
    /// `Field_UpdateObjects` and `RunMapUpdates`; `DoMapUpdateLoop` (`Wait`),
    /// `Event_StepObject` (`StepObjectAlongFacing`), and actor/camera/platform
    /// loops run `RunMapUpdates` without `Field_UpdateObjects` here; dialogue,
    /// `VInt_PrepareLoop` (`WaitFrames`), map loads, and panel-only waits run
    /// neither (`ps4.asm:120957-121055,121117-121130,121203-121238,121484-121501`).
    #[must_use]
    pub fn update_policy(&self) -> SceneUpdatePolicy {
        match self.blocked {
            // `InitVRAMAndCRAM`'s fade and frame, with the op still current.
            Blocked::Ticks(_) if self.init_faded_out => SceneUpdatePolicy::VIntOnly,
            Blocked::Ticks(_) => match self.pc.checked_sub(1).and_then(|pc| self.scene.get(pc)) {
                Some(SceneOp::WaitMainUpdates(_)) => SceneUpdatePolicy::MainUpdates,
                Some(
                    SceneOp::Wait(_)
                    | SceneOp::Presentation(crate::PresentationOp::BarrierBeamUpdates {
                        reveal: false,
                        ..
                    })
                    | SceneOp::StepObjectAlongFacing { .. }
                    | SceneOp::Ride(RideOp::Platform { .. }),
                ) => SceneUpdatePolicy::MapOnly,
                _ => SceneUpdatePolicy::VIntOnly,
            },
            Blocked::StaticObject {
                stage: StaticMoveStage::Pending,
                ..
            } => SceneUpdatePolicy::MapOnly,
            Blocked::StaticObject { .. } => SceneUpdatePolicy::MainUpdates,
            Blocked::Actor(_) | Blocked::Camera | Blocked::JobBoardHold | Blocked::PartyAtRest => {
                SceneUpdatePolicy::MapOnly
            }
            _ => SceneUpdatePolicy::VIntOnly,
        }
    }

    /// Whether the post-tick block runs `RunMapUpdates` (`$054938`).
    #[must_use]
    pub fn runs_map_updates(&self) -> bool {
        self.update_policy().runs_map_updates()
    }

    /// Whether the post-tick block runs `Field_UpdateObjects` (`$0447D8`).
    #[must_use]
    pub fn runs_field_object_updates(&self) -> bool {
        self.update_policy().runs_field_object_updates()
    }

    /// Lends the field's RNG stream for a tick, so a
    /// [`SceneOp::BranchOnRngLow2`] draws from it within the frame.
    /// [`SceneRunner::take_rng`] hands it back with the draw made.
    pub fn lend_rng(&mut self, rng: crate::battle::Lcg41) {
        self.rng = Some(rng);
    }

    /// The stream [`SceneRunner::lend_rng`] lent.
    pub fn take_rng(&mut self) -> Option<crate::battle::Lcg41> {
        self.rng.take()
    }

    /// Spend a runtime-resolved setup/refresh interval before the next op.
    /// The initiating op remains the owner of whether map updates run.
    pub fn delay_frames(&mut self, frames: u16) {
        self.blocked = if frames == 0 {
            Blocked::No
        } else {
            Blocked::Ticks(frames)
        };
    }

    /// Whether the scene waits on [`SceneRunner::release_palette`].
    #[must_use]
    pub fn awaits_palette(&self) -> bool {
        self.blocked == Blocked::Palette
    }

    /// Whether the scene waits on [`SceneRunner::release_credits`]: an
    /// `EndingCreditsStage` scroll loop running in the runtime.
    #[must_use]
    pub fn awaits_credits(&self) -> bool {
        self.blocked == Blocked::Credits
    }

    /// Releases a running `EndingCreditsStage` once `TextCounter` reaches the
    /// stage's terminal scroll delay, so the scene advances on the same tick.
    pub fn release_credits(&mut self) {
        if self.blocked == Blocked::Credits {
            self.blocked = Blocked::No;
        }
    }

    /// Whether the scene waits on a map load and its next op is
    /// `Pal_VariableFadeIn` or `Pal_FadeIn`: retail's `RefreshMap` returns
    /// with no VBlank, and the fade-in clears the new palette from the buffer
    /// before its first one.
    #[must_use]
    pub fn fades_in_after_map_load(&self) -> bool {
        self.blocked == Blocked::Map
            && matches!(
                self.scene.get(self.pc),
                Some(
                    SceneOp::FadeIn
                        | SceneOp::Presentation(crate::PresentationOp::VariablePaletteFade {
                            fade_in: true,
                            ..
                        })
                )
            )
    }

    /// Answers a [`crate::PresentationOp::VariablePaletteFade`]: the fade the
    /// runtime started on the op's frame lasts `frames` frames, that one
    /// included, so the scene resumes `frames` ticks later, exactly as a
    /// `WaitFrames` of the same count. Nothing happens unless the scene is
    /// waiting on one.
    pub fn release_palette(&mut self, frames: u16) {
        if self.blocked == Blocked::Palette {
            self.blocked = if frames > 0 {
                Blocked::Ticks(frames)
            } else {
                Blocked::No
            };
        }
    }

    /// `InitVRAMAndCRAM` (`$05A658`): its `jsr PalFadeOut_ClrSpriteTbl` first,
    /// a [`SceneOp::FadeOut`] the runtime answers with the op still current;
    /// then the op itself, for `InitVRAMAndCRAMAfterFadeOut`, whose
    /// `DMAPlanes_VInt` spends a frame before `Pal_Init` goes into the buffer.
    fn init_vram_and_cram(&mut self, effects: &mut Vec<SceneEffect>) {
        self.init_faded_out = !self.init_faded_out;
        if self.init_faded_out {
            let op = SceneOp::FadeOut;
            effects.push(SceneEffect::Presentation { op });
            self.blocked = Blocked::Palette;
        } else {
            let op = SceneOp::InitVramAndCram;
            effects.push(SceneEffect::Presentation { op });
            self.pc += 1;
            self.blocked = Blocked::Ticks(1);
        }
    }

    /// Hands over the pack's tables for `Event_PickingFifthCharacter`.
    pub fn set_fifth_table(&mut self, table: crate::scenes::fifth_character::FifthTable) {
        self.fifth_table = Some(table);
    }

    /// Hands over the pack's table for `Event_HuntersGuild`.
    pub fn set_guild_jobs(&mut self, jobs: crate::scenes::hunters_guild::GuildJobs) {
        self.guild_jobs = Some(jobs);
    }

    /// The map object a [`SceneOp::RunObjectRoutine`] is running, while the
    /// scene waits for it to clear its slot. The runtime ticks that object
    /// (and only it) each frame.
    #[must_use]
    pub fn running_object_routine(&self) -> Option<usize> {
        match self.blocked {
            Blocked::ObjectRoutine(npc) => Some(npc),
            _ => None,
        }
    }

    /// Records the byte under `Saved_Dialogue_Addr` after a dialogue closed:
    /// what `popdlg` followed by `cmpi.b #n, (a0)` would read. The runtime
    /// calls it when it acknowledges a closed or ended window; `None` means
    /// the text engine has stopped nowhere readable (no dialogue has run, or
    /// the stop was past the tree's last entry).
    pub fn set_dialogue_stop_byte(&mut self, byte: Option<u8>) {
        self.dialogue_stop_byte = byte;
    }

    /// Records the byte at `-$2(a0)` after the same `popdlg`: the one before
    /// the `$F7` or terminator the text stopped on. `None` when no dialogue
    /// has run.
    pub fn set_dialogue_last_byte(&mut self, byte: Option<u8>) {
        self.dialogue_last_byte = byte;
    }

    /// Window routine used by the last dialogue open or named resume.
    #[must_use]
    pub fn dialogue_window(&self) -> crate::scene::DialogueWindow {
        self.dialogue_window
    }

    /// The cast, for the renderer.
    #[must_use]
    pub fn actors(&self) -> &[ScriptedActor] {
        &self.actors
    }

    /// Replaces the cast mid-scene, keeping the program counter and any block.
    ///
    /// **Multi-map scenes need this.** [`SceneOp::LoadMap`] changes the map
    /// under a running scene — the opening event tours five maps — and an
    /// [`ActorRef::Npc`] index only means anything relative to one map's object
    /// list. So on a [`SceneEffect::MapRequested`] the runtime loads the map,
    /// then re-seats the cast for it before ticking again. Without that the
    /// scene would keep driving actors that no longer exist, and the runner
    /// would fault on the first op naming one.
    ///
    /// Actors not mentioned in the new cast are dropped; ones that persist keep
    /// whatever position the caller gives them, since a map change relocates
    /// everyone anyway.
    pub fn recast(&mut self, cast: Vec<ScriptedActor>) {
        self.actors = cast;
        self.apply_party_step_pace();
        // Object indices belong to one map's list.
        self.drifted.clear();
        self.drift = None;
        self.step = None;
    }

    /// Reconciles the cast with a party change **without** touching live
    /// scripted state: refs that already exist keep their position, facing,
    /// and any walk in progress; new refs are added at the caller's seed;
    /// vanished refs drop.
    ///
    /// A full [`SceneRunner::recast`] here would re-seed every actor from
    /// field state the scene never moved — which teleported the opening's
    /// pair back into the bedroom mid-scene and sent the door walk through
    /// the wall. Party mutations move object contents (the runner's own
    /// `SwapCharSlots`/`CopyCharSlot`/`PromoteNpcToChar` arms); they never
    /// re-place the cast.
    pub fn sync_cast(&mut self, cast: Vec<ScriptedActor>) {
        self.actors = cast
            .into_iter()
            .map(|entry| {
                let actor = entry.actor;
                let mut current = self.actor(actor).cloned().unwrap_or(entry);
                current.actor = actor;
                current
            })
            .collect();
        self.apply_party_step_pace();
    }

    /// One actor by reference.
    #[must_use]
    pub fn actor(&self, actor: ActorRef) -> Option<&ScriptedActor> {
        self.actor_index(actor).map(|index| &self.actors[index])
    }

    fn actor_index(&self, actor: ActorRef) -> Option<usize> {
        // Event_GetCharacter returns the same object as Character_1..5.
        // Resolve names through the current party order, never a second copy
        // of that character's position. Character-only test casts still work.
        if let ActorRef::Character(id) = actor
            && let Some(slot) = self.party_slots.iter().position(|&who| who == Some(id))
            && let Some(index) = self
                .actors
                .iter()
                .position(|a| a.actor == ActorRef::PartyMember(slot))
        {
            return Some(index);
        }
        self.actors.iter().position(|a| a.actor == actor)
    }

    fn actor_mut(&mut self, actor: ActorRef) -> Option<&mut ScriptedActor> {
        self.actor_index(actor).map(|index| &mut self.actors[index])
    }

    /// Advances the scene one tick.
    ///
    /// Actors move first, then the script advances as far as it can. Effects
    /// come out in that order, so an `ActorArrived` always precedes whatever
    /// the script does in response to it on the same tick.
    pub fn tick(
        &mut self,
        map: &FieldMap,
        state: &mut GameState,
        input: SceneInput,
    ) -> Vec<SceneEffect> {
        self.tick_with(map, state, input, None)
    }

    /// [`SceneRunner::tick`] with the live collision-plane layout: `chunks`
    /// answers the chunk id under a pixel position (`None` off the plane),
    /// patches included, as `GetChunkAndCollision` (`$45A52`) does. A
    /// [`RideOp::Conveyor`] reads it; a runner ticked through
    /// [`SceneRunner::tick`] has `None`, and that op faults with
    /// [`SceneFault::NoLayout`].
    ///
    /// [`Self::release_empty_pan`] is the same frame's second half when a pan
    /// has no distance to go.
    pub fn tick_with(
        &mut self,
        map: &FieldMap,
        state: &mut GameState,
        input: SceneInput,
        chunks: Option<&dyn Fn(PixelPos) -> Option<u16>>,
    ) -> Vec<SceneEffect> {
        let mut effects = Vec::new();
        if self.blocked == Blocked::Done {
            return effects;
        }

        self.actor_ticked_this_frame = false;
        self.party_slots = state.party();
        self.map_id = map.id().0;
        self.dismount_clear = self
            .actor(ActorRef::PartyMember(0))
            .is_some_and(|leader| crate::vehicle::dismount_allowed(map, leader.cell));
        self.refresh_npc_pixels(map);
        for index in 0..self.actors.len() {
            if self.actor_index(self.actors[index].actor) != Some(index) {
                continue;
            }
            if self.actors[index].is_walking() {
                self.actor_ticked_this_frame = true;
            }
            if let Some(at) = self.actors[index].tick(map, self.step_frames, self.y_first) {
                effects.push(SceneEffect::ActorArrived {
                    actor: self.actors[index].actor,
                    at,
                });
            }
        }
        self.tick_follow_chain();
        let was_drifting = self.drift.is_some();
        self.tick_drift(&mut effects);
        let drift_frame_completed = was_drifting && self.drift.is_none();
        self.tick_step(&mut effects);
        self.tick_ride();
        self.end_belt_if_arrived();

        if let Blocked::ObjectRoutine(npc) = self.blocked
            && !map.npcs().get(npc).is_some_and(|object| object.active)
        {
            self.blocked = Blocked::No;
        }
        if let Some(fault) = self.unblock(input) {
            effects.push(SceneEffect::Faulted(fault));
            self.blocked = Blocked::Done;
            return effects;
        }
        // DoMainUpdatesLoop presents its last object update through VInt_Prepare
        // before the caller's next writes. Keep that mapping visible for the
        // whole final drift frame (Tyler oracle 7267 -> facing write 7268).
        if drift_frame_completed {
            return effects;
        }
        self.run(map, state, &mut effects);
        self.resolve_belt(map, chunks, &mut effects);
        self.freeze_belt_riders(chunks);
        effects
    }

    /// The retail caterpillar through scripted walks: while the chain is on,
    /// each `PartyMember(n)` walks toward the cell `PartyMember(n-1)` is
    /// vacating (its step origin — the cell only commits on completion), so
    /// followers trail one cell behind at the shared step speed instead of
    /// standing where the walk began.
    fn tick_follow_chain(&mut self) {
        if !self.follow_chain {
            return;
        }
        let mut vacated: Option<Cell> = None;
        for slot in 0..crate::PARTY_SLOTS {
            let Some(index) = self
                .actors
                .iter()
                .position(|a| a.actor == ActorRef::PartyMember(slot))
            else {
                break;
            };
            let origin = self.actors[index]
                .is_stepping()
                .then_some(self.actors[index].cell);
            if slot > 0
                && let Some(cell) = vacated
                && self.actors[index].cell != cell
            {
                self.actors[index].target = Some(cell);
            }
            vacated = origin;
        }
    }

    /// Whether this scene contains any mod-namespaced state ops (`SceneOp::ModState`).
    #[must_use]
    pub fn has_mod_state_ops(&self) -> bool {
        self.scene
            .as_slice()
            .iter()
            .any(|op| matches!(op, SceneOp::ModState(_)))
    }

    /// Releases a block that this tick's input or actor state has satisfied.
    /// A fault is an answer that would resume past the scene's end.
    fn unblock(&mut self, input: SceneInput) -> Option<SceneFault> {
        self.blocked = match self.blocked {
            Blocked::Ticks(0 | 1) => Blocked::No,
            Blocked::Ticks(n) => Blocked::Ticks(n - 1),
            Blocked::Actor(actor) => match self.actor(actor) {
                Some(a) if a.is_walking() => Blocked::Actor(actor),
                _ => Blocked::No,
            },
            Blocked::StaticObject {
                stage: StaticMoveStage::Arrived,
                ..
            } => Blocked::No,
            Blocked::StaticObject {
                actor,
                stage: StaticMoveStage::Pending | StaticMoveStage::Moving,
            } => match self.actor(actor) {
                Some(a) if a.is_walking() => Blocked::StaticObject {
                    actor,
                    stage: StaticMoveStage::Moving,
                },
                _ => Blocked::StaticObject {
                    actor,
                    stage: StaticMoveStage::Arrived,
                },
            },
            Blocked::Dialogue
                if matches!(
                    input,
                    SceneInput::DialogueClosed | SceneInput::DialogueEnded
                ) =>
            {
                self.dialogue_ended = input == SceneInput::DialogueEnded;
                Blocked::No
            }
            Blocked::PartyAtRest if !self.party_walking() => Blocked::No,
            Blocked::EndingContinue if input == SceneInput::EndingContinue => Blocked::No,
            Blocked::Battle if matches!(input, SceneInput::BattleFinished { .. }) => Blocked::No,
            Blocked::Map if input == SceneInput::MapLoaded => Blocked::No,
            Blocked::Camera if input == SceneInput::CameraArrived => Blocked::No,
            Blocked::Choice => match input {
                SceneInput::Choice(_) => Blocked::No,
                _ => Blocked::Choice,
            },
            Blocked::Destination => match input {
                SceneInput::DestinationChosen | SceneInput::DestinationCancelled => Blocked::No,
                _ => Blocked::Destination,
            },
            Blocked::JobBoardHold if input == SceneInput::JobBoardDone => Blocked::No,
            Blocked::JobBoard => match input {
                SceneInput::JobBoardDone => Blocked::No,
                SceneInput::JobBoardPicked(row) => {
                    self.job_pick = row;
                    Blocked::No
                }
                _ => Blocked::JobBoard,
            },
            other => other,
        };
        // A choice's answer decides the jump, so it is applied here where the
        // input is still in hand.
        if let (SceneInput::Choice(answer), Some(&SceneOp::BranchChoice { if_yes, if_no })) =
            (input, self.scene.get(self.pc))
            && self.blocked == Blocked::No
        {
            self.pc = if answer { if_yes } else { if_no };
        }
        // The destination menu's answer: confirm resumes at the next op,
        // Cancel after the `cancel_skip` ops that follow (`ps4.asm:133692`).
        if let (
            SceneInput::DestinationChosen | SceneInput::DestinationCancelled,
            Some(&SceneOp::DestinationMenu { cancel_skip, .. }),
        ) = (input, self.scene.get(self.pc))
            && self.blocked == Blocked::No
        {
            let skip = if input == SceneInput::DestinationCancelled {
                cancel_skip
            } else {
                0
            };
            return self.skip_by(usize::from(skip));
        }
        None
    }

    /// Executes ops until something blocks.
    fn run(&mut self, map: &FieldMap, state: &mut GameState, effects: &mut Vec<SceneEffect>) {
        let mut budget = OP_BUDGET_PER_TICK;
        // A cheap handle (a `'static` slice or an `Arc`) so each op is lent to
        // `step_op` by reference while the runner mutates itself.
        let scene = self.scene.clone();
        while self.blocked == Blocked::No {
            self.party_slots = state.party();
            if budget == 0 {
                effects.push(SceneEffect::Faulted(SceneFault::Runaway));
                self.blocked = Blocked::Done;
                return;
            }
            budget -= 1;

            let Some(op) = scene.get(self.pc) else {
                // Running off the end is an implicit End rather than a fault:
                // a scene that simply stops has finished.
                effects.push(SceneEffect::Finished);
                self.blocked = Blocked::Done;
                return;
            };

            if let Some(fault) = self.step_op(map, op, state, effects) {
                effects.push(SceneEffect::Faulted(fault));
                self.blocked = Blocked::Done;
                return;
            }
        }
    }
}

/// A named scene, for the registry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Scene {
    /// The `Event_*` label this was transcribed from.
    pub name: &'static str,
    /// The `Event_Index` value that selects it.
    pub event: crate::trigger::EventIndex,
    /// The op list.
    pub ops: &'static [SceneOp],
}

/// Builds a [`SceneRunner`] for a scene.
///
/// # Errors
///
/// [`MapError::ZeroStepFrames`] is impossible here; the signature returns a
/// `Result` so the registry lookup can fail once scenes exist.
pub fn runner_for(
    scene: &Scene,
    cast: Vec<ScriptedActor>,
    step_frames: StepFrames,
) -> Result<SceneRunner, MapError> {
    Ok(SceneRunner::new(scene.ops, cast, step_frames))
}
