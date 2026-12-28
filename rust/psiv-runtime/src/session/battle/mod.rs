//! The battle mode: the cartridge's battle loop, one frame at a time.
//!
//! Ported from `psiv-godot/src/battle/` with the S3 node. What lived in the
//! shell was a real game mode — `GameMode_Battle` (`ps4.asm:947`) with its own
//! routine table (`BattleRoutines` `ps4.asm:7524`, `BattleRoutines2`
//! `ps4.asm:1138`) — and it made decisions the shell could not own: which
//! actor answers, which commands are legal, when a beat ends, when the menu
//! reopens, what the battle pays and when the field takes the frame back.
//!
//! # One frame, in the shell's own order
//!
//! The shell's battle drive was already the cartridge's order, and this module
//! keeps it exactly:
//!
//! ```text
//! 1. the shared vblank/RNG tick          `Runtime::tick(Neutral)`
//! 2. the command menu                    a press edge, then a round
//! 3. beat playback                       dwell frames, confirm waits,
//!                                        the next queued event when one ends
//! 4. the battle's epilogue               the round that ended it pays out and
//!                                        its level-up pages are queued
//! 5. the presentation ends               the frame the field takes back
//! ```
//!
//! Step 1 is why a battle still ticks the runtime even though no field input
//! reaches it: `Main_Frame_Count` and the one shared seed advance in every game
//! mode, and the battle mixer reads both.
//!
//! # Dwell frames
//!
//! `$FFFFEE66` is `12 * (Battle_Speed + 1)` clamped to `0..=4`
//! (`Battle_OpenResultsMessage`'s own table), so the port's default speed 2
//! dwells 36 frames per beat — the number the oracle captures were taken at.
//!
//! # What is deliberately not here
//!
//! Presentation. This module says a beat is a `Hide` for fighter 6; the shell
//! decides that fighter 6's sprite node goes invisible. It says the frame
//! raised `Sound_Index` `$8B`; the shell plays it. Art, chrome, layout and
//! textures stay in `psiv-godot/src/battle/`; attack object ages and poses
//! travel in the view rather than ticking a second clock in the shell.

mod attacks;
mod blink;
mod fixture;
mod fusion;
pub(crate) mod menu;
mod narration;
mod opening;
#[cfg(test)]
mod opening_tests;
mod panes;
#[cfg(test)]
mod player_tests;
mod policy_view;
mod presentation;
mod queue;
#[cfg(test)]
mod vehicle_end_tests;
#[cfg(test)]
mod vehicle_window_tests;
mod view;

pub use menu::CursorMemory;
pub use view::{
    AttackView, BattleBeat, BattleStart, BattleView, BeatView, CommandMenuView, DamageView,
    EnemyStatus, GrowingWindow, MacroEntryView, MacroSlotState, MacroSlotView, MenuPage, MenuRow,
    MenuView, MessageKind, PaneView, PartyStatus, SkillEntry, SkillSlotView, StripView, TargetKind,
    TechniqueEntry,
};
pub use view::{Fusion, FusionPiece};

use std::collections::{BTreeMap, BTreeSet};

use psiv_core::Input;
use psiv_core::battle::{BattleEvent, FighterId, Outcome, Priority, RoundOrders, Side};

use crate::events::{BattleAnimationEvent, BattleTimeline};
use crate::{Runtime, RuntimeEvent};

use super::SessionCore;
use crate::pad::{Button, Pad};

/// Retail `$FFFFEE66`: `12 * (Battle_Speed + 1)`, clamped to `0..4`.
#[must_use]
pub const fn battle_dwell_frames(speed: u16) -> u16 {
    let speed = if speed > 4 { 4 } else { speed };
    12 * (speed + 1)
}

/// The dwell every beat gets at the port's default battle speed.
pub const BATTLE_DWELL_FRAMES: u16 = battle_dwell_frames(2);

/// The defeat page's dwell: `Battle_OpenDefeatedMsg` holds `$78` frames.
const DEFEAT_DWELL_FRAMES: u16 = 0x78;

/// `SFXID_Winners` (`ps4.asm:4697`): the victory jingle the results page
/// starts.
const SFX_VICTORY: u8 = 0x8B;

/// The beat being played and how far it has run.
#[derive(Debug, Clone, Copy)]
struct ActiveBeat {
    beat: BattleBeat,
    remaining: u16,
    total: u16,
    waits_for_confirm: bool,
}

/// The sub-window the command surface has open.
#[derive(Debug)]
enum Window {
    /// The per-character command window.
    Commands(Box<menu::CommandsMenu>),
    /// The battle macro selector (`A`..`H`).
    Macros(menu::MacroWindow),
    /// The mounted surface's skill window.
    VehicleSkills(menu::VehicleWindow),
}

