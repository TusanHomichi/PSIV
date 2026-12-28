//! Adapters from PSIV's chip synthesizer and external file overrides to
//! `kit-audio` and `kit-bevy-shell::audio`.

#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, VecDeque};
use std::io::Cursor;
use std::num::{NonZero, NonZeroU32};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use bevy::audio::Decodable;
use bevy::prelude::*;
use kit_audio::{
    AudioError, DecodedPcm, ExternalMusicSource, LiveAudioEngine, LiveSendError, LiveStreamConfig,
    LiveStreamHandle, live_stereo_stream,
};
use kit_bevy_shell::audio::{ExternalMusicAsset, PcmAudioAsset, SingleUseStreamAsset};
use psiv_shell::sfx::{UI_CHIME_SAMPLE_RATE, UiChime, render_chime_pcm_f32};
use psiv_sound::playback::{Channel, ChipOutput, ExternalAudio, ExternalCueRequest};
use psiv_sound::{AudioMix, SAMPLE_RATE, SoundMachine, StereoFrame};
use rodio::Source as _;

/// Bounded capacity for retired `Box<SoundMachine>` instances returned to the
/// main thread for off-callback destruction.
const RETIRED_MACHINE_CAPACITY: usize = 8;

/// Ordered control command delivered to the callback-owned [`SoundMachine`].
pub(super) enum ChipCommand {
    Play(u8),
    StopAll,
    SetMix(AudioMix),
    /// Pre-initialized replacement machine prepared off-callback; the callback
    /// performs an O(1) pointer swap and returns the old machine for off-thread
    /// drop.
    ReplaceMachine(Box<SoundMachine>),
}

struct SoundMachineEngine {
    machine: Box<SoundMachine>,
    frames: [StereoFrame; 512],
    retire_tx: mpsc::SyncSender<Box<SoundMachine>>,
}

impl LiveAudioEngine for SoundMachineEngine {
    type Command = ChipCommand;

    fn apply(&mut self, cmd: Self::Command) {
        match cmd {
            ChipCommand::Play(id) => self.machine.play(id),
            ChipCommand::StopAll => self.machine.stop_all(),
            ChipCommand::SetMix(mix) => self.machine.set_mix(mix),
            ChipCommand::ReplaceMachine(new_machine) => {
                let previous = std::mem::replace(&mut self.machine, new_machine);
                let _ = self.retire_tx.try_send(previous);
            }
        }
    }

    fn render_stereo(&mut self, interleaved_out: &mut [f32]) {
        for block in interleaved_out.chunks_mut(2 * self.frames.len()) {
            let active = &mut self.frames[..block.len() / 2];
            self.machine.render_into(active);
            for (stereo, frame) in block.as_chunks_mut::<2>().0.iter_mut().zip(active) {
                stereo.copy_from_slice(&[frame.left, frame.right]);
            }
        }
    }
}

/// Thread-safe handle to the callback-owned [`SoundMachine`] live stream with
/// an ordered main-thread outbox so queue saturation (for example while a chip
/// sink is paused) never drops `StopAll`, mix updates, or post-reload cues.
pub(super) struct Chip {
    handle: LiveStreamHandle<ChipCommand>,
    outbox: VecDeque<ChipCommand>,
    retire_rx: Mutex<mpsc::Receiver<Box<SoundMachine>>>,
}

impl Chip {
    pub(super) fn new(machine: SoundMachine) -> (Self, SingleUseStreamAsset) {
        let rate = NonZeroU32::new(SAMPLE_RATE).expect("PSIV sample rate is non-zero");
        Self::with_config(machine, LiveStreamConfig::new(rate))
    }

    fn with_config(
        machine: SoundMachine,
        config: LiveStreamConfig,
    ) -> (Self, SingleUseStreamAsset) {
        let (retire_tx, retire_rx) = mpsc::sync_channel(RETIRED_MACHINE_CAPACITY);
        let engine = SoundMachineEngine {
            machine: Box::new(machine),
            frames: [StereoFrame::default(); 512],
            retire_tx,
        };
        let (handle, stream) = live_stereo_stream(engine, config);
        (
            Self {
                handle,
                outbox: VecDeque::new(),
                retire_rx: Mutex::new(retire_rx),
            },
            SingleUseStreamAsset::new(stream, config.sample_rate),
        )
    }

