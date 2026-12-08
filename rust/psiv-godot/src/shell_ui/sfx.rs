//! Procedural 16-bit PCM chimes for shell navigation and live FM/PSG balance preview.

use std::f32::consts::TAU;

use godot::classes::{AudioStreamWav, audio_stream_wav};
use godot::prelude::*;
use psiv_data::settings::AudioSettings;

pub(crate) const UI_CHIME_SAMPLE_RATE: u32 = 22_050;

/// Short non-disruptive procedural UI sound effects and chip balance preview tones.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UiChime {
    Move,
    Confirm,
    Cancel,
    FmPreview,
    PsgPreview,
}

impl UiChime {
    pub(crate) const COUNT: usize = 5;

    pub(crate) const fn index(self) -> usize {
        match self {
            Self::Move => 0,
            Self::Confirm => 1,
            Self::Cancel => 2,
            Self::FmPreview => 3,
            Self::PsgPreview => 4,
        }
    }
}

/// Computes the effective playback gain percentage (`1..=100`) for `chime`, or
/// `None` when muted, zeroed, or disabled by `ui_sfx_enabled`.
pub(crate) fn chime_gain_pct(chime: UiChime, settings: &AudioSettings) -> Option<u8> {
    if settings.muted || settings.master_pct == 0 {
        return None;
    }
    match chime {
        UiChime::Move | UiChime::Confirm | UiChime::Cancel => {
            if !settings.ui_sfx_enabled {
                return None;
            }
            let scaled = ((u16::from(settings.master_pct) * 45) / 100).max(1);
            Some(scaled.min(100) as u8)
        }
        UiChime::FmPreview => {
            let scaled = (u16::from(settings.master_pct) * u16::from(settings.fm_pct)) / 100;
            u8::try_from(scaled.min(100)).ok().filter(|&pct| pct > 0)
        }
        UiChime::PsgPreview => {
            let scaled = (u16::from(settings.master_pct) * u16::from(settings.psg_pct)) / 100;
            u8::try_from(scaled.min(100)).ok().filter(|&pct| pct > 0)
        }
    }
}

fn envelope(t: f32, duration: f32, attack_s: f32, decay_k: f32) -> f32 {
    let attack = if attack_s > 0.0 {
        (t / attack_s).clamp(0.0, 1.0)
    } else {
        1.0
    };
    let tail_release = ((duration - t) / 0.006).clamp(0.0, 1.0);
    attack * (-decay_k * t).exp() * tail_release
}

/// Renders one mono 16-bit PCM chime buffer at `sample_rate` Hz.
pub(crate) fn render_chime_pcm_i16(chime: UiChime, sample_rate: u32) -> Vec<i16> {
    let sr = sample_rate.max(1_000) as f32;
    let duration_s: f32 = match chime {
        UiChime::Move => 0.022,
        UiChime::Confirm => 0.085,
        UiChime::Cancel => 0.065,
        UiChime::FmPreview => 0.160,
        UiChime::PsgPreview => 0.140,
    };
    let count = (duration_s * sr).round().max(1.0) as usize;
    let mut out = Vec::with_capacity(count);
    let mut carrier_phase = 0.0_f32;
    let mut mod_phase = 0.0_f32;

    for i in 0..count {
        let t = (i as f32) / sr;
        let sample = match chime {
            UiChime::Move => {
                let env = envelope(t, duration_s, 0.002, 115.0);
                (TAU * 660.0 * t).sin() * 0.35 * env
            }
            UiChime::Confirm => {
                let step_t = if t < 0.036 { t } else { t - 0.036 };
                let freq = if t < 0.036 { 587.33 } else { 880.0 };
                let env = envelope(
                    step_t,
                    duration_s - 0.036 * f32::from(t >= 0.036),
                    0.002,
                    36.0,
                );
                carrier_phase += TAU * freq / sr;
                let s = carrier_phase.sin() + 0.22 * (2.0 * carrier_phase).sin();
                s * 0.42 * env
            }
            UiChime::Cancel => {
                let freq = if t < 0.030 { 523.25 } else { 392.0 };
                let local_t = if t < 0.030 { t } else { t - 0.030 };
                let env = envelope(local_t, 0.035, 0.002, 42.0);
                carrier_phase += TAU * freq / sr;
                carrier_phase.sin() * 0.42 * env
            }
            UiChime::FmPreview => {
                // 2-operator YM2612-style bell ping: carrier 440 Hz, modulator 880 Hz.
                carrier_phase += TAU * 440.0 / sr;
                mod_phase += TAU * 880.0 / sr;
                let mod_index = 0.2 + 2.6 * (-24.0 * t).exp();
                let fm = (carrier_phase + mod_index * mod_phase.sin()).sin();
                let env = envelope(t, duration_s, 0.003, 18.0);
                fm * 0.65 * env
            }
            UiChime::PsgPreview => {
                // SN76489-style 50%-duty square wave 2-step arpeggio (E5 -> B5).
                let freq = if t < 0.065 { 659.26 } else { 987.77 };
                let local_t = if t < 0.065 { t } else { t - 0.065 };
                carrier_phase = (carrier_phase + freq / sr) % 1.0;
                let sq = if carrier_phase < 0.5 { 1.0 } else { -1.0 };
                // Stepped attenuator feel across 4 dB steps per 14 ms.
                let step = (local_t / 0.014).floor();
                let stepped_env = 0.63_f32.powf(step) * ((duration_s - t) / 0.005).clamp(0.0, 1.0);
                sq * 0.44 * stepped_env
            }
        };
        let clamped = sample.clamp(-1.0, 1.0);
        out.push((clamped * f32::from(i16::MAX)).round() as i16);
    }
    out
}

