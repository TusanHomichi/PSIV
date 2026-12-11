//! One FM operator: its phase counter, its envelope, and the log-domain
//! sine unit that turns the two into a signed 14-bit sample.
//!
//! The sine unit works in the log domain, as the manual's block diagram and
//! Nemesis's die analysis describe:
//!
//! 1. The 10-bit phase splits into a sign (bit 9), a mirror bit (bit 8) and
//!    an 8-bit quarter-wave index. The mirror bit reverses the index.
//! 2. The log-sin ROM gives `-log2(sin)` in 1/256 octave steps. The total
//!    attenuation, shifted up 2 (one attenuation step is 4/256 octave), is
//!    added.
//! 3. The exp ROM turns the sum's low 8 bits back into a 10-bit mantissa
//!    with an implied 11th bit. Shifted up 2 and down by the sum's whole
//!    octaves, it is the 13-bit magnitude, at most 8168.
//! 4. The sign bit negates it, giving a value from -8168 to 8168.
//!
//! The phase the unit reads is the counter's top 10 bits plus a modulation
//! input. The input is another operator's output, or the operator's own
//! feedback, halved: a full-scale modulator moves the phase ±4 cycles.

use crate::envelope::{Envelope, EnvelopeRegisters, total_attenuation};
use crate::key::KeyInput;
use crate::phase::{self, Pitch};
use crate::tables::ROMS;

const PHASE_BITS_MASK: u32 = 0x3FF;
const SIGN_BIT: u32 = 0x200;
const MIRROR_BIT: u32 = 0x100;
const IMPLIED_MANTISSA_BIT: u32 = 0x400;

/// The sine unit: a 10-bit phase and a 10-bit attenuation to a signed
/// sample in -8168..=8168.
pub(crate) fn sine_unit(phase: u32, attenuation: u16) -> i32 {
    let phase = phase & PHASE_BITS_MASK;
    let mut index = phase & 0xFF;
    if phase & MIRROR_BIT != 0 {
        index ^= 0xFF;
    }
    let roms = &*ROMS;
    let level = u32::from(roms.log_sin[index as usize]) + (u32::from(attenuation) << 2);
    let mantissa = u32::from(roms.exp[((level & 0xFF) ^ 0xFF) as usize]) | IMPLIED_MANTISSA_BIT;
    let magnitude = (mantissa << 2) >> (level >> 8);
    let magnitude = i32::try_from(magnitude).expect("a 13-bit magnitude fits an i32");
    if phase & SIGN_BIT == 0 {
        magnitude
    } else {
        -magnitude
    }
}

/// One operator's registers and running state.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Operator {
    /// Detune, `$30` bits 6-4.
    detune: u8,
    /// Multiple, `$30` bits 3-0.
    multiple: u8,
    pub(crate) envelope_registers: EnvelopeRegisters,
    pub(crate) envelope: Envelope,
    /// The 20-bit phase counter.
    phase: u32,
    /// The key state the envelope last saw: `$28` or the CSM key. Edges
    /// are taken against it.
    keyed: bool,
}

impl Operator {
    /// Applies a write to one of the per-operator register groups,
    /// `$30`..=`$90` (`group` is the register's top nibble).
    pub(crate) fn write(&mut self, group: u8, value: u8) {
        let registers = &mut self.envelope_registers;
        match group {
            0x3 => {
                self.detune = (value >> 4) & 7;
                self.multiple = value & 15;
            }
            0x4 => registers.total_level = value & 0x7F,
            0x5 => {
                registers.key_scale = value >> 6;
                registers.attack_rate = value & 31;
            }
            0x6 => {
                registers.am_enabled = value & 0x80 != 0;
                registers.decay_rate = value & 31;
            }
            0x7 => registers.sustain_rate = value & 31,
            0x8 => {
                registers.sustain_level = value >> 4;
                registers.release_rate = value & 15;
            }
            0x9 => registers.ssg = value & 15,
            _ => {}
        }
    }

    /// The per-sample envelope work, in hardware order: the key edges, the
    /// SSG-EG step, then the envelope update when `eg_counter` says this
    /// sample is an envelope tick. `extra_key` holds the key on for this
    /// sample on top of `$28`; CSM uses it. A key-on edge restarts the phase
    /// counter.
    pub(crate) fn clock_envelope(
        &mut self,
        keys: KeyInput,
        extra_key: bool,
        key_code: u8,
        eg_counter: Option<u16>,
    ) {
        for state in keys.edges.states() {
            self.set_key(state || extra_key, key_code);
        }
        self.set_key(keys.level || extra_key, key_code);
        let registers = self.envelope_registers;
        if crate::ssg::step(&mut self.envelope, &registers, key_code) {
            self.phase = 0;
        }
        if let Some(counter) = eg_counter {
            self.envelope.update(&registers, key_code, counter);
        }
    }

    /// Applies a key state, acting on an edge against the last one.
    fn set_key(&mut self, key: bool, key_code: u8) {
        if key && !self.keyed {
            self.envelope.key_on(&self.envelope_registers, key_code);
            self.phase = 0;
        } else if !key && self.keyed {
            self.envelope.key_off(&self.envelope_registers);
        }
        self.keyed = key;
    }

    /// This sample's output for a modulation input (in sine-unit phase
    /// steps, before halving) and the channel's AM attenuation.
    pub(crate) fn output(&self, modulation: i32, am: u16) -> i32 {
        let envelope = self.envelope.output(&self.envelope_registers);
        let attenuation = total_attenuation(envelope, &self.envelope_registers, am);
        let phase = phase::phase_output(self.phase).wrapping_add_signed(modulation >> 1);
        sine_unit(phase, attenuation)
    }

