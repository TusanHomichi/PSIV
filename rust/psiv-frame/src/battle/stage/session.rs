//! Session-driven battle presentation decisions shared by software hosts and
//! the Godot shell.
//!
//! [`Stage`] already owns reusable pack art, loading-to-battle handoff, enemy
//! overlay clocks and pure repeatable draws. This module adds the lifecycle
//! decisions driven by a runtime [`Session`] or snapshot: choosing which loop
//! owns a tick, entering or replacing an entry sweep, cleaning up an abandoned
//! load, handing off or directly starting an encounter, requesting an abort
//! when a start cannot be presented, closing on normal battle end, and holding
//! the final page under a defeat's game-over fade until the title returns.

use psiv_data::BattleFiles;
use psiv_runtime::{
    BattleFrame, BattleIdentity, BattleLoadView, BattleStart, BattleView, GameOverFrame, Runtime,
    Session,
};

use super::{Encounter, EncounterBinding, Source, Stage, StaticFixtureIdentity};
use crate::battle::setup::{BattleSetup, fixture_frame};

/// Only the observation which accepted this step can lend its view to a
/// renderer. The stage and session stay borrowed together until the last draw.
#[derive(Clone, Copy)]
pub(crate) enum ObservedPhase<'a> {
    Loading(BattleLoadView),
    Active(&'a BattleView),
    StaticFixture(&'a BattleView),
    GameOverHold {
        view: &'a BattleView,
        fade_frame: u16,
    },
}

/// A battle, entry load or defeat game-over hold observed together with its
/// [`Session`].
///
/// Borrowing `session` and `stage` together mirrors
/// [`crate::animation::AnimatedField`]: the caller cannot advance `session` or
/// mutate `stage` between observation and
/// [`crate::software::Renderer::render_battle`], while repeated draws remain
/// pure and never step any clock.
#[derive(Clone, Copy)]
pub struct ObservedBattle<'a> {
    session: &'a Session,
    stage: &'a Stage,
    phase: Result<ObservedPhase<'a>, &'static str>,
}

impl<'a> ObservedBattle<'a> {
    #[must_use]
    pub fn session(&self) -> &'a Session {
        self.session
    }

    #[must_use]
    pub fn stage(&self) -> &'a Stage {
        self.stage
    }

    pub(crate) fn phase(&self) -> Result<ObservedPhase<'a>, &'static str> {
        self.phase
    }
}

/// Why battle presentation newly took over the viewport on this step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BattleEntered {
    /// The entry sweep opened the battle stage.
    Loading,
    /// A direct start or replaced entry opened a battle without handing off a
    /// matching loading stage.
    Start(BattleStart),
}

impl BattleEntered {
    /// Human-readable label matching the shell's battle start logs.
    #[must_use]
    pub fn label(self) -> String {
        match self {
            Self::Loading => "loading".into(),
            Self::Start(BattleStart::Encounter(formation)) => format!("formation {formation:#05x}"),
            Self::Start(BattleStart::EventBattle(index)) => format!("boss event {index}"),
        }
    }
}

/// Which loop owns the next presentation tick while a battle stage may be up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BattleDriver {
    /// No battle stage owns the frame: run the ordinary field, menu or title
    /// loop.
    Field,
    /// The entry sweep runs inside field mode while the battle stage is up,
    /// with the enemy overlay clock parked.
    Loading,
    /// The runtime battle loop owns the session frame.
    Session,
    /// A sessionless static battle fixture holds a view whose enemy overlay
    /// clock advances once per tick.
    Fixture,
    /// Defeat ended the battle and the game-over fade owns the session while
    /// the stage keeps its last page underneath.
    GameOverHold,
}

/// Host-facing outcomes produced by observing one session, load, battle or
/// fixture step. GPU uploads, error logging, audio and viewport/field hiding
/// remain with the host.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BattleStep {
    /// Runtime battle fault to log (from [`BattleFrame::fault`]).
    pub fault: Option<String>,
    /// Presentation or asset error to log (setup, missing pack or observe).
    pub error: Option<String>,
    /// Retail sound cues raised by the battle view this frame, in order.
    pub sounds: Vec<u8>,
    /// Set when battle presentation newly took over the viewport. `None` on
    /// repeated load frames and on a load-to-battle handoff.
    pub entered: Option<BattleEntered>,
    /// Set when a battle's start could not be presented and the caller must
    /// call [`Session::abort_battle`] so the fight does not run unseen.
    pub abort_battle: bool,
    /// Set when an active battle presentation closed this frame (normal end,
    /// abandoned load, start failure replacing an active load, or title
    /// restored after defeat). Stays `false` while holding defeat for game
    /// over.
    pub closed: bool,
    /// Set when the stage's drawable loading or battle snapshot changed and
    /// should be drawn/uploaded.
    pub updated: bool,
}

