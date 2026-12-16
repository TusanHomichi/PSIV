//! Minimal Godot output bridge for the native PSIV sound machine.

use std::collections::{HashMap, VecDeque};
use std::hash::Hash;
use std::path::{Path, PathBuf};

use crate::audio_shutdown::{DriverRead, RETIREMENT_WAIT_US, RetirementWait, SERVER_STEP_FRAMES};
use crate::debug_config::{self, DebugVar};
use crate::pack_assets::PackAssets;
use crate::shell_ui::{UiChime, build_wav_stream, chime_gain_pct};
use godot::classes::{
    AudioStream, AudioStreamGenerator, AudioStreamGeneratorPlayback, AudioStreamOggVorbis,
    AudioStreamPlayer, AudioStreamWav, Node, audio_stream_wav,
};
use godot::prelude::*;
use psiv_data::{AudioSettings, SoundFiles};
use psiv_sound::playback::{Channel, CueRouter, ExternalAudio, OutputLevels, Playback};
use psiv_sound::{SAMPLE_RATE, SoundBank, SoundMachine, SoundSequence, StereoFrame};

const MAX_PUSH_FRAMES: i32 = 2_048;
const MAX_EXTERNAL_STREAM_CACHE: usize = 64;

/// Bounded FIFO cache for decoded external mod audio streams so repeated SFX
/// and BGM triggers avoid main-thread disk I/O and decoding stutter while
/// keeping memory bounded and clearing cleanly on shutdown (#123).
struct BoundedStreamCache<K, V> {
    capacity: usize,
    entries: HashMap<K, V>,
    order: VecDeque<K>,
}

impl<K: Clone + Eq + Hash, V: Clone> BoundedStreamCache<K, V> {
    fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            entries: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    fn get_or_try_insert_with<F>(&mut self, key: K, loader: F) -> Option<V>
    where
        F: FnOnce(&K) -> Option<V>,
    {
        if let Some(existing) = self.entries.get(&key) {
            return Some(existing.clone());
        }
        let loaded = loader(&key)?;
        while self.entries.len() >= self.capacity {
            if let Some(evicted) = self.order.pop_front() {
                self.entries.remove(&evicted);
            } else {
                break;
            }
        }
        self.order.push_back(key.clone());
        self.entries.insert(key, loaded.clone());
        Some(loaded)
    }

    fn clear(&mut self) {
        self.entries.clear();
        self.order.clear();
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.entries.len()
    }
}

/// Converts a `[0..=100]` volume percentage into Godot dB (`0%` -> `-80.0` dB).
fn pct_to_db(pct: u8, muted: bool) -> f32 {
    if muted || pct == 0 {
        return -80.0;
    }
    let lin = (f32::from(pct.min(100))) / 100.0;
    20.0 * lin.log10()
}

struct ExternalPlayers {
    bgm: Option<Gd<AudioStreamPlayer>>,
    sfx: Option<Gd<AudioStreamPlayer>>,
    cache: BoundedStreamCache<(PathBuf, bool), Gd<AudioStream>>,
}

impl ExternalPlayers {
    fn player(&mut self, channel: Channel) -> Option<&mut Gd<AudioStreamPlayer>> {
        match channel {
            Channel::Music => self.bgm.as_mut(),
            Channel::Effect => self.sfx.as_mut(),
        }
    }
}

impl ExternalAudio for ExternalPlayers {
    type Stream = Gd<AudioStream>;

    fn load(&mut self, channel: Channel, path: &Path) -> Option<Self::Stream> {
        self.player(channel)?;
        let key = (path.to_path_buf(), channel == Channel::Music);
        self.cache
            .get_or_try_insert_with(key, |(p, looping)| load_external_stream(p, *looping))
    }

    fn start(&mut self, channel: Channel, stream: Self::Stream) {
        if let Some(player) = self.player(channel) {
            player.set_stream(&stream);
            player.play();
        }
    }

    fn stop(&mut self, channel: Channel) {
        if let Some(player) = self.player(channel) {
            player.stop();
        }
    }
}

