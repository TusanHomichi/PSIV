//! The `$28` key path: each operator's key-on and key-off edges on their way
//! from the register to its envelope.
//!
//! **Latency (black-box measurement).** Writes landing on a sample boundary
//! were timed to the first native sample they change. A key edge reaches
//! S2-S4's envelopes 2 samples after its `$28` write on channels 1 and 2 and
//! 1 sample after it on channels 3-6 (see [`crate::timing`]). S1 takes one
//! sample more, for key-on and key-off alike, as it does for every input
//! (see [`crate::channel`]). The output latch adds a sample on top. Nemesis's
//! notes say only that key-on is processed every sample, not every third,
//! and the forum thread leaves any S1-versus-S2-S4 order unestablished for
//! the YM2612, so this model takes every delay from the measurement.
//!
//! **Edges, not levels.** The line carries every edge written, in order, so
//! a key-off and a key-on written between the same two samples still reach
//! the envelope as a release followed by a new attack. Sampling the register
//! once per sample would lose that retrigger. An operator sees at most two
//! edges in one sample: the first, and its reversal. A third edge written
//! between the same two samples cancels the second, which keeps the line
//! short and leaves the envelope in the register's final state.

use crate::timing::{Delay, MAX_KEY_DELAY};

/// The edges one sample delivers to one operator, in order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Edges {
    #[default]
    None,
    /// A single edge to the given key state.
    One(bool),
    /// An edge to the given key state, then one back.
    Pair(bool),
}

impl Edges {
    /// The edges with one more appended, as long as the result is at most a
    /// pair. A third edge cancels the second.
    fn then(self, on: bool) -> Edges {
        match self {
            Edges::None => Edges::One(on),
            Edges::One(first) => Edges::Pair(first),
            Edges::Pair(first) => Edges::One(first),
        }
    }

    /// The key states the edges lead through, in order.
    pub(crate) fn states(self) -> impl Iterator<Item = bool> + Clone {
        let (states, count) = match self {
            Edges::None => ([false; 2], 0),
            Edges::One(on) => ([on, on], 1),
            Edges::Pair(first) => ([first, !first], 2),
        };
        states.into_iter().take(count)
    }
}

/// What the envelope sees of `$28` in one sample.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct KeyInput {
    /// The edges reaching it this sample, in order.
    pub(crate) edges: Edges,
    /// The key state they leave, held until the next edge.
    pub(crate) level: bool,
}

impl KeyInput {
    /// A steady key state with no edge this sample.
    #[cfg(test)]
    pub(crate) fn held(level: bool) -> Self {
        KeyInput {
            edges: Edges::None,
            level,
        }
    }
}

/// One operator's `$28` bit and the edges still on their way.
#[derive(Clone, Copy, Debug)]
pub(crate) struct KeyLine {
    /// The bit as last written.
    register: bool,
    /// The bit as the envelope has it.
    delivered: bool,
    /// The edges written since the last sample.
    written: Edges,
    /// The edges on their way to the envelope.
    line: Delay<Edges, MAX_KEY_DELAY>,
}

impl KeyLine {
    /// A line that delivers each edge `delay` samples after its write.
    pub(crate) fn new(delay: usize) -> Self {
        KeyLine {
            register: false,
            delivered: false,
            written: Edges::None,
            line: Delay::new(delay),
        }
    }

    /// The bit as last written to `$28`.
    #[cfg(test)]
    pub(crate) fn register(&self) -> bool {
        self.register
    }

    /// A `$28` write of this operator's bit.
    pub(crate) fn write(&mut self, on: bool) {
        if on != self.register {
            self.register = on;
            self.written = self.written.then(on);
        }
    }

