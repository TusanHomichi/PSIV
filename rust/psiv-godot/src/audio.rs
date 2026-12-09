//! Minimal Godot output bridge for the native PSIV sound machine.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::hash::Hash;
use std::path::{Path, PathBuf};

use crate::audio_router::{
    AudioPlaybackPlan, SoundKind, classify_sound, pct_to_db, plan_sound_playback,
    stops_external_bgm, stops_external_sfx,
};
use crate::audio_shutdown::{DriverRead, RETIREMENT_WAIT_US, RetirementWait, SERVER_STEP_FRAMES};
use crate::debug_config::{self, DebugVar};
use crate::pack_assets::PackAssets;
use crate::shell_ui::{UiChime, build_wav_stream, chime_gain_pct};
use godot::classes::{
    AudioStream, AudioStreamGenerator, AudioStreamGeneratorPlayback, AudioStreamOggVorbis,
    AudioStreamPlayer, AudioStreamWav, Node, audio_stream_wav,
};
use godot::prelude::*;
use psiv_data::{AudioSettings, SoundFiles, SoundTrackKind};
use psiv_sound::{
    AudioMix, DacSample, FmVoice, ModulationEnvelope, PsgEnvelope, SAMPLE_RATE, SoundBank,
    SoundMachine, SoundSequence, SoundTrack, StereoFrame, TrackKind,
};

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

pub(crate) struct AudioOutput {
    player: Option<Gd<AudioStreamPlayer>>,
    external_bgm: Option<Gd<AudioStreamPlayer>>,
    external_sfx: Option<Gd<AudioStreamPlayer>>,
    ui_sfx: Option<Gd<AudioStreamPlayer>>,
    ui_chime_streams: [Option<Gd<AudioStreamWav>>; UiChime::COUNT],
    external_streams: BoundedStreamCache<(PathBuf, bool), Gd<AudioStream>>,
    external_bgm_playing: bool,
    external_sfx_id: Option<u8>,
    machine: SoundMachine,
    assets: PackAssets,
    settings: AudioSettings,
    unfocus_muted: bool,
    sound_symbols: BTreeMap<u8, (SoundKind, String)>,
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

        let mut sound_symbols = BTreeMap::new();
        for rec in files.music_records() {
            sound_symbols.insert(rec.id, (SoundKind::Bgm, rec.symbol.clone()));
        }
        for rec in files.sfx_records() {
            sound_symbols.insert(rec.id, (SoundKind::Sfx, rec.symbol.clone()));
        }

        let mut machine = SoundMachine::new();
        machine.load_bank(bank);