/// Allocates a non-looping 16-bit mono `AudioStreamWav` for `chime`.
pub(crate) fn build_wav_stream(chime: UiChime) -> Gd<AudioStreamWav> {
    let samples = render_chime_pcm_i16(chime, UI_CHIME_SAMPLE_RATE);
    let mut bytes = Vec::with_capacity(samples.len() * 2);
    for sample in samples {
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    let packed = PackedByteArray::from(bytes.as_slice());

    let mut wav = AudioStreamWav::new_gd();
    wav.set_format(audio_stream_wav::Format::FORMAT_16_BITS);
    wav.set_mix_rate(UI_CHIME_SAMPLE_RATE as i32);
    wav.set_stereo(false);
    wav.set_loop_mode(audio_stream_wav::LoopMode::DISABLED);
    wav.set_data(&packed);
    wav
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_chimes_render_bounded_non_empty_pcm() {
        let mut rendered = Vec::new();
        for chime in [
            UiChime::Move,
            UiChime::Confirm,
            UiChime::Cancel,
            UiChime::FmPreview,
            UiChime::PsgPreview,
        ] {
            let pcm = render_chime_pcm_i16(chime, UI_CHIME_SAMPLE_RATE);
            assert!(!pcm.is_empty(), "{chime:?} rendered empty PCM");
            let max_abs = pcm.iter().map(|s| s.saturating_abs()).max().unwrap_or(0);
            assert!(max_abs > 500, "{chime:?} was nearly silent ({max_abs})");
            rendered.push(pcm);
        }
        assert_ne!(rendered[3], rendered[4], "FM and PSG previews must differ");
    }

    #[test]
    fn chime_gain_respects_mute_ui_toggle_and_chip_balance() {
        let mut s = AudioSettings::default();
        assert_eq!(chime_gain_pct(UiChime::Move, &s), Some(45));
        assert_eq!(chime_gain_pct(UiChime::FmPreview, &s), Some(100));
        assert_eq!(chime_gain_pct(UiChime::PsgPreview, &s), Some(100));

        s.ui_sfx_enabled = false;
        assert_eq!(chime_gain_pct(UiChime::Move, &s), None);
        assert_eq!(chime_gain_pct(UiChime::Confirm, &s), None);
        assert_eq!(chime_gain_pct(UiChime::Cancel, &s), None);
        // Chip preview tones follow master + FM/PSG sliders directly so players can audition mix changes.
        assert_eq!(chime_gain_pct(UiChime::FmPreview, &s), Some(100));

        s.master_pct = 50;
        s.fm_pct = 40;
        s.psg_pct = 0;
        assert_eq!(chime_gain_pct(UiChime::FmPreview, &s), Some(20));
        assert_eq!(chime_gain_pct(UiChime::PsgPreview, &s), None);

        s.muted = true;
        s.ui_sfx_enabled = true;
        s.psg_pct = 100;
        assert_eq!(chime_gain_pct(UiChime::Move, &s), None);
        assert_eq!(chime_gain_pct(UiChime::FmPreview, &s), None);
        assert_eq!(chime_gain_pct(UiChime::PsgPreview, &s), None);
    }
}
