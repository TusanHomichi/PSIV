//! Ordered single-consumption observation of `Session::frame` ticks.

use psiv_runtime::{
    Activity, BattleFrame, BattleView, Frame, FrameMode, Pad, RuntimeEvent, Session, TitleEntry,
};

use crate::battle::art::Pictures as BattlePictures;
use crate::battle::setup::BattleSetup;
use crate::battle::stage::BattleStep;

use super::state::{
    CameraTarget, HostAudio, HostEffects, ObservedSnapshot, PresentationState, TickToken,
};

impl PresentationState {
    pub(crate) fn accepts_session(&mut self, session: &Session) -> bool {
        let stamp = session.state_stamp();
        if self
            .stage
            .owner()
            .is_some_and(|owner| !owner.same_session(stamp))
        {
            return false;
        }
        match self.owner {
            Some(owner) => owner.same_frame(stamp),
            None if stamp.before_first_frame() => {
                self.owner = Some(stamp);
                true
            }
            None => false,
        }
    }

    pub(crate) fn reject_observation(&mut self, session: &Session, mode: FrameMode) -> HostEffects {
        self.last_observed = None;
        let mut effects = HostEffects::new(
            mode,
            self.letterbox,
            self.logical_camera_target(session, mode, false),
        );
        effects.errors.push(
            "presentation frame does not match the session or its observed frame history".into(),
        );
        effects
    }

    /// Advances all per-tick presentation clocks once at the start of an
    /// unpaused step, before debug hooks or `Session::frame`.
    ///
    /// Must not be called while the shell is paused or a blocking title modal
    /// is open. Returns a linear [`TickToken`] that must be passed by value to
    /// [`Self::observe_frame`], [`Self::observe_synthetic_frame`] or
    /// [`Self::advance_battle_fixture`].
    pub fn begin_tick(&mut self, activity: Option<Activity>) -> TickToken {
        self.last_observed = None;
        self.animation.begin_tick(&mut self.visuals, activity);
        let red_flash_ticked = self.red_flash.tick();
        let text_plane_ticked = self.text_plane.tick();
        let tick = self.animation.tick();
        self.pending_tick = Some(tick);
        TickToken {
            presenter_id: self.presenter_id,
            tick,
            red_flash_ticked,
            text_plane_ticked,
        }
    }

    fn consume_token(&mut self, token: TickToken) -> (bool, bool) {
        assert_eq!(
            token.presenter_id, self.presenter_id,
            "TickToken must belong to this PresentationState"
        );
        assert_eq!(
            self.pending_tick.take(),
            Some(token.tick),
            "TickToken must match the active PresentationState::begin_tick"
        );
        assert_eq!(
            token.tick,
            self.animation.tick(),
            "TickToken must match this PresentationState's current tick"
        );
        (token.red_flash_ticked, token.text_plane_ticked)
    }

    /// Headless convenience step: ticks presentation clocks, runs one
    /// [`Session::frame`], and observes the returned [`Frame`] exactly once.
    pub fn step(
        &mut self,
        session: &mut Session,
        pad: Pad,
        battle_assets: &impl BattlePictures,
    ) -> HostEffects {
        let mut effects = self.step_before_recovery(session, pad, battle_assets);
        self.recover_failed_battle(session, &mut effects);
        effects
    }

    /// Advance and observe one input, leaving a failed battle start available
    /// for inspection. A host that continues normal play should use
    /// [`Self::step`] or call [`Self::recover_failed_battle`] before advancing.
    #[must_use]
    pub fn step_before_recovery(
        &mut self,
        session: &mut Session,
        pad: Pad,
        battle_assets: &impl BattlePictures,
    ) -> HostEffects {
        if !self.accepts_session(session) {
            return self.reject_observation(session, FrameMode::Field);
        }
        let token = self.begin_tick(Some(session.activity()));
        let frame = session.frame(pad);
        self.observe_frame(token, session, frame, battle_assets)
    }

    fn bind_failed_battle(&self, session: &Session, effects: &mut HostEffects) {
        if effects.battle.abort_battle {
            effects.failed_battle = Some((self.presenter_id, self.tick(), session.state_stamp()));
        }
    }

