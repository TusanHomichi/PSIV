//! Small SN76489-compatible PSG used by the PSIV driver.
//!
//! The PSG has no FM-sized accuracy dependency: its latch/data protocol,
//! divide-by-32 tone counters, attenuation table, and 15-bit noise LFSR are
//! compact enough to keep here. Register writes remain visible in the shared
//! trace before they reach this renderer.

use std::f32::consts::PI;

const PSG_CLOCK_HZ: f32 = 3_579_545.0;
const MAX_VOLUME: f32 = 0.18;

/// Output gain per 4-bit attenuation value. The SN76489 attenuates 2 dB per
/// step, so step `n` scales amplitude by `10^(-n/10)`; `$F` is off, not a
/// further 2 dB. A table, because `powf` per channel per sample was the
/// renderer's hottest call.
const ATTENUATION_LUT: [f32; 16] = [
    MAX_VOLUME,
    MAX_VOLUME * 0.794_328_2,
    MAX_VOLUME * 0.630_957_3,
    MAX_VOLUME * 0.501_187_2,
    MAX_VOLUME * 0.398_107_2,
    MAX_VOLUME * 0.316_227_8,
    MAX_VOLUME * 0.251_188_6,
    MAX_VOLUME * 0.199_526_2,
    MAX_VOLUME * 0.158_489_3,
    MAX_VOLUME * 0.125_892_5,
    MAX_VOLUME * 0.1,
    MAX_VOLUME * 0.079_432_82,
    MAX_VOLUME * 0.063_095_73,
    MAX_VOLUME * 0.050_118_72,
    MAX_VOLUME * 0.039_810_72,
    0.0,
];

#[derive(Clone, Copy, Debug)]
struct ToneChannel {
    period: u16,
    attenuation: u8,
    phase: f32,
    /// Phase advance per output sample, recomputed when `period` changes.
    step: f32,
}

/// A direct SN76489 protocol/core implementation.
pub(crate) struct Sn76489 {
    sample_rate: f32,
    tones: [ToneChannel; 3],
    noise_attenuation: u8,
    noise_control: u8,
    noise_phase: f32,
    /// LFSR shift rate per output sample, recomputed when `noise_control` or
    /// tone 3's period (which noise rate 3 follows) changes.
    noise_step: f32,
    lfsr: u16,
    latch: usize,
    /// Whether the latched register is a volume register: a data byte (bit 7
    /// clear) then writes attenuation instead of the tone's period.
    latch_is_volume: bool,
}

impl Sn76489 {
    pub(crate) fn new(sample_rate: u32) -> Self {
        let sample_rate = sample_rate as f32;
        let tone = ToneChannel {
            period: 1,
            attenuation: 15,
            phase: 0.0,
            step: tone_step(1, sample_rate),
        };
        let mut psg = Self {
            sample_rate,
            tones: [tone; 3],
            noise_attenuation: 15,
            noise_control: 0,
            noise_phase: 0.0,
            noise_step: 0.0,
            lfsr: 0x4000,
            latch: 0,
            latch_is_volume: false,
        };
        psg.update_noise_step();
        psg
    }

    pub(crate) fn reset(&mut self) {
        *self = Self::new(self.sample_rate as u32);
    }

    /// Consumes one SN76489 latch/data byte.
    pub(crate) fn write(&mut self, value: u8) {
        if value & 0x80 != 0 {
            self.latch = usize::from((value >> 5) & 0x03);
            self.latch_is_volume = value & 0x10 != 0;
            let data = value & 0x0f;
            if self.latch_is_volume {
                self.set_volume(self.latch, data);
            } else if self.latch < 3 {
                let period = (self.tones[self.latch].period & 0x3f0) | u16::from(data);
                self.set_period(self.latch, period);
            } else {
                self.set_noise_control(data);
            }
            return;
        }

        if self.latch_is_volume {
            self.set_volume(self.latch, value & 0x0f);
        } else if self.latch < 3 {
            let period = (self.tones[self.latch].period & 0x00f) | (u16::from(value & 0x3f) << 4);
            self.set_period(self.latch, period);
        } else {
            self.set_noise_control(value & 0x0f);
        }
    }

