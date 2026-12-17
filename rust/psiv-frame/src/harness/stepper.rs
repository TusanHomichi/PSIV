//! Host-neutral capture clock and post-boot selector stepper over
//! [`psiv_runtime::Session`] and [`crate::presenter::PresentationState`].
//!
//! Unifies the noninteractive post-boot harness shared by Godot and synchronous
//! offscreen hosts (#886):
//! - pre-`begin_tick(T)` capture planning (`T = presenter.tick() + 1`) while
//!   `presenter` is synced to completed tick `T - 1`, sharing a single frame
//!   readback and state serialization across all paths coinciding on `T`;
//! - one-shot tick-30 fixture hooks (`EncounterEntry`, `Battle`/`VehicleBattle`
//!   including static `0x88` and probe `0x89`, `BattleWindow`, `Camp` with
//!   tick-preserving TELEPIPE lead-in, and `Shop`) and `PSIV_DEBUG_EVENT` at
//!   `PSIV_DEBUG_EVENT_FRAME` (`>= 30`);
//! - ordinary `Title` / [`BattleDriver`] stepping with [`RetailPace`], the
//!   host-delivered opening and house dialogue input probes,
//!   and [`DebugCampReceiptPin::tape_22`]
//!   derivation.

use psiv_runtime::{
    BattleStart, BattleTimeline, Button, Frame, FrameMode, Pad, RetailPace, Session, SessionStamp,
    TelepipeMode,
};

use crate::animation::DebugCampReceiptPin;
use crate::battle::art::Pictures as BattlePictures;
use crate::battle::setup::{BattleSetup, command_idle_fixture};
use crate::battle::stage::BattleDriver;
use crate::presenter::{CameraTarget, HostAudio, HostEffects, PresentationState};
use crate::software::RenderOptions;

use super::schedule::ShotSchedule;
use super::selectors::{
    CampFixture, DEFAULT_EVENT_FRAME, DebugVar, LaunchSelectors, parse_hex_u16,
};
use super::tape::{TapeBoundaryCounters, TapeObservation, TapeSessionState};

/// Capture work due immediately **before** [`PresentationState::begin_tick`]
/// for upcoming tick `tick` (`presenter.tick() + 1`), while `presenter` is
/// still synced to completed tick `tick - 1`.
///
/// Hosts should use [`Self::emit_shots`] and [`Self::emit_states`] (or read
/// back once per `PendingCapture`) so coinciding schedule entries on the same
/// tick share one framebuffer readback and one state serialization.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingCapture {
    /// One-based capture tick (`presenter.tick() + 1`), written as `"tick"` in
    /// state dumps and matched against schedule / single-shot ticks.
    pub tick: u64,
    /// Whether `session.title().is_some()` at this capture boundary.
    pub on_title: bool,
    /// Ordered screenshot output paths coinciding at `tick`.
    pub shot_paths: Vec<String>,
    /// Ordered state-dump output paths coinciding at `tick`.
    pub state_paths: Vec<String>,
}

impl PendingCapture {
    /// Reads back or composes the frame **at most once** when `shot_paths` is
    /// non-empty, handing that single frame to `write` for each coinciding path
    /// in schedule order.
    pub fn emit_shots<F, E>(
        &self,
        readback: impl FnOnce() -> Result<F, E>,
        mut write: impl FnMut(&str, &F) -> Result<(), E>,
    ) -> Result<usize, E> {
        if self.shot_paths.is_empty() {
            return Ok(0);
        }
        let frame = readback()?;
        for path in &self.shot_paths {
            write(path, &frame)?;
        }
        Ok(self.shot_paths.len())
    }

    /// Builds the state report **at most once** when `state_paths` is
    /// non-empty, handing that single report to `write` for each coinciding
    /// path in schedule order.
    pub fn emit_states<S, E>(
        &self,
        build: impl FnOnce(u64) -> Result<S, E>,
        mut write: impl FnMut(&str, &S) -> Result<(), E>,
    ) -> Result<usize, E> {
        if self.state_paths.is_empty() {
            return Ok(0);
        }
        let report = build(self.tick)?;
        for path in &self.state_paths {
            write(path, &report)?;
        }
        Ok(self.state_paths.len())
    }
}

