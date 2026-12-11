//! The `$28` key path: each operator's key-on and key-off edges on their way
//! from the register to its envelope.
//!
//! **Latency (black-box measurement).** Writes landing on a sample boundary
//! were timed to the first native sample they change. A key-off reaches the
//! envelope of every operator 2 samples after its `$28` write, and so does a
//! key-on on S2, S3 and S4. A key-on on S1 takes one sample more, 3. The
//! output latch (see [`crate::channel`]) adds a sample on top. Nemesis's
//! notes say only that key-on is processed every sample, not every third,
//! and the forum thread leaves any S1-versus-S2-S4 order unestablished for
//! the YM2612, so this model takes both delays from the measurement.
//!
//! **Edges, not levels.** The line carries every edge written, in order, so
//! a key-off and a key-on written between the same two samples still reach
//! the envelope as a release followed by a new attack. Sampling the register
//! once per sample would lose that retrigger. Two rules keep the line short
//! and the note's final state the register's:
//!
//! - S1 starts only on a key-on held a sample longer than the other
//!   operators need. A key-off written while S1's key-on still waits, which
//!   would reach S1 no later than that key-on, cancels it and is itself
//!   dropped. Delivering the key-on after the key-off would leave S1
//!   sounding while the register says off.
//! - An operator sees at most two edges in one sample: the first, and its
//!   reversal. A third edge in the same sample cancels the second.

