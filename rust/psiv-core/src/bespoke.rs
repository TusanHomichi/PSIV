//! Bespoke field-object routines from `FieldObjectsJmpTbl`.
//!
//! The ordinary random families live in [`crate::wander`]. This module keeps
//! the remaining field routines explicit: deterministic patterns, fixed
//! direction attempts whose leash makes them stationary, flag-gated walkers,
//! and actors whose only remaining work is scene or presentation state. A
//! routine is never silently treated as a generic random walker.

use crate::battle::Rolls;
use crate::error::MapError;
use crate::field::StepFrames;
use crate::geom::{Cell, Direction};
use crate::map::FieldMap;
use crate::{Leash, WanderAnimation, WanderSpeed};

mod animation;

const IDLE: u8 = 0xFF;
/// A pattern terminator that does not restart the pattern. Retail's looping
/// routines end on `$FF` with `clr.w $1C(a4)` (`loc_49FCE`..`loc_49FF0`, the
/// cursor back to 0); the guards' routines end on the same `$FF` with
/// `move.w #n, $1C(a4)`, which leaves the cursor on the `$FF` itself, so every
/// later frame reads `$FF` again and the guard idles (`loc_4A0B2`..`loc_4A0E8`,
/// `loc_4A102`..`loc_4A138`, `loc_4A030`..`loc_4A056`).
const LATCH: u8 = 0xFE;

/// The event/temp bits read by field-object routines in this module.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BespokeFlags(u8);

/// A flag a bespoke routine branches on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum BespokeFlag {
    /// Base event bank.
    PrincipalConfession = 0,
    /// Base event bank.
    IgglanovaZema = 1,
    /// Base event bank.
    Penguin = 2,
    /// Base event bank.
    MuskCats = 3,
    /// Base event bank.
    InnerSanctuary = 4,
    /// Temporary event bank.
    EspMansionGuards = 5,
}

impl BespokeFlag {
    /// All tracked bespoke event/temp flags in canonical order.
    pub const ALL: [BespokeFlag; 6] = [
        BespokeFlag::PrincipalConfession,
        BespokeFlag::IgglanovaZema,
        BespokeFlag::Penguin,
        BespokeFlag::MuskCats,
        BespokeFlag::InnerSanctuary,
        BespokeFlag::EspMansionGuards,
    ];

    /// The persistent event or temporary flag backing this bespoke branch.
    #[must_use]
    pub const fn state_flag(self) -> crate::state::Flag {
        match self {
            BespokeFlag::PrincipalConfession => crate::state::Flag::event(0x0C),
            BespokeFlag::IgglanovaZema => crate::state::Flag::event(0x33),
            BespokeFlag::Penguin => crate::state::Flag::event(0x8A),
            BespokeFlag::MuskCats => crate::state::Flag::event(0x90),
            BespokeFlag::InnerSanctuary => crate::state::Flag::event(0x96),
            BespokeFlag::EspMansionGuards => crate::state::Flag::temp(0x1A),
        }
    }
}

impl BespokeFlags {
    /// Captures all bespoke event/temp bits from `state`.
    #[must_use]
    pub fn from_state(state: &crate::state::GameState) -> BespokeFlags {
        let mut out = BespokeFlags::default();
        for flag in BespokeFlag::ALL {
            if state.is_set(flag.state_flag()) {
                out = out.with(flag);
            }
        }
        out
    }

    /// Returns `self` with `flag` set.
    #[must_use]
    pub const fn with(self, flag: BespokeFlag) -> Self {
        BespokeFlags(self.0 | (1 << (flag as u8)))
    }

    /// Whether `flag` is set.
    #[must_use]
    pub const fn is_set(self, flag: BespokeFlag) -> bool {
        self.0 & (1 << (flag as u8)) != 0
    }
}

/// How a follow routine chooses its cardinal command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FollowTarget {
    /// `NPCType6`'s guard distance test.
    LeaderGuard,
    /// `NPCType7`'s ranch-owner distance test.
    LeaderRanch,
    /// The last occupied party slot, as `loc_4B366` does for FellowPenguin.
    PartyTail,
    /// The preceding secondary-object slot, as `loc_4A05E` does for the
    /// Aiedo store child.
    PreviousObject,
    /// A fixed secondary-object slot, as the Dezolis penguin follower uses.
    ObjectAt(usize),
    /// A fixed secondary-object slot's exact cell (`$30/$34 -> $38/$3A`),
    /// latched only when that target is between steps (`$28 | $2A == 0`), as
    /// `FieldObj_Tinkerbell` (`$330`, `ps4.asm:96627`) does for Rocky.
    ObjectCell(usize),
}

