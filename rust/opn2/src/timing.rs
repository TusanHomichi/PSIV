//! Each channel's write timing, each operator slot's, and the fixed delay
//! lines that carry them.
//!
//! **Channel types (black-box measurement).** Writes timed on all six
//! channels (see [Timing](crate#timing) for the table) differ by whole
//! samples, and three numbers per channel account for every difference:
//!
//! - the `$28` key path: 2 samples to the envelopes on channels 1 and 2, 1
//!   on channels 3-6, and a sample more for the slots that take it up late
//!   (below);
//! - the FM output latch before the pan stage: 1 sample, 2 on channel 4;
//! - a delay after the pan stage: 1 sample on channels 2 and 6, none
//!   elsewhere.
//!
//! Channel 6's DAC level (`$2A`, `$2B`) takes neither the latch nor the delay
//! after the pan stage: measured on channel 6, it changes the very next
//! sample. Its pan bits do take the delay after the pan stage, as FM's do:
//! measured, a `$B6` write with the DAC on is heard a sample later, the DAC
//! alone or over FM. Which of the chip's circuits make these types is not
//! known; the measurement fixes only the samples.
//!
//! **Slots (black-box measurement).** On top of its channel's type, each
//! operator takes up some inputs a sample late. Timed on every channel and
//! slot, with the setup long drained, the late ones fit one rule. Number the
//! 24 slots in the order the chip computes them, all six channels' S1, then
//! their S3, S2 and S4 (see [`crate::channel`]), with the channels in order
//! within each group, so channel `c`'s S3 is slot `6 + c`. Each input has a
//! first slot: a write landing on a sample boundary reaches the slots from
//! there on within the sample, and the ones before it a sample later. The
//! first slots ([`Input`]) are 6 for the key edges and most registers, so S1
//! alone is late; 14 for TL and MUL; and 8 for the F-number from a lone
//! `$A0`, 16 from an `$A0` written right after its `$A4`. That an `$A0`
//! lands later behind its `$A4` reads as the chip taking the two writes in
//! turn, but only that pair was measured. This model gives every other
//! write the first slot of its input whatever else was written with it.
//! DT is on slot 6 though MUL, in the same register, is on 14: the
//! black-box comparison found DT's latencies unchanged where MUL's moved.
//! D1R, D2R, RR, SL and KS are on slot 6 for the same reason.
//!
//! AR is not. Writes of AR 24, 26 or 28 timed during an AR 14 attack at
//! key code 18, landing on each of 240 consecutive samples, fit TL's
//! slot rule applied to the value written a sample earlier: slots 14 and on
//! take a write up on the sample after the boundary it lands on, and the
//! others a sample later still. A write shows that delay where it holds
//! back an update the write would otherwise reach: on slots 14 and on when
//! it lands on an update sample, on slots 0-5 the sample before one, and on
//! slots 6-13 on either. So a key-on that reaches the envelope on the
//! sample an AR write lands on finds the old AR on every slot, as measured
//! with the key-on written two samples before the AR on channels 1 and 2,
//! whose key path takes those two samples.
//!
//! Nothing measured an AR written on its key-on's own boundary, which a
//! writer waiting out the busy flag never does. There the rule has S3 of
//! channels 3-6 (slots 8-11), whose key edge comes a sample before their
//! AR, find the old AR: a patch with an instant attack written with its
//! key-on leaves them at full attenuation until the next key-on, as an
//! attack raised to rate 62 or 63 stalls. Written a sample earlier, every
//! slot finds the new AR.

/// The inputs an operator takes up, by the first slot that hears a write
/// within the sample it lands before (see the module notes).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Input {
    /// `$28` key edges, the CSM key, FB, DT and the envelope's registers
    /// but AR and TL: slot 6.
    Control,
    /// AR: slot 14, as written a sample before the boundary, so a write
    /// reaches each slot a sample after TL's would.
    Attack,
    /// TL and MUL: slot 14.
    Scale,
    /// The F-number and block from an `$A0` written without its `$A4`:
    /// slot 8.
    Pitch,
    /// The F-number and block from an `$A0` written right after its `$A4`
    /// on the same boundary: slot 16.
    PairedPitch,
}

impl Input {
    /// The first slot that takes up a write within the sample it lands
    /// before.
    const fn first_slot(self) -> usize {
        match self {
            Input::Control => 6,
            Input::Pitch => 8,
            Input::Attack | Input::Scale => 14,
            Input::PairedPitch => 16,
        }
    }

