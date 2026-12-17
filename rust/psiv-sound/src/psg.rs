//! The SN76489 PSG the driver writes to: the standalone `sn76489` model
//! in its Sega VDP mode, resampled with 16-tap BLEP to the output rate.
//!
//! `sn76489` renders frames scaled so four full-scale channels sum to ±8188
//! (`±8192 = ±1.0`). [`PSG_GAIN`] keeps the previous PSG-to-FM loudness ratio
//! (`MAX_VOLUME = 0.18` per channel, four channels scaled by `1 / π`).

use std::f32::consts::PI;

/// Scales `sn76489`'s `±1.0` full scale (four channels at `±0.25`) to the
/// previous driver's `4 × 0.18 / π` sum amplitude.
pub(crate) const PSG_GAIN: f32 = (4.0 * 0.18) / PI;

/// An SN76489 / Sega VDP register surface backed by the `sn76489` crate.
pub(crate) struct Sn76489 {
    sample_rate: u32,
    chip: sn76489::Sn76489,
}

impl Sn76489 {
    /// The PSG renders at the mixer's fixed output rate using Sega VDP
    /// hardware semantics (16-bit XOR LFSR and period-0 constant high).
    pub(crate) fn new(sample_rate: u32) -> Self {
        Self {
            sample_rate,
            chip: sn76489::Sn76489::new(sn76489::ChipVariant::SegaVdp),
        }
    }

    pub(crate) fn reset(&mut self) {
        self.chip.reset();
    }

    /// Consumes one SN76489 latch/data byte.
    pub(crate) fn write(&mut self, value: u8) {
        self.chip.write(value);
    }

    pub(crate) fn render_sample(&mut self) -> [f32; 2] {
        let mut frame = [[0.0_f32; 2]];
        self.chip.render_stereo_f32(self.sample_rate, &mut frame);
        frame[0].map(|side| (side * PSG_GAIN).clamp(-1.0, 1.0))
    }
}

#[cfg(test)]
mod tests {
    use super::{PSG_GAIN, Sn76489};

    fn peak(psg: &mut Sn76489, samples: usize) -> f32 {
        (0..samples)
            .map(|_| psg.render_sample()[0].abs())
            .fold(0.0, f32::max)
    }

    fn settle(psg: &mut Sn76489, samples: usize) -> f32 {
        let mut last = 0.0;
        for _ in 0..samples {
            last = psg.render_sample()[0];
        }
        last
    }

    #[test]
    fn tone_latch_produces_a_signal() {
        let mut psg = Sn76489::new(44_100);
        psg.write(0x8e);
        psg.write(0x04);
        psg.write(0x90);
        assert!(peak(&mut psg, 1_000) > 0.01);
    }

    #[test]
    fn volume_latch_is_channel_local() {
        let mut psg = Sn76489::new(44_100);
        psg.write(0x8e);
        psg.write(0x04);
        psg.write(0x90);
        psg.write(0xbf);
        assert_eq!(psg.chip.tone_state(0).attenuation, 0);
        assert_eq!(psg.chip.tone_state(1).attenuation, 0x0f);
        let loud = peak(&mut psg, 256);
        assert!(loud > 0.01);
        psg.write(0x9f);
        let _ = settle(&mut psg, 32);
        assert_eq!(peak(&mut psg, 256), 0.0);
    }

    /// Two decibels a step, and `$F` is silence rather than -30 dB.
    #[test]
    fn attenuation_is_two_db_per_step_and_f_is_off() {
        let mut psg = Sn76489::new(44_100);
        psg.write(0x80);
        psg.write(0x00);
        let mut prev = f32::MAX;
        for step in 0_u8..15 {
            psg.write(0x90 | step);
            let level = settle(&mut psg, 64);
            let expected =
                PSG_GAIN * (2_047.0 / 8_192.0) * 10.0_f32.powf(-(f32::from(step)) / 10.0);
            assert!(
                (level - expected).abs() < 5e-4,
                "step {step}: {level} != {expected}"
            );
            assert!(level < prev, "step {step} not strictly quieter");
            prev = level;
        }
        psg.write(0x9f);
        assert_eq!(settle(&mut psg, 64), 0.0);
    }

    /// A data byte after a volume latch sets that channel's attenuation; it
    /// does not touch the tone period.
    #[test]
    fn a_data_byte_after_a_volume_latch_sets_attenuation() {
        let mut psg = Sn76489::new(44_100);
        psg.write(0x8e);
        psg.write(0x04);
        psg.write(0x90);
        assert!(peak(&mut psg, 1_000) > 0.01);
        psg.write(0x0f);
        assert_eq!(psg.chip.tone_state(0).attenuation, 0x0f);
        assert_eq!(psg.chip.tone_state(0).period, 0x4e);
        let _ = settle(&mut psg, 32);
        assert_eq!(peak(&mut psg, 1_000), 0.0);
    }

    #[test]
    fn single_frame_writes_match_the_chip_block_render() {
        let mut psg = Sn76489::new(crate::SAMPLE_RATE);
        let mut chip = sn76489::Sn76489::new(sn76489::ChipVariant::SegaVdp);
        for byte in [0x8e_u8, 0x04, 0x90] {
            psg.write(byte);
            chip.write(byte);
        }
        let mut block = [[0.0; 2]; 512];
        chip.render_stereo_f32(crate::SAMPLE_RATE, &mut block);
        assert!(block.windows(2).any(|pair| pair[0] != pair[1]));
        for stereo in block {
            assert_eq!(
                psg.render_sample(),
                stereo.map(|s| (s * super::PSG_GAIN).clamp(-1.0, 1.0))
            );
        }
    }
}