/// The random helper used by a bespoke routine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BespokeRandom {
    /// `loc_49DCA`, used by Mouse and NPCType12.
    Mouse,
    /// `loc_49CEA`, gated by `EventFlag_IgglanovaZema`.
    Igglanova,
    /// `loc_49E20`, repeats until raw `& 7` is 3 or 4.
    FilteredCardinal,
    /// `loc_49EA4`, the Prisoner's down/left/right routine.
    Prisoner,
    /// `loc_49D34`, chooses one of eight deterministic command sequences.
    SequenceChoice,
}

/// The executable classification of a non-random field-object routine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BespokeKind {
    /// Position and animation only; no movement or RNG state is consumed.
    StaticAnimation,
    /// Zio Fort's `FieldObj_BarrierBeam1..4` (`ps4.asm:99228-99400`).
    BarrierBeam {
        /// Beams 1/3 toggle on odd timer words; beams 2/4 on even ones.
        even: bool,
    },
    /// The routine takes input from the scene/field-object controller. The
    /// scene lane owns it, so the field tick deliberately does not synthesize
    /// input here.
    SceneDriven,
    /// The routine has deterministic presentation state not represented by
    /// the cell movement core (flicker, one-shot art, etc.).
    PresentationOnly,
    /// A fixed raw command, including routines whose boundary rejects it.
    Fixed {
        /// Raw command before `loc_4A150` (`1=up, 2=down, 3=left, 4=right`).
        command: u8,
        /// `FieldObj_UpdateStepDuration` selector.
        speed: WanderSpeed,
        /// Initial `$3C..$3F` boundary bytes.
        leash: Leash,
    },
    /// A deterministic command table terminated by `0xFF`.
    Pattern {
        /// Raw command sequence from the ROM.
        commands: &'static [u8],
        /// `FieldObj_UpdateStepDuration` selector.
        speed: WanderSpeed,
        /// Initial `$3C..$3F` boundary bytes.
        leash: Leash,
    },
    /// A bespoke random helper with a shared LCG stream.
    Random {
        /// Helper body.
        kind: BespokeRandom,
        /// `FieldObj_UpdateStepDuration` selector.
        speed: WanderSpeed,
        /// Initial `$3C..$3F` boundary bytes.
        leash: Leash,
    },
    /// A leader/object-relative deterministic routine.
    Follow {
        /// Which party position is the target.
        target: FollowTarget,
        /// `FieldObj_UpdateStepDuration` selector.
        speed: WanderSpeed,
        /// Initial `$3C..$3F` boundary bytes.
        leash: Leash,
    },
    /// A fixed command before a flag, then a deterministic pattern.
    FlaggedPattern {
        /// Branch flag.
        flag: BespokeFlag,
        /// Command while the flag is clear.
        before: u8,
        /// Command sequence after the flag is set.
        after: &'static [u8],
        /// `FieldObj_UpdateStepDuration` selector.
        speed: WanderSpeed,
        /// Initial `$3C..$3F` boundary bytes.
        leash: Leash,
    },
    /// A fixed command before a flag, then a follow routine.
    FlaggedFollow {
        /// Branch flag.
        flag: BespokeFlag,
        /// Command while the flag is clear.
        before: u8,
        /// Target after the flag is set.
        target: FollowTarget,
        /// Whether the follow branch is the flag-set branch.
        follow_when_set: bool,
        /// `FieldObj_UpdateStepDuration` selector.
        speed: WanderSpeed,
        /// Initial `$3C..$3F` boundary bytes.
        leash: Leash,
    },
    /// A fixed command with no party or object gate (the routine clears
    /// `render_flags` bit 3, which `loc_4A316` tests first), whose object
    /// clears its own slot the first frame `FieldObj_OnScreenTest` rejects
    /// it. A scene installs it ([`scene_routine_kind`]); the runtime, which
    /// owns the camera, does the clear.
    Departing {
        /// Raw command before `loc_4A150` (`1=up, 2=down, 3=left, 4=right`).
        command: u8,
        /// `FieldObj_UpdateStepDuration` selector.
        speed: WanderSpeed,
        /// Initial `$3C..$3F` boundary bytes.
        leash: Leash,
    },
    /// No movement: whenever its own timer's `mask` bits are zero the object
    /// turns between down and up and rewrites the line it speaks. `$34C`,
    /// `FieldObj_StripClubCustomer` (`ps4.asm:99915-99948`), the strip club's
    /// customer once `Event_StrippersAppearing` gives him the routine: init
    /// clears `facing_dir` and `timer`; each frame, `timer & $FF == 0` turns a
    /// facing other than 0 to 0 (down) with `dialogue_id` `$38`, and 0 to 4
    /// (up) with `$39`, then `addq.w #1, timer`. The body never calls
    /// `FieldObj_OnScreenTest`, so it runs wherever the camera is.
    FacingToggle {
        /// The mask on the timer word that, at zero, turns the object.
        mask: u16,
        /// The line written on turning down.
        down_dialogue: u16,
        /// The line written on turning up.
        up_dialogue: u16,
    },
    /// No movement while clear, then a random helper after the flag.
    FlaggedRandom {
        /// Branch flag.
        flag: BespokeFlag,
        /// Helper after the flag is set.
        kind: BespokeRandom,
        /// `FieldObj_UpdateStepDuration` selector.
        speed: WanderSpeed,
        /// Initial `$3C..$3F` boundary bytes.
        leash: Leash,
    },
}