    /// Whether the operator in `slot` takes this input up within the sample
    /// it lands before, rather than a sample later.
    pub(crate) const fn reaches_at_once(self, slot: usize) -> bool {
        slot >= self.first_slot()
    }
}

/// How a channel's writes reach the output, in native samples.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ChannelTiming {
    /// Samples from a `$28` write to the envelopes of the slots that take
    /// control inputs at once. The others take one more.
    pub(crate) key_delay: usize,
    /// Samples the FM output latch holds a computed sample before the pan
    /// stage.
    pub(crate) fm_latch: usize,
    /// Samples the panned output waits before the DAC sum.
    pub(crate) output_delay: usize,
}

/// The longest `$28` key path: S1 on channels 1 and 2.
pub(crate) const MAX_KEY_DELAY: usize = 3;
/// The deepest FM output latch: channel 4's.
pub(crate) const MAX_FM_LATCH: usize = 2;
/// The longest delay after the pan stage: channels 2 and 6.
pub(crate) const MAX_OUTPUT_DELAY: usize = 1;

/// Channels 1..6 in order.
pub(crate) const CHANNEL_TIMING: [ChannelTiming; 6] = [
    ChannelTiming {
        key_delay: 2,
        fm_latch: 1,
        output_delay: 0,
    },
    ChannelTiming {
        key_delay: 2,
        fm_latch: 1,
        output_delay: 1,
    },
    ChannelTiming {
        key_delay: 1,
        fm_latch: 1,
        output_delay: 0,
    },
    ChannelTiming {
        key_delay: 1,
        fm_latch: 2,
        output_delay: 0,
    },
    ChannelTiming {
        key_delay: 1,
        fm_latch: 1,
        output_delay: 0,
    },
    ChannelTiming {
        key_delay: 1,
        fm_latch: 1,
        output_delay: 1,
    },
];

/// A fixed delay of up to `N` samples: each sample's value comes back out
/// `samples` samples later. A delay of 0 passes values straight through.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Delay<T, const N: usize> {
    samples: usize,
    /// The values on their way, newest first.
    held: [T; N],
}

impl<T: Copy + Default, const N: usize> Delay<T, N> {
    /// A delay of `samples`, holding defaults until real values arrive.
    ///
    /// # Panics
    ///
    /// Panics when `samples` exceeds `N`.
    pub(crate) fn new(samples: usize) -> Self {
        Self::filled(samples, T::default())
    }

    /// A delay of `samples`, holding `value` until real values arrive.
    ///
    /// # Panics
    ///
    /// Panics when `samples` exceeds `N`.
    pub(crate) fn filled(samples: usize, value: T) -> Self {
        assert!(samples <= N, "a delay of {samples} exceeds its {N} slots");
        Delay {
            samples,
            held: [value; N],
        }
    }

    /// Takes this sample's value and returns the one from `samples` samples
    /// ago.
    pub(crate) fn push(&mut self, value: T) -> T {
        let Some(oldest) = self.samples.checked_sub(1) else {
            return value;
        };
        let out = self.held[oldest];
        self.held.copy_within(..oldest, 1);
        self.held[0] = value;
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_delay_returns_each_value_after_its_samples() {
        for samples in 0..=3 {
            let mut delay = Delay::<u32, 3>::new(samples);
            let out: Vec<u32> = (1..=8).map(|value| delay.push(value)).collect();
            let expected: Vec<u32> = (1..=8u32)
                .map(|value| value.saturating_sub(samples as u32))
                .collect();
            assert_eq!(out, expected, "{samples} samples");
        }
    }

    #[test]
    #[should_panic(expected = "exceeds")]
    fn a_delay_longer_than_its_slots_is_rejected() {
        Delay::<u32, 1>::new(2);
    }

    #[test]
    fn a_filled_delay_holds_its_fill_until_real_values_arrive() {
        let mut delay = Delay::<u32, 2>::filled(2, 7);
        let out: Vec<u32> = (1..=4).map(|value| delay.push(value)).collect();
        assert_eq!(out, [7, 7, 1, 2]);
    }

    #[test]
    fn the_channel_types_fit_their_lines() {
        for timing in CHANNEL_TIMING {
            assert!(timing.key_delay < MAX_KEY_DELAY);
            assert!((1..=MAX_FM_LATCH).contains(&timing.fm_latch));
            assert!(timing.output_delay <= MAX_OUTPUT_DELAY);
        }
    }
}