/// What one battle frame produced.
#[derive(Debug, Default)]
pub struct BattleFrame {
    /// The view to draw, or `None` when the frame produced no battle at all —
    /// a battle that could not start, whose `fault` says why.
    pub view: Option<BattleView>,
    /// Run one idle enemy-overlay update before applying this frame's view.
    /// False on upload holds: a visible frame need not run the battle loop.
    pub advance_enemy_overlays: bool,
    /// The battle this frame began, when it did.
    pub started: Option<BattleStart>,
    /// A diagnostic for the shell to log. The mode never stops for one.
    pub fault: Option<String>,
}

/// Read-only identity of the active battle loop on a [`Session`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BattleIdentity {
    /// Which encounter or event battle started this mode.
    pub start: BattleStart,
    /// Per-session monotonic battle number (distinguishes rematches).
    pub sequence: u32,
    /// Battle frames stepped since the start frame (`0` on start).
    pub ticks: u32,
    /// Retail `Main_Frame_Count` when this battle began.
    pub started_main_frame_count: u16,
    /// Retail shared RNG seed when this battle began.
    pub started_rng_seed: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BattleFinish {
    /// Ending beat is currently playing; epilogue runs when the queue drains.
    EndingBeat(Outcome),
    /// Queue ran dry with an outcome; `service_finish` runs the epilogue this frame.
    PendingEpilogue { outcome: Outcome, reward_each: u16 },
    /// Epilogue ran; close once level-up beats finish.
    ClosingWhenIdle,
    /// Ready to hand the frame back to the field on this frame.
    ReadyToClose,
}

/// The battle loop's own state.
pub(crate) struct BattleMode {
    queue: queue::QueuedQueue,
    current: Option<ActiveBeat>,
    /// The load-to-options sequence; it never enters the narration queue.
    opening: Option<opening::Opening>,
    /// End-of-battle epilogue and idle-close lifecycle.
    finish: Option<BattleFinish>,
    reward_each: u16,
    reward_meseta: u16,
    victory_cancelled: bool,
    defeated_name: Option<String>,
    message: String,
    message_kind: MessageKind,
    /// The fighter whose transient line is drawn, when it is not the default.
    transient: Option<FighterId>,
    /// Fighter id to display name, for every narration line.
    names: BTreeMap<u8, String>,
    /// Character id to display name, for the level-up and learning pages.
    character_names: BTreeMap<u8, String>,
    /// The party strip, in the event-driven order the shell kept it: each
    /// played beat updates its own numbers, not the round's final ones.
    party: Vec<PartyStatus>,
    /// Party fighter slots whose seated character is an android, so
    /// `BattleEvent::Died` sets `ANDROID_DEAD` rather than `DEAD`
    /// (`Character_Dead`, `$84DE`).
    party_androids: BTreeSet<u8>,
    /// The battle's enemies with the visibility the played beats decided.
    enemies: Vec<EnemyStatus>,
    /// `Battle_Command_Data`'s command byte per party slot: what each pane's
    /// icon shows, kept across rounds the way the cartridge keeps it.
    command_bytes: [u8; 5],
    /// Each member's strip and list cursors, kept across rounds the way the
    /// cartridge keeps its per-member index words.
    cursor_memory: menu::CursorMemory,
    /// What each pane draws this frame.
    panes: Vec<PaneView>,
    /// The party bodies drawn so far in the round being played: the fighters
    /// that have acted. `None` outside a round, when every body is drawn.
    acted: Option<Vec<u8>>,
    /// The red cursor's blink timers (`$FFFF41D2`/`$FFFF41D4`).
    blink: blink::CursorBlink,
    /// Whether the command surface is open.
    command_open: bool,
    /// The COMD / MACR / RUN cursor (`Battle_Main_Option_Index`).
    cursor: usize,
    /// The main options window opening or closing, while it is; the choice
    /// it closed on happens when it is gone.
    top_phase: Option<menu::window_phase::Phase<menu::TopChoice>>,
    /// The sub-window that is open, if any.
    window: Option<Window>,
    /// This frame's retail sound cues, in the order the frame raised them.
    sounds: Vec<u8>,
    /// This frame's enemy attack animation cues.
    animations: Vec<BattleAnimationEvent>,
    /// Attack objects advance before this frame can dispatch a new beat.
    attacks: attacks::AttackTimeline,
    /// The battle this mode began, until the first frame reports it.
    start: Option<BattleStart>,
    /// The battle this mode began, retained for read-only session identity.
    pub(crate) battle_start: BattleStart,
    /// Frames stepped inside this battle (`0` on the start frame).
    pub(crate) battle_ticks: u32,
    /// Retail `Main_Frame_Count` captured when this battle began.
    pub(crate) started_main_frame_count: u16,
    /// Retail shared RNG seed captured when this battle began.
    pub(crate) started_rng_seed: u32,
    /// A fault raised this frame, for the shell to log.
    fault: Option<String>,
    /// Last frame's pad, so every accept and cancel is a press edge.
    previous_pad: Pad,
    /// Each enemy fighter's formation position byte, for presentation.
    positions: BTreeMap<u8, u8>,
    /// The Zol slugs' Fusion while its beat plays.
    fusion: Option<fusion::Fusion>,
    /// Ordinary beat dwell derived from `GameState::battle_speed()` (`0..=4`).
    dwell_frames: u16,
}