impl BespokeKind {
    /// The initial boundary state written by this routine.
    #[must_use]
    pub const fn leash(self) -> Leash {
        match self {
            BespokeKind::StaticAnimation
            | BespokeKind::SceneDriven
            | BespokeKind::BarrierBeam { .. }
            | BespokeKind::PresentationOnly
            | BespokeKind::FacingToggle { .. } => Leash::ZERO,
            BespokeKind::Fixed { leash, .. }
            | BespokeKind::Departing { leash, .. }
            | BespokeKind::Pattern { leash, .. }
            | BespokeKind::Random { leash, .. }
            | BespokeKind::Follow { leash, .. }
            | BespokeKind::FlaggedPattern { leash, .. }
            | BespokeKind::FlaggedFollow { leash, .. }
            | BespokeKind::FlaggedRandom { leash, .. } => leash,
        }
    }

    /// The speed-table selector used by the routine.
    #[must_use]
    pub const fn speed(self) -> WanderSpeed {
        match self {
            BespokeKind::StaticAnimation
            | BespokeKind::SceneDriven
            | BespokeKind::BarrierBeam { .. }
            | BespokeKind::PresentationOnly
            | BespokeKind::FacingToggle { .. } => WanderSpeed::Selector0,
            BespokeKind::Fixed { speed, .. }
            | BespokeKind::Departing { speed, .. }
            | BespokeKind::Pattern { speed, .. }
            | BespokeKind::Random { speed, .. }
            | BespokeKind::Follow { speed, .. }
            | BespokeKind::FlaggedPattern { speed, .. }
            | BespokeKind::FlaggedFollow { speed, .. }
            | BespokeKind::FlaggedRandom { speed, .. } => speed,
        }
    }

