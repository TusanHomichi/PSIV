//! A clean-room model of the Yamaha YM2612 and YM3438 (OPN2) FM synthesizer.
//!
//! The chip has six 4-operator FM channels. Channel 6 can play 8-bit PCM
//! through its DAC instead. This crate models it one native sample at a time:
//! 144 master clocks, about 53.27 kHz on an NTSC Mega Drive.
//!
//! # Sources
//!
//! Every formula, table and bit width comes from public hardware
//! documentation:
//!
//! - The YM2608 (OPNA) Application Manual, whose FM section the YM2612
//!   shares: register map, algorithms, feedback depths, detune and key-code
//!   tables, LFO rates and depths, timer periods, SSG-EG shapes.
//! - Nemesis's YM2612 hardware notes from tests on real chips and die
//!   analysis (SpritesMind forum, 2008-2009): the log-sin and exp ROM
//!   arithmetic, the phase generator's widths and order, the envelope
//!   counter and its 3-sample divider, SSG-EG internals, the register
//!   latches and the output clipping.
//! - Mega Drive hardware notes: the clock dividers, the DAC registers and the
//!   port layout.
//!
//! Each module names the facts it takes from which source. No emulator
//! source code was consulted.
//!
//! # Output
//!
//! [`Opn2::clock_native_sample`] returns `[left, right]` as the sum of
//! the six channels' 9-bit DAC levels. A channel whose pan bit is clear
//! adds nothing to that side. The range is about ±1536.
//! [`Opn2::clock_sample_i16`] scales that by 16, and
//! [`Opn2::render_stereo_f32`] by 1/2048, so `i16 = f32 × 32768`.
//!
//! The two [`ChipVariant`]s differ only in the DAC:
//!
//! - The discrete YM2612's resistor ladder has a step between -1 and 0, so
//!   every non-negative 9-bit level sounds one step higher. Quiet signals get
//!   the well-known crossover distortion, and full scale is unchanged.
//! - The CMOS YM3438's output is linear.
//!
//! # Not modeled
//!
//! - The status busy flag (bit 7), which reads 0.
//! - Write timing and the LSI test registers (`$21`, `$2C`).
//! - The analog output filter of any particular console.
//!
//! The model choices public documentation leaves open are listed where they
//! are made. The main ones are the pipeline delays between operators (see
//! the `channel` module) and the order of events within a sample (see
//! [`Opn2::clock_native_sample`]).

#![forbid(unsafe_code)]

mod channel;
mod envelope;
mod lfo;
mod operator;
mod phase;
mod registers;
mod resample;
mod ssg;
mod tables;
mod timer;

use channel::Channel;
use lfo::Lfo;
use registers::SpecialPitches;
use resample::Resampler;
use tables::EG_COUNTER_MASK;
use timer::Timers;

/// The NTSC Mega Drive's FM clock: 53.693175 MHz divided by 7.
pub const NTSC_MASTER_CLOCK_HZ: u32 = 7_670_454;

/// The PAL Mega Drive's FM clock: 53.203424 MHz divided by 7.
pub const PAL_MASTER_CLOCK_HZ: u32 = 7_600_489;

/// Master clocks per native sample: 24 operator slots of 6 clocks each.
pub const MASTER_CLOCKS_PER_SAMPLE: u32 = 144;

const CHANNELS: usize = 6;
/// Channel 3, the one with special and CSM modes.
const CHANNEL_3: usize = 2;
/// Channel 6, the one the DAC replaces.
const CHANNEL_6: usize = 5;
/// `$27` bits 7-6 value that enables CSM (with special mode).
const MODE_CSM: u8 = 0b10;
/// Native samples per envelope update.
const EG_DIVIDER: u8 = 3;
/// The 9-bit channel output keeps the top bits of the 14-bit sum.
const DAC_SHIFT: u32 = 5;
/// The native-to-i16 scale: ±1536 to ±24576.
const I16_SCALE: i32 = 16;

/// Which OPN2 the model's DAC follows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ChipVariant {
    /// The original YM2612, with its discrete 9-bit DAC ladder and its
    /// crossover step at zero.
    Ym2612Discrete,
    /// The YM3438 (and the ASIC versions of it), with a linear 9-bit DAC.
    Ym3438Cmos,
}

impl ChipVariant {
    /// The DAC level for a channel's signed 9-bit output.
    fn dac_level(self, sample: i32) -> i32 {
        match self {
            ChipVariant::Ym2612Discrete if sample >= 0 => sample + 1,
            _ => sample,
        }
    }
}

/// The chip's address latch: the bank and register the next data write
/// goes to.
#[derive(Clone, Copy, Debug, Default)]
struct Address {
    bank: u8,
    register: u8,
}