    /// Abort a battle whose stage could not be presented, then sample the
    /// recovered field once. Only the matching observation can advance its
    /// session stamp. Standalone debug hooks have no frame to certify.
    pub fn recover_failed_battle(&mut self, session: &mut Session, effects: &mut HostEffects) {
        if effects.failed_battle != Some((self.presenter_id, self.tick(), session.state_stamp())) {
            return;
        }
        effects.failed_battle = None;
        let observed = self
            .observed_snapshot(session)
            .is_some_and(|snap| snap.battle_step.abort_battle);
        session.abort_battle();
        if !effects.field_sampled
            && !effects.title_restored
            && !self.stage.active()
            && !session.game_over_active()
        {
            self.animation.sample_with_scene(
                session,
                effects.field_input,
                &mut self.visuals,
                &self.temporary_sheets,
            );
            effects.field_sampled = true;
        }
        if observed && let Some(last) = self.last_observed.as_mut() {
            last.session_stamp = session.state_stamp();
            last.field_sampled = effects.field_sampled;
        }
    }

    /// Consumes one [`TickToken`] and one [`Frame`] by value in exact cartridge
    /// order, updating field animation, scene visuals, cutscene planes, red
    /// flash, text plane, CRAM, letterbox and battle stage in one place.
    pub fn observe_frame(
        &mut self,
        token: TickToken,
        session: &Session,
        frame: Frame,
        battle_assets: &impl BattlePictures,
    ) -> HostEffects {
        let clocks = self.consume_token(token);
        let stamp = session.state_stamp();
        if frame.session_stamp() != Some(stamp)
            || !stamp.can_observe_after(self.owner)
            || self
                .stage
                .owner()
                .is_some_and(|owner| !owner.same_session(stamp))
        {
            return self.reject_observation(session, frame.mode);
        }
        self.owner = Some(stamp);
        let effects = self.apply_frame(clocks, session, frame, battle_assets);
        if let Some(snapshot) = &mut self.last_observed {
            snapshot.emitted_frame = true;
        }
        effects
    }

    /// Run a hand-authored presentation tick without advancing the simulation.
    /// This can only extend an already observed output or the initial state.
    /// A fixture cannot replace an emitted frame, even a frame with no events.
    pub fn observe_synthetic_frame(
        &mut self,
        token: TickToken,
        session: &Session,
        frame: Frame,
        battle_assets: &impl BattlePictures,
    ) -> HostEffects {
        let clocks = self.consume_token(token);
        if frame.session_stamp().is_some() || !self.accepts_session(session) {
            return self.reject_observation(session, frame.mode);
        }
        self.apply_frame(clocks, session, frame, battle_assets)
    }

    fn apply_frame(
        &mut self,
        (red_flash_ticked, text_plane_ticked): (bool, bool),
        session: &Session,
        mut frame: Frame,
        battle_assets: &impl BattlePictures,
    ) -> HostEffects {
        let battle_was_active = self.stage.active();
        let was_holding_game_over = self.stage.holding_game_over();
        let was_battle_session =
            self.stage.active() && !self.stage.loading() && !self.stage.holding_game_over();
        let is_battle_loop_frame = frame.mode == FrameMode::Battle
            && was_battle_session
            && frame
                .battle
                .as_ref()
                .is_none_or(|battle| battle.started.is_none());

        let mut effects = HostEffects::new(
            frame.mode,
            self.letterbox,
            self.logical_camera_target(session, frame.mode, false),
        );
        effects.field_input = frame.field_input;
        effects.notice = frame.notice.take();
        effects.camp_save_error = frame.camp_save_error.take();
        effects.camp_save_written = frame.camp_save_written;

        match frame.mode {
            FrameMode::Title => {
                self.observe_title_frame(session, frame.title, &mut effects);
            }
            FrameMode::GameOver => {
                self.observe_game_over_frame(
                    session,
                    frame.game_over,
                    frame.title,
                    was_holding_game_over,
                    battle_assets,
                    &mut effects,
                );
            }
            FrameMode::Battle if is_battle_loop_frame => {
                self.observe_battle_loop_frame(
                    session,
                    frame,
                    battle_was_active,
                    was_holding_game_over,
                    battle_assets,
                    &mut effects,
                );
            }
            FrameMode::Field
            | FrameMode::Battle
            | FrameMode::Shop
            | FrameMode::Camp
            | FrameMode::Destination
            | FrameMode::WorldMap => {
                self.observe_field_or_menu_frame(
                    session,
                    frame,
                    battle_was_active,
                    was_holding_game_over,
                    battle_assets,
                    &mut effects,
                );
            }
        }

        self.bind_failed_battle(session, &mut effects);
        effects.cutscene_changed |= red_flash_ticked;
        effects.text_changed |= text_plane_ticked;
        effects.letterbox = self.letterbox;
        effects.camera_target =
            self.logical_camera_target(session, effects.mode, effects.title_restored);
        effects
    }