    /// Whether the actor contributes object-state columns beyond its position.
    #[must_use]
    pub const fn reports_state(self) -> bool {
        matches!(
            self,
            BespokeKind::Fixed { .. }
                | BespokeKind::Departing { .. }
                | BespokeKind::Pattern { .. }
                | BespokeKind::Random { .. }
                | BespokeKind::Follow { .. }
                | BespokeKind::FlaggedPattern { .. }
                | BespokeKind::FlaggedFollow { .. }
                | BespokeKind::FlaggedRandom { .. }
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct BespokeStep {
    dir: Direction,
    from: Cell,
    progress: u8,
}

/// One placed bespoke actor and its routine-local state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BespokeActor {
    npc_index: usize,
    kind: BespokeKind,
    leash: Leash,
    timer: i16,
    cursor: usize,
    choice: u8,
    step: Option<BespokeStep>,
    frames: u8,
    dialogue: Option<u16>,
    hidden: bool,
    animation_age: u64,
    motion_animation: Option<WanderAnimation>,
    beam_animation: Option<crate::ActorAnimation>,
    follow_goal: Option<(i32, i32)>,
}

impl BespokeActor {
    /// Creates an actor at a stable map-object index.
    #[must_use]
    pub fn new(npc_index: usize, kind: BespokeKind) -> BespokeActor {
        BespokeActor {
            npc_index,
            kind,
            leash: kind.leash(),
            timer: 0,
            cursor: 0,
            choice: 0,
            step: None,
            frames: StepFrames::new(kind.speed().frames())
                .unwrap_or(StepFrames::DEFAULT)
                .get(),
            dialogue: None,
            hidden: matches!(kind, BespokeKind::BarrierBeam { even: true }),
            animation_age: 0,
            motion_animation: kind.is_mouse().then_some(WanderAnimation::SPAWN),
            beam_animation: matches!(kind, BespokeKind::BarrierBeam { .. }).then_some(
                crate::ActorAnimation {
                    word: 0,
                    index: 0,
                    // `FieldObj_BarrierBeam1..4` init writes duration 4 (`ps4.asm:99234`),
                    // and each sequence (`loc_4C5C6`..`loc_4C5FC`, `ps4.asm:100391-100420`)
                    // carries 4 mappings with reload duration 4.
                    duration: 4,
                    durations: std::borrow::Cow::Borrowed(&[4; 4]),
                },
            ),
            follow_goal: None,
        }
    }

    /// The object slot this actor drives.
    #[must_use]
    pub const fn npc_index(&self) -> usize {
        self.npc_index
    }

    /// The transcribed routine classification.
    #[must_use]
    pub const fn kind(&self) -> BespokeKind {
        self.kind
    }

    /// Beam sprite draw state, parked whenever the routine is not called.
    #[must_use]
    pub const fn beam_draw(&self) -> Option<(bool, u64)> {
        if matches!(self.kind, BespokeKind::BarrierBeam { .. }) {
            Some((!self.hidden, self.animation_age))
        } else {
            None
        }
    }

    /// Current `FieldObj_Animate2` mapping index (`0..4`) for a Zio Fort
    /// `BarrierBeam`, advancing every 5 routine calls (`ps4.asm:88830-88855`,
    /// `99234`, `100391-100420`).
    #[must_use]
    pub const fn beam_mapping(&self) -> Option<u8> {
        match &self.beam_animation {
            Some(animation) => Some(animation.index),
            None => None,
        }
    }

    /// Current boundary bytes.
    #[must_use]
    pub const fn leash(&self) -> Leash {
        self.leash
    }

    /// Countdown state used by a random helper.
    #[must_use]
    pub const fn timer(&self) -> i16 {
        self.timer
    }

    /// The `dialogue_id` the routine itself last wrote (`$14(a4)`), which
    /// replaces the record's line until the map reloads the object.
    #[must_use]
    pub const fn dialogue_id(&self) -> Option<u16> {
        self.dialogue
    }

    /// Whether the routine has a committed step in progress.
    #[must_use]
    pub const fn is_stepping(&self) -> bool {
        self.step.is_some()
    }

    /// The step progress, with `0` meaning idle.
    #[must_use]
    pub fn progress(&self) -> u8 {
        self.step.map_or(0, |step| step.progress)
    }

    /// The cell the current step started from.
    #[must_use]
    pub fn step_origin(&self) -> Option<Cell> {
        self.step.map(|step| step.from)
    }

    /// Signed whole-pixel travel from the origin cell.
    #[must_use]
    pub fn travelled_px(&self) -> (i32, i32) {
        let Some(step) = self.step else { return (0, 0) };
        let n = i32::from(step.progress) * crate::field::SUBCELL_UNITS;
        let frames = i32::from(self.frames);
        let (dx, dy) = step.dir.delta();
        ((dx * n).div_euclid(frames), (dy * n).div_euclid(frames))
    }

    /// Sub-cell displacement in sixteenths, for the renderer: measured back
    /// from the destination cell the object committed to when the step
    /// started, as [`crate::Wanderer::render_offset_16ths`] measures it.
    #[must_use]
    pub fn render_offset_16ths(&self) -> (i32, i32) {
        let Some(step) = self.step else { return (0, 0) };
        let (tx, ty) = self.travelled_px();
        let (dx, dy) = step.dir.delta();
        (
            tx - dx * crate::field::SUBCELL_UNITS,
            ty - dy * crate::field::SUBCELL_UNITS,
        )
    }

    /// The cartridge's remaining step-duration words.
    #[must_use]
    pub fn step_durations(&self) -> (u16, u16) {
        let Some(step) = self.step else { return (0, 0) };
        let per_frame = 0x1000 / u16::from(self.frames);
        let left = 0x1000u16.saturating_sub(u16::from(step.progress) * per_frame);
        match step.dir {
            Direction::Left | Direction::Right => (left, 0),
            Direction::Up | Direction::Down => (0, left),
        }
    }
}

/// Context visible to a field-object routine for one tick.
#[derive(Debug, Clone, Copy)]
pub struct BespokeContext<'a> {
    /// `Main_Frame_Count` after the vblank increment.
    pub frame: u16,
    /// Leader position in field pixels, matching `Character_1`.
    pub driver_pixels: (i32, i32),
    /// Party cells in retail slot order.
    pub party: &'a [Cell],
    /// Event/temp bits used by the bespoke routines.
    pub flags: BespokeFlags,
}

/// Every remaining bespoke actor on the current map, in object-slot order.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BespokeSet {
    actors: Vec<BespokeActor>,
}

