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
use psiv_runtime::{BattleFrame, BattleLoadView, BattleStart, GameOverFrame, Runtime, Session};

use super::{Source, Stage};
use crate::battle::setup::BattleSetup;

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
    pub(super) in_title: bool,
    pub(super) game_over_active: bool,
    pub(super) defeated: bool,
}

impl From<&Session> for SessionSnapshot {
    fn from(session: &Session) -> Self {
        Self {
            load: session.runtime().battle_load_view(),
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
        if self.view().is_some() {
            return BattleDriver::Fixture;
        }
        BattleDriver::Field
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
        let runtime = session.runtime();
        let files = session.battle_files();
        self.observe_snapshot(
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
        )
    }

    /// Observe a standalone [`BattleFrame`] against `session` (for direct
    /// starts such as `Session::debug_battle` or battle-loop frames).
    pub fn observe_battle_frame(
        &mut self,
        assets: &impl Source,
        session: &Session,
        battle: BattleFrame,
    ) -> BattleStep {
        let runtime = session.runtime();
        let files = session.battle_files();
        self.observe_battle_with(assets, runtime.game_over(), battle, |start| {
            let files = files.ok_or_else(|| missing_pack_error(start))?;
            BattleSetup::from_start(files, runtime, start)
        })
    }

    /// Observe one [`BattleLoadView`] against `session`.
    pub fn observe_load(
        &mut self,
        assets: &impl Source,
        session: &Session,
        view: BattleLoadView,
    ) -> BattleStep {
        let runtime = session.runtime();
        let files = session.battle_files();
        self.observe_load_with(assets, view, || {
            let files =
                files.ok_or_else(|| "battle load started with no battle pack".to_owned())?;
            BattleSetup::from_load(files, runtime, view)
        })
    }

    /// Advance a sessionless static battle fixture (such as the command-idle
    /// receipt) by one enemy-overlay tick without mutating any runtime.
    pub fn advance_fixture(&mut self, assets: &impl Source) -> BattleStep {
        let mut step = BattleStep::default();
        if self.holding_game_over() || self.loading() {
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
            Ok(_) => step.updated = true,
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
        if self.loading() || (self.holding_game_over() && !snapshot.game_over_active) {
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

        let Some(view) = battle.view.as_ref() else {
            if battle.started.is_none() && self.loading() {
                self.reset();
                step.closed = true;
            }
            return step;
        };

        if view.close_ready && !runtime_game_over {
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
