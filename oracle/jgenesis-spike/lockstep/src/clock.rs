//! Game-clock input replay: tapes key presses to host frames, but PSIV reads
//! the pads once per *game* frame. `ReadJoypads` has one caller, the V-int
//! path gated by `VInt_Flag` (`ps4.asm:615`), which is also the only writer of
//! `Main_Frame_Count` (`addq.w #1`, `ps4.asm:623`); a lag V-int skips both. So
//! the pad game frame N consumes is the pad held on the host frame whose
//! V-int moved the counter to N, and replaying pads by that counter gives a
//! second core the same input stream however its lag frames fall.
//!
//! The pad given to `run_frame` is the one that frame's V-int reads on both
//! backends (jgenesis with the V-blank-start boundary; Genesis Plus GX polls
//! input at the start of `retro_run`), so the counter after a frame names
//! the game frame that consumed its pad.

use crate::compare::MAIN_FRAME_COUNT;

/// The unwrapped game-frame count of one core, advanced after each host frame.
#[derive(Debug, Default)]
pub struct FrameCounter {
    last: u16,
    ordinal: u64,
}

impl FrameCounter {
    /// Game frames completed so far.
    pub const fn ordinal(&self) -> u64 {
        self.ordinal
    }

    /// Reads the counter from post-frame work RAM; returns whether this host
    /// frame completed a game frame.
    ///
    /// # Errors
    ///
    /// The counter moved by more than one, which the single writer cannot do
    /// in one V-int: the RAM read or the frame boundary is wrong.
    pub fn advance(&mut self, ram: &[u8]) -> Result<bool, String> {
        let now = u16::from_be_bytes([ram[MAIN_FRAME_COUNT], ram[MAIN_FRAME_COUNT + 1]]);
        match now.wrapping_sub(self.last) {
            0 => Ok(false),
            1 => {
                self.last = now;
                self.ordinal += 1;
                Ok(true)
            }
            step => Err(format!(
                "Main_Frame_Count moved by {step} in one host frame (after game frame {})",
                self.ordinal
            )),
        }
    }
}

/// Pads by game frame: byte `n` is the pad game frame `n + 1` consumed.
#[derive(Debug, Default)]
pub struct InputClock {
    pads: Vec<u8>,
}

impl InputClock {
    pub fn from_bytes(pads: Vec<u8>) -> Self {
        Self { pads }
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.pads
    }

    /// Records `pad` as consumed by the game frame `counter` just completed.
    pub fn record(&mut self, counter: &FrameCounter, pad: u8) {
        debug_assert_eq!(self.pads.len() as u64 + 1, counter.ordinal());
        self.pads.push(pad);
    }

    /// The pad to hold for the host frame that follows `counter`'s state:
    /// the one the next game frame consumed on the recording core, or `None`
    /// past the end of the recording.
    pub fn next_pad(&self, counter: &FrameCounter) -> Option<u8> {
        usize::try_from(counter.ordinal())
            .ok()
            .and_then(|i| self.pads.get(i))
            .copied()
    }

    pub fn len(&self) -> usize {
        self.pads.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ram(count: u16) -> Vec<u8> {
        let mut ram = vec![0; 0x1_0000];
        ram[MAIN_FRAME_COUNT..MAIN_FRAME_COUNT + 2].copy_from_slice(&count.to_be_bytes());
        ram
    }

    #[test]
    fn counter_unwraps_and_rejects_jumps() {
        let mut c = FrameCounter {
            last: 0xFFFF,
            ordinal: 7,
        };
        assert!(c.advance(&ram(0)).unwrap());
        assert_eq!(c.ordinal(), 8);
        assert!(!c.advance(&ram(0)).unwrap());
        assert!(c.advance(&ram(2)).is_err());
    }

    #[test]
    fn replay_follows_the_recording_core_by_game_frame() {
        let mut rec = FrameCounter::default();
        let mut clock = InputClock::default();
        // Recording core: host pads 1..=4, a lag frame on host frame 2.
        for (count, pad) in [(1, 1), (1, 2), (2, 3), (3, 4)] {
            if rec.advance(&ram(count)).unwrap() {
                clock.record(&rec, pad);
            }
        }
        assert_eq!(clock.as_bytes(), &[1, 3, 4]);
        let replay = FrameCounter {
            last: 1,
            ordinal: 1,
        };
        assert_eq!(clock.next_pad(&replay), Some(3));
        assert_eq!(
            clock.next_pad(&FrameCounter {
                last: 3,
                ordinal: 3
            }),
            None
        );
    }
}