impl BespokeSet {
    /// Builds actors from `(npc_index, routine)` pairs.
    pub fn build(map: &FieldMap, objects: &[(usize, BespokeKind)]) -> Result<BespokeSet, MapError> {
        let count = map.npcs().len();
        let mut actors = Vec::with_capacity(objects.len());
        for &(npc_index, kind) in objects {
            if npc_index >= count {
                return Err(MapError::NpcIndexOutOfRange {
                    index: npc_index,
                    count,
                });
            }
            actors.push(BespokeActor::new(npc_index, kind));
        }
        // Object order is tick order, and the lookups below search it.
        actors.sort_by_key(|actor| actor.npc_index);
        Ok(BespokeSet { actors })
    }

    /// Where object `npc_index`'s actor sits; the first, should two share it.
    fn index_of(&self, npc_index: usize) -> Option<usize> {
        let at = self
            .actors
            .partition_point(|actor| actor.npc_index < npc_index);
        (self.actors.get(at)?.npc_index == npc_index).then_some(at)
    }

    /// Gives object `npc_index` the routine `kind`, replacing whatever ran it
    /// (a scene's `move.w #routine, (a4)`); the actor starts as its routine's
    /// init leaves it.
    pub fn install(&mut self, npc_index: usize, kind: BespokeKind) {
        self.remove(npc_index);
        let at = self
            .actors
            .partition_point(|actor| actor.npc_index <= npc_index);
        self.actors.insert(at, BespokeActor::new(npc_index, kind));
    }

    /// Drops object `npc_index`'s actor, if it has one.
    pub fn remove(&mut self, npc_index: usize) {
        self.actors.retain(|actor| actor.npc_index != npc_index);
    }

    /// Actors in cartridge object order.
    #[must_use]
    pub fn actors(&self) -> &[BespokeActor] {
        &self.actors
    }

    /// Finds the actor for one map-object slot.
    #[must_use]
    pub fn get(&self, npc_index: usize) -> Option<&BespokeActor> {
        self.index_of(npc_index).map(|index| &self.actors[index])
    }