    /// Flushes any backlogged commands in strict FIFO order and drops any
    /// replaced [`SoundMachine`] instances off the audio callback thread.
    pub(super) fn flush(&mut self) {
        let rx = self
            .retire_rx
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        while rx.try_recv().is_ok() {}
        drop(rx);
        while let Some(cmd) = self.outbox.pop_front() {
            match self.handle.try_send(cmd) {
                Ok(()) => {}
                Err(LiveSendError::Full(cmd)) => {
                    self.outbox.push_front(cmd);
                    break;
                }
                Err(LiveSendError::Disconnected(_)) => {
                    self.outbox.clear();
                    break;
                }
            }
        }
    }

    fn enqueue(&mut self, cmd: ChipCommand) {
        self.flush();
        if self.outbox.is_empty() {
            match self.handle.try_send(cmd) {
                Ok(()) | Err(LiveSendError::Disconnected(_)) => {}
                Err(LiveSendError::Full(cmd)) => self.push_outbox(cmd),
            }
        } else {
            self.push_outbox(cmd);
        }
    }

    fn push_outbox(&mut self, cmd: ChipCommand) {
        match cmd {
            // A fresh pre-configured machine supersedes any older queued
            // commands that have not yet reached the ring buffer.
            ChipCommand::ReplaceMachine(_) => {
                self.outbox.clear();
                self.outbox.push_back(cmd);
            }
            // Coalesce consecutive mix updates at the tail of the outbox.
            ChipCommand::SetMix(mix) => {
                if let Some(ChipCommand::SetMix(tail)) = self.outbox.back_mut() {
                    *tail = mix;
                } else {
                    self.outbox.push_back(ChipCommand::SetMix(mix));
                }
            }
            // Coalesce consecutive StopAll requests at the tail.
            ChipCommand::StopAll => {
                if !matches!(self.outbox.back(), Some(ChipCommand::StopAll)) {
                    self.outbox.push_back(ChipCommand::StopAll);
                }
            }
            ChipCommand::Play(id) => self.outbox.push_back(ChipCommand::Play(id)),
        }
    }

    pub(super) fn set_mix(&mut self, mix: AudioMix) {
        self.enqueue(ChipCommand::SetMix(mix));
    }

    /// Installs a freshly prepared [`SoundMachine`] (with its new bank and
    /// active mix already applied off-callback) via an O(1) swap.
    pub(super) fn replace_machine(&mut self, machine: SoundMachine) {
        self.enqueue(ChipCommand::ReplaceMachine(Box::new(machine)));
    }
}

impl ChipOutput for Chip {
    fn play(&mut self, id: u8) {
        self.enqueue(ChipCommand::Play(id));
    }

    fn stop_all(&mut self) {
        self.enqueue(ChipCommand::StopAll);
    }
}

/// Each music player owns a single pre-opened [`ExternalMusicAsset`]; effects
/// (and non-looping music cues) share decoded PCM samples through
/// [`PcmAudioAsset`] with independent cursors and per-cue playback parameters.
pub(super) struct Clip {
    pub(super) kind: ClipKind,
    pub(super) volume_pct: u16,
    pub(super) speed: f32,
    pub(super) looping: bool,
}

pub(super) enum ClipKind {
    Music(ExternalMusicAsset),
    BoundedMusic(BoundedMusicAsset),
    Pcm(PcmAudioAsset),
}

enum BoundedMusicDecoder {
    Looped(rodio::decoder::LoopedDecoder<Cursor<Vec<u8>>>),
    Once(rodio::Decoder<Cursor<Vec<u8>>>),
}

impl BoundedMusicDecoder {
    fn channels(&self) -> rodio::ChannelCount {
        match self {
            Self::Looped(d) => d.channels(),
            Self::Once(d) => d.channels(),
        }
    }

    fn sample_rate(&self) -> rodio::SampleRate {
        match self {
            Self::Looped(d) => d.sample_rate(),
            Self::Once(d) => d.sample_rate(),
        }
    }