/// Outcome of installing a static (`0x88`) or session-backed (`0x89`,
/// `PSIV_DEBUG_BATTLE_WINDOW`) battle fixture during tick 30.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BattleFixtureOutcome {
    /// Fixture installed onto [`PresentationState`]; hosts switch into battle
    /// viewport coordinates and sync the stage plane.
    Entered {
        label: &'static str,
        camera_target: CameraTarget,
    },
    /// Fixture installation failed; hosts sync stage-plane state and report
    /// `error`.
    Failed { error: String },
}

/// Side effects produced by post-boot harness hooks during a tick, prior to
/// that tick's main frame or battle-fixture advance.
#[derive(Clone, Debug, Default)]
pub struct HookOutcome {
    /// Presentation effects from `PresentationState` hooks (`observe_events`,
    /// `observe_battle_frame`, `start_debug_scene`).
    pub effects: Vec<HostEffects>,
    /// Standalone audio cues emitted by debug hooks (encounter battle theme).
    pub audio: Vec<HostAudio>,
    /// Battle fixture installation outcome, if a battle fixture hook ran.
    pub battle_fixture: Option<BattleFixtureOutcome>,
    /// Live shop counter index opened by `PSIV_DEBUG_SHOP`, if any.
    pub shop_opened: Option<usize>,
    /// Informational diagnostics from hooks.
    pub logs: Vec<String>,
    /// Error diagnostics from invalid or refused hooks.
    pub errors: Vec<String>,
}

/// Which loop drove one stepped tick.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepDriver {
    /// A foreign or skipped session frame was rejected before the tick began.
    Rejected,
    /// Active title screen (`session.title().is_some()` at tick start).
    Title,
    /// Non-title tick dispatched by [`BattleDriver`].
    Battle(BattleDriver),
}

impl StepDriver {
    /// Whether this tick ran a gameplay `Session::frame` (excludes title and
    /// sessionless static battle fixtures).
    #[must_use]
    pub const fn is_gameplay_frame(self) -> bool {
        matches!(
            self,
            Self::Battle(
                BattleDriver::Loading
                    | BattleDriver::Session
                    | BattleDriver::Field
                    | BattleDriver::GameOverHold
            )
        )
    }
}

/// Complete typed result of stepping one unpaused tick through
/// [`HarnessStepper`].
#[derive(Clone, Debug)]
pub struct StepOutcome {
    /// Presentation tick after this call. Rejected steps keep the current tick.
    pub tick: u64,
    /// Which loop drove tick `T`.
    pub driver: StepDriver,
    /// Pad passed to `Session::frame`. Rejections and static fixtures have no pad.
    pub pad: Option<Pad>,
    /// Post-boot hook effects/diagnostics executed at the start of tick `T`.
    pub hooks: HookOutcome,
    /// Main presentation effects from `observe_frame` or
    /// `advance_battle_fixture`.
    pub effects: HostEffects,
}

/// Pure host-neutral post-boot capture clock and selector stepper.
///
/// Owns the resolved [`LaunchSelectors`], [`ShotSchedule`], [`RetailPace`] hold
/// counter, and one-shot trigger guards so Godot and offscreen hosts execute
/// identical post-boot stepping and capture boundaries.
#[derive(Clone, Debug, Default)]
pub struct HarnessStepper {
    selectors: LaunchSelectors,
    schedule: ShotSchedule,
    retail_pace: RetailPace,
    tape: TapeBoundaryCounters,
    tape_stamp: Option<SessionStamp>,
    last_capture_tick: Option<u64>,
    tick30_hooks_ran: bool,
    event_hook_ran: bool,
}