    /// Whether this map has no bespoke actors.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.actors.is_empty()
    }

    /// Applies interaction-bit changes that happen before the visibility test.
    pub fn sync_flags(&self, map: &mut FieldMap, flags: BespokeFlags) {
        for actor in &self.actors {
            if let BespokeKind::FlaggedFollow {
                flag: BespokeFlag::Penguin,
                follow_when_set: true,
                ..
            } = actor.kind
            {
                let _ =
                    map.set_npc_interactable(actor.npc_index, !flags.is_set(BespokeFlag::Penguin));
            }
        }
    }

    /// The scene clears render flag bit 1 on all four beam objects.
    pub fn reveal_beams(&mut self) {
        for actor in &mut self.actors {
            if matches!(actor.kind, BespokeKind::BarrierBeam { .. }) {
                actor.hidden = false;
            }
        }
    }

    /// Ticks one actor. The caller supplies visibility and invokes this in
    /// ascending map-object index order so all RNG consumers share the one
    /// cartridge stream.
    pub fn tick_one_for_npc(
        &mut self,
        npc_index: usize,
        map: &mut FieldMap,
        rolls: &mut impl Rolls,
        context: BespokeContext<'_>,
    ) {
        let Some(index) = self.index_of(npc_index) else {
            return;
        };
        if !map.npcs().get(npc_index).is_some_and(|npc| npc.active) {
            return;
        }

        if let BespokeKind::BarrierBeam { even } = self.actors[index].kind {
            let actor = &mut self.actors[index];
            actor.timer = actor.timer.wrapping_add(1);
            let (x, y) = context.driver_pixels;
            if !(0x2D0..=0x320).contains(&x) || y > 0x380 {
                actor.hidden = true;
            } else if (actor.timer as u16 & 1 == 0) == even {
                actor.hidden = !actor.hidden;
            }
            actor.animation_age = actor.animation_age.wrapping_add(1);
            if let Some(animation) = actor.beam_animation.as_mut() {
                animation.tick();
            }
            return;
        }

        if let BespokeKind::FacingToggle {
            mask,
            down_dialogue,
            up_dialogue,
        } = self.actors[index].kind
        {
            let actor = &mut self.actors[index];
            if (actor.timer as u16) & mask == 0 {
                // The init's `clr.w $6(a4)` runs in the routine's first
                // frame, before the test: that frame always reads down.
                let down = actor.dialogue.is_none()
                    || map
                        .npcs()
                        .get(npc_index)
                        .is_some_and(|npc| npc.facing == Direction::Down);
                let (facing, line) = if down {
                    (Direction::Up, up_dialogue)
                } else {
                    (Direction::Down, down_dialogue)
                };
                let _ = map.set_npc_facing(npc_index, facing);
                actor.dialogue = Some(line);
            }
            actor.timer = actor.timer.wrapping_add(1);
            return;
        }

        if let BespokeKind::Follow {
            target: FollowTarget::ObjectCell(target_index),
            ..
        } = self.actors[index].kind
        {
            // `FieldObj_Tinkerbell` (`ps4.asm:96643-96649`): record the
            // target object's exact pixel position (`$30/$34 -> $38/$3A`)
            // whenever the target is between steps (`$28 | $2A == 0`).
            let target_idle = self.get(target_index).is_none_or(|a| a.step.is_none());
            if target_idle
                && let Some(target_npc) = map.npcs().get(target_index)
                && target_npc.active
            {
                let at = target_npc.pixel_pos();
                self.actors[index].follow_goal = Some((at.x, at.y));
            }
        }

        // NPCMove does not reset the counters on the landing pass, even
        // though UpdateStepDuration brings the remaining distance to zero.
        let moving = self.actors[index].step.is_some();
        self.move_npc(index, map, rolls, context);
        let actor = &mut self.actors[index];
        actor.animate_motion(!moving && actor.step.is_none());
    }

    fn move_npc(
        &mut self,
        index: usize,
        map: &mut FieldMap,
        rolls: &mut impl Rolls,
        context: BespokeContext<'_>,
    ) {
        let actor = &mut self.actors[index];
        if let Some(step) = actor.step.as_mut() {
            step.progress = step.progress.saturating_add(1);
            if step.progress >= actor.frames {
                actor.step = None;
            }
            return;
        }
        let npc_index = actor.npc_index;
        let raw = self.next_command(index, map, rolls, context);
        let Some(dir) = direction_for_raw(raw) else {
            return;
        };
        let actor = &mut self.actors[index];
        let _ = map.set_npc_facing(npc_index, dir);
        let (dx, dy) = dir.delta();
        let uses_leash = match actor.kind {
            BespokeKind::FlaggedFollow {
                flag,
                target: FollowTarget::PartyTail,
                follow_when_set,
                ..
            } => context.flags.is_set(flag) != follow_when_set,
            _ => true,
        };
        if uses_leash && !actor.leash.accepts_delta(dx as i8, dy as i8) {
            return;
        }
        let Some(from) = map.npcs().get(npc_index).map(|npc| npc.cell) else {
            return;
        };
        let Some(to) = map.neighbor(from, dir) else {
            return;
        };
        let objects_gate = !matches!(actor.kind, BespokeKind::Departing { .. });
        if map.grid().is_blocking(to)
            || objects_gate
                && (context.party.contains(&to)
                    || map.npc_at(to).is_some_and(|npc| npc.cell != from))
        {
            return;
        }
        if map.set_npc_cell(npc_index, to).is_ok() {
            actor.step = (1 < actor.frames).then_some(BespokeStep {
                dir,
                from,
                progress: 1,
            });
        }
    }

    fn next_command(
        &mut self,
        index: usize,
        map: &FieldMap,
        rolls: &mut impl Rolls,
        context: BespokeContext<'_>,
    ) -> u8 {
        let kind = self.actors[index].kind;
        match kind {
            BespokeKind::StaticAnimation
            | BespokeKind::SceneDriven
            | BespokeKind::BarrierBeam { .. }
            | BespokeKind::PresentationOnly
            | BespokeKind::FacingToggle { .. } => 0,
            BespokeKind::Fixed { command, .. } | BespokeKind::Departing { command, .. } => command,
            BespokeKind::Pattern { commands, .. } => self.next_pattern(index, commands),
            BespokeKind::Random { kind, .. } => self.next_random(index, kind, rolls, context),
            BespokeKind::Follow { target, .. } => follow_command(
                map,
                self.actors[index].npc_index,
                target,
                self.actors[index].follow_goal,
                context,
            ),
            BespokeKind::FlaggedPattern {
                flag,
                before,
                after,
                ..
            } => {
                if context.flags.is_set(flag) {
                    self.next_pattern(index, after)
                } else {
                    before
                }
            }
            BespokeKind::FlaggedFollow {
                flag,
                before,
                target,
                follow_when_set,
                ..
            } => {
                if context.flags.is_set(flag) == follow_when_set {
                    follow_command(
                        map,
                        self.actors[index].npc_index,
                        target,
                        self.actors[index].follow_goal,
                        context,
                    )
                } else {
                    before
                }
            }
            BespokeKind::FlaggedRandom { flag, kind, .. } => {
                if context.flags.is_set(flag) {
                    self.next_random(index, kind, rolls, context)
                } else {
                    0
                }
            }
        }
    }

    fn next_pattern(&mut self, index: usize, commands: &'static [u8]) -> u8 {
        if commands.is_empty() {
            return 0;
        }
        let actor = &mut self.actors[index];
        let command = commands[actor.cursor % commands.len()];
        if command == LATCH {
            // The cursor stays on the terminator: idle for good.
            return 0;
        }
        actor.cursor += 1;
        if command == IDLE {
            actor.cursor = 0;
            0
        } else {
            command
        }
    }

    fn next_random(
        &mut self,
        index: usize,
        kind: BespokeRandom,
        rolls: &mut impl Rolls,
        context: BespokeContext<'_>,
    ) -> u8 {
        match kind {
            BespokeRandom::Mouse => {
                let actor = &mut self.actors[index];
                actor.timer = actor.timer.wrapping_sub(1);
                if actor.timer >= 0 {
                    return 0;
                }
                if context.frame & 3 == 0 {
                    let roll = rolls.next_roll();
                    actor.timer = 0x20;
                    if roll == 0 { 1 } else { 2 }
                } else if rolls.next_roll() & 1 == 0 {
                    4
                } else {
                    3
                }
            }
            BespokeRandom::Igglanova => {
                let actor = &mut self.actors[index];
                actor.timer = actor.timer.wrapping_sub(1);
                if actor.timer >= 0 {
                    return 0;
                }
                let roll = rolls.next_roll();
                actor.timer = (roll & 0x3F) as i16;
                (roll & 7) as u8
            }
            BespokeRandom::FilteredCardinal => {
                // `loc_49E20`: `subq.w #1, $1C(a4) / bpl` before the draw loop.
                let actor = &mut self.actors[index];
                actor.timer = actor.timer.wrapping_sub(1);
                if actor.timer >= 0 {
                    return 0;
                }
                loop {
                    let roll = rolls.next_roll();
                    self.actors[index].timer = (roll & 0x3F) as i16;
                    let command = (roll & 7) as u8;
                    if command == 3 || command == 4 {
                        break command;
                    }
                }
            }
            BespokeRandom::Prisoner => {
                if rolls.next_roll() & 0x3F != 0 {
                    2
                } else if self.actors[index].choice != 0 {
                    self.actors[index].choice = 0;
                    4
                } else {
                    self.actors[index].choice = 1;
                    3
                }
            }
            BespokeRandom::SequenceChoice => {
                if self.actors[index].cursor == 0 {
                    self.actors[index].choice = (rolls.next_roll() & 7) as u8;
                }
                let sequence = TYPE11_CHOICES[usize::from(self.actors[index].choice)];
                self.next_pattern(index, sequence)
            }
        }
    }
}