    fn current_span_len(&self) -> Option<usize> {
        match self {
            Self::Looped(d) => d.current_span_len(),
            Self::Once(d) => d.current_span_len(),
        }
    }

    fn next_checked(&mut self) -> Option<Result<f32, AudioError>> {
        let format = (self.channels(), self.sample_rate());
        let sample = match self {
            Self::Looped(d) => d.next()?,
            Self::Once(d) => d.next()?,
        };
        if format != (self.channels(), self.sample_rate()) {
            Some(Err(AudioError::Decode(
                "audio format changed during playback".into(),
            )))
        } else if sample.abs() > f32::MAX / (4.0 * u32::MAX as f32) || !sample.is_finite() {
            Some(Err(AudioError::Decode("unplayable audio sample".into())))
        } else {
            Some(Ok(sample))
        }
    }
}

fn check_music_format(channels: u16, rate: u32) -> Result<(), AudioError> {
    if !(1..=8).contains(&channels) || !(2_400..=192_000).contains(&rate) {
        return Err(AudioError::Decode(format!(
            "unsupported format: {channels} channels at {rate} Hz"
        )));
    }
    for output in [
        22_050, 24_000, 32_000, 44_100, 48_000, 64_000, 88_200, 96_000, 128_000, 176_400, 192_000,
        352_800, 384_000,
    ] {
        let (mut divisor, mut rem) = (rate, output);
        while rem != 0 {
            (divisor, rem) = (rem, divisor % rem);
        }
        if (rate / divisor).checked_mul(output / divisor - 1).is_none() {
            return Err(AudioError::Decode(format!(
                "unsafe resampling ratio: {rate} to {output} Hz"
            )));
        }
    }
    Ok(())
}

fn guard_wav_header(bytes: &[u8]) -> Result<(), AudioError> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Ok(());
    }
    let mut pos = 12usize;
    while pos + 8 <= bytes.len() {
        let id = &bytes[pos..pos + 4];
        let size = u32::from_le_bytes(bytes[pos + 4..pos + 8].try_into().unwrap()) as usize;
        let data_start = pos + 8;
        let Some(data_end) = data_start.checked_add(size) else {
            return Err(AudioError::Decode("truncated WAV chunk".into()));
        };
        if id == b"fmt " {
            if size < 16 || data_end > bytes.len() {
                return Err(AudioError::Decode("truncated WAV fmt chunk".into()));
            }
            let channels = u16::from_le_bytes([bytes[data_start + 2], bytes[data_start + 3]]);
            let sample_rate =
                u32::from_le_bytes(bytes[data_start + 4..data_start + 8].try_into().unwrap());
            check_music_format(channels, sample_rate)?;
        } else if id == b"data" && data_end > bytes.len() {
            return Err(AudioError::Decode("truncated WAV payload".into()));
        }
        pos = data_end.saturating_add(size & 1);
    }
    Ok(())
}

/// Streaming music decoder backed by bounded in-memory pack bytes (never
/// reopening a raw path and never expanding long BGM tracks into a full PCM
/// buffer).
pub(super) struct BoundedMusicSource {
    decoder: Option<BoundedMusicDecoder>,
    first: std::vec::IntoIter<f32>,
}

impl BoundedMusicSource {
    pub(super) fn from_bytes(
        bytes: Vec<u8>,
        ext_hint: Option<&str>,
        looping: bool,
    ) -> Result<Self, AudioError> {
        if bytes.is_empty() {
            return Err(AudioError::Decode("empty music stream".into()));
        }
        guard_wav_header(&bytes)?;
        let byte_len = bytes.len() as u64;
        let mut builder = rodio::Decoder::builder()
            .with_data(Cursor::new(bytes))
            .with_byte_len(byte_len)
            .with_seekable(true);
        if let Some(ext) = ext_hint {
            builder = builder.with_hint(ext);
        }
        let mut decoder = if looping {
            BoundedMusicDecoder::Looped(
                builder
                    .build_looped()
                    .map_err(|err| AudioError::Decode(err.to_string()))?,
            )
        } else {
            BoundedMusicDecoder::Once(
                builder
                    .build()
                    .map_err(|err| AudioError::Decode(err.to_string()))?,
            )
        };
        let channels = decoder.channels().get();
        check_music_format(channels, decoder.sample_rate().get())?;
        let mut first = Vec::with_capacity(usize::from(channels));
        for _ in 0..channels {
            let sample = decoder
                .next_checked()
                .ok_or_else(|| AudioError::Decode("incomplete first music frame".into()))??;
            first.push(sample);
        }
        Ok(Self {
            decoder: Some(decoder),
            first: first.into_iter(),
        })
    }