impl HarnessStepper {
    /// Creates a new stepper from an already-parsed selector snapshot and
    /// schedule.
    #[must_use]
    pub fn new(selectors: LaunchSelectors, schedule: ShotSchedule) -> Self {
        Self {
            selectors,
            schedule,
            retail_pace: RetailPace::default(),
            tape: TapeBoundaryCounters::new(),
            tape_stamp: None,
            last_capture_tick: None,
            tick30_hooks_ran: false,
            event_hook_ran: false,
        }
    }

    /// Real session-boundary tape counters accumulated by this stepper.
    #[must_use]
    pub const fn tape_counters(&self) -> TapeBoundaryCounters {
        self.tape
    }

    /// Read-only [`TapeObservation`] combining this stepper's consumed gameplay
    /// counters with live session/title state and `presenter.tick()`.
    #[must_use]
    pub fn tape_observation(
        &self,
        session: Option<&Session>,
        presenter: &PresentationState,
    ) -> TapeObservation {
        let mut observation = self.tape.observe(session, presenter);
        if let Some(current) = observation.session_stamp
            && !self.owns_tape_history(current)
        {
            observation.session = TapeSessionState::Unobserved;
        }
        observation
    }

    // A synchronized presenter can be shared by several steppers. Only
    // the stepper that saw every emitted frame can attest to the counters.
    // Returning to title directly can change a revision in the same frame.
    fn owns_tape_history(&self, stamp: SessionStamp) -> bool {
        match self.tape_stamp {
            Some(last) => last.same_frame(stamp),
            None => stamp.before_first_frame(),
        }
    }

    /// The selector snapshot governing this run.
    #[must_use]
    pub fn selectors(&self) -> &LaunchSelectors {
        &self.selectors
    }

    /// The resolved capture schedule governing this run.
    #[must_use]
    pub fn schedule(&self) -> &ShotSchedule {
        &self.schedule
    }

    /// Whether any screenshot capture selector (`PSIV_DEBUG_SHOT` or
    /// `PSIV_DEBUG_SHOT_SCHEDULE`) is configured.
    #[must_use]
    pub fn has_shot_selector(&self) -> bool {
        self.selectors.present(DebugVar::Shot) || self.schedule.is_configured()
    }

    /// Field camp receipt pin derived from `PSIV_DEBUG_CAMP`: returns
    /// `Some(DebugCampReceiptPin::tape_22())` only when a valid camp fixture
    /// selector is active, and `None` otherwise.
    #[must_use]
    pub fn camp_receipt_pin(&self) -> Option<DebugCampReceiptPin> {
        self.selectors
            .camp_fixture()
            .map(|_| DebugCampReceiptPin::tape_22())
    }

    /// Software compose options derived from the active selectors.
    #[must_use]
    pub fn render_options(&self) -> RenderOptions {
        RenderOptions {
            debug_camp_receipt: self.camp_receipt_pin(),
            ..RenderOptions::default()
        }
    }

    /// Queries the capture work due immediately **before** `begin_tick(T)`
    /// where `T = presenter.tick() + 1`.
    ///
    /// Returns `None` when `presenter` is not synced with `session` (e.g.
    /// mid-tick after `begin_tick`), when tick `T` was already taken via
    /// [`Self::take_pending_capture`], or when nothing is scheduled for `T`.
    #[must_use]
    pub fn pending_capture(
        &self,
        session: &Session,
        presenter: &PresentationState,
    ) -> Option<PendingCapture> {
        if !presenter.is_synced_with(session) {
            return None;
        }
        let tick = presenter.tick().checked_add(1)?;
        if self.last_capture_tick == Some(tick) {
            return None;
        }
        let on_title = session.title().is_some();
        let (shot_paths, state_paths) = if on_title {
            (
                self.selectors.title_shot_paths_at(&self.schedule, tick),
                Vec::new(),
            )
        } else {
            (
                self.selectors.shot_paths_at(&self.schedule, tick),
                self.selectors
                    .state_paths_at(&self.schedule, tick)
                    .into_iter()
                    .map(str::to_owned)
                    .collect(),
            )
        };
        if shot_paths.is_empty() && state_paths.is_empty() {
            return None;
        }
        presenter.validate_capture(session).ok()?;
        Some(PendingCapture {
            tick,
            on_title,
            shot_paths,
            state_paths,
        })
    }