    /// Advances one sample and returns what reaches the envelope.
    pub(crate) fn clock(&mut self) -> KeyInput {
        let edges = self.line.push(std::mem::take(&mut self.written));
        if let Some(last) = edges.states().last() {
            self.delivered = last;
        }
        KeyInput {
            edges,
            level: self.delivered,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Clocks a line `samples` times and returns what each sample delivered.
    fn run(line: &mut KeyLine, samples: usize) -> Vec<KeyInput> {
        (0..samples).map(|_| line.clock()).collect()
    }

    /// The sample at which each edge arrives.
    fn arrivals(inputs: &[KeyInput]) -> Vec<(usize, Edges)> {
        inputs
            .iter()
            .enumerate()
            .filter(|(_, input)| input.edges != Edges::None)
            .map(|(sample, input)| (sample, input.edges))
            .collect()
    }

    #[test]
    fn both_edges_take_the_lines_delay() {
        for delay in 1..=MAX_KEY_DELAY {
            let mut line = KeyLine::new(delay);
            line.write(true);
            let inputs = run(&mut line, 6);
            assert_eq!(arrivals(&inputs), [(delay, Edges::One(true))]);
            assert!(inputs[..delay].iter().all(|input| !input.level));
            assert!(inputs[delay..].iter().all(|input| input.level));
            line.write(false);
            assert_eq!(arrivals(&run(&mut line, 6)), [(delay, Edges::One(false))]);
        }
    }

    #[test]
    fn rewriting_the_same_state_is_no_edge() {
        let mut line = KeyLine::new(2);
        line.write(false);
        line.write(true);
        line.write(true);
        assert_eq!(arrivals(&run(&mut line, 6)), [(2, Edges::One(true))]);
    }

    #[test]
    fn off_then_on_between_samples_retriggers() {
        let mut line = KeyLine::new(3);
        line.write(true);
        run(&mut line, 4);
        line.write(false);
        line.write(true);
        let inputs = run(&mut line, 6);
        assert_eq!(arrivals(&inputs), [(3, Edges::Pair(false))]);
        assert!(inputs.last().expect("ran").level);
    }

    #[test]
    fn on_then_off_between_samples_never_sticks() {
        let mut line = KeyLine::new(3);
        line.write(true);
        line.write(false);
        let inputs = run(&mut line, 6);
        assert_eq!(arrivals(&inputs), [(3, Edges::Pair(true))]);
        assert!(inputs.iter().all(|input| !input.level));
    }

    #[test]
    fn edges_a_sample_apart_arrive_a_sample_apart() {
        let mut line = KeyLine::new(3);
        line.write(true);
        line.clock();
        line.write(false);
        let inputs = run(&mut line, 6);
        assert_eq!(
            arrivals(&inputs),
            [(2, Edges::One(true)), (3, Edges::One(false))]
        );
        assert!(!inputs.last().expect("ran").level);
    }

    #[test]
    fn a_third_edge_in_one_sample_cancels_the_second() {
        let mut line = KeyLine::new(2);
        for on in [true, false, true] {
            line.write(on);
        }
        assert_eq!(arrivals(&run(&mut line, 4)), [(2, Edges::One(true))]);
        for on in [false, true, false, true] {
            line.write(on);
        }
        assert_eq!(arrivals(&run(&mut line, 4)), [(2, Edges::Pair(false))]);
    }

    #[test]
    fn any_write_pattern_ends_in_the_register_state() {
        // A fixed pseudo-random pattern of writes and samples: once the line
        // drains, the envelope holds whatever `$28` last said.
        let mut seed = 0x2545_F491_u32;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed
        };
        for delay in 1..=MAX_KEY_DELAY {
            let mut line = KeyLine::new(delay);
            for _ in 0..20_000 {
                let roll = next();
                if roll & 3 == 0 {
                    line.clock();
                } else {
                    line.write(roll & 4 != 0);
                }
                if roll & 0xF00 == 0 {
                    let drained = run(&mut line, delay + 1);
                    let level = drained.last().expect("ran").level;
                    assert_eq!(level, line.register(), "delay {delay}");
                }
            }
        }
    }
}