    pub(super) fn silent() -> Self {
        Self {
            decoder: None,
            first: Vec::new().into_iter(),
        }
    }
}

impl Iterator for BoundedMusicSource {
    type Item = f32;

    fn next(&mut self) -> Option<Self::Item> {
        if let Some(sample) = self.first.next() {
            return Some(sample);
        }
        if let Some(Ok(sample)) = self.decoder.as_mut()?.next_checked() {
            return Some(sample);
        }
        self.decoder = None;
        None
    }
}

impl rodio::Source for BoundedMusicSource {
    fn current_span_len(&self) -> Option<usize> {
        self.decoder
            .as_ref()
            .map_or(Some(0), BoundedMusicDecoder::current_span_len)
    }

    fn channels(&self) -> rodio::ChannelCount {
        self.decoder.as_ref().map_or_else(
            || NonZero::new(2).expect("stereo channels non-zero"),
            BoundedMusicDecoder::channels,
        )
    }

    fn sample_rate(&self) -> rodio::SampleRate {
        self.decoder.as_ref().map_or_else(
            || NonZero::new(44_100).expect("sample rate non-zero"),
            BoundedMusicDecoder::sample_rate,
        )
    }

    fn total_duration(&self) -> Option<Duration> {
        None
    }
}

/// Bevy audio asset wrapping a single-use [`BoundedMusicSource`] decoded
/// directly from bounded pack bytes.
#[derive(Asset, TypePath)]
pub(super) struct BoundedMusicAsset {
    source: Mutex<Option<Box<BoundedMusicSource>>>,
}

impl BoundedMusicAsset {
    pub(super) fn from_open(source: BoundedMusicSource) -> Self {
        Self {
            source: Mutex::new(Some(Box::new(source))),
        }
    }
}

impl Decodable for BoundedMusicAsset {
    type Decoder = BoundedMusicSource;

    fn decoder(&self) -> Self::Decoder {
        self.source
            .lock()
            .ok()
            .and_then(|mut guard| guard.take())
            .map(|boxed| *boxed)
            .unwrap_or_else(BoundedMusicSource::silent)
    }
}

const MAX_EFFECT_CACHE: usize = 64;

/// Bounded FIFO cache matching the desktop external stream cache capacity.
#[derive(Default)]
struct EffectCache {
    entries: BTreeMap<PathBuf, Arc<DecodedPcm>>,
    order: VecDeque<PathBuf>,
}

impl EffectCache {
    fn get(&self, path: &Path) -> Option<Arc<DecodedPcm>> {
        self.entries.get(path).cloned()
    }

    fn insert(&mut self, path: PathBuf, pcm: Arc<DecodedPcm>) {
        if self.entries.contains_key(&path) {
            return;
        }
        while self.entries.len() >= MAX_EFFECT_CACHE {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            self.entries.remove(&oldest);
        }
        self.order.push_back(path.clone());
        self.entries.insert(path, pcm);
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.entries.len()
    }