    pub(crate) fn render_sample(&mut self) -> [f32; 2] {
        let mut output = 0.0;
        for channel in &mut self.tones {
            channel.phase += channel.step;
            while channel.phase >= 1.0 {
                channel.phase -= 1.0;
            }
            let square = if channel.phase < 0.5 { 1.0 } else { -1.0 };
            output += square * ATTENUATION_LUT[usize::from(channel.attenuation)];
        }

        self.noise_phase += self.noise_step;
        while self.noise_phase >= 1.0 {
            self.noise_phase -= 1.0;
            let feedback = if self.noise_control & 0x04 != 0 {
                (self.lfsr ^ (self.lfsr >> 1)) & 1
            } else {
                self.lfsr & 1
            };
            self.lfsr = (self.lfsr >> 1) | (feedback << 14);
        }
        let noise = if self.lfsr & 1 != 0 { 1.0 } else { -1.0 };
        output += noise * ATTENUATION_LUT[usize::from(self.noise_attenuation)];

        let output = (output * PI.recip()).clamp(-1.0, 1.0);
        [output, output]
    }

    fn set_period(&mut self, channel: usize, period: u16) {
        let tone = &mut self.tones[channel];
        tone.period = period;
        tone.step = tone_step(period, self.sample_rate);
        if channel == 2 {
            self.update_noise_step();
        }
    }

    fn set_noise_control(&mut self, data: u8) {
        self.noise_control = data & 0x07;
        self.lfsr = 0x4000;
        self.noise_phase = 0.0;
        self.update_noise_step();
    }

    fn update_noise_step(&mut self) {
        let period = match self.noise_control & 0x03 {
            0 => 16,
            1 => 32,
            2 => 64,
            _ => self.tones[2].period,
        };
        self.noise_step = tone_step(period, self.sample_rate);
    }

    fn set_volume(&mut self, channel: usize, attenuation_value: u8) {
        if channel < 3 {
            self.tones[channel].attenuation = attenuation_value & 0x0f;
        } else {
            self.noise_attenuation = attenuation_value & 0x0f;
        }
    }
}

/// Phase advance per output sample for a divide-by-32 counter of `period`.
fn tone_step(period: u16, sample_rate: f32) -> f32 {
    PSG_CLOCK_HZ / (32.0 * f32::from(period.max(1))) / sample_rate
}

#[cfg(test)]
mod tests {
    use super::{ATTENUATION_LUT, MAX_VOLUME, Sn76489};

    fn peak(psg: &mut Sn76489, samples: usize) -> f32 {
        (0..samples)
            .map(|_| psg.render_sample()[0].abs())
            .fold(0.0, f32::max)
    }

    #[test]
    fn tone_latch_produces_a_signal() {
        let mut psg = Sn76489::new(44_100);
        psg.write(0x80 | 0x02);
        psg.write(0x90);
        assert!(peak(&mut psg, 1_000) > 0.01);
    }

    #[test]
    fn volume_latch_is_channel_local() {
        let mut psg = Sn76489::new(44_100);
        psg.write(0x90);
        psg.write(0xb0 | 0x0f);
        let loud = psg.render_sample()[0].abs();
        psg.write(0x9f);
        let quiet = psg.render_sample()[0].abs();
        assert!(loud >= quiet);
    }

    /// Two decibels a step, and `$F` is silence rather than -30 dB.
    #[test]
    fn attenuation_is_two_db_per_step_and_f_is_off() {
        assert_eq!(ATTENUATION_LUT[15], 0.0);
        for (step, gain) in ATTENUATION_LUT.iter().take(15).enumerate() {
            let expected = MAX_VOLUME * 10.0_f32.powf(-(step as f32) / 10.0);
            assert!(
                (gain - expected).abs() < 1e-6,
                "step {step}: {gain} != {expected}"
            );
        }
    }

    /// A data byte after a volume latch sets that channel's attenuation; it
    /// does not touch the tone period.
    #[test]
    fn a_data_byte_after_a_volume_latch_sets_attenuation() {
        let mut psg = Sn76489::new(44_100);
        psg.write(0x80 | 0x0e);
        psg.write(0x04);
        psg.write(0x90);
        assert!(peak(&mut psg, 1_000) > 0.01);
        psg.write(0x0f);
        assert_eq!(psg.tones[0].attenuation, 0x0f);
        assert_eq!(psg.tones[0].period, 0x4e);
        assert_eq!(peak(&mut psg, 1_000), 0.0);
    }
}
