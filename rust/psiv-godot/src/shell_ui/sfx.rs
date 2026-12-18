//! Godot `AudioStreamWav` wrapper for procedural UI chimes rendered by [`psiv_shell::sfx`].

use godot::classes::{AudioStreamWav, audio_stream_wav};
use godot::prelude::*;

pub(crate) use psiv_shell::sfx::{
    UI_CHIME_SAMPLE_RATE, UiChime, chime_gain_pct, render_chime_pcm_i16,
};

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