    fn observe_title_frame(
        &mut self,
        session: &Session,
        title: Option<psiv_runtime::TitleFrame>,
        effects: &mut HostEffects,
    ) {
        let mut field_sampled = false;
        if let Some(title_frame) = title {
            if let Some(sound) = title_frame.sound_request {
                effects.audio.push(HostAudio::TitleSound(sound));
            }
            if let Some(entry) = title_frame.entered {
                self.apply_title_entry(session, entry, effects);
                field_sampled = true;
            }
            effects.title = Some(title_frame);
        }
        self.sync_cram(session, effects);
        self.last_observed = Some(ObservedSnapshot::capture(
            session,
            self.animation.tick(),
            FrameMode::Title,
            field_sampled,
            BattleStep::default(),
            None,
            false,
        ));
    }

    fn apply_title_entry(
        &mut self,
        session: &Session,
        entry: TitleEntry,
        effects: &mut HostEffects,
    ) {
        self.visuals.reload_field_objects();
        self.reset_scene_state();
        self.animation
            .enter_field_with_scene(session, &mut self.visuals, &self.temporary_sheets);
        self.letterbox = matches!(
            entry,
            TitleEntry::Started {
                event_started: true
            }
        );
        self.sync_cram(session, effects);
        self.sync_flight_caption(session, effects);
        if matches!(
            entry,
            TitleEntry::StartedDirectly | TitleEntry::Continued { .. }
        ) {
            effects.request_map_music(session.runtime());
        }
        effects.title_entered = Some(entry);
        effects.field_map_prepared = true;
        effects.field_sampled = true;
        effects.cutscene_changed = true;
        effects.text_changed = true;
        effects.transition_changed = true;
    }

    fn observe_game_over_frame(
        &mut self,
        session: &Session,
        game_over: Option<psiv_runtime::GameOverFrame>,
        title: Option<psiv_runtime::TitleFrame>,
        was_holding_game_over: bool,
        battle_assets: &impl BattlePictures,
        effects: &mut HostEffects,
    ) {
        let mut battle_step = BattleStep::default();
        if let Some(fade) = game_over {
            let prev = self.animation.display.transition();
            self.animation.display.game_over(&fade);
            if self.animation.display.transition() != prev {
                effects.transition_changed = true;
            }
            battle_step = self
                .stage
                .observe_session(battle_assets, session, None, Some(fade));
            push_battle_sounds(&battle_step, effects);
            effects.battle = battle_step.clone();
            if fade.title_restored {
                self.take_down_for_title_inner(effects);
                effects.audio.push(HostAudio::Play(0xFB));
                effects
                    .logs
                    .push("game over: title restored; saved slots unchanged".into());
            }
        }
        if let Some(title_frame) = title {
            if let Some(sound) = title_frame.sound_request {
                effects.audio.push(HostAudio::TitleSound(sound));
            }
            if let Some(entry) = title_frame.entered {
                self.apply_title_entry(session, entry, effects);
            }
            effects.title = Some(title_frame);
        }
        self.sync_cram(session, effects);
        if effects.title_restored {
            if session.title().is_some() {
                self.last_observed = Some(ObservedSnapshot::capture(
                    session,
                    self.animation.tick(),
                    FrameMode::Title,
                    false,
                    BattleStep::default(),
                    None,
                    false,
                ));
            }
        } else {
            self.last_observed = Some(ObservedSnapshot::capture(
                session,
                self.animation.tick(),
                FrameMode::GameOver,
                effects.field_sampled,
                battle_step,
                game_over,
                was_holding_game_over,
            ));
        }
    }