/// One YM2612 or YM3438.
#[derive(Clone, Debug)]
pub struct Opn2 {
    variant: ChipVariant,
    master_clock_hz: u32,
    channels: [Channel; CHANNELS],
    special: SpecialPitches,
    /// `$27` bits 7-6.
    channel3_mode: u8,
    lfo: Lfo,
    timers: Timers,
    dac_enabled: bool,
    dac_sample: u8,
    address: Address,
    /// Native samples until the next envelope update.
    eg_divider: u8,
    /// The 12-bit envelope update counter.
    eg_counter: u16,
    resampler: Resampler,
}

impl Opn2 {
    /// A chip at the NTSC clock in its power-on state.
    pub fn new(variant: ChipVariant) -> Self {
        Self::power_on(variant, NTSC_MASTER_CLOCK_HZ)
    }

    /// The same chip driven by a different master clock, in hertz. This
    /// changes [`Opn2::native_sample_rate_hz`] and restarts the resampler.
    ///
    /// # Panics
    ///
    /// Panics when `master_clock_hz` is 0.
    #[must_use]
    pub fn with_master_clock(mut self, master_clock_hz: u32) -> Self {
        assert!(master_clock_hz > 0, "the master clock must be positive");
        self.master_clock_hz = master_clock_hz;
        self.resampler = Resampler::default();
        self
    }

    fn power_on(variant: ChipVariant, master_clock_hz: u32) -> Self {
        let mut chip = Opn2 {
            variant,
            master_clock_hz,
            channels: [Channel::default(); CHANNELS],
            special: SpecialPitches::default(),
            channel3_mode: 0,
            lfo: Lfo::default(),
            timers: Timers::default(),
            dac_enabled: false,
            dac_sample: 0,
            address: Address::default(),
            eg_divider: 0,
            eg_counter: 0,
            resampler: Resampler::default(),
        };
        // Reset clears every register except the pan bits, which come up
        // set, so a channel sounds on both sides until `$B4` is written.
        for channel in &mut chip.channels {
            channel.write_output(0xC0);
        }
        chip
    }

    /// Returns the chip to its power-on state: every register, envelope,
    /// phase, timer and the resampler. The variant and clock stay.
    pub fn reset(&mut self) {
        *self = Self::power_on(self.variant, self.master_clock_hz);
    }

    /// The DAC variant.
    pub fn variant(&self) -> ChipVariant {
        self.variant
    }

    /// The master clock in hertz.
    pub fn master_clock_hz(&self) -> u32 {
        self.master_clock_hz
    }

    /// The native sample rate: the master clock over 144.
    pub fn native_sample_rate_hz(&self) -> f64 {
        f64::from(self.master_clock_hz) / f64::from(MASTER_CLOCKS_PER_SAMPLE)
    }

    /// A write through the chip's four bus ports. Port 0 latches a bank 0
    /// register address and port 2 a bank 1 address. Ports 1 and 3 both
    /// write data to whichever bank and register the latch holds, as
    /// Nemesis's notes found. The chip decodes only address lines A1-A0, so
    /// `port` is taken modulo 4.
    pub fn write_port(&mut self, port: u8, value: u8) {
        match port & 3 {
            0 => {
                self.address = Address {
                    bank: 0,
                    register: value,
                }
            }
            2 => {
                self.address = Address {
                    bank: 1,
                    register: value,
                }
            }
            _ => self.apply_register(self.address.bank, self.address.register, value),
        }
    }

    /// Writes `value` to register `reg` of bank `port` (0 or 1). This is the
    /// same as an address write and a data write through
    /// [`Opn2::write_port`], so it leaves the address latch pointing at
    /// `reg`. Any other `port` names no bank, and the write is ignored.
    pub fn write_register(&mut self, port: u8, reg: u8, value: u8) {
        if port > 1 {
            return;
        }
        self.write_port(port * 2, reg);
        self.write_port(port * 2 + 1, value);
    }

    /// The status byte: bit 0 is timer A's flag and bit 1 timer B's. The
    /// busy flag (bit 7) is not modeled.
    pub fn read_status(&self) -> u8 {
        self.timers.status()
    }