impl BattleMode {
    /// Begins a battle over `timeline`, which the runtime has already started.
    pub(crate) fn begin(runtime: &Runtime, timeline: BattleTimeline, start: BattleStart) -> Self {
        let mut mode = BattleMode {
            queue: queue::QueuedQueue::new(),
            current: None,
            opening: None,
            finish: None,
            reward_each: 0,
            reward_meseta: 0,
            victory_cancelled: false,
            defeated_name: None,
            message: String::new(),
            message_kind: MessageKind::None,
            transient: None,
            names: BTreeMap::new(),
            character_names: BTreeMap::new(),
            party: Vec::new(),
            party_androids: BTreeSet::new(),
            enemies: Vec::new(),
            command_bytes: [0; 5],
            cursor_memory: menu::CursorMemory::default(),
            panes: Vec::new(),
            acted: None,
            blink: blink::CursorBlink::default(),
            command_open: false,
            cursor: 0,
            top_phase: None,
            window: None,
            sounds: Vec::new(),
            animations: Vec::new(),
            attacks: attacks::AttackTimeline::default(),
            start: Some(start),
            battle_start: start,
            battle_ticks: 0,
            started_main_frame_count: runtime.main_frame_count(),
            started_rng_seed: runtime.rng_seed(),
            fault: None,
            previous_pad: Pad::NEUTRAL,
            positions: runtime.battle_enemy_positions(start),
            fusion: None,
            dwell_frames: battle_dwell_frames(runtime.game().battle_speed()),
        };
        mode.seat(runtime);
        mode.queue = queue::queue_timeline(timeline);
        mode.start_next_event();
        mode.refresh_panes();
        mode
    }

    /// The frame the battle began on: the state `begin` left behind, with the
    /// start cue still attached.
    pub(crate) fn start_frame(&mut self, runtime: &Runtime) -> BattleFrame {
        BattleFrame {
            view: Some(self.view(runtime, false)),
            advance_enemy_overlays: self.opening.is_some(),
            // Taken, not copied: the frame a battle begins on is the only one
            // that reports it, whether the shell calls this and then the mode's
            // own `frame` in the same shell frame (the debug selectors) or a
            // frame later (an encounter inside the field frame).
            started: self.start.take(),
            fault: self.fault.take(),
        }
    }

    /// One battle frame.
    pub(crate) fn frame(&mut self, runtime: &mut Runtime, pad: Pad) -> BattleFrame {
        self.battle_ticks = self.battle_ticks.wrapping_add(1);
        self.dwell_frames = battle_dwell_frames(runtime.game().battle_speed());
        self.sounds.clear();
        self.animations.clear();
        self.attacks.advance();
        self.fault = None;
        let previous = std::mem::replace(&mut self.previous_pad, pad);
        if let Some(frame) = self.frame_opening(runtime) {
            return frame;
        }
        // Battles still consume the shared vblank/RNG stream. No field input
        // reaches `Runtime` while the battle owns the frame.
        if runtime.battle_active() {
            let _ = runtime.tick(Input::Neutral);
        }
        let started_round = if self.run_uncommanded_round(runtime) {
            true
        } else if let Some(orders) = self.take_command(runtime, previous, pad) {
            self.run_round(runtime, &orders);
            true
        } else {
            false
        };
        if !started_round {
            self.advance(previous, pad);
        }
        let _ = self.run_uncommanded_round(runtime);
        self.finish_frame(runtime, true)
    }

    pub(super) fn finish_frame(
        &mut self,
        runtime: &mut Runtime,
        advance_enemy_overlays: bool,
    ) -> BattleFrame {
        self.service_finish(runtime);
        self.refresh_panes();
        let close_ready = matches!(self.finish, Some(BattleFinish::ReadyToClose));
        if close_ready {
            self.finish = Some(BattleFinish::ClosingWhenIdle);
        }
        BattleFrame {
            view: Some(self.view(runtime, close_ready)),
            advance_enemy_overlays,
            started: self.start.take(),
            fault: self.fault.take(),
        }
    }