/// State after the session has handled a frame. A defeat can already be
/// recorded while the battle still owns the screen and shows its last page.
#[derive(Default)]
pub(super) struct SessionSnapshot {
    pub(super) load: Option<BattleLoadView>,
    pub(super) battle_active: bool,
    pub(super) in_title: bool,
    pub(super) game_over_active: bool,
    pub(super) defeated: bool,
}

impl From<&Session> for SessionSnapshot {
    fn from(session: &Session) -> Self {
        Self {
            load: session.runtime().battle_load_view(),
            battle_active: session.battle_active(),
            in_title: session.title().is_some(),
            game_over_active: session.game_over_active(),
            defeated: session.runtime().game_over(),
        }
    }
}

fn missing_pack_error(start: BattleStart) -> String {
    let what = match start {
        BattleStart::Encounter(formation) => format!("encounter {formation:#05x}"),
        BattleStart::EventBattle(index) => format!("boss event battle {index}"),
    };
    format!("{what} started with no battle pack")
}

pub(crate) fn expected_battle_background(runtime: &Runtime, start: BattleStart) -> Option<u8> {
    let event_battle = match start {
        BattleStart::Encounter(_) => None,
        BattleStart::EventBattle(index) => Some(index),
    };
    runtime.battle_background(event_battle)
}

fn matches_encounter_setup(
    encounter: &Encounter,
    runtime: &Runtime,
    identity: BattleIdentity,
) -> bool {
    if encounter.vehicle_index != runtime.vehicle_index() {
        return false;
    }
    match encounter.binding {
        EncounterBinding::Runtime => {
            encounter.map_id == runtime.map_id().0
                && encounter.background == expected_battle_background(runtime, identity.start)
        }
        EncounterBinding::SessionFixture {
            sequence,
            map_id,
            background,
        } => {
            sequence == identity.sequence
                && encounter.map_id == map_id
                && encounter.background == background
        }
        EncounterBinding::StaticFixture(_) => false,
    }
}

impl Stage {
    /// Decide which loop owns the next tick given the current presenter state
    /// and optional live [`Session`].
    #[must_use]
    pub fn driver(&self, session: Option<&Session>) -> BattleDriver {
        if !self.active() {
            return BattleDriver::Field;
        }
        if session.is_some_and(Session::game_over_active) || self.holding_game_over() {
            return BattleDriver::GameOverHold;
        }
        if self.loading()
            || session.is_some_and(|session| session.runtime().battle_load_view().is_some())
        {
            return BattleDriver::Loading;
        }
        if session.is_some_and(Session::battle_active) {
            return BattleDriver::Session;
        }
        if self.view().is_some() && self.owner().is_none() {
            return BattleDriver::Fixture;
        }
        BattleDriver::Field
    }

    /// Installs a sessionless static battle fixture (`PSIV_DEBUG_BATTLE=0x88`)
    /// at fixture tick zero without mutating any runtime battle state.
    ///
    /// # Errors
    ///
    /// Returns the stage setup or observation error when fixture art fails.
    pub fn begin_static_fixture(
        &mut self,
        assets: &impl Source,
        setup: &BattleSetup,
        view: BattleView,
    ) -> Result<BattleStep, String> {
        let sounds = view.sounds.clone();
        self.begin(assets, setup)?;
        if let Err(error) = self.observe(assets, fixture_frame(view)) {
            self.reset();
            return Err(error);
        }
        let id = self.next_fixture_id;
        self.next_fixture_id = self.next_fixture_id.wrapping_add(1);
        let encounter = self.encounter.as_mut().expect("prepared encounter");
        encounter.binding = EncounterBinding::StaticFixture(StaticFixtureIdentity { id, ticks: 0 });
        Ok(BattleStep {
            sounds,
            updated: true,
            ..BattleStep::default()
        })
    }