    #[cfg(test)]
    fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

#[derive(Default)]
pub(super) struct UiChimeBank {
    clips: [Option<Arc<DecodedPcm>>; UiChime::COUNT],
}

impl UiChimeBank {
    pub(super) fn clip(
        &mut self,
        chime: UiChime,
    ) -> Result<Arc<DecodedPcm>, kit_audio::AudioError> {
        let slot = &mut self.clips[chime.index()];
        if let Some(cached) = slot {
            return Ok(Arc::clone(cached));
        }
        let samples = render_chime_pcm_f32(chime, UI_CHIME_SAMPLE_RATE);
        let pcm = Arc::new(DecodedPcm::new(1, UI_CHIME_SAMPLE_RATE, samples)?);
        *slot = Some(Arc::clone(&pcm));
        Ok(pcm)
    }
}

#[derive(Default)]
pub(super) struct External {
    cache: EffectCache,
    pub(super) music: Player,
    pub(super) effect: Player,
}

#[derive(Default)]
pub(super) struct Player {
    pub(super) entity: Option<Entity>,
    pub(super) change: Change,
}

#[derive(Default)]
pub(super) enum Change {
    #[default]
    Keep,
    Stop,
    Start(Clip),
}

impl External {
    pub(super) fn clear_for_reload(&mut self) {
        self.cache = EffectCache::default();
        self.music.change = Change::Stop;
        self.effect.change = Change::Stop;
    }

    pub(super) fn player(&mut self, channel: Channel) -> &mut Player {
        match channel {
            Channel::Music => &mut self.music,
            Channel::Effect => &mut self.effect,
        }
    }

    fn open_cue_bytes(
        &mut self,
        channel: Channel,
        path: &Path,
        bytes: &[u8],
        volume_pct: u16,
        speed: f32,
        looping: bool,
    ) -> Result<Clip, kit_audio::AudioError> {
        let kind = match channel {
            Channel::Music => {
                let ext = path.extension().and_then(|e| e.to_str());
                let source = BoundedMusicSource::from_bytes(bytes.to_vec(), ext, looping)?;
                ClipKind::BoundedMusic(BoundedMusicAsset::from_open(source))
            }
            Channel::Effect => {
                let pcm = if let Some(cached) = self.cache.get(path) {
                    cached
                } else {
                    let decoded = Arc::new(kit_audio::decode_audio_bytes(bytes)?);
                    self.cache.insert(path.to_owned(), Arc::clone(&decoded));
                    decoded
                };
                ClipKind::Pcm(PcmAudioAsset::one_shot(pcm))
            }
        };
        Ok(Clip {
            kind,
            volume_pct: volume_pct.min(200),
            speed,
            looping,
        })
    }

    fn open_cue(
        &mut self,
        channel: Channel,
        path: &Path,
        volume_pct: u16,
        speed: f32,
        looping: bool,
    ) -> Result<Clip, kit_audio::AudioError> {
        let kind = match channel {
            Channel::Music if looping => ClipKind::Music(ExternalMusicAsset::from_open(
                ExternalMusicSource::open(path)?,
            )),
            Channel::Music | Channel::Effect => {
                let pcm = if let Some(pcm) = self.cache.get(path) {
                    pcm
                } else {
                    let decoded = Arc::new(kit_audio::decode_audio_file(path)?);
                    self.cache.insert(path.to_owned(), Arc::clone(&decoded));
                    decoded
                };
                ClipKind::Pcm(PcmAudioAsset::one_shot(pcm))
            }
        };
        Ok(Clip {
            kind,
            volume_pct: volume_pct.min(200),
            speed,
            looping,
        })
    }
}

impl ExternalAudio for External {
    type Stream = Clip;

    fn load(&mut self, channel: Channel, path: &Path) -> Option<Clip> {
        let looping = channel == Channel::Music;
        self.open_cue(channel, path, 100, 1.0, looping)
            .inspect_err(|err| eprintln!("audio override {}: {err}", path.display()))
            .ok()
    }

    fn load_cue(&mut self, channel: Channel, cue: &ExternalCueRequest) -> Option<Clip> {
        let res = match cue.bytes.as_deref() {
            Some(bytes) => self.open_cue_bytes(
                channel,
                &cue.path,
                bytes,
                cue.volume_pct,
                cue.playback_speed(),
                cue.looping,
            ),
            None => self.open_cue(
                channel,
                &cue.path,
                cue.volume_pct,
                cue.playback_speed(),
                cue.looping,
            ),
        };
        res.inspect_err(|err| eprintln!("audio override {}: {err}", cue.path.display()))
            .ok()
    }

    fn start(&mut self, channel: Channel, clip: Clip) {
        self.player(channel).change = Change::Start(clip);
    }

    fn stop(&mut self, channel: Channel) {
        self.player(channel).change = Change::Stop;
    }
}