    /// Runs one native sample (144 master clocks) and returns its
    /// `[left, right]` output, each the sum of the six channels' 9-bit DAC
    /// levels.
    ///
    /// Within a sample: the timers count, and a timer A overflow in CSM mode
    /// keys channel 3 on for this sample alone. The LFO output is read and
    /// then the LFO counts. Every third sample, starting with the first, is
    /// an envelope update. Each channel then handles key edges, SSG-EG and
    /// the envelope update, computes its operators, and advances their
    /// phase counters.
    pub fn clock_native_sample(&mut self) -> [i32; 2] {
        let timer_a_overflow = self.timers.clock();
        let csm_key = timer_a_overflow && self.channel3_mode == MODE_CSM;
        let lfo = self.lfo.output();
        self.lfo.clock();
        let eg_counter = (self.eg_divider == 0).then_some(self.eg_counter);
        if eg_counter.is_some() {
            self.eg_counter = (self.eg_counter + 1) & EG_COUNTER_MASK;
        }
        self.eg_divider = (self.eg_divider + 1) % EG_DIVIDER;

        let mut output = [0; 2];
        for index in 0..CHANNELS {
            let pitch = self.channels[index].pitch;
            let pitches = if index == CHANNEL_3 && self.channel3_mode != 0 {
                self.special.with_channel_pitch(pitch)
            } else {
                [pitch; channel::OPERATORS]
            };
            let extra_key = csm_key && index == CHANNEL_3;
            let channel = &mut self.channels[index];
            let mut sample = channel.clock(pitches, lfo, eg_counter, extra_key);
            if index == CHANNEL_6 && self.dac_enabled {
                sample = (i32::from(self.dac_sample) - 0x80) << 6;
            }
            let level = self.variant.dac_level(sample >> DAC_SHIFT);
            if channel.left {
                output[0] += level;
            }
            if channel.right {
                output[1] += level;
            }
        }
        output
    }

    /// One native sample scaled to 16 bits: [`Opn2::clock_native_sample`]
    /// times 16.
    pub fn clock_sample_i16(&mut self) -> [i16; 2] {
        self.clock_native_sample().map(|side| {
            i16::try_from(side * I16_SCALE).expect("six 9-bit levels times 16 fit 16 bits")
        })
    }

    /// Fills `out` with `[left, right]` frames at `sample_rate_hz`, linearly
    /// interpolated between native samples and scaled so ±2048 native is
    /// ±1.0. Calls continue exactly where the last one stopped, so splitting
    /// a render into chunks changes nothing.
    ///
    /// The resampler runs two native samples ahead of its output. Mixing this
    /// with direct [`Opn2::clock_native_sample`] calls skips those samples
    /// from the resampled stream.
    ///
    /// # Panics
    ///
    /// Panics when `sample_rate_hz` is 0.
    pub fn render_stereo_f32(&mut self, sample_rate_hz: u32, out: &mut [[f32; 2]]) {
        let mut resampler = self.resampler;
        resampler.render(self.master_clock_hz, sample_rate_hz, out, || {
            self.clock_native_sample()
        });
        self.resampler = resampler;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_discrete_ladder_lifts_non_negative_levels() {
        let levels: Vec<i32> = [-256, -1, 0, 1, 255]
            .into_iter()
            .map(|sample| ChipVariant::Ym2612Discrete.dac_level(sample))
            .collect();
        assert_eq!(levels, [-256, -1, 1, 2, 256]);
        for sample in -256..256 {
            assert_eq!(ChipVariant::Ym3438Cmos.dac_level(sample), sample);
        }
    }

    #[test]
    fn a_silent_chip_outputs_the_ladder_offset() {
        let mut discrete = Opn2::new(ChipVariant::Ym2612Discrete);
        let mut cmos = Opn2::new(ChipVariant::Ym3438Cmos);
        for _ in 0..100 {
            assert_eq!(discrete.clock_native_sample(), [6, 6]);
            assert_eq!(cmos.clock_native_sample(), [0, 0]);
        }
    }

    #[test]
    fn invalid_banks_are_ignored() {
        let mut chip = Opn2::new(ChipVariant::Ym3438Cmos);
        chip.write_register(2, 0x2B, 0x80);
        chip.write_register(255, 0x2B, 0x80);
        assert!(!chip.dac_enabled);
    }

    #[test]
    fn data_ports_follow_the_latched_bank() {
        let mut chip = Opn2::new(ChipVariant::Ym3438Cmos);
        chip.write_port(2, 0xB4);
        chip.write_port(1, 0x00);
        assert!(!chip.channels[3].left, "port 1 wrote to the latched bank 1");
        chip.write_port(0, 0x2B);
        chip.write_port(3, 0x80);
        assert!(chip.dac_enabled, "port 3 wrote to the latched bank 0");
        chip.write_port(4, 0x2B);
        chip.write_port(7, 0x00);
        assert!(!chip.dac_enabled, "ports 4 and 7 are ports 0 and 3");
    }

    #[test]
    fn envelopes_update_on_every_third_sample() {
        // S4 with AR 31 and D1R 31: rate 62 or more, 8 steps per update,
        // starting on the first sample.
        let mut chip = Opn2::new(ChipVariant::Ym3438Cmos);
        chip.write_register(0, 0x5C, 0x1F);
        chip.write_register(0, 0x6C, 0x1F);
        chip.write_register(0, 0x8C, 0xF0);
        chip.write_register(0, 0x28, 0x80);
        let levels: Vec<u16> = (0..30)
            .map(|_| {
                chip.clock_native_sample();
                chip.channels[0].operators[3].envelope.attenuation
            })
            .collect();
        let expected: Vec<u16> = (0..30).map(|sample| 8 * (sample / 3 + 1)).collect();
        assert_eq!(levels, expected);
    }
}