    /// Installs a live session-backed battle fixture (`PSIV_DEBUG_BATTLE_WINDOW`,
    /// `PSIV_DEBUG_BATTLE=0x89`) with an explicit fixture `setup` override and
    /// binds it to `session`'s active [`BattleIdentity`] at battle tick zero.
    ///
    /// Subsequent [`Self::observe_session`] calls continue enforcing full
    /// `BattleIdentity`, view equality, vehicle match and consecutive tick
    /// progression while honoring the fixture-pinned `map_id` and `background`
    /// for this battle sequence only.
    ///
    /// # Errors
    ///
    /// Returns an error when `start_frame` is faulted or disagrees with
    /// `session`, or when stage setup or observation fails.
    pub fn begin_session_fixture(
        &mut self,
        assets: &impl Source,
        session: &Session,
        setup: &BattleSetup,
        start_frame: BattleFrame,
    ) -> Result<BattleStep, String> {
        if let Some(fault) = start_frame.fault {
            return Err(fault);
        }
        let start = start_frame
            .started
            .ok_or("session battle fixture frame has no battle start")?;
        let view = start_frame
            .view
            .ok_or("session battle fixture frame has no battle view")?;
        let identity = session
            .battle_identity()
            .ok_or("session battle fixture requires an active session battle")?;
        if identity.start != start || identity.ticks != 0 {
            return Err(
                "session battle fixture start disagrees with session battle identity".into(),
            );
        }
        if !session.battle_view_matches(&view) {
            return Err("session battle fixture view disagrees with session".into());
        }
        if setup.vehicle_index != session.runtime().vehicle_index() {
            return Err("session battle fixture vehicle disagrees with session".into());
        }
        let sounds = view.sounds.clone();
        self.begin(assets, setup)?;
        if let Err(error) = self.observe(assets, fixture_frame(view)) {
            self.reset();
            return Err(error);
        }
        let encounter = self.encounter.as_mut().expect("prepared encounter");
        encounter.battle_identity = Some(identity);
        encounter.owner = Some(session.state_stamp());
        encounter.binding = EncounterBinding::SessionFixture {
            sequence: identity.sequence,
            map_id: setup.map_id,
            background: setup.background,
        };
        Ok(BattleStep {
            sounds,
            updated: true,
            ..BattleStep::default()
        })
    }

    /// Whether the prepared encounter matches `runtime`'s current map, vehicle
    /// and battle background selection for `start`.
    #[must_use]
    fn matches_runtime_setup(&self, runtime: &Runtime, start: BattleStart) -> bool {
        self.map_id() == Some(runtime.map_id().0)
            && self.vehicle_index() == runtime.vehicle_index()
            && self.background() == Some(expected_battle_background(runtime, start))
    }

    fn reconcile_session_identity(
        &mut self,
        session: &Session,
        prior_identity: Option<BattleIdentity>,
        battle_started: Option<BattleStart>,
        step: &BattleStep,
    ) {
        let Some(encounter) = self.encounter.as_mut() else {
            return;
        };
        if !matches!(encounter.binding, EncounterBinding::StaticFixture(_)) {
            encounter.owner = Some(session.state_stamp());
        }
        if encounter.load.is_some() {
            encounter.battle_identity = None;
            return;
        }
        if encounter.holding_game_over {
            let valid = session.battle_game_over().is_some_and(|(seq, _)| {
                prior_identity.is_some_and(|prev| prev.sequence == seq)
                    || (step.updated && battle_started.is_some())
            });
            encounter.battle_identity = if valid {
                prior_identity.or_else(|| {
                    let (sequence, _) = session.battle_game_over()?;
                    Some(BattleIdentity {
                        start: battle_started?,
                        sequence,
                        ticks: 0,
                        started_main_frame_count: session.main_frame_count(),
                        started_rng_seed: session.runtime().rng_seed(),
                    })
                })
            } else {
                None
            };
            return;
        }
        if step.error.is_some() || step.closed {
            encounter.battle_identity = None;
            return;
        }
        let Some(now) = session.battle_identity() else {
            encounter.battle_identity = None;
            return;
        };
        if !step.updated {
            encounter.battle_identity = prior_identity;
            return;
        }
        let view_matches = encounter
            .view
            .as_ref()
            .is_some_and(|view| session.battle_view_matches(view));
        let setup_matches = matches_encounter_setup(encounter, session.runtime(), now);
        let continuous = match battle_started {
            Some(start) => start == now.start && now.ticks == 0,
            None => prior_identity.is_some_and(|prev| {
                prev.start == now.start
                    && prev.sequence == now.sequence
                    && prev.started_main_frame_count == now.started_main_frame_count
                    && prev.started_rng_seed == now.started_rng_seed
                    && now.ticks == prev.ticks.wrapping_add(1)
            }),
        };
        encounter.battle_identity = (view_matches && setup_matches && continuous).then_some(now);
    }