        Self {
            player: Some(player),
            external_bgm: Some(external_bgm),
            external_sfx: Some(external_sfx),
            ui_sfx: Some(ui_sfx),
            ui_chime_streams: std::array::from_fn(|_| None),
            external_streams: BoundedStreamCache::new(MAX_EXTERNAL_STREAM_CACHE),
            external_bgm_playing: false,
            external_sfx_id: None,
            machine,
            assets,
            settings: AudioSettings::default(),
            unfocus_muted: false,
            sound_symbols,
            enabled: false,
            music_paused: false,
            debug_track: parse_sound_id(DebugVar::Track),
            debug_tone: debug_config::is_one(DebugVar::Tone),
            scratch: Vec::new(),
            buffer: PackedVector2Array::new(),
        }
    }

    pub(crate) fn attach_to<T: Inherits<Node>>(&self, parent: &mut Gd<T>) {
        if let Some(player) = self.player.as_ref() {
            parent.upcast_mut::<Node>().add_child(player);
        }
        if let Some(bgm) = self.external_bgm.as_ref() {
            parent.upcast_mut::<Node>().add_child(bgm);
        }
        if let Some(sfx) = self.external_sfx.as_ref() {
            parent.upcast_mut::<Node>().add_child(sfx);
        }
        if let Some(ui) = self.ui_sfx.as_ref() {
            parent.upcast_mut::<Node>().add_child(ui);
        }
    }

    fn effective_muted(&self) -> bool {
        self.settings.muted || self.unfocus_muted
    }

    fn refresh_mix(&mut self) {
        let muted = self.effective_muted();
        let mix = AudioMix::from_percentages(
            self.settings.master_pct,
            self.settings.fm_pct,
            self.settings.psg_pct,
            muted,
            self.settings.mono,
        );
        self.machine.set_mix(mix);
        let bgm_pct =
            ((u16::from(self.settings.master_pct) * u16::from(self.settings.bgm_pct)) / 100) as u8;
        let sfx_pct =
            ((u16::from(self.settings.master_pct) * u16::from(self.settings.sfx_pct)) / 100) as u8;
        if let Some(bgm) = self.external_bgm.as_mut() {
            bgm.set_volume_db(pct_to_db(bgm_pct, muted));
        }
        if let Some(sfx) = self.external_sfx.as_mut() {
            sfx.set_volume_db(pct_to_db(sfx_pct, muted));
        }
    }

    pub(crate) fn apply_settings(&mut self, settings: &AudioSettings) {
        self.settings = settings.clone();
        self.refresh_mix();
    }

    /// Swaps the loaded sound bank, symbol map, and external audio overlay in
    /// place during `--dev` hot-reload without tearing down Godot audio nodes.
    pub(crate) fn reload(&mut self, bank: SoundBank, assets: PackAssets, files: &SoundFiles) {
        self.stop_external_bgm();
        self.stop_external_sfx();
        self.external_streams.clear();
        self.sound_symbols.clear();
        for rec in files.music_records() {
            self.sound_symbols
                .insert(rec.id, (SoundKind::Bgm, rec.symbol.clone()));
        }
        for rec in files.sfx_records() {
            self.sound_symbols
                .insert(rec.id, (SoundKind::Sfx, rec.symbol.clone()));
        }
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

    fn external_stream(&mut self, path: &Path, looping: bool) -> Option<Gd<AudioStream>> {
        let key = (path.to_path_buf(), looping);
        self.external_streams
            .get_or_try_insert_with(key, |(p, is_loop)| load_external_stream(p, *is_loop))
    }

    pub(crate) fn play(&mut self, id: u8) {
        self.enabled = true;
        if self.has_debug_override() {
            self.machine.play(id);
            if let Some(player) = self.player.as_mut() {
                player.play();
            }
            return;
        }
        let (kind, symbol) = match self.sound_symbols.get(&id) {
            Some((k, sym)) => (*k, Some(sym.as_str())),
            None => (classify_sound(id, false), None),
        };
        match plan_sound_playback(&self.settings, self.assets.overlay(), id, kind, symbol) {
            AudioPlaybackPlan::ExternalFile(path) => match kind {
                SoundKind::Bgm => {
                    if self.external_bgm.is_some()
                        && let Some(stream) = self.external_stream(&path, true)
                    {
                        self.machine.stop_all();
                        self.stop_external_sfx();
                        let vol = ((u16::from(self.settings.master_pct)
                            * u16::from(self.settings.bgm_pct))
                            / 100) as u8;
                        let muted = self.effective_muted();
                        if let Some(bgm) = self.external_bgm.as_mut() {
                            bgm.set_stream(&stream);
                            bgm.set_volume_db(pct_to_db(vol, muted));
                            bgm.play();
                            self.external_bgm_playing = true;
                        }
                        return;
                    }
                }
                SoundKind::Sfx => {
                    if self.external_sfx.is_some()
                        && let Some(stream) = self.external_stream(&path, false)
                    {
                        let vol = ((u16::from(self.settings.master_pct)
                            * u16::from(self.settings.sfx_pct))
                            / 100) as u8;
                        let muted = self.effective_muted();
                        if let Some(sfx) = self.external_sfx.as_mut() {
                            sfx.set_stream(&stream);
                            sfx.set_volume_db(pct_to_db(vol, muted));
                            sfx.play();
                            self.external_sfx_id = Some(id);
                            return;
                        }
                    }
                }
                SoundKind::Control => {}
            },
            AudioPlaybackPlan::Chip => {}
        }
        if stops_external_bgm(id, kind) {
            self.stop_external_bgm();
        }
        if stops_external_sfx(id, kind, self.external_sfx_id) {
            self.stop_external_sfx();
        }
        self.machine.play(id);
        if let Some(player) = self.player.as_mut() {
            player.play();
        }
    }

    fn stop_external_bgm(&mut self) {
        if self.external_bgm_playing
            && let Some(bgm) = self.external_bgm.as_mut()
        {
            bgm.stop();
        }
        self.external_bgm_playing = false;
    }

    fn stop_external_sfx(&mut self) {
        if self.external_sfx_id.is_some()
            && let Some(sfx) = self.external_sfx.as_mut()
        {
            sfx.stop();
        }
        self.external_sfx_id = None;
    }

    pub(crate) fn pause_music(&mut self) {
        self.music_paused = true;
        if let Some(bgm) = self.external_bgm.as_mut() {
            bgm.set_stream_paused(true);
        }
    }

    pub(crate) fn resume_music(&mut self) {
        self.music_paused = false;
        if let Some(bgm) = self.external_bgm.as_mut() {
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
        if let Some(bgm) = self.external_bgm.take() {
            players.push(bgm);
        }
        if let Some(sfx) = self.external_sfx.take() {
            players.push(sfx);
        }
        if let Some(ui) = self.ui_sfx.take() {
            players.push(ui);
        }
        if players.is_empty() {
            for slot in &mut self.ui_chime_streams {
                *slot = None;
            }
            self.external_streams.clear();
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
        self.external_streams.clear();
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

pub(crate) fn sound_bank_from_data(files: &SoundFiles) -> Result<SoundBank, String> {
    let envelopes = files
        .volume_envelopes()
        .iter()
        .cloned()
        .map(PsgEnvelope::from_bytes)
        .collect::<Vec<_>>();
    let modulation_envelopes = files
        .modulation_envelopes()
        .iter()
        .cloned()
        .map(ModulationEnvelope::from_bytes)
        .collect::<Vec<_>>();
    let mut sequences = Vec::new();
    for record in files.music_records().chain(files.sfx_records()) {
        let voices = record
            .voices
            .iter()
            .map(|bytes| FmVoice::from_bytes(bytes).map_err(|error| error.to_string()))
            .collect::<Result<Vec<_>, _>>()?;
        let tracks = record
            .tracks
            .iter()
            .map(|source| {
                let kind = match source.kind {
                    SoundTrackKind::Fm => TrackKind::Fm,
                    SoundTrackKind::Psg => TrackKind::Psg,
                };
                let mut track =
                    SoundTrack::with_channel(kind, Some(source.channel), source.bytes.clone())
                        .start_offset(source.start_offset)
                        .volume(source.initial_volume);
                track.initial_voice = source.initial_voice;
                track.initial_transpose = source.initial_transpose;
                track.psg_envelope = source.psg_envelope;
                track.modulation_envelope = source.modulation_envelope;
                track.tick_multiplier = source.tick_multiplier;
                track.dac = source.dac;
                track
            })
            .collect();
        sequences.push(
            SoundSequence::new(record.id, record.tempo, voices, envelopes.clone(), tracks)
                .with_modulation_envelopes(modulation_envelopes.clone()),
        );
    }
    let dac_samples = files
        .dac_samples()
        .map(|(id, bytes)| DacSample {
            id,
            bytes: bytes.to_vec(),
        })
        .collect();
    Ok(SoundBank::new(sequences, dac_samples))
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
    use super::{BoundedStreamCache, MAX_EXTERNAL_STREAM_CACHE, sound_bank_from_data};
    use psiv_sound::{Chip, DRIVER_TICK_HZ, RegisterWrite, SAMPLE_RATE, SoundMachine};
    use std::path::PathBuf;
    use std::sync::OnceLock;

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

    fn piata_bank() -> Option<&'static psiv_sound::SoundBank> {
        static BANK: OnceLock<Option<psiv_sound::SoundBank>> = OnceLock::new();
        let cached = BANK
            .get_or_init(|| {
                crate::test_support::retail_game_data()
                    .map(|data| sound_bank_from_data(data.sound()).expect("sound records resolve"))
            })
            .as_ref();
        if cached.is_none() {
            eprintln!("runtime pack not present; skipping");
        }
        cached
    }

    fn real_track_log() -> Option<Vec<psiv_sound::RegisterWrite>> {
        let bank = piata_bank()?;
        let mut machine = SoundMachine::with_register_trace();
        machine.load_bank(bank.clone());
        machine.play(0x84);
        let frames = (SAMPLE_RATE / DRIVER_TICK_HZ) as usize * 3;
        let _ = machine.render_frames(frames);
        assert!(
            machine.last_error().is_none(),
            "real track failed: {:?}",
            machine.last_error()
        );
        Some(machine.take_register_log())
    }

    #[test]
    fn real_piata_track_first_ticks_are_deterministic_and_include_dac() {
        let Some(first) = real_track_log() else {
            return;
        };
        let second = real_track_log().unwrap();
        assert_eq!(first, second);
        assert!(first.iter().any(|write| {
            write.chip == Chip::Ym2612 && write.register == 0x2b && write.value == 0x80
        }));
        assert!(
            first
                .iter()
                .any(|write| write.chip == Chip::Ym2612 && write.register == 0x2a)
        );
    }

    #[test]
    fn debug_track_bank_contains_the_pack_path() {
        let Some(bank) = piata_bank() else { return };
        assert!(bank.sequences.iter().any(|sequence| sequence.id == 0x84));
        assert!(bank.sequences.iter().any(|sequence| sequence.id == 0xf2));
    }

    #[test]
    fn every_extracted_record_can_start_three_driver_ticks() {
        let Some(bank) = piata_bank() else { return };
        let ids: Vec<u8> = bank.sequences.iter().map(|sequence| sequence.id).collect();
        let frames = (SAMPLE_RATE / DRIVER_TICK_HZ) as usize * 3;
        for id in ids {
            let mut machine = SoundMachine::new();
            machine.load_bank(bank.clone());
            machine.play(id);
            let _ = machine.render_frames(frames);
            assert!(
                machine.last_error().is_none(),
                "extracted record {id:#04x} failed: {:?}",
                machine.last_error()
            );
        }
    }

    /// Renders `seconds` of one retail record as raw PCM bits.
    fn retail_pcm(
        bank: &psiv_sound::SoundBank,
        machine: &mut SoundMachine,
        id: u8,
        seconds: usize,
    ) -> Vec<(u32, u32)> {
        machine.load_bank(bank.clone());
        machine.play(id);
        let pcm = machine
            .render_frames(SAMPLE_RATE as usize * seconds)
            .into_iter()
            .map(|frame| (frame.left.to_bits(), frame.right.to_bits()))
            .collect();
        assert!(machine.last_error().is_none(), "{:?}", machine.last_error());
        pcm
    }

    fn audible(pcm: &[(u32, u32)]) -> bool {
        pcm.iter()
            .any(|&(left, right)| f32::from_bits(left) != 0.0 || f32::from_bits(right) != 0.0)
    }

    fn run_ticks(machine: &mut SoundMachine, ticks: usize) {
        for _ in 0..ticks {
            let _ = machine.tick();
        }
    }

    /// The last value each tick wrote to one YM register: what the channel
    /// plays with that frame.
    fn ym_settled(log: &[RegisterWrite], port: u8, register: u8) -> Vec<u8> {
        let mut settled: Vec<(u64, u8)> = Vec::new();
        for write in log.iter().filter(|write| {
            write.chip == Chip::Ym2612 && write.port == port && write.register == register
        }) {
            match settled.last_mut() {
                Some(last) if last.0 == write.tick => last.1 = write.value,
                _ => settled.push((write.tick, write.value)),
            }
        }
        settled.into_iter().map(|(_, value)| value).collect()
    }

    /// FM4's writes: its key-on/off and its registers (port 1, channel 0).
    fn fm4_writes(log: &[RegisterWrite]) -> Vec<(u8, u8)> {
        log.iter()
            .filter(|write| write.chip == Chip::Ym2612)
            .filter(|write| {
                (write.register == 0x28 && write.value & 0x07 == 4)
                    || (write.port == 1 && write.register >= 0x30 && write.register & 3 == 0)
            })
            .map(|write| (write.register, write.value))
            .collect()
    }

    /// Every retail record runs a minute of driver ticks without a sequence
    /// error: the 52 songs `$81-$B4` on their own, the 67 effects `$B5-$F7`
    /// and the 3 special effects `$F8-$FA` over `$91`, and `$FB` and `$FD`
    /// over `$91` with `$F9` playing.
    #[test]
    fn every_retail_sound_runs_a_minute_without_an_error() {
        let Some(bank) = piata_bank() else { return };
        let ids: Vec<u8> = bank.sequences.iter().map(|sequence| sequence.id).collect();
        let count = |range: std::ops::RangeInclusive<u8>| {
            ids.iter().filter(|id| range.contains(id)).count()
        };
        assert_eq!(
            (count(0x81..=0xb4), count(0xb5..=0xf7), count(0xf8..=0xfa)),
            (52, 67, 3)
        );
        for id in ids.iter().copied().chain([0xfb, 0xfd]) {
            let mut machine = SoundMachine::new();
            machine.load_bank(bank.clone());
            if id > 0xb4 {
                machine.play(0x91);
                run_ticks(&mut machine, 60);
            }
            if id > 0xfa {
                machine.play(0xf9);
                run_ticks(&mut machine, 60);
            }
            machine.play(id);
            run_ticks(&mut machine, 60 * 60);
            assert!(
                machine.last_error().is_none(),
                "{id:#04x}: {:?}",
                machine.last_error()
            );
        }
    }

    /// The only retail pan animation, `FF 00 01 02 01 03 03` (`$91` FM3,
    /// `$92` FM5, `$95` FM3): type 1 moves `$B4`'s L/R bits one step every
    /// three notes, through table 2 and on into table 3's first byte, so the
    /// channel's notes go `$C0`, `$80`, `$C0`, `$40` three at a time. A voice
    /// change (`SetVoice`) rewrites `$B4` from `$27(a5)` before the note's
    /// step in the same frame, so each frame's last write is the one heard.
    #[test]
    fn retail_pan_animation_moves_the_channel_note_by_note() {
        let Some(bank) = piata_bank() else { return };
        const CYCLE: [u8; 4] = [0x80, 0xc0, 0x40, 0xc0];
        for (id, port, register) in [(0x91, 0, 0xb6), (0x92, 1, 0xb5), (0x95, 0, 0xb6)] {
            let mut machine = SoundMachine::with_register_trace();
            machine.load_bank(bank.clone());
            machine.play(id);
            run_ticks(&mut machine, 60 * 30);
            assert!(machine.last_error().is_none(), "{:?}", machine.last_error());
            let pans = ym_settled(&machine.take_register_log(), port, register);
            let first = pans
                .iter()
                .position(|&value| value & 0xc0 == 0x80)
                .unwrap_or_else(|| panic!("{id:#04x} never panned: {pans:x?}"));
            let steps = &pans[first..];
            assert!(steps.len() >= 48, "{id:#04x}: {pans:x?}");
            for (note, value) in steps.iter().enumerate() {
                assert_eq!(
                    value & 0xc0,
                    CYCLE[note / 3 % 4],
                    "{id:#04x} note {note}: {steps:x?}"
                );
            }
        }
    }

    /// A retail special effect (`$F8-$FA`, all on FM4) over `$91` holds the
    /// song's FM4: the channel hears exactly what it hears with no song
    /// playing. `$FD` then gives FM4 back and the song's FM4 notes return,
    /// while on its own the effect leaves FM4 silent.
    #[test]
    fn retail_special_effects_hold_fm4_until_fd() {
        let Some(bank) = piata_bank() else { return };
        for id in 0xf8..=0xfa {
            let mut over = SoundMachine::with_register_trace();
            over.load_bank(bank.clone());
            over.play(0x91);
            run_ticks(&mut over, 120);
            let _ = over.take_register_log();
            over.play(id);
            run_ticks(&mut over, 240);
            let during = over.take_register_log();
            over.play(0xfd);
            run_ticks(&mut over, 600);
            let after = over.take_register_log();
            assert!(over.last_error().is_none(), "{:?}", over.last_error());

            let mut alone = SoundMachine::with_register_trace();
            alone.load_bank(bank.clone());
            alone.play(id);
            run_ticks(&mut alone, 240);
            let alone_during = alone.take_register_log();
            alone.play(0xfd);
            run_ticks(&mut alone, 600);
            let alone_after = alone.take_register_log();

            assert!(!fm4_writes(&during).is_empty(), "{id:#04x}");
            assert_eq!(fm4_writes(&during), fm4_writes(&alone_during), "{id:#04x}");
            let key_ons = |log: &[RegisterWrite]| {
                fm4_writes(log)
                    .into_iter()
                    .filter(|&(register, value)| register == 0x28 && value == 0xf4)
                    .count()
            };
            assert!(key_ons(&after) > 0, "{id:#04x}: the song's FM4 stayed held");
            assert_eq!(key_ons(&alone_after), 0, "{id:#04x}");
        }
    }

    /// `$FB` over a retail song fades it and ends in `StopAllSound`: half a
    /// second later nothing writes but the DAC finishing its sample.
    #[test]
    fn a_retail_fade_ends_in_silence() {
        let Some(bank) = piata_bank() else { return };
        let mut machine = SoundMachine::with_register_trace();
        machine.load_bank(bank.clone());
        machine.play(0x84);
        run_ticks(&mut machine, 120);
        machine.play(0xfb);
        // Fourteen raises every other frame, then `StopAllSound` at +30.
        run_ticks(&mut machine, 31);
        let fading = machine.take_register_log();
        assert!(machine.last_error().is_none(), "{:?}", machine.last_error());
        assert!(
            fading
                .iter()
                .any(|write| write.chip == Chip::Ym2612 && write.register == 0x2b),
            "the fade never reached StopAllSound"
        );
        run_ticks(&mut machine, 30);
        let after: Vec<_> = machine
            .take_register_log()
            .into_iter()
            .filter(|write| write.register != 0x2a)
            .collect();
        assert!(after.is_empty(), "{after:?}");
    }

    /// #92: the live machine the bridge builds keeps no chip-write trace, and
    /// tracing never changes one PCM bit. `$84` drives the DAC (YM `$2A`, the
    /// write that grew the old always-on trace); `$F5` is a battle SFX.
    #[test]
    fn the_live_machine_keeps_no_trace_and_tracing_changes_no_pcm() {
        let Some(bank) = piata_bank() else { return };
        for (id, dac) in [(0x84, true), (0xf5, false)] {
            let mut traced = SoundMachine::with_register_trace();
            let mut live = SoundMachine::new();
            let traced_pcm = retail_pcm(bank, &mut traced, id, 3);
            let live_pcm = retail_pcm(bank, &mut live, id, 3);
            let log = traced.take_register_log();
            assert!(!log.is_empty(), "{id:#04x} wrote nothing");
            if dac {
                assert!(
                    log.iter()
                        .any(|write| write.chip == Chip::Ym2612 && write.register == 0x2a),
                    "{id:#04x} never wrote the DAC"
                );
            }
            assert!(audible(&traced_pcm), "{id:#04x} rendered silence");
            assert_eq!(live.register_log().writes(), None);
            assert_eq!(traced_pcm, live_pcm, "the trace changed {id:#04x}'s PCM");
        }
    }
}