pub(crate) struct AudioOutput {
    player: Option<Gd<AudioStreamPlayer>>,
    external: ExternalPlayers,
    router: CueRouter,
    ui_sfx: Option<Gd<AudioStreamPlayer>>,
    ui_chime_streams: [Option<Gd<AudioStreamWav>>; UiChime::COUNT],
    machine: SoundMachine,
    assets: PackAssets,
    settings: AudioSettings,
    unfocus_muted: bool,
    enabled: bool,
    music_paused: bool,
    debug_track: Option<u8>,
    debug_tone: bool,
    /// The frames `fill` renders, reused so a fill allocates no PCM.
    scratch: Vec<StereoFrame>,
    /// The frames `fill` hands the generator, reused so a fill allocates no
    /// engine array.
    buffer: PackedVector2Array,
}

impl AudioOutput {
    pub(crate) fn new(bank: SoundBank, assets: PackAssets, files: &SoundFiles) -> Self {
        let mut stream = AudioStreamGenerator::new_gd();
        stream.set_mix_rate(SAMPLE_RATE as f32);
        stream.set_buffer_length(0.25);

        let mut player = AudioStreamPlayer::new_alloc();
        player.set_stream(&stream);

        let external_bgm = AudioStreamPlayer::new_alloc();
        let external_sfx = AudioStreamPlayer::new_alloc();
        let ui_sfx = AudioStreamPlayer::new_alloc();

        let mut machine = SoundMachine::new();
        machine.load_bank(bank);

        let mut output = Self {
            player: Some(player),
            external: ExternalPlayers {
                bgm: Some(external_bgm),
                sfx: Some(external_sfx),
                cache: BoundedStreamCache::new(MAX_EXTERNAL_STREAM_CACHE),
            },
            router: CueRouter::new(files),
            ui_sfx: Some(ui_sfx),
            ui_chime_streams: std::array::from_fn(|_| None),
            machine,
            assets,
            settings: AudioSettings::default(),
            unfocus_muted: false,
            enabled: false,
            music_paused: false,
            debug_track: parse_sound_id(DebugVar::Track),
            debug_tone: debug_config::is_one(DebugVar::Tone),
            scratch: Vec::new(),
            buffer: PackedVector2Array::new(),
        };
        output.refresh_mix();
        output
    }

    pub(crate) fn attach_to<T: Inherits<Node>>(&self, parent: &mut Gd<T>) {
        if let Some(player) = self.player.as_ref() {
            parent.upcast_mut::<Node>().add_child(player);
        }
        if let Some(bgm) = self.external.bgm.as_ref() {
            parent.upcast_mut::<Node>().add_child(bgm);
        }
        if let Some(sfx) = self.external.sfx.as_ref() {
            parent.upcast_mut::<Node>().add_child(sfx);
        }
        if let Some(ui) = self.ui_sfx.as_ref() {
            parent.upcast_mut::<Node>().add_child(ui);
        }
    }

    fn refresh_mix(&mut self) {
        let levels = OutputLevels::new(&self.settings, self.unfocus_muted);
        self.machine.set_mix(levels.chip);
        if let Some(bgm) = self.external.bgm.as_mut() {
            bgm.set_volume_db(pct_to_db(levels.music_pct, levels.chip.muted));
        }
        if let Some(sfx) = self.external.sfx.as_mut() {
            sfx.set_volume_db(pct_to_db(levels.effect_pct, levels.chip.muted));
        }
    }

    pub(crate) fn apply_settings(&mut self, settings: &AudioSettings) {
        self.settings = settings.clone();
        self.refresh_mix();
    }

    /// Swaps the loaded sound bank, symbol map, and external audio overlay in
    /// place during `--dev` hot-reload without tearing down Godot audio nodes.
    pub(crate) fn reload(&mut self, bank: SoundBank, assets: PackAssets, files: &SoundFiles) {
        self.router.reset(files, &mut self.external);
        self.external.cache.clear();
        self.assets = assets;
        self.machine.stop_all();
        self.machine.load_bank(bank);
        self.refresh_mix();
    }

    pub(crate) fn set_unfocus_muted(&mut self, muted: bool) {
        if self.unfocus_muted != muted {
            self.unfocus_muted = muted;
            self.refresh_mix();
        }
    }

    pub(crate) fn start(&mut self) {
        self.enabled = true;
        if let Some(id) = self.debug_track {
            self.machine.play(id);
        } else if self.debug_tone {
            self.machine.load(SoundSequence::fixture_tone());
            self.machine.start();
        }
        if let Some(player) = self.player.as_mut() {
            player.play();
        }
    }