    /// Advances the phase counter by one native sample.
    pub(crate) fn advance(&mut self, pitch: Pitch, vibrato: i32) {
        let increment = phase::increment(pitch, vibrato, self.detune, self.multiple);
        self.phase = phase::advance(self.phase, increment);
    }

    /// The 20-bit phase counter, for tests.
    #[cfg(test)]
    pub(crate) fn phase(&self) -> u32 {
        self.phase
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::PI;

    #[test]
    fn full_level_sine_peaks_at_8168_and_is_odd() {
        let samples: Vec<i32> = (0..1024).map(|phase| sine_unit(phase, 0)).collect();
        assert_eq!(samples.iter().max(), Some(&8168));
        assert_eq!(samples.iter().min(), Some(&-8168));
        for phase in 0..512 {
            assert_eq!(samples[phase], -samples[phase + 512], "phase {phase}");
            assert!(samples[phase] > 0);
        }
        for phase in 0..256 {
            assert_eq!(samples[phase], samples[511 - phase], "phase {phase}");
        }
    }

    #[test]
    fn sine_unit_tracks_a_true_sine() {
        for phase in 0..1024u32 {
            let ideal = 8192.0 * ((f64::from(phase) + 0.5) * PI / 512.0).sin();
            let error = (f64::from(sine_unit(phase, 0)) - ideal).abs();
            assert!(error < 8192.0 * 0.006, "phase {phase}: error {error}");
        }
    }

    #[test]
    fn each_attenuation_step_is_three_32nds_of_a_decibel() {
        // Each step is 4/256 octave, so 64 steps halve the output exactly:
        // the mantissa is unchanged and the shift grows by one.
        for phase in [0x40, 0x80, 0xFF] {
            for attenuation in [0, 0x80, 0x100] {
                let loud = sine_unit(phase, attenuation);
                let quiet = sine_unit(phase, attenuation + 0x40);
                assert_eq!(loud >> 1, quiet);
            }
        }
    }

    #[test]
    fn full_attenuation_is_silent() {
        for phase in 0..1024 {
            assert_eq!(sine_unit(phase, 0x3FF), 0);
        }
    }

    #[test]
    fn key_on_restarts_the_phase_and_key_off_releases() {
        let mut operator = Operator::default();
        operator.write(0x3, 0x01);
        operator.write(0x5, 0x1F);
        let pitch = Pitch {
            fnum: 0x400,
            block: 4,
        };
        let key_code = pitch.key_code();
        operator.clock_envelope(KeyInput::held(true), false, key_code, None);
        for _ in 0..10 {
            operator.advance(pitch, 0);
        }
        assert_ne!(operator.phase(), 0);
        operator.clock_envelope(KeyInput::held(true), false, key_code, None);
        assert_ne!(operator.phase(), 0, "a held key is not a new edge");
        operator.clock_envelope(KeyInput::held(false), false, key_code, None);
        assert_eq!(operator.envelope.phase, crate::envelope::Phase::Release);
        operator.clock_envelope(KeyInput::held(true), false, key_code, None);
        assert_eq!(operator.phase(), 0);
        assert_eq!(operator.envelope.attenuation, 0, "AR 31 attacks at once");
    }

    #[test]
    fn an_off_on_pair_in_one_sample_retriggers() {
        use crate::envelope::Phase;
        use crate::key::Edges;
        // AR 20 keeps the attack from jumping to 0, so the level the key-off
        // leaves shows. SSG-EG with ATT starts the output inverted.
        let mut operator = Operator::default();
        operator.write(0x3, 0x01);
        operator.write(0x5, 20);
        operator.write(0x9, 0x0C);
        operator.clock_envelope(KeyInput::held(true), false, 0, None);
        operator.envelope.phase = Phase::Decay;
        operator.envelope.attenuation = 0x80;
        operator.advance(
            Pitch {
                fnum: 0x400,
                block: 4,
            },
            0,
        );
        let heard = operator.envelope.output(&operator.envelope_registers);
        assert_eq!(heard, 0x180);
        let retrigger = KeyInput {
            edges: Edges::Pair(false),
            level: true,
        };
        operator.clock_envelope(retrigger, false, 0, None);
        assert_eq!(operator.phase(), 0, "the key-on restarts the phase");
        assert_eq!(operator.envelope.phase, Phase::Attack);
        assert_eq!(
            operator.envelope.attenuation, heard,
            "the key-off first converted the inverted output"
        );
    }

    #[test]
    fn a_csm_key_holds_through_register_edges() {
        let mut operator = Operator::default();
        operator.write(0x5, 0x1F);
        operator.clock_envelope(KeyInput::held(true), false, 0, None);
        operator.advance(
            Pitch {
                fnum: 0x400,
                block: 4,
            },
            0,
        );
        let pair = KeyInput {
            edges: crate::key::Edges::Pair(false),
            level: true,
        };
        operator.clock_envelope(pair, true, 0, None);
        assert_ne!(operator.phase(), 0, "keyed throughout: no new edge");
        operator.clock_envelope(KeyInput::held(false), true, 0, None);
        assert_eq!(operator.envelope.phase, crate::envelope::Phase::Attack);
        operator.clock_envelope(KeyInput::held(false), false, 0, None);
        assert_eq!(operator.envelope.phase, crate::envelope::Phase::Release);
    }

    #[test]
    fn modulation_is_halved_into_phase_steps() {
        let mut operator = Operator::default();
        operator.write(0x5, 0x1F);
        operator.clock_envelope(KeyInput::held(true), false, 0, None);
        assert_eq!(operator.output(0, 0), sine_unit(0, 0));
        assert_eq!(operator.output(0x200, 0), sine_unit(0x100, 0));
        assert_eq!(operator.output(-2, 0), sine_unit(0x3FF, 0));
    }
}
