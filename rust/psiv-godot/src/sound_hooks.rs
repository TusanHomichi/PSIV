use crate::cutscene::MusicRestore;
use godot::prelude::*;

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
            self.presentation.set_debug_saved_music(id);
        }
        godot_print!("scene saved music: {id:#04x}");
    }

    /// At real-session restore edges, copy the persistent cartridge word from
    /// runtime to `Sound_Index`, as the battle return does (`$033E0C`).
    /// `loc_33DEC` and other retail readers do not consume `$ECEC`. A zero
    /// word is a request the driver's `DoSoundQueue` drops (it latches only
    /// `$81` and up), so the music already playing goes on: the restore
    /// happened, and nothing replaces it with the map's raw id. Only a
    /// runtime-less debug fixture falls back to the shell's old cue, and
    /// answers `false` when it has none.
    pub(super) fn restore_saved_music(&mut self) -> bool {
        let runtime_saved = self.runtime().map(|runtime| runtime.saved_sound_index());
        match self.presentation.restore_music_id(runtime_saved) {
            MusicRestore::Play(id) => {
                self.play_sound(id);
                godot_print!("restored saved music: {id:#04x}");
                true
            }
            MusicRestore::Keep => {
                godot_print!("restored saved music: 0, the current music goes on");
                true
            }
            MusicRestore::None => false,
        }
    }

    pub(super) fn play_map_music(&mut self) {
        let Some((id, symbol, changes_music)) = self.runtime().and_then(|runtime| {
            runtime.map_record().map(|record| {
                (
                    record.music.id,
                    record.music.symbol.clone(),
                    record.music.changes_music,
                )
            })
        }) else {
            return;
        };
        let debug_override = self
            .audio
            .as_ref()
            .is_some_and(audio::AudioOutput::has_debug_override);
        if changes_music && id != 0 && !debug_override {
            self.play_sound(id);
            godot_print!(
                "music: map request {id:#04x} {}",
                symbol.unwrap_or_default()
            );
        }
    }
}
