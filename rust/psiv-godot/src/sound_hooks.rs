use godot::prelude::*;
use psiv_frame::presenter::MusicRestore;

use super::{Field, audio};

impl Field {
    pub(super) fn play_sound(&mut self, id: u8) {
        if let Some(audio) = self.audio.as_mut() {
            audio.play(id);
        }
    }

    /// Scene `PlaySound` writes the same live Sound_Index consumed by the
    /// field/battle shell. Keeping this wrapper separate makes the ownership
    /// boundary explicit: scene audio is not routed through battle SFX.
    pub(super) fn play_scene_sound(&mut self, id: u8) {
        self.play_sound(id);
        godot_print!("scene sound: {id:#04x}");
    }

    /// The runtime has already applied this persistent saved-word write.
    /// Runtime-less debug fixtures retain their separate one-shot cue.
    pub(super) fn save_scene_music(&mut self, id: u8) {
        if self.runtime().is_none() {
            self.presenter.borrow_mut().set_fixture_music(id);
        }
        godot_print!("scene saved music: {id:#04x}");
    }

    pub(super) fn restore_saved_music(&mut self, action: MusicRestore) {
        match action {
            MusicRestore::Play(id) => {
                self.play_sound(id);
                godot_print!("restored saved music: {id:#04x}");
            }
            MusicRestore::Keep => {
                godot_print!("restored saved music: 0, the current music goes on");
            }
            MusicRestore::None => {}
        }
    }

    pub(super) fn play_map_music(&mut self, id: u8) {
        if self
            .audio
            .as_ref()
            .is_some_and(audio::AudioOutput::has_debug_override)
        {
            return;
        }
        self.play_sound(id);
        let symbol = self
            .runtime()
            .and_then(|runtime| runtime.map_record())
            .and_then(|record| record.music.symbol.as_deref())
            .unwrap_or_default();
        godot_print!("music: map request {id:#04x} {symbol}");
    }
}