fn direction_for_raw(raw: u8) -> Option<Direction> {
    match raw {
        1 => Some(Direction::Up),
        2 => Some(Direction::Down),
        3 => Some(Direction::Left),
        4 => Some(Direction::Right),
        _ => None,
    }
}

#[path = "bespoke_follow.rs"]
mod follow;

use self::follow::follow_command;

const TYPE11_CHOICES: [&[u8]; 8] = [
    &[3, 3, 3, 3, 3, IDLE],
    &[4, 4, 4, 4, 4, 4, 4, IDLE],
    &[1, 3, 3, 3, 3, IDLE],
    &[1, 1, 4, 4, 4, IDLE],
    &[2, 2, 3, 3, 3, 3, 3, IDLE],
    &[2, 4, 4, 4, 4, IDLE],
    &[1, 1, 1, 1, 1, IDLE],
    &[2, 2, 2, 2, 2, IDLE],
];

/// `loc_49BDA`, Rocky and NPCType5.
pub const PATTERN_TYPE5: &[u8] = &[1, 1, 4, 4, 2, 2, 3, 3, IDLE];
/// `loc_49E5C`, NPCType17.
pub const PATTERN_TYPE17: &[u8] = &[2, 2, 2, 4, 4, 4, 1, 1, 1, 3, 3, 3, IDLE];
/// `loc_49EE0`, NPCType35.
pub const PATTERN_TYPE35: &[u8] = &[4, 4, 4, 4, 4, 4, 2, 2, 2, 3, 3, 3, 3, 3, 3, 1, 1, 1, IDLE];
/// `loc_49F2A`, NPCType36.
pub const PATTERN_TYPE36: &[u8] = &[4, 4, 4, 4, 2, 2, 2, 3, 3, 3, 3, 3, 3, 1, 1, 1, 4, 4, IDLE];
/// `loc_49F74`, the small loop at `loc_48F36`.
pub const PATTERN_48F36: &[u8] = &[
    4, 4, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 4, 3, 3, 3, IDLE,
];
/// `loc_49FC0`, the long fixed route at `loc_49128`.
pub const PATTERN_49128: &[u8] = &[
    4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 2, 2, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 1, 3, 3, 3, 2, 2, 4, 4, 4,
    4, 4, 4, 1, 3, 3, 3, 3, 3, 3, 3, 1, 1, 1, 1, 4, IDLE,
];
/// `loc_4A022`, used by MuskCatGuard after its event flag: table `loc_4A05A`
/// (`03 03 02 FF`, ROM `$04A05A`), cursor latched on the `$FF` at index 3
/// (`move.w #3, $1C(a4)`, `$04A04C`).
pub const PATTERN_MUSK_GUARD: &[u8] = &[3, 3, 2, LATCH];
/// `loc_4A0A4`/`loc_4A0F4`, the first Esper guard's route after permission
/// (also the first Inner Esper guard's): table `loc_4A0EC` / `loc_4A13C`
/// (`03 02 FF`), cursor latched on the `$FF` at index 2.
pub const PATTERN_ESPER_GUARD: &[u8] = &[3, 2, LATCH];
/// The second guard's route: the routine reads `loc_4A0F0` / `loc_4A140`
/// (`04 02 FF`) when the object before it already carries the guard's id word
/// (`cmpi.w #$8268, -$40(a4)` / `#$826C`), so it steps right where the first
/// steps left.
pub const PATTERN_ESPER_GUARD_SECOND: &[u8] = &[4, 2, LATCH];