    fn observe_battle_loop_frame(
        &mut self,
        session: &Session,
        frame: Frame,
        battle_was_active: bool,
        was_holding_game_over: bool,
        battle_assets: &impl BattlePictures,
        effects: &mut HostEffects,
    ) {
        let game_over = frame.game_over;
        let battle_step =
            self.stage
                .observe_session(battle_assets, session, frame.battle, game_over);
        push_battle_sounds(&battle_step, effects);
        effects.battle = battle_step.clone();

        if battle_step.closed {
            self.letterbox = false;
            self.apply_routed(session, &frame.routed, effects);
            self.apply_events(session, &frame.events, effects);
        }
        if let Some(fade) = game_over {
            let prev = self.animation.display.transition();
            self.animation.display.game_over(&fade);
            if self.animation.display.transition() != prev {
                effects.transition_changed = true;
            }
            if fade.title_restored {
                self.take_down_for_title_inner(effects);
                effects.audio.push(HostAudio::Play(0xFB));
                effects
                    .logs
                    .push("game over: title restored; saved slots unchanged".into());
            }
        }
        self.sync_cram(session, effects);
        self.sync_flight_caption(session, effects);

        if battle_step.closed
            && !self.stage.active()
            && !session.game_over_active()
            && !effects.title_restored
        {
            self.animation.sample_with_scene(
                session,
                None,
                &mut self.visuals,
                &self.temporary_sheets,
            );
            effects.field_sampled = true;
        }
        if battle_was_active
            && !self.stage.active()
            && !session.runtime().game_over()
            && !effects.title_restored
        {
            effects.audio.push(self.post_battle_music(Some(session)));
        }
        if effects.title_restored {
            if session.title().is_some() {
                self.last_observed = Some(ObservedSnapshot::capture(
                    session,
                    self.animation.tick(),
                    FrameMode::Title,
                    false,
                    BattleStep::default(),
                    None,
                    false,
                ));
            }
        } else {
            self.last_observed = Some(ObservedSnapshot::capture(
                session,
                self.animation.tick(),
                frame.mode,
                effects.field_sampled,
                battle_step,
                game_over,
                was_holding_game_over,
            ));
        }
    }

    fn observe_field_or_menu_frame(
        &mut self,
        session: &Session,
        frame: Frame,
        battle_was_active: bool,
        was_holding_game_over: bool,
        battle_assets: &impl BattlePictures,
        effects: &mut HostEffects,
    ) {
        let is_menu_mode = matches!(
            frame.mode,
            FrameMode::Shop | FrameMode::Camp | FrameMode::Destination | FrameMode::WorldMap
        );
        self.apply_events(session, &frame.menu_events, effects);
        self.apply_dialogue_signals(session, frame.signals, effects);

        if let Some(sound) = frame.sound {
            effects.audio.push(if is_menu_mode {
                HostAudio::CampSfx(sound)
            } else {
                HostAudio::UiSfx(sound)
            });
        }

        if let Some(start) = frame.scene_started {
            if start.started {
                effects.logs.push(format!(
                    "dialogue event {:#x} starts its scene",
                    start.event
                ));
                self.letterbox = true;
                let live = session.runtime().cram().live;
                let prev = self.animation.display.transition();
                self.animation.display.scene_start(start.event, live);
                if self.animation.display.transition() != prev {
                    effects.transition_changed = true;
                }
            } else {
                effects.errors.push(format!(
                    "dialogue fired event {:#x} with no transcribed scene",
                    start.event
                ));
            }
        }

        self.apply_routed(session, &frame.routed, effects);
        self.apply_events(session, &frame.events, effects);

        if !is_menu_mode {
            let prev = self.animation.display.transition();
            let _ = self.animation.display.battle_entry(session.runtime());
            if self.animation.display.transition() != prev {
                effects.transition_changed = true;
            }
        }

        self.sync_flight_caption(session, effects);

        let game_over = frame.game_over;
        // The first input after an external abort may already open a menu.
        // Reconcile the dismissed stage before sampling its field backdrop.
        let battle_step =
            self.stage
                .observe_session(battle_assets, session, frame.battle, game_over);
        push_battle_sounds(&battle_step, effects);
        if battle_step.closed {
            self.letterbox = false;
        }
        effects.battle = battle_step.clone();

        if let Some(fade) = game_over {
            let prev = self.animation.display.transition();
            self.animation.display.game_over(&fade);
            if self.animation.display.transition() != prev {
                effects.transition_changed = true;
            }
        }

        self.apply_dialogue_signals(session, frame.window_signals, effects);
        self.sync_cram(session, effects);

        // Single per-tick field sample: closing a battle load inside field mode
        // falls through here once with `frame.field_input` (no double sample).
        if !self.stage.active()
            && !battle_step.abort_battle
            && !session.game_over_active()
            && game_over.is_none()
        {
            let sample_input = if is_menu_mode {
                None
            } else {
                frame.field_input
            };
            self.animation.sample_with_scene(
                session,
                sample_input,
                &mut self.visuals,
                &self.temporary_sheets,
            );
            effects.field_sampled = true;
        }

        if battle_was_active && !self.stage.active() && !session.runtime().game_over() {
            effects.audio.push(self.post_battle_music(Some(session)));
        }

        self.last_observed = Some(ObservedSnapshot::capture(
            session,
            self.animation.tick(),
            frame.mode,
            effects.field_sampled,
            battle_step,
            game_over,
            was_holding_game_over,
        ));
    }

