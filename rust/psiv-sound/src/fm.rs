//! The YM2612 the driver writes to: the standalone `opn2` model
//! of the discrete YM2612, resampled to the output rate.
//!
//! `opn2` takes every write on a native sample boundary and renders frames
//! scaled so ±2048 native is ±1.0. [`FM_GAIN`] then sets the level the
//! mixer gets, and each side is clamped to signed 16-bit full scale.

/// `opn2`'s `f32` output is native / 2048. The previous core gave a
/// channel level `L` as `33 × L` out of 32768, so this gain keeps that
/// loudness: `L / 2048 × 33 / 16 = 33 × L / 32768`.
pub(crate) const FM_GAIN: f32 = 33.0 / 16.0;

/// Signed 16-bit full scale, as an `f32` sample.
const FULL_SCALE_LOW: f32 = -1.0;
const FULL_SCALE_HIGH: f32 = 32_767.0 / 32_768.0;

/// A YM2612 register surface backed by `opn2` in its discrete-DAC mode.
pub(crate) struct Ym2612 {
    chip: opn2::Opn2,
}

impl Ym2612 {
    /// The FM chip renders at the mixer's fixed output rate.
    pub(crate) fn new() -> Self {
        Self {
            chip: opn2::Opn2::new(opn2::ChipVariant::Ym2612Discrete),
        }
    }

    pub(crate) fn reset(&mut self) {
        self.chip.reset();
    }

    /// Writes `value` to `register` of bank `port & 1`.
    pub(crate) fn write(&mut self, port: u8, register: u8, value: u8) {
        self.chip.write_register(port & 1, register, value);
    }

    pub(crate) fn render_sample(&mut self) -> [f32; 2] {
        let mut frame = [[0.0_f32; 2]];
        self.chip.render_stereo_f32(crate::SAMPLE_RATE, &mut frame);
        frame[0].map(|side| (side * FM_GAIN).clamp(FULL_SCALE_LOW, FULL_SCALE_HIGH))
    }
}

#[cfg(test)]
mod tests {
    use super::Ym2612;

    #[test]
    fn opn2_core_produces_a_signal_after_key_on() {
        let mut ym = Ym2612::new();
        ym.write(0, 0xb0, 0x32);
        ym.write(0, 0xb4, 0xc0);
        ym.write(0, 0xa4, 0x22);
        ym.write(0, 0xa0, 0x1a);
        ym.write(0, 0x28, 0xf0);
        let mut peak = 0.0_f32;
        for _ in 0..2_000 {
            let [left, right] = ym.render_sample();
            peak = peak.max(left.abs()).max(right.abs());
        }
        assert!(peak > 0.001);
    }

    #[test]
    fn a_silent_chip_sits_on_the_ladder_offset_at_the_calibrated_gain() {
        // Six channels at level 0 each output the discrete ladder's +4:
        // 24 native, 24 × 33 / 32768 after the gain.
        let mut ym = Ym2612::new();
        for _ in 0..64 {
            assert_eq!(ym.render_sample(), [792.0 / 32_768.0; 2]);
        }
    }

    #[test]
    fn single_frame_writes_use_the_same_rate_as_the_mixer() {
        let mut ym = Ym2612::new();
        let mut chip = opn2::Opn2::new(opn2::ChipVariant::Ym2612Discrete);
        for (reg, value) in [
            (0xb0, 0x07),
            (0xb4, 0xc0),
            (0x50, 0x1f),
            (0xa4, 0x22),
            (0xa0, 0x1a),
            (0x28, 0x10),
        ] {
            ym.write(0, reg, value);
            chip.write_register(0, reg, value);
        }
        let mut block = [[0.0; 2]; 512];
        chip.render_stereo_f32(crate::SAMPLE_RATE, &mut block);
        assert!(block.windows(2).any(|pair| pair[0] != pair[1]));
        for stereo in block {
            assert_eq!(ym.render_sample(), stereo.map(|s| s * super::FM_GAIN));
        }
    }
}