    pub(super) fn is_ending(&self) -> bool {
        matches!(
            self.finish,
            Some(BattleFinish::EndingBeat(_) | BattleFinish::PendingEpilogue { .. })
        )
    }

    /// Reads the command surface and returns the orders it produced.
    ///
    /// The gate is the shell's own: `command_open && current.is_none() &&
    /// events.is_empty()`, plus the ending state, so a press during a beat
    /// cannot issue an order.
    fn take_command(&mut self, runtime: &Runtime, previous: Pad, pad: Pad) -> Option<RoundOrders> {
        if !self.command_open
            || self.current.is_some()
            || !self.queue.is_empty()
            || self.is_ending()
        {
            return None;
        }
        // The windows whose cursor routine is `Battle_UpdateRedCursor` or
        // `Battle_UpdateRedCursor2` advance the blink timers on every frame
        // they run: the main options, the lists and the mounted skills. The
        // strip and the target pickers move a sprite instead.
        let ticks = match &self.window {
            None => self.top_phase.is_none(),
            Some(Window::VehicleSkills(_) | Window::Macros(_)) => true,
            Some(Window::Commands(commands)) => commands.red_cursor_window(),
        };
        if ticks {
            self.blink
                .tick(pad.any(), menu::accept_pressed(previous, pad));
        }
        if let Some(mut window) = self.window.take() {
            // `Battle_VehSkills` (`ps4.asm:7461`): B leaves the mounted
            // window and reopens the main options, which is what dropping the
            // window does here.
            let pressed = |buttons: &[Button]| {
                buttons
                    .iter()
                    .any(|&button| pad.is_pressed(previous, button))
            };
            let (orders, keep, sound) = match &mut window {
                Window::Commands(commands) => {
                    let orders = commands.input(previous, pad);
                    let keep = commands.open;
                    self.command_bytes = commands.command_bytes();
                    self.cursor_memory = commands.cursor_memory();
                    (orders, keep, commands.take_sound())
                }
                Window::Macros(macros) => {
                    if pad.is_pressed(previous, Button::Cancel) {
                        (None, false, None)
                    } else {
                        let orders = macros.input(runtime, previous, pad);
                        let stepped = pressed(&[Button::Up, Button::Down]);
                        let sound = menu::window_sound(stepped, orders.is_some());
                        let keep = orders.is_none();
                        (orders, keep, sound)
                    }
                }
                // It runs `Battle_UpdateRedCursor` before it tests B, so a
                // step pressed with B moves the row the battle keeps and
                // sounds, and B still closes the window before the accept.
                Window::VehicleSkills(skills) => {
                    let (orders, sound) = skills.input(runtime, previous, pad);
                    self.cursor_memory
                        .remember_vehicle_skill_row(skills.cursor());
                    if pad.is_pressed(previous, Button::Cancel) {
                        let stepped = pressed(&[Button::Up, Button::Down]);
                        (None, false, menu::window_sound(stepped, false))
                    } else {
                        let keep = orders.is_none();
                        (orders, keep, sound)
                    }
                }
            };
            self.sounds.extend(sound);
            if keep {
                self.window = Some(window);
            } else if orders.is_none() {
                // Back to the main options (`Battle_PreviousChar` from the
                // first member, `loc_1806`): they grow open again.
                self.top_phase = Some(menu::window_phase::Phase::grow());
            }
            if orders.is_some() {
                self.command_open = false;
            }
            return orders;
        }
        let vehicle = runtime.vehicle_active();
        let full = menu::top_width(vehicle);
        let stepped = [Button::Up, Button::Down]
            .into_iter()
            .any(|button| pad.is_pressed(previous, button));
        let choice = match self.top_phase.as_mut().map(|phase| phase.step(full)) {
            None => match menu::top_input(&mut self.cursor, vehicle, previous, pad) {
                menu::TopChoice::Nothing => {
                    self.sounds.extend(menu::window_sound(stepped, false));
                    return None;
                }
                // The window closes before the choice happens
                // (`Battle_DestroyWindow`, `ps4.asm:1950`).
                choice => {
                    self.sounds.extend(menu::window_sound(stepped, true));
                    self.top_phase = Some(menu::window_phase::Phase::shrink(full, choice));
                    return None;
                }
            },
            Some(menu::window_phase::Step::Running) => return None,
            Some(menu::window_phase::Step::Whole) => {
                self.top_phase = None;
                return None;
            }
            Some(menu::window_phase::Step::Gone(choice)) => {
                self.top_phase = None;
                choice
            }
        };
        match choice {
            menu::TopChoice::Nothing => None,
            menu::TopChoice::Commands => {
                let mut commands = menu::CommandsMenu::with_command_bytes(
                    runtime,
                    self.command_bytes,
                    self.cursor_memory,
                );
                commands.delay_first_growth();
                if let Some(orders) = commands.no_actor_orders() {
                    self.command_open = false;
                    Some(orders)
                } else {
                    self.window = Some(Window::Commands(Box::new(commands)));
                    None
                }
            }
            menu::TopChoice::Macros => {
                self.window = Some(Window::Macros(menu::MacroWindow::open(runtime)));
                None
            }
            menu::TopChoice::VehicleSkills => {
                let row = self.cursor_memory.vehicle_skill_row();
                self.window = Some(Window::VehicleSkills(menu::VehicleWindow::open(row)));
                None
            }
            menu::TopChoice::AttackAll => {
                self.command_open = false;
                Some(RoundOrders::attack_all())
            }
            menu::TopChoice::Run => {
                self.command_open = false;
                Some(RoundOrders::Run)
            }
        }
    }

