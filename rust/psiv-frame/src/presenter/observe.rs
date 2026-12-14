//! Ordered single-consumption observation of `Session::frame` ticks.

use psiv_runtime::{
    Activity, BattleFrame, BattleView, Frame, FrameMode, Pad, RuntimeEvent, Session, TitleEntry,
};

use crate::battle::art::Pictures as BattlePictures;
use crate::battle::setup::{BattleSetup, fixture_frame};
use crate::battle::stage::BattleStep;

use super::state::{
    CameraTarget, HostAudio, HostEffects, ObservedSnapshot, PresentationState, TickToken,
};

impl PresentationState {
    /// Advances all per-tick presentation clocks once at the start of an
    /// unpaused step, before debug hooks or `Session::frame`.
    ///
    /// Must not be called while the shell is paused or a blocking title modal
    /// is open. Returns a linear [`TickToken`] that must be passed by value to
    /// [`Self::observe_frame`] or [`Self::advance_battle_fixture`].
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
        let token = self.begin_tick(Some(session.activity()));
        let frame = session.frame(pad);
        let mut effects = self.observe_frame(token, session, frame, battle_assets);
        if effects.battle.abort_battle {
            session.abort_battle();
            self.sample_after_battle_abort(session, &mut effects);
        }
        effects
    }

    /// Samples field presentation once after the caller runs
    /// `session.abort_battle()` in response to `effects.battle.abort_battle`.
    pub fn sample_after_battle_abort(&mut self, session: &Session, effects: &mut HostEffects) {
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
            if let Some(last) = self.last_observed.as_mut() {
                last.field_sampled = true;
            }
        }
    }

    /// Consumes one [`TickToken`] and one [`Frame`] by value in exact cartridge
    /// order, updating field animation, scene visuals, cutscene planes, red
    /// flash, text plane, CRAM, letterbox and battle stage in one place.
    pub fn observe_frame(
        &mut self,
        token: TickToken,
        session: &Session,
        mut frame: Frame,
        battle_assets: &impl BattlePictures,
    ) -> HostEffects {
        let (red_flash_ticked, text_plane_ticked) = self.consume_token(token);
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
        self.last_observed = Some(ObservedSnapshot {
            main_frame_count: session.main_frame_count(),
            tick: self.animation.tick(),
            mode: FrameMode::Title,
            field_sampled,
            battle_step: BattleStep::default(),
            game_over: None,
            was_holding_game_over: false,
        });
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
        if !effects.title_restored {
            self.last_observed = Some(ObservedSnapshot {
                main_frame_count: session.main_frame_count(),
                tick: self.animation.tick(),
                mode: FrameMode::GameOver,
                field_sampled: effects.field_sampled,
                battle_step,
                game_over,
                was_holding_game_over,
            });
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
            effects.audio.push(HostAudio::RestorePostBattleMusic);
        }
        if !effects.title_restored {
            self.last_observed = Some(ObservedSnapshot {
                main_frame_count: session.main_frame_count(),
                tick: self.animation.tick(),
                mode: frame.mode,
                field_sampled: effects.field_sampled,
                battle_step,
                game_over,
                was_holding_game_over,
            });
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
        let battle_step = if !is_menu_mode {
            let step = self
                .stage
                .observe_session(battle_assets, session, frame.battle, game_over);
            push_battle_sounds(&step, effects);
            if step.closed {
                self.letterbox = false;
            }
            effects.battle = step.clone();
            step
        } else {
            BattleStep::default()
        };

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
            effects.audio.push(HostAudio::RestorePostBattleMusic);
        }

        self.last_observed = Some(ObservedSnapshot {
            main_frame_count: session.main_frame_count(),
            tick: self.animation.tick(),
            mode: frame.mode,
            field_sampled: effects.field_sampled,
            battle_step,
            game_over,
            was_holding_game_over,
        });
    }

    /// Advances a sessionless static battle fixture by one enemy-overlay tick.
    pub fn advance_battle_fixture(
        &mut self,
        token: TickToken,
        battle_assets: &impl BattlePictures,
    ) -> HostEffects {
        let (red_flash_ticked, text_plane_ticked) = self.consume_token(token);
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
                effects.audio.push(HostAudio::RestorePostBattleMusic);
            }
        }
        effects.battle = step;
        effects.cutscene_changed |= red_flash_ticked;
        effects.text_changed |= text_plane_ticked;
        effects
    }

    /// Applies standalone runtime events produced by a debug hook (e.g.
    /// `Session::debug_encounter_entry`) through the same ordered event rules.
    pub fn observe_events(&mut self, session: &Session, events: &[RuntimeEvent]) -> HostEffects {
        let mut effects = HostEffects::new(
            FrameMode::Field,
            self.letterbox,
            self.logical_camera_target(session, FrameMode::Field, false),
        );
        self.apply_events(session, events, &mut effects);
        self.sync_cram(session, &mut effects);
        effects.letterbox = self.letterbox;
        effects.camera_target = self.logical_camera_target(session, FrameMode::Field, false);
        effects
    }

    /// Observes a standalone [`BattleFrame`] produced by `Session::debug_battle`.
    pub fn observe_battle_frame(
        &mut self,
        battle_assets: &impl BattlePictures,
        session: &Session,
        battle: BattleFrame,
    ) -> HostEffects {
        let battle_was_active = self.stage.active();
        let step = self
            .stage
            .observe_battle_frame(battle_assets, session, battle);
        let mut effects = HostEffects::new(
            FrameMode::Battle,
            self.letterbox,
            self.logical_camera_target(session, FrameMode::Battle, false),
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
                effects.audio.push(HostAudio::RestorePostBattleMusic);
            }
        }
        effects.battle = step;
        effects.letterbox = self.letterbox;
        effects.camera_target = self.logical_camera_target(session, FrameMode::Battle, false);
        effects
    }

    /// Installs a static battle fixture (`PSIV_DEBUG_BATTLE=0x88/0x89`,
    /// `PSIV_DEBUG_BATTLE_WINDOW`) onto the owned [`Stage`].
    ///
    /// # Errors
    ///
    /// Returns the stage setup or observation error when fixture art fails.
    pub fn begin_battle_fixture(
        &mut self,
        battle_assets: &impl BattlePictures,
        setup: &BattleSetup,
        view: BattleView,
    ) -> Result<HostEffects, String> {
        self.stage.begin(battle_assets, setup)?;
        if let Err(error) = self.stage.observe(battle_assets, fixture_frame(view)) {
            self.stage.reset();
            return Err(error);
        }
        let mut effects = HostEffects::new(
            FrameMode::Battle,
            self.letterbox,
            CameraTarget::BattleOrigin,
        );
        effects.battle.updated = true;
        Ok(effects)
    }

    /// Starts a debug scene event (`PSIV_DEBUG_EVENT`), matching
    /// `Field::debug_hooks_tick`'s reset + scene-start display sequence.
    pub fn start_debug_scene(&mut self, session: &Session, event: u16) -> HostEffects {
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
