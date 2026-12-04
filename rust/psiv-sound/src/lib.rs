//! PSIV's live sound path.
//!
//! The public input is deliberately close to the cartridge: a sequence owns
//! raw track bytes and local voices, and [`SoundMachine`] interprets those
//! bytes on the PSIV tick clock.  The extraction lane can deserialize its
//! `runtime-pack/sound/` records into these types without teaching this crate
//! about JSON or the ROM.
//!
//! Every chip write passes through [`RegisterLog`] before it reaches a core.
//! That is the fixture seam: a machine built with
//! [`SoundMachine::with_register_trace`] records the deterministic write
//! stream for tests and future oracle captures. The live machine
//! ([`SoundMachine::new`]) records nothing.

mod dac;
mod driver;
mod fm;
mod psg;
mod sequence;
mod trace;

pub use fm::Ym2612;
pub use psg::Sn76489;
pub use sequence::{
    DacSample, FmVoice, ModulationEnvelope, PsgEnvelope, SequenceError, SoundBank, SoundSequence,
    SoundTrack, TrackKind,
};
pub use trace::{Chip, RegisterLog, RegisterWrite};

/// Genesis libretro and the scout's oracle path use 44.1 kHz PCM.
pub const SAMPLE_RATE: u32 = 44_100;
/// The NTSC Mega Drive master clock divided by seven, used as the YM clock.
pub const YM_CLOCK_HZ: u32 = 7_670_454;
/// `UpdateSound` runs once per frame; the driver exposes that as a tick, not
/// a guessed wall-clock duration. A song's tempo byte slows its tracks on
/// that cadence (`DoTempo`; see [`SoundSequence::tempo`]).
pub const DRIVER_TICK_HZ: u32 = 60;

/// One interleaved stereo frame in the native mixer format.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct StereoFrame {
    pub left: f32,
    pub right: f32,
}

/// A live YM2612 + SN76489 machine with the PSIV bytecode driver in front of
/// it.  It is intentionally single-threaded; the Godot bridge owns it on its
/// audio-output node and asks for PCM frames when the generator has room.
pub struct SoundMachine {
    driver: driver::Driver,
    ym: Ym2612,
    psg: Sn76489,
    log: RegisterLog,
}

impl SoundMachine {
    /// Creates an idle machine that records no chip-write trace: the live
    /// game's machine. Use [`Self::load`] before rendering a song.
    pub fn new() -> Self {
        Self::with_log(RegisterLog::untraced())
    }

    /// Creates an idle machine that records every chip write for
    /// [`Self::take_register_log`]: the fixture and oracle seam. The trace
    /// grows until taken, so only bounded runs that read it should use this.
    pub fn with_register_trace() -> Self {
        Self::with_log(RegisterLog::traced())
    }

    fn with_log(log: RegisterLog) -> Self {
        Self {
            driver: driver::Driver::new(),
            ym: Ym2612::new(SAMPLE_RATE),
            psg: Sn76489::new(SAMPLE_RATE),
            log,
        }
    }

    /// Loads the extraction-facing sequence and resets all chip state.
    pub fn load(&mut self, sequence: SoundSequence) {
        self.driver.load(sequence);
        self.ym.reset();
        self.psg.reset();
        self.log.clear();
    }

    /// Loads all extracted music/SFX records and their raw DAC samples.
    pub fn load_bank(&mut self, bank: SoundBank) {
        self.driver.load_bank(bank);
        self.ym.reset();
        self.psg.reset();
        self.log.clear();
    }

    /// Starts the sequence's first frame on the next [`Self::tick`].
    pub fn start(&mut self) {
        self.driver.start();
    }

    /// Queues a PSIV sound ID.  The driver applies the documented range
    /// dispatch and priority behavior at the next tick.
    pub fn queue_sound(&mut self, id: u8) {
        self.driver.queue_sound(id);
    }

    /// Queues one extracted music or SFX record for playback.
    pub fn play(&mut self, id: u8) {
        self.queue_sound(id);
    }

    /// Runs one 60 Hz driver update and returns the first mixed sample from
    /// that update.  The audio bridge normally uses [`Self::render_frames`].
    pub fn tick(&mut self) -> StereoFrame {
        self.driver.tick(&mut self.ym, &mut self.psg, &mut self.log);
        let frame = self.render_one();
        self.driver.samples_until_tick = self.driver.samples_until_tick.saturating_sub(1);
        frame
    }

    /// Renders native-rate stereo frames.  The driver tick is scheduled from
    /// the exact sample clock so Godot does not become the sequencer clock.
    pub fn render_frames(&mut self, count: usize) -> Vec<StereoFrame> {
        let mut frames = vec![StereoFrame::default(); count];
        self.render_into(&mut frames);
        frames
    }

    /// Renders native-rate stereo frames into a caller-owned buffer, one per
    /// slot, so a caller that reuses its buffer allocates nothing.
    pub fn render_into(&mut self, out: &mut [StereoFrame]) {
        for frame in out {
            if self.driver.samples_until_tick == 0 {
                self.driver.tick(&mut self.ym, &mut self.psg, &mut self.log);
            }
            *frame = self.render_one();
            self.driver.samples_until_tick = self.driver.samples_until_tick.saturating_sub(1);
        }
    }

    /// Returns and clears the write trace since the previous call.
    ///
    /// # Panics
    ///
    /// On a machine built without [`Self::with_register_trace`]: an untraced
    /// machine has no trace, and returning an empty one would let two
    /// "identical" logs compare equal without recording anything.
    pub fn take_register_log(&mut self) -> Vec<RegisterWrite> {
        self.log.take().expect(
            "take_register_log on an untraced SoundMachine: build it with \
             SoundMachine::with_register_trace()",
        )
    }

    /// The trace as recorded so far, without taking it.
    pub fn register_log(&self) -> &RegisterLog {
        &self.log
    }

    /// Returns the current driver tick for diagnostics and future oracle
    /// alignment.
    pub fn tick_count(&self) -> u64 {
        self.driver.tick_count()
    }

    /// Returns the first malformed-sequence error observed by the driver.
    pub fn last_error(&self) -> Option<&SequenceError> {
        self.driver.last_error()
    }

    fn render_one(&mut self) -> StereoFrame {
        self.driver.render_dac(&mut self.ym, &mut self.log);
        let fm = self.ym.render_sample();
        let psg = self.psg.render_sample();
        StereoFrame {
            left: (fm[0] + psg[0]).clamp(-1.0, 1.0),
            right: (fm[1] + psg[1]).clamp(-1.0, 1.0),
        }
    }
}

impl Default for SoundMachine {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::{SoundMachine, SoundSequence, StereoFrame};

    #[test]
    fn fixture_renders_non_silent_frames() {
        let mut machine = SoundMachine::new();
        machine.load(SoundSequence::fixture_tone());
        machine.start();
        let frames = machine.render_frames(2_205);
        assert!(frames.iter().any(|frame| {
            frame != &StereoFrame::default() && (frame.left.abs() + frame.right.abs()) > 0.001
        }));
    }
}