    /// Resolves one round with `orders` and queues its timeline.
    fn run_round(&mut self, runtime: &mut Runtime, orders: &RoundOrders) {
        // The command phase erased the party rows; each body comes back as
        // its owner acts.
        self.acted = Some(Vec::new());
        match runtime.battle_round_timeline(orders) {
            Ok(timeline) => {
                self.victory_cancelled = runtime
                    .battle()
                    .is_some_and(|battle| battle.victory_hooks().cancelled);
                for event in &timeline.events {
                    event.apply_character_roster(runtime.game.roster_mut());
                }
                self.enqueue(timeline);
            }
            Err(error) => self.fail_round(&error.to_string()),
        }
    }

    /// `loc_52D6` sends negative `Battle_Priority` straight to routine `$E`
    /// before the main options (`ps4.asm:7568-7591`), and
    /// `Battle_ProcessCOMD` skips party input (`ps4.asm:7636`). The engine's
    /// `Battle_OrderTurns` queues enemies alone and clears that priority
    /// (`ps4.asm:7739-7751,7938-7944`). Check both sides of `advance`: an
    /// opening beat can finish on this frame, while an empty opening timeline
    /// can leave the gate open before the first battle frame. Normal and
    /// preemptive rounds still take menu input. A failed RUN's enemy-only turn
    /// is already resolved inside the RUN round, without reopening this gate.
    fn run_uncommanded_round(&mut self, runtime: &mut Runtime) -> bool {
        if !self.command_open
            || self.current.is_some()
            || !self.queue.is_empty()
            || self.is_ending()
            || runtime.battle_pending_priority() != Some(Priority::Ambush)
        {
            return false;
        }
        self.command_open = false;
        self.window = None;
        self.run_round(runtime, &RoundOrders::attack_all());
        true
    }

    /// Queues a timeline and starts its first event when nothing is playing.
    fn enqueue(&mut self, timeline: BattleTimeline) {
        self.queue.extend(queue::queue_timeline(timeline));
        if self.current.is_none() {
            self.start_next_event();
        }
    }

    /// The shell's `fail_round`: the engine refused a round, so the window
    /// reopens over an error page and the shell logs the fault.
    fn fail_round(&mut self, error: &str) {
        self.fault = Some(format!("battle round failed: {error}"));
        self.message = "Battle error!".into();
        self.message_kind = MessageKind::Wide;
        self.current = None;
        self.queue.clear();
        self.sounds.clear();
        if self.is_ending() {
            self.finish = None;
        }
        self.command_open = true;
    }

    /// The Fusion of the two standing Zol slugs, whose bodies its objects
    /// replace: the setup erases their plane cells (`ps4.asm:35684-35702`).
    /// `None` when there are not exactly two.
    fn start_fusion(&mut self) -> Option<fusion::Fusion> {
        let slugs: Vec<(u8, u8)> = self
            .enemies
            .iter()
            .filter(|enemy| enemy.visible && enemy.enemy_id == fusion::ZOL_SLUG)
            .filter_map(|enemy| {
                enemy
                    .position
                    .or_else(|| self.positions.get(&enemy.fighter).copied())
                    .map(|position| (enemy.fighter, position))
            })
            .collect();
        let [(a, at), (b, bt)] = slugs[..] else {
            return None;
        };
        for enemy in &mut self.enemies {
            if enemy.fighter == a || enemy.fighter == b {
                enemy.visible = false;
            }
        }
        Some(fusion::Fusion::new(fusion::body_x(at), fusion::body_x(bt)))
    }

