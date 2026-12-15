//! Host-side presentation bridge over [`psiv_frame::presenter::PresentationState`]
//! and [`psiv_frame::harness::HarnessStepper`].
//!
//! Every unpaused tick crosses through [`Field::step_harness_tick`], which
//! delegates stepping and post-boot selector hooks to [`HarnessStepper`] and
//! applies the resulting [`HookOutcome`] and [`HostEffects`] to Godot nodes,
//! audio and logs.

use crate::Field;
use crate::debug_config::{self, DebugVar};
use crate::input::{self, debug_trace};
use godot::prelude::*;
use psiv_frame::harness::{BattleFixtureOutcome, HookOutcome, StepDriver};
use psiv_frame::presenter::{HostAudio, HostEffects};
use psiv_runtime::{NpcDialogueOpen, Routed, RuntimeEvent, SceneDialogueOpen};

impl Field {
    /// Steps one unpaused tick through the shared [`HarnessStepper`] and
    /// applies the resulting hook actions, tape counters, and host effects.
    pub(super) fn step_harness_tick(&mut self) -> Option<StepDriver> {
        let host_pad = input::read_pad();
        let trace_input = debug_config::is_one(DebugVar::Input);
        let trace_scene_ticks = debug_config::present(DebugVar::SceneTicks);
        let outcome = {
            let session = self.session.as_mut()?;
            let mut presenter = self.presenter.borrow_mut();
            let dialogue_pad = &mut self.dialogue_pad;
            self.harness.step_with(
                session,
                &mut presenter,
                &self.pack_assets,
                host_pad,
                |session, pad| {
                    if trace_input
                        && pad.pressed(*dialogue_pad).held(psiv_runtime::Button::Speak)
                        && let Some(view) = session.runtime().dialogue_view()
                        && view.page_end.is_some()
                    {
                        godot_print!("dialogue page {:?}: {:?}", view.page_end, view.lines);
                    }
                    *dialogue_pad = pad;
                },
                |tick, frame| {
                    if trace_scene_ticks {
                        for event in frame.menu_events.iter().chain(frame.events.iter()) {
                            if let RuntimeEvent::ScenePresentation { op, .. } = event {
                                godot_print!("scene op t{tick}: {op:?}");
                            }
                        }
                    }
                },
            )
        };

        self.clear_poison_flash();
        self.sync_transition();

        if outcome.driver.is_gameplay_frame()
            && let Some(pad) = outcome.pad
        {
            self.tape_frames = self.tape_frames.saturating_add(1);
            self.tape_last_pad = Some(pad.bits());
            if let Some(slot) = outcome.effects.camp_save_written
                && let Some(count) = self.tape_save_writes.get_mut(slot)
            {
                *count = count.saturating_add(1);
            }
        }

        self.apply_hook_outcome(outcome.hooks);
        self.apply_host_effects(outcome.effects);
        Some(outcome.driver)
    }

    fn apply_hook_outcome(&mut self, hooks: HookOutcome) {
        for line in &hooks.logs {
            godot_print!("{line}");
        }
        for line in &hooks.errors {
            godot_error!("{line}");
        }
        self.dispatch_host_audio(&hooks.audio);
        for effects in hooks.effects {
            self.apply_host_effects(effects);
        }
        if let Some(fixture) = hooks.battle_fixture {
            match fixture {
                BattleFixtureOutcome::Entered { label } => {
                    self.enter_battle_viewport(label);
                    self.sync_stage_plane_now();
                }
                BattleFixtureOutcome::Failed { error } => {
                    self.sync_stage_plane_now();
                    godot_error!("battle: {error}");
                }
            }
        }
        if hooks.shop_opened.is_some() {
            self.place_window_plane();
        }
    }

    /// Applies typed [`HostEffects`] produced by [`PresentationState`] to Godot
    /// nodes, audio output, camera, overlays and logs. Only mutates
    /// [`Field::presenter`] via [`PresentationState::recover_failed_battle`]
    /// if a battle cannot be presented.
    pub(crate) fn apply_host_effects(&mut self, mut effects: HostEffects) {
        if let Some(input) = effects.field_input {
            debug_trace(input);
        }
        if let Some(notice) = &effects.notice {
            godot_print!("field status: {}", notice.lines.join(" "));
        }
        if let Some(failure) = &effects.camp_save_error {
            godot_error!(
                "camp: save slot {} failed: {}",
                failure.slot + 1,
                failure.error
            );
        }
        for line in &effects.logs {
            godot_print!("{line}");
        }
        for line in &effects.warnings {
            godot_warn!("{line}");
        }
        for line in &effects.errors {
            godot_error!("{line}");
        }
        if let Some(fault) = &effects.battle.fault {
            godot_error!("{fault}");
        }
        if let Some(error) = &effects.battle.error {
            godot_error!("battle: {error}");
        }

        self.present_routed_logs(&effects.routed);
        self.dispatch_host_audio(&effects.audio);

        if effects.battle.abort_battle
            && let Some(session) = self.session.as_mut()
        {
            self.presenter
                .borrow_mut()
                .recover_failed_battle(session, &mut effects);
        }
        if let Some(entered) = effects.battle.entered {
            self.enter_battle_viewport(&entered.label());
        }
        if effects.battle.closed && !effects.title_restored {
            self.restore_field_after_battle_close();
        }
        if effects.title_restored {
            self.take_down_host_for_title();
        }

        self.set_letterbox(effects.letterbox);
        if effects.poison_flashed {
            self.flash_field_poison();
        }

        if let Some(entry) = effects.title_entered {
            if let Some(title) = effects.title {
                self.present_title_view(title);
            }
            self.finish_title_entry_host(entry);
            return;
        }
        if effects.field_map_prepared {
            self.prepare_field_map();
        }

        if effects.field_sampled {
            self.sync_visuals();
        } else {
            self.sync_stage_plane();
            if !effects.title_restored {
                self.sync_window_plane();
            }
            if effects.transition_changed {
                self.sync_transition();
            }
            if self.battle_presentation_active() {
                self.place_stage_plane();
                self.place_letterbox();
            }
        }

        if let Some(title) = effects.title {
            self.present_title_view(title);
        }
    }