    /// Advances a sessionless static battle fixture by one enemy-overlay tick.
    ///
    /// When `session` is supplied and the fixture updated cleanly, binds the
    /// resulting fixture tick and stage to `session` for repeatable software
    /// composition ([`crate::software::Renderer::compose_frame`]).
    pub fn advance_battle_fixture(
        &mut self,
        token: TickToken,
        session: Option<&Session>,
        battle_assets: &impl BattlePictures,
    ) -> HostEffects {
        let (red_flash_ticked, text_plane_ticked) = self.consume_token(token);
        if let Some(session) = session
            && !self.accepts_session(session)
        {
            return self.reject_observation(session, FrameMode::Battle);
        }
        let battle_was_active = self.stage.active();
        let step = self.stage.advance_fixture(battle_assets);
        let mut effects = HostEffects::new(
            FrameMode::Battle,
            self.letterbox,
            if self.stage.active() {
                CameraTarget::BattleOrigin
            } else {
                CameraTarget::Field(0, 0)
            },
        );
        push_battle_sounds(&step, &mut effects);
        if step.closed {
            self.letterbox = false;
            effects.letterbox = false;
            if battle_was_active {
                effects.audio.push(self.post_battle_music(session));
            }
        }
        effects.cutscene_changed |= red_flash_ticked;
        effects.text_changed |= text_plane_ticked;
        effects.battle = step.clone();
        if let (Some(session), true, Some(fixture_id)) = (
            session,
            step.updated && step.error.is_none() && !step.closed,
            self.stage.static_fixture_identity(),
        ) {
            self.last_observed = Some(
                ObservedSnapshot::capture(
                    session,
                    self.animation.tick(),
                    FrameMode::Battle,
                    false,
                    step,
                    None,
                    false,
                )
                .with_static_fixture(fixture_id),
            );
        }
        effects
    }

    /// Applies standalone runtime events produced by a debug hook (e.g.
    /// `Session::debug_encounter_entry`) through the same ordered event rules.
    /// Non-empty events or CRAM changes clear `last_observed` until the next
    /// observed frame tick.
    pub fn observe_events(&mut self, session: &Session, events: &[RuntimeEvent]) -> HostEffects {
        if !self.accepts_session(session) {
            return self.reject_observation(session, FrameMode::Field);
        }
        let mut effects = HostEffects::new(
            FrameMode::Field,
            self.letterbox,
            self.logical_camera_target(session, FrameMode::Field, false),
        );
        self.apply_events(session, events, &mut effects);
        self.sync_cram(session, &mut effects);
        if !events.is_empty() || effects.cram_changed {
            self.last_observed = None;
        }
        effects.letterbox = self.letterbox;
        effects.camera_target = self.logical_camera_target(session, FrameMode::Field, false);
        effects
    }

    /// Observes a standalone [`BattleFrame`] produced by `Session::debug_battle`.
    /// Clears `last_observed` until the next observed frame tick.
    pub fn observe_battle_frame(
        &mut self,
        battle_assets: &impl BattlePictures,
        session: &Session,
        battle: BattleFrame,
    ) -> HostEffects {
        if !self.accepts_session(session) {
            return self.reject_observation(session, FrameMode::Battle);
        }
        self.last_observed = None;
        let battle_was_active = self.stage.active();
        let step = self
            .stage
            .observe_battle_frame(battle_assets, session, battle);
        let mode = if self.stage.active() {
            FrameMode::Battle
        } else {
            FrameMode::Field
        };
        let mut effects = HostEffects::new(
            mode,
            self.letterbox,
            self.logical_camera_target(session, mode, false),
        );
        push_battle_sounds(&step, &mut effects);
        if step.closed {
            self.letterbox = false;
            if !self.stage.active() && !session.game_over_active() {
                self.animation.sample_with_scene(
                    session,
                    None,
                    &mut self.visuals,
                    &self.temporary_sheets,
                );
                effects.field_sampled = true;
            }
            if battle_was_active && !session.runtime().game_over() {
                effects.audio.push(self.post_battle_music(Some(session)));
            }
        }
        effects.battle = step;
        self.bind_failed_battle(session, &mut effects);
        effects.letterbox = self.letterbox;
        effects.camera_target = self.logical_camera_target(session, mode, false);
        effects
    }

