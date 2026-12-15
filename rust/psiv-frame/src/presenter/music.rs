//! Resolve music at the observation that owns the request. Battle return
//! (`$033E0C`) and `loc_33DEC` copy the persistent saved word without
//! consuming it. `DoSoundQueue` drops zero, so a zero restore keeps the
//! current track even on a map with a nonzero music id.

use psiv_runtime::{Runtime, Session};

use super::{HostAudio, HostEffects, PresentationState};

#[derive(Debug, Default)]
pub(super) struct DebugMusicCue {
    saved_music: Option<u8>,
}

impl DebugMusicCue {
    pub(super) fn set(&mut self, id: u8) {
        self.saved_music = (id != 0).then_some(id);
    }

    pub(super) fn take(&mut self) -> Option<u8> {
        self.saved_music.take()
    }

    /// What a restore edge does with the saved word: the runtime's
    /// `Saved_Sound_Index` when a session runs (a zero word keeps the current
    /// music, never the map's raw id), else the debug fixture's one-shot cue.
    pub(super) fn restore_music_id(&mut self, runtime_saved: Option<u8>) -> MusicRestore {
        match runtime_saved {
            Some(0) => MusicRestore::Keep,
            Some(id) => MusicRestore::Play(id),
            None => self.take().map_or(MusicRestore::None, MusicRestore::Play),
        }
    }
}

/// Resolved when the scene or battle closes, before the next runtime tick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MusicRestore {
    /// Request this id.
    Play(u8),
    /// The driver drops a zero request and keeps the current track.
    Keep,
    /// A fixture without a runtime or a saved cue.
    None,
}

impl PresentationState {
    /// Runtime-less fixtures can request one restore. Normal sessions keep
    /// their persistent `Saved_Sound_Index` word in the runtime.
    pub fn set_fixture_music(&mut self, id: u8) {
        self.fixture_music.set(id);
    }

    pub(super) fn post_battle_music(&mut self, session: Option<&Session>) -> HostAudio {
        let saved = session.map(|s| s.runtime().saved_sound_index());
        HostAudio::RestorePostBattleMusic(self.fixture_music.restore_music_id(saved))
    }
}

impl HostEffects {
    pub(super) fn request_map_music(&mut self, runtime: &Runtime) {
        if let Some(record) = runtime.map_record()
            && record.music.changes_music
            && record.music.id != 0
        {
            self.audio.push(HostAudio::PlayMapMusic(record.music.id));
        }
    }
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