/// The routine a scene's `move.w #routine, (a4)` installs, by its
/// `FieldObjectsJmpTbl` offset, for the routines a transcribed scene writes.
///
/// `$BC` is `loc_489D6` (`ps4.asm:95479`): init `$3C = $20`, `$3D = $20`,
/// `$3E = $10`, `$3F = $10` and `bclr #3, $2(a4)`, then each on-screen frame
/// `FieldObj_NPCMove` with `d0 = 1` (up) and `d7 = 2` (the third speed table);
/// off screen it clears its own slot. The US build has no `bugfixes`, so the
/// move is the collision-checking `FieldObj_NPCMove`.
///
/// `$34C` is `FieldObj_StripClubCustomer` ([`BespokeKind::FacingToggle`]); the
/// US build is `grand_cross=0`, so both `dialogue_id` writes are in it.
#[must_use]
pub const fn scene_routine_kind(routine: u16) -> Option<BespokeKind> {
    match routine {
        0xBC => Some(BespokeKind::Departing {
            command: 1,
            speed: WanderSpeed::Selector2,
            leash: Leash {
                x_max: 0x20,
                y_max: 0x20,
                x: 0x10,
                y: 0x10,
            },
        }),
        0x34C => Some(BespokeKind::FacingToggle {
            mask: 0xFF,
            down_dialogue: 0x38,
            up_dialogue: 0x39,
        }),
        _ => None,
    }
}

#[cfg(test)]
#[path = "bespoke_tests.rs"]
mod tests;