    pub(crate) fn play(&mut self, id: u8) {
        self.enabled = true;
        if self.has_debug_override() {
            self.machine.play(id);
        } else if self.router.play(
            id,
            &self.settings,
            self.assets.overlay(),
            &mut self.machine,
            &mut self.external,
        ) == Playback::External
        {
            return;
        }
        if let Some(player) = self.player.as_mut() {
            player.play();
        }
    }

    pub(crate) fn pause_music(&mut self) {
        self.music_paused = true;
        if let Some(bgm) = self.external.bgm.as_mut() {
            bgm.set_stream_paused(true);
        }
    }

    pub(crate) fn resume_music(&mut self) {
        self.music_paused = false;
        if let Some(bgm) = self.external.bgm.as_mut() {
            bgm.set_stream_paused(false);
        }
    }

    pub(crate) fn play_ui_chime(&mut self, chime: UiChime) {
        if self.unfocus_muted {
            return;
        }
        let Some(gain_pct) = chime_gain_pct(chime, &self.settings) else {
            return;
        };
        let slot = &mut self.ui_chime_streams[chime.index()];
        let stream = slot.get_or_insert_with(|| build_wav_stream(chime)).clone();
        if let Some(player) = self.ui_sfx.as_mut() {
            player.set_stream(&stream);
            player.set_volume_db(pct_to_db(gain_pct, false));
            player.play();
        }
    }

    pub(crate) fn has_debug_override(&self) -> bool {
        self.debug_track.is_some() || self.debug_tone
    }

    /// Releases every player's playback before the engine tears down (#123).
    pub(crate) fn shutdown(&mut self) {
        let mut players = Vec::new();
        if let Some(player) = self.player.take() {
            players.push(player);
        }
        if let Some(bgm) = self.external.bgm.take() {
            players.push(bgm);
        }
        if let Some(sfx) = self.external.sfx.take() {
            players.push(sfx);
        }
        if let Some(ui) = self.ui_sfx.take() {
            players.push(ui);
        }
        if players.is_empty() {
            for slot in &mut self.ui_chime_streams {
                *slot = None;
            }
            self.external.cache.clear();
            return;
        }
        let mut had_playback = false;
        for player in &mut players {
            if player.has_stream_playback() {
                had_playback = true;
            }
            player.stop();
        }
        if had_playback && let Err(frames) = wait_for_retirement() {
            godot_warn!(
                "audio: the driver ran {frames} of the {SERVER_STEP_FRAMES} frames that retire \
                 the stopped playback within {} ms of the shutdown stop; Godot may report it leaked",
                RETIREMENT_WAIT_US / 1_000
            );
        }
        for player in &mut players {
            player.set_stream(Gd::<AudioStream>::null_arg());
        }
        for slot in &mut self.ui_chime_streams {
            *slot = None;
        }
        self.external.cache.clear();
    }

    pub(crate) fn fill(&mut self) {
        if !self.enabled || self.music_paused {
            return;
        }
        let Some(mut playback) = self.player.as_mut().and_then(generator_playback) else {
            return;
        };
        let available = playback.get_frames_available().min(MAX_PUSH_FRAMES);
        if available <= 0 {
            return;
        }

        let count = available as usize;
        self.scratch.resize(count, StereoFrame::default());
        self.machine.render_into(&mut self.scratch);
        self.buffer.resize(count);
        for (slot, frame) in self.buffer.as_mut_slice().iter_mut().zip(&self.scratch) {
            *slot = Vector2::new(frame.left, frame.right);
        }
        playback.push_buffer(&self.buffer);
    }
}

fn parse_sound_id(variable: DebugVar) -> Option<u8> {
    let value = debug_config::value(variable)?.trim();
    let (radix, digits) = if let Some(value) = value.strip_prefix("0x") {
        (16, value)
    } else if let Some(value) = value.strip_prefix('$') {
        (16, value)
    } else {
        (10, value)
    };
    u8::from_str_radix(digits, radix).ok()
}