    /// Advances one dwell frame and starts the next event when the beat ends.
    fn advance(&mut self, previous: Pad, pad: Pad) {
        if let Some(active) = self.current.as_mut() {
            if active.waits_for_confirm {
                if !menu::confirm_pressed(previous, pad) {
                    return;
                }
                // `Battle_VictoryMessage` and the results pages write `$F3`
                // on the press (`ps4.asm:4709`, `:6084`, `:6341`).
                self.sounds.extend(menu::window_sound(false, true));
                active.remaining = 1;
            }
            if active.remaining > 1 {
                active.remaining -= 1;
                return;
            }
            self.current = None;
            self.start_next_event();
            return;
        }
        self.start_next_event();
    }

    /// Starts the next queued event, or ends the command phase.
    fn start_next_event(&mut self) {
        if self.current.is_some() {
            return;
        }
        let Some(queued) = self.queue.pop_front() else {
            // The round is over: every party body is drawn again.
            self.acted = None;
            match self.finish {
                Some(BattleFinish::EndingBeat(outcome)) => {
                    self.finish = Some(BattleFinish::PendingEpilogue {
                        outcome,
                        reward_each: self.reward_each,
                    });
                    self.command_open = false;
                }
                Some(BattleFinish::ClosingWhenIdle) => {
                    self.finish = Some(BattleFinish::ReadyToClose);
                    self.command_open = false;
                }
                Some(BattleFinish::ReadyToClose) => {
                    self.command_open = false;
                }
                Some(BattleFinish::PendingEpilogue { .. }) | None => {
                    // `Battle_OpenMainOptions` (`ps4.asm:1850`) clears the first
                    // fighter's command byte once, as the options open.
                    if !self.command_open {
                        // The round's end (`loc_5BAE`, `ps4.asm:8419`) cleared
                        // the whole command table before it.
                        self.command_bytes = [0; 5];
                        self.cursor_memory.end_round();
                        // `Battle_OpenMainOptions` grows the window open.
                        self.top_phase = Some(menu::window_phase::Phase::grow());
                    }
                    self.command_open = true;
                    self.message.clear();
                    self.message_kind = MessageKind::None;
                }
            }
            return;
        };
        if let Some(acted) = self.acted.as_mut() {
            match &queued.event {
                BattleEvent::ComboUsed { participants, .. } => {
                    for actor in participants {
                        if actor.side() == Side::Party && !acted.contains(&actor.get()) {
                            acted.push(actor.get());
                        }
                    }
                }
                _ => {
                    let actor = match &queued.event {
                        BattleEvent::Attacked { actor, .. }
                        | BattleEvent::Defended { actor }
                        | BattleEvent::TechniqueUsed { actor, .. }
                        | BattleEvent::SkillUsed { actor, .. }
                        | BattleEvent::ItemUsed { actor, .. } => Some(*actor),
                        _ => None,
                    };
                    if let Some(actor) = actor.filter(|actor| actor.side() == Side::Party)
                        && !acted.contains(&actor.get())
                    {
                        acted.push(actor.get());
                    }
                }
            }
        }
        self.sounds.extend(queued.sounds);
        for event in &queued.animations {
            // Enemy_Attack copies the attacker's horizontal pivot to its
            // target (Enemy_Attack); the shell only draws that pivot.
            let target_x = match &queued.event {
                BattleEvent::Attacked { actor, targets } if event.enemy_id == 10 => {
                    self.positions.get(&actor.get()).and_then(|position| {
                        targets
                            .first()
                            .map(|target| (*target, i16::from(position & 0x7F) * 8))
                    })
                }
                _ => None,
            };
            self.attacks.start(event, target_x);
        }
        self.animations.extend(queued.animations);
        let event = queued.event;
        let fused = self.fusion.take().is_some();
        if let BattleEvent::EnemySkillUsed { skill, .. } = &event
            && *skill == fusion::FUSION_ABILITY
        {
            self.fusion = self.start_fusion();
        }
        if let BattleEvent::EnemyStatsReloaded {
            fighter,
            enemy_id,
            name,
            ..
        } = &event
        {
            self.names.insert(fighter.get(), name.clone());
            if let Some(enemy) = self.enemies.iter_mut().find(|e| e.fighter == fighter.get()) {
                enemy.name = std::sync::Arc::from(name.as_str());
                enemy.enemy_id = *enemy_id;
                if enemy.position.is_none() {
                    enemy.position = self.positions.get(&enemy.fighter).copied();
                }
            }
        }
        if let BattleEvent::Started { enemies, .. } = &event {
            for enemy in &mut self.enemies {
                enemy.visible = enemies.iter().any(|id| id.get() == enemy.fighter);
            }
        }
        if let BattleEvent::EnemyReplenished { fighter, .. } = &event
            && let Some(enemy) = self.enemies.iter_mut().find(|e| e.fighter == fighter.get())
        {
            enemy.visible = true;
        }
        if let BattleEvent::EnemiesFused {
            removed,
            fighter,
            name,
            enemy_id,
            position,
            ..
        } = &event
        {
            // Fusion and COMBINE clear every enemy slot and seat one new enemy
            // in slot 1 (`enemy_fusion`).
            for enemy in &mut self.enemies {
                enemy.visible = enemy.fighter == fighter.get();
                if enemy.fighter == fighter.get() {
                    enemy.name = std::sync::Arc::from(name.as_str());
                    enemy.enemy_id = *enemy_id;
                    enemy.position = Some(*position);
                }
            }
            self.names.insert(fighter.get(), name.clone());
            for gone in removed.iter().filter(|gone| *gone != fighter) {
                self.names.remove(&gone.get());
            }
        }
        self.update_live_party(&event);
        let mut narrate = narration::narration(&event, &self.names, &self.character_names);
        if fused && matches!(event, BattleEvent::EnemiesFused { .. }) {
            // The skill's window holds over the seated MetaSlug; the
            // cartridge prints no line for it.
            narrate.line.clone_from(&self.message);
        }
        if let BattleEvent::UnsupportedAbility { actor, ability } = &event {
            self.fault = Some(format!(
                "battle renderer: engine emitted unsupported ability {ability} for fighter {}",
                actor.get()
            ));
        }
        if let BattleEvent::VehicleSkillEffectUnavailable { actor, skill } = &event {
            self.fault = Some(format!(
                "battle renderer: vehicle skill {skill} for fighter {} has no effect dispatcher",
                actor.get()
            ));
        }
        if let BattleEvent::Rewarded {
            meseta,
            experience_each,
            ..
        } = &event
        {
            self.reward_meseta = *meseta;
            self.reward_each = *experience_each;
        }
        self.message = narrate.line;
        if narrate.beat == BattleBeat::End(Outcome::Defeat) {
            self.message = format!(
                "{} defeated...!",
                self.defeated_name.take().unwrap_or_else(|| "Party".into())
            );
        }
        self.transient = None;
        self.message_kind = match narrate.beat {
            BattleBeat::Start => MessageKind::None,
            BattleBeat::End(Outcome::ScriptedExit) => MessageKind::None,
            BattleBeat::End(Outcome::Escaped) | BattleBeat::Defense(_) => MessageKind::Transient,
            BattleBeat::End(Outcome::Victory) if matches!(&event, BattleEvent::Ended { .. }) => {
                self.message.clear();
                if self.victory_cancelled {
                    MessageKind::None
                } else {
                    MessageKind::VictoryRewards
                }
            }
            BattleBeat::End(_) | BattleBeat::ItemDrop | BattleBeat::LevelUp => MessageKind::Wide,
            BattleBeat::Reward => {
                self.message = "Victory!".into();
                MessageKind::Victory
            }
            // Attack/effect captures decode only the status strip here.
            BattleBeat::Attack(_) | BattleBeat::Damage { .. } | BattleBeat::Hide(_) => {
                MessageKind::None
            }
            BattleBeat::None if self.message.is_empty() => MessageKind::None,
            BattleBeat::None if self.message.chars().count() > 16 => MessageKind::Wide,
            BattleBeat::None => MessageKind::Transient,
        };
        if let BattleEvent::Died { fighter } = &event
            && fighter.side() == Side::Party
            && self.party_defeated()
        {
            self.message_kind = MessageKind::Wide;
            self.defeated_name = self.names.get(&fighter.get()).cloned();
        }
        if let BattleBeat::Defense(actor) = narrate.beat {
            self.transient = Some(actor);
        }
        match narrate.beat {
            BattleBeat::Hide(fighter) => {
                if fighter.side() == Side::Enemy
                    && let Some(enemy) =
                        self.enemies.iter_mut().find(|e| e.fighter == fighter.get())
                {
                    enemy.visible = false;
                }
            }
            BattleBeat::End(outcome) => self.finish = Some(BattleFinish::EndingBeat(outcome)),
            _ => {}
        }
        if let BattleEvent::Started { priority, .. } = event {
            self.opening = Some(opening::Opening::new(priority, self.party.len()));
            self.command_open = false;
            return;
        }
        let cancelled_victory =
            narrate.beat == BattleBeat::End(Outcome::Victory) && self.victory_cancelled;
        let remaining = if cancelled_victory {
            1
        } else if narrate.beat == BattleBeat::End(Outcome::Defeat) {
            DEFEAT_DWELL_FRAMES
        } else if matches!(&event, BattleEvent::Died { fighter } if fighter.side() == Side::Party)
            && self.party_defeated()
        {
            0
        } else if let Some(fusion) = self.fusion {
            u16::try_from(fusion.seat()).unwrap_or(u16::MAX)
        } else if fused && matches!(event, BattleEvent::EnemiesFused { .. }) {
            fusion::SEATED_HOLD_FRAMES as u16
        } else {
            self.dwell_frames
        };
        self.current = Some(ActiveBeat {
            beat: narrate.beat,
            remaining,
            total: remaining,
            waits_for_confirm: !cancelled_victory && narration::waits_for_confirm(narrate.beat),
        });
        self.command_open = false;
    }

