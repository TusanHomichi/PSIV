use godot::prelude::*;
use psiv_frame::presenter::{AudioAction, HostAudio, MusicRestore};

use super::{Field, audio};

impl Field {
    pub(super) fn play_sound(&mut self, id: u8) {
        if let Some(audio) = self.audio.as_mut() {
            audio.play(id);
        }
    }

    pub(crate) fn dispatch_host_audio(&mut self, commands: &[HostAudio]) {
        let audition = self
            .audio
            .as_ref()
            .is_some_and(audio::AudioOutput::has_debug_override);
        for &cue in commands {
            let action = cue.action(audition);
            if let (Some(audio), Some(action)) = (self.audio.as_mut(), action) {
                match action {
                    AudioAction::Play(id) => audio.play(id),
                    AudioAction::StartTitle(id) => {
                        audio.start();
                        audio.play(id);
                    }
                    AudioAction::PauseMusic => audio.pause_music(),
                    AudioAction::ResumeMusic => audio.resume_music(),
                }
            }

            // The runtime has already applied the saved-word write. Only a
            // runtime-less debug fixture needs a separate one-shot cue.
            if let HostAudio::SaveSceneMusic(id) = cue
                && self.session.is_none()
            {
                self.presenter.borrow_mut().set_fixture_music(id);
            }
            self.log_audio(cue, action);
        }
    }

    fn log_audio(&self, cue: HostAudio, action: Option<AudioAction>) {
        match cue {
            HostAudio::UiSfx(id) => godot_print!("UI SFX dispatch: {id:#04x}"),
            HostAudio::CampSfx(id) => godot_print!("camp SFX dispatch: {id:#04x}"),
            HostAudio::SceneSound(id) => godot_print!("scene sound: {id:#04x}"),
            HostAudio::BattleSfx(id) => godot_print!("battle SFX dispatch: {id:#04x}"),
            HostAudio::SaveSceneMusic(id) => godot_print!("scene saved music: {id:#04x}"),
            HostAudio::RestoreSceneMusic(restore) | HostAudio::RestorePostBattleMusic(restore) => {
                match restore {
                    MusicRestore::Play(id) => godot_print!("restored saved music: {id:#04x}"),
                    MusicRestore::Keep => {
                        godot_print!("restored saved music: 0, the current music goes on")
                    }
                    MusicRestore::None => {}
                }
            }
            HostAudio::PlayMapMusic(id) if action.is_some() => {
                let symbol = self
                    .runtime()
                    .and_then(|runtime| runtime.map_record())
                    .and_then(|record| record.music.symbol.as_deref())
                    .unwrap_or_default();
                godot_print!("music: map request {id:#04x} {symbol}");
            }
            _ => {}
        }
    }
}