    fn dispatch_host_audio(&mut self, commands: &[HostAudio]) {
        for &cmd in commands {
            match cmd {
                HostAudio::Play(id) => self.play_sound(id),
                HostAudio::TitleSound(id) => {
                    if let Some(audio) = self.audio.as_mut() {
                        audio.start();
                        audio.play(id);
                    }
                }
                HostAudio::UiSfx(id) => {
                    godot_print!("UI SFX dispatch: {id:#04x}");
                    self.play_sound(id);
                }
                HostAudio::CampSfx(id) => {
                    godot_print!("camp SFX dispatch: {id:#04x}");
                    self.play_sound(id);
                }
                HostAudio::SceneSound(id) => self.play_scene_sound(id),
                HostAudio::BattleSfx(id) => {
                    godot_print!("battle SFX dispatch: {id:#04x}");
                    self.play_sound(id);
                }
                HostAudio::PauseMusic => {
                    if let Some(audio) = self.audio.as_mut() {
                        audio.pause_music();
                    }
                }
                HostAudio::ResumeMusic => {
                    if let Some(audio) = self.audio.as_mut() {
                        audio.resume_music();
                    }
                }
                HostAudio::SaveSceneMusic(id) => self.save_scene_music(id),
                HostAudio::SceneMusicRetained => {
                    let _ = self.debug_music.take();
                }
                HostAudio::RestoreSceneMusic | HostAudio::RestorePostBattleMusic => {
                    if !self.restore_saved_music() {
                        self.play_map_music();
                    }
                }
                HostAudio::PlayMapMusic => self.play_map_music(),
            }
        }
    }

    /// Logs routed window openings (`RetailPace` itself is updated inside
    /// [`HarnessStepper`]).
    fn present_routed_logs(&mut self, routed: &[Routed]) {
        if routed.is_empty() {
            return;
        }
        let tick = self.presenter.borrow().tick();
        for item in routed {
            match *item {
                Routed::Talk {
                    npc_index,
                    cell,
                    outcome,
                } => match outcome {
                    NpcDialogueOpen::Opened | NpcDialogueOpen::Nothing => {}
                    NpcDialogueOpen::NoBinding => {
                        godot_print!("talk: npc {npc_index} at {cell:?} has no dialogue binding");
                    }
                },
                Routed::CounterWithoutShop { cell } => {
                    godot_print!("counter reach at {cell:?} has no shop row; dialogue");
                }
                Routed::ShopOpened { .. } | Routed::NothingHere => {}
                Routed::DestinationMenu => godot_print!("scene opened the destination menu"),
                Routed::SceneChoice => godot_print!("scene awaits a dialogue choice"),
                Routed::SceneDialogue { entry, outcome } => {
                    godot_print!("scene dialogue open: entry {entry:#04x}");
                    if self.harness.selectors().retail_pace_enabled() && !self.retail_pace_logged {
                        godot_print!(
                            "debug: retail-paced scene dialogue enabled (3f/char, dismiss hold {}f)",
                            psiv_runtime::RETAIL_DISMISS_HOLD_FRAMES
                        );
                        self.retail_pace_logged = true;
                    }
                    if outcome == SceneDialogueOpen::UnknownTree {
                        godot_error!("scene dialogue tree is absent from the loaded pack");
                    }
                }
                Routed::SceneDialogueSkipped { entry } => {
                    godot_print!("scene dialogue open: entry {entry:#04x}");
                    godot_print!("debug: auto-closing scene dialogue entry {entry}");
                }
                Routed::SceneDialogueResume { .. } | Routed::SceneDialogueResumeSkipped => {
                    godot_print!("scene dialogue resume (t{tick})");
                }
                Routed::SceneSystemLine { line, opened } => {
                    godot_print!("scene system line {line:?}: opened {opened}");
                }
            }
        }
    }
}
