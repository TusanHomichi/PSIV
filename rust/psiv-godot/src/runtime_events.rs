//! Host-side presentation bridge over [`psiv_frame::presenter::PresentationState`].
//!
//! Every real [`psiv_runtime::Session::frame`] call crosses through
//! [`Field::drive_observed_frame`], which hands the linear [`TickToken`] and
//! [`psiv_runtime::Frame`] by value to [`PresentationState::observe_frame`] and
//! applies the resulting [`HostEffects`] to Godot nodes, audio and logs.

use crate::debug_config::{self, DebugVar};
use crate::input::debug_trace;
use crate::{Field, retail_pace_enabled};
use godot::prelude::*;
use psiv_frame::presenter::{HostAudio, HostEffects, TickToken};
use psiv_runtime::{FrameMode, NpcDialogueOpen, Pad, Routed, RuntimeEvent, SceneDialogueOpen};

impl Field {
    /// Consumes one `Session::frame(pad)` through the single shared
    /// [`psiv_frame::presenter::PresentationState`] observer and applies the
    /// resulting host effects.
    pub(super) fn drive_observed_frame(
        &mut self,
        token: TickToken,
        pad: Pad,
        gameplay: bool,
    ) -> Option<FrameMode> {
        let Some(frame) = self.session_frame(pad, gameplay) else {
            token.finish_without_frame();
            return None;
        };
        if debug_config::present(DebugVar::SceneTicks) {
            let tick = token.tick();
            for event in frame.menu_events.iter().chain(frame.events.iter()) {
                if let RuntimeEvent::ScenePresentation { op, .. } = event {
                    godot_print!("scene op t{tick}: {op:?}");
                }
            }
        }
        let effects = {
            let Some(session) = self.session.as_ref() else {
                token.finish_without_frame();
                return None;
            };
            self.presenter
                .borrow_mut()
                .observe_frame(token, session, frame, &self.pack_assets)
        };
        let mode = effects.mode;
        self.apply_host_effects(effects);
        Some(mode)
    }

    /// Applies typed [`HostEffects`] produced by [`PresentationState`] to Godot
    /// nodes, audio output, camera, overlays and logs. Only mutates
    /// [`Field::presenter`] via [`PresentationState::sample_after_battle_abort`]
    /// on the failed-battle abort path after calling `Session::abort_battle`.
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
            // The shell cannot draw this battle at all, so it must not leave
            // the fight running unseen.
            session.abort_battle();
            self.presenter
                .borrow_mut()
                .sample_after_battle_abort(session, &mut effects);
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

        self.sync_battle_screen(effects.battle.updated);
        self.set_letterbox(effects.letterbox);
        if effects.poison_flashed {
            self.flash_field_poison();
        }
        self.sync_cram_gpu(effects.cram_changed);
        self.sync_cutscene_layer(
            effects.cram_changed,
            effects.text_changed,
            effects.palette_refresh,
            effects.cutscene_changed,
        );
        if effects.transition_changed {
            self.sync_transition();
        }

        if let Some(title) = effects.title {
            self.present_title_view(title);
        }
        if let Some(entry) = effects.title_entered {
            self.finish_title_entry_host(entry);
            return;
        }
        if effects.field_map_prepared {
            self.prepare_field_map();
        }
        if effects.leader_changed {
            self.sync_leader_char();
        }

        if !effects.title_restored {
            match effects.mode {
                FrameMode::Field | FrameMode::Battle => {
                    self.present_shop();
                    self.present_destination();
                    self.present_world_map();
                    self.present_job_board();
                    self.sync_dialogue_view();
                }
                FrameMode::Shop
                | FrameMode::Camp
                | FrameMode::Destination
                | FrameMode::WorldMap => {
                    self.present_shop();
                    self.present_camp();
                    self.present_destination();
                    self.present_world_map();
                }
                FrameMode::Title | FrameMode::GameOver => {}
            }
        }

        if effects.field_sampled {
            self.sync_visuals();
        } else if self.battle_presentation_active() {
            self.place_letterbox();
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

    /// Updates the retail-pace harness counter and logs routed window openings.
    fn present_routed_logs(&mut self, routed: &[Routed]) {
        if routed.is_empty() {
            return;
        }
        self.retail_pace.observe(routed);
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
                    if retail_pace_enabled() && !self.retail_pace_logged {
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