/// Polls the driver until calls begun after the stop have run the frames
/// that force a mix step ([`RetirementWait`]); the frames counted when they
/// did not within [`RETIREMENT_WAIT_US`]. Each poll holds the driver's lock
/// for its two reads, in the order `RetirementWait::observe` assumes: the time
/// since the last mix, then the time to the next.
fn wait_for_retirement() -> Result<(), u64> {
    let time = godot::classes::Time::singleton();
    let mut server = godot::classes::AudioServer::singleton();
    let mut wait = RetirementWait::new(time.get_ticks_usec());
    loop {
        let read_at = time.get_ticks_usec();
        server.lock();
        let since_last_mix_s = server.get_time_since_last_mix();
        let to_next_mix_s = server.get_time_to_next_mix();
        server.unlock();
        let mix_rate = f64::from(server.get_mix_rate());
        let returned_at = time.get_ticks_usec();
        let read = DriverRead {
            read_at,
            since_last_mix_s,
            to_next_mix_s,
            mix_rate,
            returned_at,
        };
        if wait.observe(read) {
            return Ok(());
        }
        if wait.timed_out(returned_at) {
            return Err(wait.frames());
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

fn generator_playback(
    player: &mut Gd<AudioStreamPlayer>,
) -> Option<Gd<AudioStreamGeneratorPlayback>> {
    player
        .get_stream_playback()
        .and_then(|playback| playback.try_cast::<AudioStreamGeneratorPlayback>().ok())
}

fn load_external_stream(path: &Path, looping: bool) -> Option<Gd<AudioStream>> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    let gpath = GString::from(path.to_string_lossy().as_ref());
    match ext.as_str() {
        "ogg" => {
            let mut stream = AudioStreamOggVorbis::load_from_file(&gpath)?;
            stream.set_loop(looping);
            Some(stream.upcast::<AudioStream>())
        }
        "wav" => {
            let mut stream = AudioStreamWav::load_from_file(&gpath)?;
            stream.set_loop_mode(if looping {
                audio_stream_wav::LoopMode::FORWARD
            } else {
                audio_stream_wav::LoopMode::DISABLED
            });
            Some(stream.upcast::<AudioStream>())
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::{BoundedStreamCache, MAX_EXTERNAL_STREAM_CACHE, pct_to_db};
    use std::path::PathBuf;

    #[test]
    fn pct_to_db_handles_zero_mute_and_unity() {
        assert_eq!(pct_to_db(0, false), -80.0);
        assert_eq!(pct_to_db(100, true), -80.0);
        assert!((pct_to_db(100, false) - 0.0).abs() < 1e-5);
        assert!((pct_to_db(50, false) - -6.0206).abs() < 0.01);
    }

    #[test]
    fn external_stream_cache_reuses_decoded_entries_evicts_at_cap_and_clears() {
        assert_eq!(MAX_EXTERNAL_STREAM_CACHE, 64);
        let mut cache: BoundedStreamCache<(PathBuf, bool), usize> = BoundedStreamCache::new(2);
        let mut loads = 0usize;

        let k1 = (PathBuf::from("sfx/hit.wav"), false);
        let k1_loop = (PathBuf::from("sfx/hit.wav"), true);
        let k2 = (PathBuf::from("bgm/town.ogg"), true);
        let k3 = (PathBuf::from("sfx/menu.wav"), false);

        // First trigger loads; repeated trigger hits cache without re-loading.
        let v1 = cache.get_or_try_insert_with(k1.clone(), |_| {
            loads += 1;
            Some(101)
        });
        assert_eq!(v1, Some(101));
        let v1_again = cache.get_or_try_insert_with(k1.clone(), |_| {
            loads += 1;
            Some(999)
        });
        assert_eq!(v1_again, Some(101));
        assert_eq!(loads, 1);

        // Failed loads do not pollute cache.
        assert_eq!(
            cache.get_or_try_insert_with(k1_loop.clone(), |_| None),
            None
        );
        assert_eq!(cache.len(), 1);

        // Second distinct key fills to capacity 2.
        assert_eq!(
            cache.get_or_try_insert_with(k2.clone(), |_| {
                loads += 1;
                Some(202)
            }),
            Some(202)
        );
        assert_eq!(cache.len(), 2);

        // Third distinct key evicts oldest (k1) while staying bounded at 2.
        assert_eq!(
            cache.get_or_try_insert_with(k3.clone(), |_| {
                loads += 1;
                Some(303)
            }),
            Some(303)
        );
        assert_eq!(cache.len(), 2);

        // k2 is still cached, k1 must reload.
        assert_eq!(
            cache.get_or_try_insert_with(k2, |_| {
                loads += 1;
                Some(999)
            }),
            Some(202)
        );
        assert_eq!(loads, 3);
        assert_eq!(
            cache.get_or_try_insert_with(k1, |_| {
                loads += 1;
                Some(104)
            }),
            Some(104)
        );
        assert_eq!(loads, 4);

        cache.clear();
        assert_eq!(cache.len(), 0);
    }
}
