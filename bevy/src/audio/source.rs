//! Adapters from the game's chip and the kit's file decoders to Bevy.

#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, VecDeque};
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use bevy::audio::Decodable;
use bevy::prelude::*;
use kit_audio::{DecodedPcm, ExternalMusicSource, PcmSampleSource, Source, StereoStream};
use psiv_shell::sfx::{UI_CHIME_SAMPLE_RATE, UiChime, render_chime_pcm_f32};
use psiv_sound::playback::{Channel, ChipOutput, ExternalAudio};
use psiv_sound::{AudioMix, SAMPLE_RATE, SoundBank, SoundMachine, StereoFrame};

#[derive(Asset, TypePath, Clone)]
pub(super) struct Chip(Arc<Mutex<SoundMachine>>);

impl Chip {
    pub(super) fn new(machine: SoundMachine) -> Self {
        Self(Arc::new(Mutex::new(machine)))
    }

    pub(super) fn set_mix(&self, mix: AudioMix) {
        self.0.lock().unwrap().set_mix(mix);
    }

    pub(super) fn reload_bank(&self, bank: SoundBank) {
        let mut machine = self.0.lock().unwrap();
        machine.stop_all();
        machine.load_bank(bank);
    }
}

impl ChipOutput for Chip {
    fn play(&mut self, id: u8) {
        self.0.lock().unwrap().play(id);
    }

    fn stop_all(&mut self) {
        self.0.lock().unwrap().stop_all();
    }
}

impl Decodable for Chip {
    type Decoder = StereoStream;

    fn decoder(&self) -> Self::Decoder {
        let chip = self.clone();
        let mut frames = [StereoFrame::default(); 512];
        StereoStream::new(NonZeroU32::new(SAMPLE_RATE).unwrap(), move |out| {
            let mut machine = chip.0.lock().unwrap();
            for block in out.chunks_mut(2 * frames.len()) {
                let active = &mut frames[..block.len() / 2];
                machine.render_into(active);
                for (stereo, frame) in block.as_chunks_mut::<2>().0.iter_mut().zip(active) {
                    stereo.copy_from_slice(&[frame.left, frame.right]);
                }
            }
        })
    }
}

/// Each music player owns a single already opened stream. Reopening its
/// pathname at playback time could select different bytes. Effects share
/// decoded samples but always get their own cursor.
#[derive(Asset, TypePath)]
pub(super) enum Clip {
    Music(Mutex<Option<Box<ExternalMusicSource>>>),
    Effect(Arc<DecodedPcm>),
}

impl Decodable for Clip {
    type Decoder = Box<dyn Source + Send>;

    fn decoder(&self) -> Self::Decoder {
        match self {
            Self::Music(source) => source
                .lock()
                .unwrap()
                .take()
                .expect("one player per music stream"),
            Self::Effect(pcm) => Box::new(PcmSampleSource::new(Arc::clone(pcm), false)),
        }
    }
}

const MAX_EFFECT_CACHE: usize = 64;

/// Bounded FIFO cache matching Godot's external stream cache capacity.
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

    fn open(&mut self, channel: Channel, path: &Path) -> Result<Clip, kit_audio::AudioError> {
        match channel {
            Channel::Music => Ok(Clip::Music(Mutex::new(Some(Box::new(
                ExternalMusicSource::open(path)?,
            ))))),
            Channel::Effect => {
                if let Some(pcm) = self.cache.get(path) {
                    return Ok(Clip::Effect(pcm));
                }
                let pcm = Arc::new(kit_audio::decode_audio_file(path)?);
                self.cache.insert(path.to_owned(), Arc::clone(&pcm));
                Ok(Clip::Effect(pcm))
            }
        }
    }
}

impl ExternalAudio for External {
    type Stream = Clip;

    fn load(&mut self, channel: Channel, path: &Path) -> Option<Clip> {
        self.open(channel, path)
            .inspect_err(|err| eprintln!("audio override {}: {err}", path.display()))
            .ok()
    }

    fn start(&mut self, channel: Channel, clip: Clip) {
        self.player(channel).change = Change::Start(clip);
    }

    fn stop(&mut self, channel: Channel) {
        self.player(channel).change = Change::Stop;
    }
}