    /// Takes the capture due immediately **before** `begin_tick(T)` and
    /// latches `T` so repeated calls at the same tick never duplicate captures.
    pub fn take_pending_capture(
        &mut self,
        session: &Session,
        presenter: &PresentationState,
    ) -> Option<PendingCapture> {
        let capture = self.pending_capture(session, presenter)?;
        self.last_capture_tick = Some(capture.tick);
        Some(capture)
    }

    /// Steps one unpaused tick host-neutrally using `PresentationState` and
    /// `Session`: advances `begin_tick(T)`, runs one-shot post-boot fixture
    /// hooks (`T == 30`, `T == event_frame`), dispatches Title or
    /// [`BattleDriver`] with [`RetailPace`], and observes the resulting frame.
    pub fn step(
        &mut self,
        session: &mut Session,
        presenter: &mut PresentationState,
        battle_assets: &impl BattlePictures,
        host_pad: Pad,
    ) -> StepOutcome {
        self.step_with(
            session,
            presenter,
            battle_assets,
            host_pad,
            |_, _| {},
            |_, _| {},
        )
    }

    /// Same as [`Self::step`], exposing read-only observation callbacks right
    /// before `Session::frame` (with the final resolved pad) and right after
    /// `Session::frame` (with tick `T` and raw [`Frame`]) for host-only debug
    /// traces (`PSIV_DEBUG_INPUT`, `PSIV_DEBUG_SCENE_TICKS`).
    pub fn step_with(
        &mut self,
        session: &mut Session,
        presenter: &mut PresentationState,
        battle_assets: &impl BattlePictures,
        host_pad: Pad,
        mut before_frame: impl FnMut(&Session, Pad),
        mut after_frame: impl FnMut(u64, &Frame),
    ) -> StepOutcome {
        // A hook may mutate this same session. Check continuity before a hook
        // can consume its one-shot selector or advance either clock.
        if !presenter.accepts_session(session) {
            return StepOutcome {
                tick: presenter.tick(),
                driver: StepDriver::Rejected,
                pad: None,
                hooks: HookOutcome::default(),
                effects: presenter.reject_observation(session, FrameMode::Field),
            };
        }
        let before = session.state_stamp();
        if self
            .tape_stamp
            .is_some_and(|last| !last.same_session(before))
        {
            self.tape.reset();
            self.tape_stamp = None;
        }
        let contiguous = self.owns_tape_history(before);
        let token = presenter.begin_tick(Some(session.activity()));
        let tick = token.tick();
        let (driver, mut hooks) = if session.title().is_some() {
            (StepDriver::Title, HookOutcome::default())
        } else {
            let hooks = self.run_post_boot_hooks(tick, session, presenter, battle_assets);
            (StepDriver::Battle(presenter.driver(Some(session))), hooks)
        };
        let (pad, mut effects) = if driver == StepDriver::Battle(BattleDriver::Fixture) {
            (
                None,
                presenter.advance_battle_fixture(token, Some(session), battle_assets),
            )
        } else {
            let reset_if_closed = matches!(
                driver,
                StepDriver::Battle(
                    BattleDriver::Loading | BattleDriver::Field | BattleDriver::GameOverHold
                )
            );
            // Only observe the probe here. Synthesizing the missing press
            // would make a disconnected host input path pass verification.
            if let Ok(Some(probe)) = self.selectors.input_probe() {
                let missing = probe
                    .button_at(tick)
                    .is_some_and(|button| !host_pad.held(button));
                let stuck = probe
                    .edge_at(tick)
                    .is_some_and(|(button, down)| !down && host_pad.held(button));
                let name = if probe == super::InputProbe::OpeningUp {
                    "opening"
                } else {
                    "house"
                };
                if missing {
                    hooks
                        .errors
                        .push(format!("host missed {name} input at tick {tick}"));
                } else if stuck {
                    hooks
                        .errors
                        .push(format!("host left {name} input stuck at tick {tick}"));
                }
                if let Some(cursor) = probe.expected_choice(tick)
                    && !session
                        .runtime()
                        .dialogue_view()
                        .and_then(|view| view.choice)
                        .is_some_and(|choice| choice.ready && choice.cursor == cursor)
                {
                    hooks.errors.push(format!(
                        "expected ready house choice {cursor} before tick {tick}"
                    ));
                }
            }
            let pad = self.resolve_pad(session, host_pad, reset_if_closed);
            before_frame(session, pad);
            let frame = session.frame(pad);
            after_frame(tick, &frame);
            let effects = presenter.observe_frame(token, session, frame, battle_assets);
            (Some(pad), effects)
        };
        presenter.recover_failed_battle(session, &mut effects);
        if !effects.routed.is_empty() {
            self.retail_pace.observe(&effects.routed);
        }
        let outcome = StepOutcome {
            tick,
            driver,
            pad,
            hooks,
            effects,
        };
        if contiguous {
            self.tape_stamp = Some(session.state_stamp());
            self.tape.record_step(&outcome);
        }
        outcome
    }