    fn foreign_encounter(&self, session: &Session) -> Option<BattleStep> {
        self.owner()
            .filter(|owner| !owner.same_session(session.state_stamp()))
            .map(|_| BattleStep {
                error: Some("battle stage belongs to another session".into()),
                ..BattleStep::default()
            })
    }

    /// Observe one completed [`Session::frame`] step, reconciling title
    /// restore, battle frames, entry loads, abandoned loads and game-over
    /// holds. Calling [`Self::draw`] afterwards paints the current frame
    /// without advancing any clock.
    pub fn observe_session(
        &mut self,
        assets: &impl Source,
        session: &Session,
        battle: Option<BattleFrame>,
        game_over: Option<GameOverFrame>,
    ) -> BattleStep {
        if let Some(rejected) = self.foreign_encounter(session) {
            return rejected;
        }
        let runtime = session.runtime();
        let files = session.battle_files();
        let load_view = runtime.battle_load_view();
        let prior_identity = self.battle_identity();
        let battle_started = battle.as_ref().and_then(|frame| frame.started);
        if let Some(start) = battle_started.or_else(|| load_view.map(|load| load.start))
            && self.loading()
            && !self.matches_runtime_setup(runtime, start)
        {
            self.reset();
        }
        let step = self.observe_snapshot(
            assets,
            SessionSnapshot::from(session),
            battle,
            game_over,
            |load| {
                let files =
                    files.ok_or_else(|| "battle load started with no battle pack".to_owned())?;
                BattleSetup::from_load(files, runtime, load)
            },
            |start| {
                let files = files.ok_or_else(|| missing_pack_error(start))?;
                BattleSetup::from_start(files, runtime, start)
            },
        );
        self.reconcile_session_identity(session, prior_identity, battle_started, &step);
        step
    }