/// Samples from a `$28` write to the envelope, for a key-off on any operator
/// and for a key-on on S2-S4.
const KEY_DELAY: usize = 2;
/// Samples from a `$28` write to the envelope for a key-on on S1.
const S1_KEY_ON_DELAY: usize = 3;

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
    pub(crate) fn states(self) -> impl Iterator<Item = bool> {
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
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct KeyLine {
    /// The bit as last written.
    register: bool,
    /// The bit as the envelope has it.
    delivered: bool,
    /// The edges waiting, indexed by the samples until they arrive.
    waiting: [Edges; S1_KEY_ON_DELAY + 1],
}

impl KeyLine {
    /// The bit as last written to `$28`.
    #[cfg(test)]
    pub(crate) fn register(&self) -> bool {
        self.register
    }

    /// A `$28` write of this operator's bit. `slot_1` marks S1, whose
    /// key-on waits a sample longer.
    pub(crate) fn write(&mut self, on: bool, slot_1: bool) {
        if on == self.register {
            return;
        }
        self.register = on;
        if slot_1 && !on && self.cancel_waiting_key_on() {
            return;
        }
        let delay = if on && slot_1 {
            S1_KEY_ON_DELAY
        } else {
            KEY_DELAY
        };
        self.waiting[delay] = self.waiting[delay].then(on);
    }

    /// Cancels a key-on still waiting to reach the envelope no earlier than
    /// a key-off written now would. Returns whether there was one.
    fn cancel_waiting_key_on(&mut self) -> bool {
        // The newest edge waits in the latest slot. A key-off follows a
        // key-on, so this is the key-on it reverses.
        let newest = self.waiting[KEY_DELAY..]
            .iter_mut()
            .rev()
            .find(|edges| **edges != Edges::None);
        match newest {
            Some(edges) if *edges == Edges::One(true) => {
                *edges = Edges::None;
                true
            }
            _ => false,
        }
    }

    /// Advances one sample and returns what reaches the envelope.
    pub(crate) fn clock(&mut self) -> KeyInput {
        let edges = self.waiting[0];
        self.waiting.copy_within(1.., 0);
        self.waiting[S1_KEY_ON_DELAY] = Edges::None;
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
    fn key_on_takes_two_samples_and_three_on_s1() {
        for (slot_1, delay) in [(false, 2), (true, 3)] {
            let mut line = KeyLine::default();
            line.write(true, slot_1);
            let inputs = run(&mut line, 6);
            assert_eq!(arrivals(&inputs), [(delay, Edges::One(true))]);
            assert!(inputs[..delay].iter().all(|input| !input.level));
            assert!(inputs[delay..].iter().all(|input| input.level));
        }
    }

    #[test]
    fn key_off_takes_two_samples_on_every_operator() {
        for slot_1 in [false, true] {
            let mut line = KeyLine::default();
            line.write(true, slot_1);
            run(&mut line, 4);
            line.write(false, slot_1);
            assert_eq!(arrivals(&run(&mut line, 6)), [(2, Edges::One(false))]);
        }
    }

    #[test]
    fn rewriting_the_same_state_is_no_edge() {
        let mut line = KeyLine::default();
        line.write(false, false);
        line.write(true, false);
        line.write(true, false);
        assert_eq!(arrivals(&run(&mut line, 6)), [(2, Edges::One(true))]);
    }

    #[test]
    fn off_then_on_between_samples_retriggers() {
        for (slot_1, expected) in [
            (false, vec![(2, Edges::Pair(false))]),
            (true, vec![(2, Edges::One(false)), (3, Edges::One(true))]),
        ] {
            let mut line = KeyLine::default();
            line.write(true, slot_1);
            run(&mut line, 4);
            line.write(false, slot_1);
            line.write(true, slot_1);
            let inputs = run(&mut line, 6);
            assert_eq!(arrivals(&inputs), expected, "S1: {slot_1}");
            assert!(inputs.last().expect("ran").level);
        }
    }

    #[test]
    fn on_then_off_between_samples_never_sticks() {
        // S2-S4 see the brief key-on and its key-off in one sample. S1's
        // key-off would arrive first, so it cancels the key-on.
        for (slot_1, expected) in [(false, vec![(2, Edges::Pair(true))]), (true, Vec::new())] {
            let mut line = KeyLine::default();
            line.write(true, slot_1);
            line.write(false, slot_1);
            let inputs = run(&mut line, 6);
            assert_eq!(arrivals(&inputs), expected, "S1: {slot_1}");
            assert!(inputs.iter().all(|input| !input.level));
        }
    }

    #[test]
    fn a_key_off_before_s1_key_on_arrives_cancels_it() {
        // A key-on before sample 0 would arrive on sample 3. A key-off before
        // sample 1 would arrive on sample 3 too, so S1 never starts.
        let mut line = KeyLine::default();
        line.write(true, true);
        line.clock();
        line.write(false, true);
        let inputs = run(&mut line, 6);
        assert_eq!(arrivals(&inputs), []);
        assert!(inputs.iter().all(|input| !input.level));
        // A sample later the key-on has a sample to itself.
        let mut line = KeyLine::default();
        line.write(true, true);
        run(&mut line, 2);
        line.write(false, true);
        let inputs = run(&mut line, 6);
        assert_eq!(
            arrivals(&inputs),
            [(1, Edges::One(true)), (2, Edges::One(false))]
        );
    }

    #[test]
    fn s2_to_s4_take_a_key_off_after_a_key_on_in_order() {
        let mut line = KeyLine::default();
        line.write(true, false);
        line.clock();
        line.write(false, false);
        let inputs = run(&mut line, 6);
        assert_eq!(
            arrivals(&inputs),
            [(1, Edges::One(true)), (2, Edges::One(false))]
        );
    }

    #[test]
    fn a_third_edge_in_one_sample_cancels_the_second() {
        let mut line = KeyLine::default();
        for on in [true, false, true] {
            line.write(on, false);
        }
        assert_eq!(arrivals(&run(&mut line, 4)), [(2, Edges::One(true))]);
        for on in [false, true, false, true] {
            line.write(on, false);
        }
        assert_eq!(arrivals(&run(&mut line, 4)), [(2, Edges::Pair(false))]);
    }

    #[test]
    fn any_write_pattern_ends_in_the_register_state() {
        // A fixed pseudo-random pattern of writes and samples: the line
        // never holds more than it can, and once it drains the envelope
        // holds whatever `$28` last said.
        let mut seed = 0x2545_F491_u32;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed
        };
        for slot_1 in [false, true] {
            let mut line = KeyLine::default();
            for _ in 0..20_000 {
                let roll = next();
                if roll & 3 == 0 {
                    line.clock();
                } else {
                    line.write(roll & 4 != 0, slot_1);
                }
                if roll & 0xF00 == 0 {
                    let drained = run(&mut line, S1_KEY_ON_DELAY + 1);
                    let level = drained.last().expect("ran").level;
                    assert_eq!(level, line.register(), "S1: {slot_1}");
                }
            }
        }
    }
}