    fn resolve_pad(&mut self, session: &Session, host_pad: Pad, reset_if_closed: bool) -> Pad {
        let window_open = reset_if_closed && session.runtime().dialogue_open();
        let synthetic_speak =
            self.selectors.retail_pace_enabled() && self.retail_pace.press(session.runtime());
        if reset_if_closed && !window_open {
            self.retail_pace.window_closed();
        }
        if synthetic_speak {
            host_pad.with(Button::Speak)
        } else {
            host_pad
        }
    }

    fn run_post_boot_hooks(
        &mut self,
        tick: u64,
        session: &mut Session,
        presenter: &mut PresentationState,
        battle_assets: &impl BattlePictures,
    ) -> HookOutcome {
        let mut hooks = HookOutcome::default();
        let event_frame = self.selectors.event_frame();

        if tick == DEFAULT_EVENT_FRAME && !self.tick30_hooks_ran {
            self.tick30_hooks_ran = true;

            if let Some(formation) = self.selectors.hex_u16(DebugVar::EncounterEntry) {
                let event = session.debug_encounter_entry(formation);
                hooks
                    .effects
                    .push(presenter.observe_events(session, &[event]));
            }

            let vehicle_battle = self.selectors.value(DebugVar::VehicleBattle);
            let formation = self
                .selectors
                .value(DebugVar::Battle)
                .or(vehicle_battle)
                .or_else(|| self.selectors.battle_argument());
            if let Some(formation) = formation {
                match parse_hex_u16(formation) {
                    Some(id) => {
                        hooks.logs.push(format!("debug: starting battle {id:#05x}"));
                        push_debug_battle_theme(session, &mut hooks);
                        if id == 0x88 && vehicle_battle.is_none() {
                            start_oracle_debug_battle(
                                session,
                                presenter,
                                battle_assets,
                                &mut hooks,
                            );
                        } else if id == 0x89 && vehicle_battle.is_none() {
                            start_newly_exact_debug_battle(
                                session,
                                presenter,
                                battle_assets,
                                &mut hooks,
                            );
                        } else {
                            let battle = session.debug_battle(id);
                            let mut effects =
                                presenter.observe_battle_frame(battle_assets, session, battle);
                            // The recovery belongs to this pre-frame stamp.
                            presenter.recover_failed_battle(session, &mut effects);
                            hooks.effects.push(effects);
                        }
                    }
                    None => {
                        hooks
                            .errors
                            .push(format!("debug battle selector {formation} is not hex"));
                    }
                }
            }

            if let Some(spec) = self.selectors.value(DebugVar::BattleWindow) {
                hooks
                    .logs
                    .push(format!("debug: starting battle with window {spec}"));
                push_debug_battle_theme(session, &mut hooks);
                self.start_window_debug_battle(spec, session, presenter, battle_assets, &mut hooks);
            }

            if let Some(camp) = self.selectors.camp_fixture() {
                if session.runtime().scene_active() {
                    hooks.errors.push(
                        "debug camp refused: a map-entry trigger already started a scene; \
                         the fixture state does not match retail at this point"
                            .into(),
                    );
                    return hooks;
                }
                hooks.logs.push("debug: opening camp menu".into());
                session.open_camp_menu();
                if camp.is_telepipe() {
                    apply_telepipe_lead_in(session, camp, &mut hooks);
                }
            }

            if let Some(value) = self.selectors.value(DebugVar::Shop)
                && let Ok(index) = value.parse::<usize>()
            {
                if session.open_shop_counter(index) {
                    hooks
                        .logs
                        .push(format!("debug: opening shop counter {index}"));
                    hooks.shop_opened = Some(index);
                } else {
                    hooks.errors.push(format!(
                        "shop debug selector {index} did not name a live counter"
                    ));
                }
            }

            if event_frame.is_none() {
                hooks
                    .errors
                    .push("PSIV_DEBUG_EVENT_FRAME must be a decimal tick of at least 30".into());
            }
        }

        if event_frame == Some(tick)
            && !self.event_hook_ran
            && let Some(value) = self.selectors.value(DebugVar::Event)
        {
            self.event_hook_ran = true;
            match parse_hex_u16(value) {
                Some(event) => {
                    if session
                        .runtime()
                        .scene_event()
                        .is_some_and(|running| running.0 == event)
                    {
                        hooks
                            .logs
                            .push(format!("debug event {value}: started by its map trigger"));
                        return hooks;
                    }
                    if session.runtime().scene_active() {
                        hooks.errors.push(format!(
                            "debug event {value} refused: a map-entry trigger already started a scene; \
                             the fixture state does not match retail at this point"
                        ));
                        return hooks;
                    }
                    if session.debug_start_event(event) {
                        hooks
                            .effects
                            .push(presenter.start_debug_scene(session, event));
                        hooks
                            .logs
                            .push(format!("debug: starting scene event {event:#06x}"));
                    } else {
                        hooks
                            .errors
                            .push(format!("debug event {value} has no transcribed scene"));
                    }
                }
                None => {
                    hooks
                        .errors
                        .push(format!("debug event {value} is not a hexadecimal event id"));
                }
            }
        }

        hooks
    }

