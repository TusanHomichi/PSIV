//! Each channel's write timing, and the fixed delay lines that carry it.
//!
//! **Channel types (black-box measurement).** Writes timed on all six
//! channels (see [Timing](crate#timing) for the table) differ by whole
//! samples, and three numbers per channel account for every difference:
//!
//! - the `$28` key path: 2 samples to S2-S4's envelopes on channels 1 and 2,
//!   1 on channels 3-6, and a sample more to S1's (see [`crate::channel`]);
//! - the FM output latch before the pan stage: 1 sample, 2 on channel 4;
//! - a delay after the pan stage: 1 sample on channels 2 and 6, none
//!   elsewhere.
//!
//! Channel 6's DAC (`$2A`, `$2B`) takes neither the latch nor the delay after
//! the pan stage: measured on channel 6, its level changes the very next
//! sample. No measurement covers its pan bits, which this model also applies
//! at once. Which of the chip's 24 slots make these types is not known; the
//! measurement fixes only the samples.

/// How a channel's writes reach the output, in native samples.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ChannelTiming {
    /// Samples from a `$28` write to S2-S4's envelopes. S1 takes one more
    /// (see [`crate::channel`]).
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
        assert!(samples <= N, "a delay of {samples} exceeds its {N} slots");
        Delay {
            samples,
            held: [T::default(); N],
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
    fn the_channel_types_fit_their_lines() {
        for timing in CHANNEL_TIMING {
            assert!(timing.key_delay < MAX_KEY_DELAY);
            assert!((1..=MAX_FM_LATCH).contains(&timing.fm_latch));
            assert!(timing.output_delay <= MAX_OUTPUT_DELAY);
        }
    }
}
