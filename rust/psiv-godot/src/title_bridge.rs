//! The front door's half of the field node: the session's title frames,
//! the START/CONTINUE handoff, a defeat's fade and the stage it takes down
//! for the title it restores. Split from `lib.rs` so the bridge stays below
//! the repository's one-thousand-line limit.

use godot::prelude::*;

use psiv_runtime::{GameOverFrame, TitleEntry, TitleFrame};

use super::transitions::TransitionKind;
use super::{Field, title};

impl Field {
    /// One frame of the front door: the session's title mode, presented.
    ///
    /// The session owns the phases, the rows and the slot rules; this rebuilds
    /// the nodes when the title appears (a power-on or a defeat) and applies
    /// what came back: the view, the erase's log line, the failure's, and the
    /// handoff when START or CONTINUE entered the game.
    pub(crate) fn drive_title_frame(&mut self) {
        if self.title_mods_modal_open() {
            return;
        }
        let pad = self.frame_pad();
        let Some(frame) = self.session_frame(pad, false) else {
            return;
        };
        let Some(title) = frame.title else {
            return;
        };
        self.present_title(title);
    }

    /// Presents one title frame.
    pub(crate) fn present_title(&mut self, frame: TitleFrame) {
        if self.title.is_none() && !self.title_build_failed {
            self.build_title();
        }
        if let Some(sound_id) = frame.sound_request
            && let Some(audio) = self.audio.as_mut()
        {
            audio.start();
            audio.play(sound_id);
        }
        if let Some(view) = frame.view {
            let camera = self.camera.as_ref().map(|node| node.get_position());
            if let Some(screen) = self.title.as_mut() {
                if let Some(center) = camera {
                    screen.reposition(center);
                }
                screen.present(&view);
            }
            self.sync_title_mods(&view);
            let ticks = view.ticks;
            let anim_tick = self.anim_tick;
            title::title_debug_shot(self, anim_tick, ticks);
        }
        if let Some(erased) = frame.erased {
            match erased {
                psiv_runtime::TitleErase::Erased { slot, path } => {
                    godot_print!("title: erased save slot {} ({path})", slot + 1);
                }
                psiv_runtime::TitleErase::Failed { slot, error } => {
                    godot_error!("title: ERASE DATA slot {} failed: {error}", slot + 1);
                }
            }
        }
        if let Some(failure) = frame.failure {
            match failure {
                psiv_runtime::TitleFailure::NewGame(error) => {
                    godot_error!("title: new game failed to build: {error}");
                }
                psiv_runtime::TitleFailure::Continue { slot, error } => {
                    godot_error!(
                        "title: CONTINUE slot {} failed validation: {error}",
                        slot + 1
                    );
                }
            }
        }
        if let Some(entry) = frame.entered {
            self.finish_title_entry(entry);
        }
    }

    /// Builds the front door's nodes from the session's pack. A pack that
    /// lacks the title's art is reported once and never rebuilt: the session
    /// still runs the title's frames, with nothing drawn for them.
    pub(crate) fn build_title(&mut self) {
        let Some((set, title_cycle)) = self.session.as_ref().map(|s| {
            (
                s.runtime().dialogue_pack().clone(),
                s.runtime().data().title_palette_cycle().cloned(),
            )
        }) else {
            return;
        };
        let assets = self.pack_assets.clone();
        self.title =
            title::TitleScreen::build(&assets, &set, title_cycle.as_ref(), self.base_mut());
        self.title_build_failed = self.title.is_none();
    }

    /// START or CONTINUE entered the game: the session already built the
    /// runtime and armed the battle pack, so this only takes the front door
    /// down and shows the field, in the order the shell's own title driver had.
    pub(crate) fn finish_title_entry(&mut self, entry: TitleEntry) {
        // The START/CONTINUE frame belongs to the front door. The next actual
        // Session::frame call is gameplay byte 1, not a shell callback guess.
        self.tape_frames = 0;
        self.tape_last_pad = None;
        self.tape_save_writes = [0; 3];
        match entry {
            TitleEntry::Started { event_started } => {
                self.load_map_visuals();
                self.sync_visuals(false);
                if event_started {
                    godot_print!("title: START — new game, firing Event_GameStart");
                    self.presentation.reload_field_objects();
                    self.presentation.reset_scene();
                    self.set_letterbox(true);
                } else {
                    let direct_entry = self.pack_assets.overlay().entry_override().is_some()
                        || self
                            .session
                            .as_ref()
                            .and_then(|s| s.runtime().data().new_game())
                            .is_some_and(|ng| ng.event_index == 0);
                    if direct_entry {
                        godot_print!("title: START — entering field directly");
                        self.play_map_music();
                    } else {
                        godot_error!("title: Event_GameStart did not start");
                    }
                }
            }
            TitleEntry::Continued { slot } => {
                godot_print!("title: CONTINUE loaded slot {}", slot + 1);
                self.load_map_visuals();
                self.play_map_music();
                self.sync_visuals(false);
            }
        }
        self.start_transition(TransitionKind::GameStart);
        // A later game over builds a new title. Release the old nodes instead
        // of accumulating hidden copies.
        if let Some(screen) = self.title.take() {
            screen.dispose();
        }
        self.dispose_title_mods();
    }

    /// Presents the defeat fade and, on its last frame, the title it restores.
    pub(crate) fn present_game_over(&mut self, game_over: Option<GameOverFrame>) {
        let Some(fade) = game_over else {
            return;
        };
        if fade.frames == 0 {
            self.start_transition(TransitionKind::SceneFadeOut);
            return;
        }
        if !fade.title_restored {
            return;
        }
        self.take_down_stage_for_title();
        self.play_sound(0xFB);
        godot_print!("game over: title restored; saved slots unchanged");
    }

    /// Takes the battle stage, the menus, the scene presentation, the cover
    /// and the letterbox down for a title the session has restored over the
    /// field. The title's frames present none of them, so whatever is left up
    /// here stays over the title until the game is entered again.
    pub(crate) fn take_down_stage_for_title(&mut self) {
        if let Some(screen) = self.battle_screen.as_mut() {
            screen.hide();
            screen.bind_mut().release_stage();
        }
        self.battle_field_visibility = None;
        self.presentation.reload_field_objects();
        self.presentation.reset_scene();
        if let Some(board) = self.job_board.as_mut() {
            board.bind_mut().sync(None, None);
        }
        if let Some(shop) = self.shop.as_mut() {
            shop.bind_mut().sync(None);
        }
        if let Some(camp) = self.camp_menu.as_mut() {
            camp.bind_mut().sync(None);
        }
        if let Some(screen) = self.destination.as_mut() {
            screen.bind_mut().sync(None, None, None);
        }
        if let Some(screen) = self.world_map.as_mut() {
            screen.bind_mut().sync(None);
        }
        self.sync_dialogue_view();
        if let Some(layer) = self.cutscene_layer.as_mut() {
            let mut layer = layer.bind_mut();
            layer.end_opening();
            layer.clear_planes();
            layer.sync_credits(None);
            layer.sync_flight_caption(None);
            layer.clear_red_flash();
            layer.window_destroy();
        }
        self.field_reload_presented = false;
        self.transition = None;
        self.sync_transition();
        self.set_letterbox(false);
    }
}