    /// Installs a sessionless static battle fixture (`PSIV_DEBUG_BATTLE=0x88`)
    /// onto the owned [`Stage`](crate::battle::stage::Stage). When `session` is supplied, binds the initial
    /// fixture tick (`0`) and stage to `session` for repeatable composition.
    ///
    /// # Errors
    ///
    /// Returns the stage setup or observation error when fixture art fails.
    pub fn begin_battle_fixture(
        &mut self,
        battle_assets: &impl BattlePictures,
        session: Option<&Session>,
        setup: &BattleSetup,
        view: BattleView,
    ) -> Result<HostEffects, String> {
        self.last_observed = None;
        if let Some(session) = session
            && !self.accepts_session(session)
        {
            return Err("static battle fixture belongs to a different session".into());
        }
        let step = self
            .stage
            .begin_static_fixture(battle_assets, setup, view)?;
        let mut effects = HostEffects::new(
            FrameMode::Battle,
            self.letterbox,
            CameraTarget::BattleOrigin,
        );
        push_battle_sounds(&step, &mut effects);
        effects.battle = step.clone();
        if let (Some(session), Some(fixture_id)) = (session, self.stage.static_fixture_identity()) {
            self.last_observed = Some(
                ObservedSnapshot::capture(
                    session,
                    self.animation.tick(),
                    FrameMode::Battle,
                    false,
                    step,
                    None,
                    false,
                )
                .with_static_fixture(fixture_id),
            );
        }
        Ok(effects)
    }

    /// Installs a live session-backed battle fixture (`PSIV_DEBUG_BATTLE_WINDOW`,
    /// `PSIV_DEBUG_BATTLE=0x89`) with an explicit fixture [`BattleSetup`]
    /// override and binds it to `session`'s active battle identity so
    /// subsequent [`Self::observe_frame`] ticks and
    /// [`crate::software::Renderer::compose_frame`] stay bound to the same
    /// observation.
    ///
    /// # Errors
    ///
    /// Returns an error when `start_frame` is faulted or disagrees with
    /// `session`, or when fixture stage setup or observation fails.
    pub fn begin_session_battle_fixture(
        &mut self,
        battle_assets: &impl BattlePictures,
        session: &Session,
        setup: &BattleSetup,
        start_frame: BattleFrame,
    ) -> Result<HostEffects, String> {
        self.last_observed = None;
        if !self.accepts_session(session) {
            return Err("battle fixture belongs to a different session".into());
        }
        let step = self
            .stage
            .begin_session_fixture(battle_assets, session, setup, start_frame)?;
        let mut effects = HostEffects::new(
            FrameMode::Battle,
            self.letterbox,
            CameraTarget::BattleOrigin,
        );
        push_battle_sounds(&step, &mut effects);
        effects.battle = step.clone();
        self.last_observed = Some(ObservedSnapshot::capture(
            session,
            self.animation.tick(),
            FrameMode::Battle,
            false,
            step,
            None,
            false,
        ));
        Ok(effects)
    }

    /// Starts a debug scene event (`PSIV_DEBUG_EVENT`), matching
    /// `Field::debug_hooks_tick`'s reset + scene-start display sequence.
    /// Clears `last_observed` until the next observed frame tick.
    pub fn start_debug_scene(&mut self, session: &Session, event: u16) -> HostEffects {
        if !self.accepts_session(session) {
            return self.reject_observation(session, FrameMode::Field);
        }
        self.last_observed = None;
        self.reset_scene_state();
        self.letterbox = true;
        let live = session.runtime().cram().live;
        let prev = self.animation.display.transition();
        self.animation.display.scene_start(event, live);
        let mut effects = HostEffects::new(
            FrameMode::Field,
            self.letterbox,
            self.logical_camera_target(session, FrameMode::Field, false),
        );
        self.sync_cram(session, &mut effects);
        effects.cutscene_changed = true;
        effects.text_changed = true;
        effects.transition_changed = self.animation.display.transition() != prev;
        effects
    }
}

fn push_battle_sounds(step: &BattleStep, effects: &mut HostEffects) {
    for &id in &step.sounds {
        effects.audio.push(HostAudio::BattleSfx(id));
    }
}