    fn start_window_debug_battle(
        &self,
        spec: &str,
        session: &mut Session,
        presenter: &mut PresentationState,
        battle_assets: &impl BattlePictures,
        hooks: &mut HookOutcome,
    ) {
        let formation = self.selectors.battle_formation();
        let map = self.selectors.battle_map();
        let phase = self.selectors.battle_phase();
        let frame = session.debug_battle_window(formation, spec);
        if let Some(fault) = &frame.fault {
            hooks.errors.push(fault.clone());
        }
        if frame.view.is_none() {
            return;
        }
        let setup = session
            .battle_files()
            .ok_or_else(|| "battle window fixture needs battle files and a runtime".to_owned())
            .and_then(|files| {
                BattleSetup::window_fixture(files, session.runtime(), formation, map, phase)
            });
        finish_session_fixture(
            presenter,
            session,
            battle_assets,
            setup,
            frame,
            "tape-07 battle with a command window open",
            hooks,
        );
    }
}

fn push_debug_battle_theme(session: &Session, hooks: &mut HookOutcome) {
    let music = psiv_runtime::encounter_music(session.runtime().vehicle_active());
    hooks
        .logs
        .push(format!("debug: battle theme dispatch: {music:#04x}"));
    hooks.audio.push(HostAudio::Play(music));
}

fn start_oracle_debug_battle(
    session: &Session,
    presenter: &mut PresentationState,
    battle_assets: &impl BattlePictures,
    hooks: &mut HookOutcome,
) {
    let (setup, view) = command_idle_fixture(Some(session.runtime()));
    finish_battle_fixture(
        presenter.begin_battle_fixture(battle_assets, Some(session), &setup, view),
        "oracle tape-07 command idle receipt",
        hooks,
    );
}