    /// Observe one completed [`Session::frame`] step (or direct start frame)
    /// and bind the resulting presenter state to `session` for
    /// [`crate::software::Renderer::render_battle`].
    pub fn observe_battle<'a>(
        &'a mut self,
        assets: &impl Source,
        session: &'a Session,
        battle: Option<BattleFrame>,
        game_over: Option<GameOverFrame>,
    ) -> (BattleStep, ObservedBattle<'a>) {
        let was_holding_game_over = self.holding_game_over();
        let step = self.observe_session(assets, session, battle, game_over);
        let phase = self.observed_phase(session, &step, game_over, was_holding_game_over, None);
        (
            step,
            ObservedBattle {
                session,
                stage: self,
                phase,
            },
        )
    }

    /// Re-validates the already-observed stage against `session` without
    /// mutating `self`, for repeatable clock-free battle rendering from
    /// [`crate::presenter::PresentationState`].
    #[must_use]
    pub(crate) fn observed_battle_snapshot<'a>(
        &'a self,
        session: &'a Session,
        step: &BattleStep,
        game_over: Option<GameOverFrame>,
        was_holding: bool,
        static_fixture: Option<StaticFixtureIdentity>,
    ) -> ObservedBattle<'a> {
        let phase = self.observed_phase(session, step, game_over, was_holding, static_fixture);
        ObservedBattle {
            session,
            stage: self,
            phase,
        }
    }

    /// Validate once, while both the previous state and the observation
    /// that led to this one are available. An old drawable stage alone is
    /// insufficient after a skipped step, a rematch or a rejected update.
    fn observed_phase(
        &self,
        session: &Session,
        step: &BattleStep,
        game_over: Option<GameOverFrame>,
        was_holding: bool,
        static_fixture: Option<StaticFixtureIdentity>,
    ) -> Result<ObservedPhase<'_>, &'static str> {
        if step.error.is_some() || step.closed || !self.drawable() {
            return Err("a closed or undrawable battle stage");
        }
        if self
            .owner()
            .is_some_and(|owner| !owner.same_session(session.state_stamp()))
        {
            return Err("a battle stage belonging to another session");
        }
        let runtime = session.runtime();
        let load = runtime.battle_load_view();
        if let Some(expected) = static_fixture {
            if !step.updated
                || self.loading()
                || self.holding_game_over()
                || session.title().is_some()
                || session.battle_active()
                || session.game_over_active()
                || load.is_some()
                || self.static_fixture_identity() != Some(expected)
            {
                return Err("a static battle fixture out of sync with the observation");
            }
            return self
                .view()
                .map(ObservedPhase::StaticFixture)
                .ok_or("a stage with no accepted battle view");
        }
        if let Some((sequence, fade_frame)) = session.battle_game_over() {
            let matching_fade =
                game_over.is_some_and(|fade| !fade.title_restored && fade.frames == fade_frame);
            let entered = step.updated && fade_frame == 0;
            if !matching_fade
                || !(entered || was_holding)
                || !self.holding_game_over()
                || self.loading()
                || load.is_some()
                || session.battle_active()
            {
                return Err("a stage not observed on the current game-over hold");
            }
            if !self.battle_identity().is_some_and(|id| {
                id.sequence == sequence
                    && self
                        .encounter
                        .as_ref()
                        .is_some_and(|encounter| matches_encounter_setup(encounter, runtime, id))
            }) {
                return Err("a held battle from another encounter");
            }
            return self
                .view()
                .filter(|view| view.close_ready)
                .map(|view| ObservedPhase::GameOverHold { view, fade_frame })
                .ok_or("a held battle view that has not closed");
        }
        if !step.updated || self.holding_game_over() || session.game_over_active() {
            return Err("a battle stage not updated by this observation");
        }
        if let Some(load) = load {
            if session.battle_active()
                || self.loading_view() != Some(load)
                || !self.matches_runtime_setup(runtime, load.start)
            {
                return Err("a loading stage that disagrees with the session");
            }
            return Ok(ObservedPhase::Loading(load));
        }
        // reconcile_session_identity only stamps an updated active view
        // after checking the whole view, setup and consecutive battle tick.
        let identity = session
            .battle_identity()
            .ok_or("no current battle identity")?;
        if self.loading() || self.battle_identity() != Some(identity) {
            return Err("a battle stage out of sync with the session");
        }
        self.view()
            .map(ObservedPhase::Active)
            .ok_or("a stage with no accepted battle view")
    }

    /// Observe a standalone [`BattleFrame`] against `session` (for direct
    /// starts such as `Session::debug_battle` or battle-loop frames).
    pub fn observe_battle_frame(
        &mut self,
        assets: &impl Source,
        session: &Session,
        battle: BattleFrame,
    ) -> BattleStep {
        if let Some(rejected) = self.foreign_encounter(session) {
            return rejected;
        }
        let runtime = session.runtime();
        let files = session.battle_files();
        let prior_identity = self.battle_identity();
        let battle_started = battle.started;
        if let Some(start) = battle_started
            && self.loading()
            && !self.matches_runtime_setup(runtime, start)
        {
            self.reset();
        }
        let step = self.observe_battle_with(assets, runtime.game_over(), battle, |start| {
            let files = files.ok_or_else(|| missing_pack_error(start))?;
            BattleSetup::from_start(files, runtime, start)
        });
        self.reconcile_session_identity(session, prior_identity, battle_started, &step);
        step
    }

    /// Observe one [`BattleLoadView`] against `session`.
    pub fn observe_load(
        &mut self,
        assets: &impl Source,
        session: &Session,
        view: BattleLoadView,
    ) -> BattleStep {
        if let Some(rejected) = self.foreign_encounter(session) {
            return rejected;
        }
        let runtime = session.runtime();
        let files = session.battle_files();
        if self.loading() && !self.matches_runtime_setup(runtime, view.start) {
            self.reset();
        }
        let step = self.observe_load_with(assets, view, || {
            let files =
                files.ok_or_else(|| "battle load started with no battle pack".to_owned())?;
            BattleSetup::from_load(files, runtime, view)
        });
        self.reconcile_session_identity(session, None, None, &step);
        step
    }

    /// Advance a sessionless static battle fixture (such as the command-idle
    /// receipt) by one enemy-overlay tick without mutating any runtime.
    pub fn advance_fixture(&mut self, assets: &impl Source) -> BattleStep {
        let mut step = BattleStep::default();
        if self.holding_game_over() || self.loading() || self.owner().is_some() {
            return step;
        }
        let Some(view) = self.view().cloned() else {
            return step;
        };
        step.sounds = view.sounds.clone();
        let frame = BattleFrame {
            view: Some(view),
            advance_enemy_overlays: true,
            ..BattleFrame::default()
        };
        match self.observe(assets, frame) {
            Ok(_) => {
                if let Some(encounter) = self.encounter.as_mut()
                    && let EncounterBinding::StaticFixture(identity) = &mut encounter.binding
                {
                    identity.ticks = identity.ticks.wrapping_add(1);
                }
                step.updated = true;
            }
            Err(error) => step.error = Some(error),
        }
        step
    }

    pub(super) fn observe_snapshot(
        &mut self,
        assets: &impl Source,
        snapshot: SessionSnapshot,
        battle: Option<BattleFrame>,
        game_over: Option<GameOverFrame>,
        load_setup: impl FnOnce(BattleLoadView) -> Result<BattleSetup, String>,
        start_setup: impl FnOnce(BattleStart) -> Result<BattleSetup, String>,
    ) -> BattleStep {
        if game_over.is_some_and(|fade| fade.title_restored) || snapshot.in_title {
            let mut step = BattleStep::default();
            if self.active() {
                self.reset();
                step.closed = true;
            }
            return step;
        }
        if let Some(battle) = battle {
            return self.observe_battle_with(assets, snapshot.defeated, battle, start_setup);
        }
        if let Some(load) = snapshot.load {
            return self.observe_load_with(assets, load, || load_setup(load));
        }
        let mut step = BattleStep::default();
        // An external session abort has no final BattleFrame. Release its
        // running stage on the next field observation, just like a closed load.
        let abandoned = self.active()
            && !snapshot.battle_active
            && !snapshot.game_over_active
            && !snapshot.defeated
            && self.static_fixture_identity().is_none();
        if self.loading() || (self.holding_game_over() && !snapshot.game_over_active) || abandoned {
            self.reset();
            step.closed = true;
        }
        step
    }

    pub(super) fn observe_load_with(
        &mut self,
        assets: &impl Source,
        view: BattleLoadView,
        setup: impl FnOnce() -> Result<BattleSetup, String>,
    ) -> BattleStep {
        let was_active = self.active();
        let mut step = BattleStep::default();
        match self.enter_load(assets, view, setup) {
            Ok(started) => {
                if started {
                    step.entered = Some(BattleEntered::Loading);
                }
                step.updated = true;
            }
            Err(error) => {
                step.error = Some(error);
                step.closed = was_active;
            }
        }
        step
    }

    pub(super) fn observe_battle_with(
        &mut self,
        assets: &impl Source,
        runtime_game_over: bool,
        battle: BattleFrame,
        setup: impl FnOnce(BattleStart) -> Result<BattleSetup, String>,
    ) -> BattleStep {
        let was_active = self.active();
        let mut step = BattleStep {
            fault: battle.fault.clone(),
            sounds: battle
                .view
                .as_ref()
                .map(|view| view.sounds.clone())
                .unwrap_or_default(),
            ..BattleStep::default()
        };

        if let Some(start) = battle.started {
            match self.start_or_handoff(assets, start, || setup(start)) {
                Ok(fresh) => {
                    if fresh {
                        step.entered = Some(BattleEntered::Start(start));
                    }
                }
                Err(error) => {
                    step.error = Some(error);
                    step.abort_battle = true;
                    step.closed = was_active;
                    return step;
                }
            }
        }

        // A failed start can abandon a load before any battle exists.
        // Once the stage is running, a missing view must pass through
        // observe so the previous accepted image is invalidated.
        if battle.view.is_none() && battle.started.is_none() {
            if self.loading() {
                self.reset();
                step.closed = true;
            }
            if !self.active() {
                return step;
            }
        }

        if battle.view.as_ref().is_some_and(|view| view.close_ready) && !runtime_game_over {
            self.reset();
            step.entered = None;
            step.closed = was_active;
            return step;
        }

        match self.observe(assets, battle) {
            Ok(accepted) => {
                if accepted.close_ready
                    && runtime_game_over
                    && let Some(encounter) = self.encounter.as_mut()
                {
                    encounter.holding_game_over = true;
                }
                step.updated = true;
            }
            Err(error) => {
                step.error = Some(error);
            }
        }
        step
    }

    /// Observe one [`BattleFrame`] against an explicit runtime and optional
    /// [`BattleFiles`] when no [`Session`] wrapper is present.
    pub fn observe_runtime_battle(
        &mut self,
        assets: &impl Source,
        runtime: &Runtime,
        files: Option<&BattleFiles>,
        battle: BattleFrame,
    ) -> BattleStep {
        self.observe_battle_with(assets, runtime.game_over(), battle, |start| {
            let files = files.ok_or_else(|| missing_pack_error(start))?;
            BattleSetup::from_start(files, runtime, start)
        })
    }
}
