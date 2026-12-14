//! Runtime-less debug fixture music cue fallback.
//!
//! Live sessions own their persistent retail `Saved_Sound_Index` word in
//! `psiv-runtime` and their `scene_music_retained` flag in
//! `psiv_frame::presenter::PresentationState`. Only runtime-less debug
//! fixtures consult this one-shot cue.

#[derive(Debug, Default)]
pub(crate) struct DebugMusicCue {
    saved_music: Option<u8>,
}

impl DebugMusicCue {
    pub(crate) fn set(&mut self, id: u8) {
        self.saved_music = (id != 0).then_some(id);
    }

    pub(crate) fn take(&mut self) -> Option<u8> {
        self.saved_music.take()
    }

    /// What a restore edge does with the saved word: the runtime's
    /// `Saved_Sound_Index` when a session runs (a zero word keeps the current
    /// music, never the map's raw id), else the debug fixture's one-shot cue.
    pub(crate) fn restore_music_id(&mut self, runtime_saved: Option<u8>) -> MusicRestore {
        match runtime_saved {
            Some(0) => MusicRestore::Keep,
            Some(id) => MusicRestore::Play(id),
            None => self.take().map_or(MusicRestore::None, MusicRestore::Play),
        }
    }
}

/// A restore edge's answer ([`DebugMusicCue::restore_music_id`]).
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
    use super::{DebugMusicCue, MusicRestore};

    #[test]
    fn runtime_less_debug_music_cue_is_one_shot_and_zero_clears_it() {
        let mut cue = DebugMusicCue::default();
        assert_eq!(cue.take(), None);

        cue.set(0x91);
        assert_eq!(cue.take(), Some(0x91));
        assert_eq!(cue.take(), None);

        cue.set(0x91);
        cue.set(0);
        assert_eq!(cue.take(), None);
    }

    #[test]
    fn runtime_music_restore_never_consumes_the_debug_cue_or_the_saved_word() {
        let mut cue = DebugMusicCue::default();
        cue.set(0x91);
        assert_eq!(cue.restore_music_id(Some(0x8D)), MusicRestore::Play(0x8D));
        assert_eq!(cue.restore_music_id(Some(0x8D)), MusicRestore::Play(0x8D));
        // A zero word keeps the current music: no raw-map substitution, and
        // the debug cue stays untouched for its own fixture.
        assert_eq!(cue.restore_music_id(Some(0)), MusicRestore::Keep);
        assert_eq!(cue.restore_music_id(None), MusicRestore::Play(0x91));
        assert_eq!(cue.restore_music_id(None), MusicRestore::None);
    }
}