    /// The battle's epilogue: the round that ended it pays out, its level-up
    /// pages are queued, and the presentation closes once they are watched.
    fn service_finish(&mut self, runtime: &mut Runtime) {
        let Some(BattleFinish::PendingEpilogue {
            outcome,
            reward_each,
        }) = self.finish
        else {
            return;
        };
        self.finish = None;
        if outcome == Outcome::Victory && !self.victory_cancelled {
            self.sounds.push(SFX_VICTORY);
        }
        let reward = match outcome {
            Outcome::Victory if !self.victory_cancelled => reward_each,
            _ => 0,
        };
        let levels = runtime.finish_battle_for_outcome(outcome, reward);
        // Queue level-up narration before marking idle-close, otherwise an
        // empty level-up vector could close the battle one frame early.
        self.enqueue(BattleTimeline {
            events: levels,
            sounds: Vec::new(),
            animations: Vec::new(),
        });
        self.finish = Some(BattleFinish::ClosingWhenIdle);
        if self.current.is_none() && self.queue.is_empty() {
            self.start_next_event();
        }
    }
}

impl SessionCore {
    /// Starts the battle this frame's events asked for, if they asked for one.
    ///
    /// An `EncounterBattleReady` is the runtime's own battle to start; a
    /// `SceneBattleStarted` is one the scene runner already started, and the
    /// event carries its opening timeline. A battle that cannot start leaves
    /// the field in control and reports the reason as a fault for the shell to
    /// log — the same "no battle this frame" the shell's own error paths
    /// produced.
    pub(crate) fn begin_battle(&mut self, events: &[RuntimeEvent]) -> Option<BattleFrame> {
        let start = events.iter().find_map(|event| match event {
            RuntimeEvent::EncounterBattleReady { formation } => {
                Some(BattleStart::Encounter(*formation))
            }
            RuntimeEvent::SceneBattleStarted { index, .. } => {
                Some(BattleStart::EventBattle(*index))
            }
            _ => None,
        })?;
        let timeline = match start {
            BattleStart::Encounter(formation) => match self.start_encounter(formation) {
                Ok(timeline) => {
                    if !self.runtime.battle_active() {
                        return None;
                    }
                    timeline
                }
                Err(fault) => {
                    return Some(BattleFrame {
                        view: None,
                        started: None,
                        fault: Some(fault),
                        ..BattleFrame::default()
                    });
                }
            },
            BattleStart::EventBattle(_) => {
                let Some(RuntimeEvent::SceneBattleStarted {
                    events,
                    sounds,
                    animations,
                    ..
                }) = events
                    .iter()
                    .find(|event| matches!(event, RuntimeEvent::SceneBattleStarted { .. }))
                else {
                    return None;
                };
                BattleTimeline {
                    events: events.clone(),
                    sounds: sounds.clone(),
                    animations: animations.clone(),
                }
            }
        };
        let mut mode = BattleMode::begin(&self.runtime, timeline, start);
        let frame = mode.start_frame(&self.runtime);
        self.install_battle(mode);
        Some(frame)
    }

    /// Starts an encounter battle, or says why it cannot.
    ///
    /// The empty-party refusal is the shell's own (`encounter rolled formation
    /// {formation:#05x} with an empty party`): a battle with nobody in it can
    /// never end, so it must not start.
    pub(crate) fn start_encounter(&mut self, formation: u16) -> Result<BattleTimeline, String> {
        let party = self.runtime.battle_party();
        if party.is_empty() {
            return Err(format!(
                "encounter rolled formation {formation:#05x} with an empty party"
            ));
        }
        self.runtime
            .start_battle_timeline(formation, party)
            .map_err(|error| format!("could not start battle {formation:#05x}: {error}"))
    }
}