fn start_newly_exact_debug_battle(
    session: &mut Session,
    presenter: &mut PresentationState,
    battle_assets: &impl BattlePictures,
    hooks: &mut HookOutcome,
) {
    const FORMATION: u16 = 0x00F7;
    let setup = {
        let Some(files) = session.battle_files() else {
            hooks
                .errors
                .push("newly-exact debug battle needs battle files".into());
            return;
        };
        let runtime = session.runtime();
        let mut setup =
            match BattleSetup::from_start(files, runtime, BattleStart::Encounter(FORMATION)) {
                Ok(setup) => setup,
                Err(error) => {
                    hooks.errors.push(format!("battle: {error}"));
                    return;
                }
            };
        setup.map_id = 0x17;
        setup.background = runtime.battle_background_on(Some(0), 0x17);
        setup
    };
    let enemy_specs: Vec<_> = setup
        .enemies
        .iter()
        .map(|enemy| (enemy.fighter_id, enemy.enemy_id))
        .collect();
    let timeline = BattleTimeline::debug_newly_exact_probe(&enemy_specs);
    if timeline.animations.is_empty() {
        hooks.errors.push(format!(
            "formation {FORMATION:#05x} has no newly-exact debug member"
        ));
        return;
    }
    let frame = session.debug_battle_probe(FORMATION, timeline);
    if let Some(fault) = &frame.fault {
        hooks.errors.push(fault.clone());
    }
    if frame.view.is_none() {
        return;
    }
    finish_session_fixture(
        presenter,
        session,
        battle_assets,
        Ok(setup),
        frame,
        "formation 0x0f7 newly-exact Worker Pod attack probe",
        hooks,
    );
}

// These two selectors have already installed a session battle. If either
// the setup or the stage fails, release it before choosing the input driver.
// The separate static fixture never takes ownership of a session battle.
fn finish_session_fixture(
    presenter: &mut PresentationState,
    session: &mut Session,
    battle_assets: &impl BattlePictures,
    setup: Result<BattleSetup, String>,
    frame: psiv_runtime::BattleFrame,
    label: &'static str,
    hooks: &mut HookOutcome,
) {
    let result = setup.and_then(|setup| {
        presenter.begin_session_battle_fixture(battle_assets, session, &setup, frame)
    });
    if result.is_err() {
        session.abort_battle();
    }
    finish_battle_fixture(result, label, hooks);
}

fn finish_battle_fixture(
    result: Result<HostEffects, String>,
    label: &'static str,
    hooks: &mut HookOutcome,
) {
    match result {
        Ok(effects) => {
            hooks.battle_fixture = Some(BattleFixtureOutcome::Entered {
                label,
                camera_target: effects.camera_target,
            });
        }
        Err(error) => {
            hooks.battle_fixture = Some(BattleFixtureOutcome::Failed { error });
        }
    }
}

/// Tape 36's path from the camp root to the TELEPIPE town list (ITEM, the
/// TELEPIPE, USE): the session's own pad path pressed inside tick 30 without
/// advancing [`PresentationState::tick`].
fn apply_telepipe_lead_in(session: &mut Session, camp: CampFixture, hooks: &mut HookOutcome) {
    let mode = if camp.acknowledges_telepipe_message() {
        TelepipeMode::Close
    } else if camp.opens_telepipe_message() {
        TelepipeMode::Message
    } else {
        TelepipeMode::Towns
    };
    if let Err(message) = session.debug_open_telepipe(mode) {
        hooks.errors.push(format!("debug: {message}"));
        return;
    }
    hooks.logs.push("debug: TELEPIPE town list open".into());
    if mode != TelepipeMode::Towns {
        hooks.logs.push("debug: teleport message open".into());
    }
    if mode == TelepipeMode::Close {
        hooks
            .logs
            .push("debug: teleport message acknowledged".into());
    }
}
