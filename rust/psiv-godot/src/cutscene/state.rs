//! The shell keeps its music cues beside the shared visual state. The runtime
//! owns the persistent retail `Saved_Sound_Index` word.

use psiv_frame::scene::SceneVisuals;

#[derive(Debug, Default)]
pub(crate) struct PresentationState {
    pub(crate) visuals: SceneVisuals,
    debug_saved_music: Option<u8>,
    scene_music_retained: bool,
}

impl PresentationState {
    pub(crate) fn reset_scene(&mut self) {
        self.visuals.reset_scene();
        self.scene_music_retained = false;
    }

    pub(crate) fn set_debug_saved_music(&mut self, id: u8) {
        self.debug_saved_music = (id != 0).then_some(id);
    }

    pub(crate) fn take_debug_saved_music(&mut self) -> Option<u8> {
        self.debug_saved_music.take()
    }

    /// The runtime word is persistent across restores. The one-shot cue is
    /// consulted only when no runtime exists (static debug fixtures).
    /// What a restore edge does with the saved word: the runtime's
    /// `Saved_Sound_Index` when a session runs (a zero word keeps the current
    /// music, never the map's raw id), else the debug fixture's one-shot cue.
    pub(crate) fn restore_music_id(&mut self, runtime_saved: Option<u8>) -> MusicRestore {
        match runtime_saved {
            Some(0) => MusicRestore::Keep,
            Some(id) => MusicRestore::Play(id),
            None => self
                .take_debug_saved_music()
                .map_or(MusicRestore::None, MusicRestore::Play),
        }
    }

    pub(crate) fn retain_scene_music(&mut self) {
        self.scene_music_retained = true;
    }

    pub(crate) fn scene_music_retained(&self) -> bool {
        self.scene_music_retained
    }
}

/// A restore edge's answer ([`PresentationState::restore_music_id`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MusicRestore {
    /// Request this id.
    Play(u8),
    /// The saved word is zero: a request the driver drops, so the music
    /// already playing goes on.
    Keep,
    /// A runtime-less fixture with no cue: the caller decides.
    None,
}

#[cfg(test)]
mod tests {
    use super::{MusicRestore, PresentationState};

    #[test]
    fn runtime_less_debug_music_cue_is_one_shot_and_zero_clears_it() {
        let mut state = PresentationState::default();
        assert_eq!(state.take_debug_saved_music(), None);

        state.set_debug_saved_music(0x91);
        assert_eq!(state.take_debug_saved_music(), Some(0x91));
        assert_eq!(state.take_debug_saved_music(), None);

        state.set_debug_saved_music(0x91);
        state.set_debug_saved_music(0);
        assert_eq!(state.take_debug_saved_music(), None);
    }

    #[test]
    fn runtime_music_restore_never_consumes_the_debug_cue_or_the_saved_word() {
        let mut state = PresentationState::default();
        state.set_debug_saved_music(0x91);
        assert_eq!(state.restore_music_id(Some(0x8D)), MusicRestore::Play(0x8D));
        assert_eq!(state.restore_music_id(Some(0x8D)), MusicRestore::Play(0x8D));
        // A zero word keeps the current music: no raw-map substitution, and
        // the debug cue stays untouched for its own fixture.
        assert_eq!(state.restore_music_id(Some(0)), MusicRestore::Keep);
        assert_eq!(state.restore_music_id(None), MusicRestore::Play(0x91));
        assert_eq!(state.restore_music_id(None), MusicRestore::None);
    }

    #[test]
    fn resetting_the_scene_releases_music_retention_but_keeps_the_debug_cue() {
        let mut state = PresentationState::default();
        state.visuals.set_character_visible(1, false);
        state.set_debug_saved_music(7);
        state.retain_scene_music();
        state.reset_scene();
        assert!(state.visuals.character_visible(1));
        assert!(!state.scene_music_retained());
        assert_eq!(state.restore_music_id(None), MusicRestore::Play(7));
    }
}
