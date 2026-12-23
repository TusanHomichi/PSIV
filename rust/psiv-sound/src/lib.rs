//! PSIV's live sound path.
//!
//! The public input is deliberately close to the cartridge: a sequence owns
//! raw track bytes and local voices, and [`SoundMachine`] interprets those
//! bytes on the PSIV tick clock. Convert the data layer's
//! [`psiv_data::SoundFiles`] with [`SoundBank::try_from`]. The driver uses
//! the decoded records without reading files or parsing the ROM.
//!
//! Every chip write passes through [`RegisterLog`] before it reaches a core.
//! That is the fixture seam: a machine built with
//! [`SoundMachine::with_register_trace`] records the deterministic write
//! stream for tests and future oracle captures. The live machine
//! ([`SoundMachine::new`]) records nothing.

mod bank;
mod dac;
mod driver;
mod fm;
pub mod playback;
mod psg;
mod sequence;
#[cfg(test)]
mod test_support;
mod trace;

pub(crate) use fm::Ym2612;
pub(crate) use psg::Sn76489;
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
/// `StopAllSound` control byte (`ps4.sound_driver.asm:602-633`).
pub const SOUND_STOP_ALL: u8 = 0xFE;

/// One interleaved stereo frame in the native mixer format.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct StereoFrame {
    pub left: f32,
    pub right: f32,
}

/// Real-time chip mixer controls layered after YM2612 and SN76489 synthesis.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AudioMix {
    /// Master gain (`0.0..=1.0`).
    pub master: f32,
    /// YM2612 FM gain (`0.0..=1.0`).
    pub fm: f32,
    /// SN76489 PSG gain (`0.0..=1.0`).
    pub psg: f32,
    /// Mute audio output while keeping driver ticks and chip state advancing.
    pub muted: bool,
    /// Downmix stereo channels to dual-mono `(L + R) * 0.5`.
    pub mono: bool,
}

impl AudioMix {
    /// Unscaled stereo unity mix (`master = 1.0`, `fm = 1.0`, `psg = 1.0`).
    pub const UNITY: Self = Self {
        master: 1.0,
        fm: 1.0,
        psg: 1.0,
        muted: false,
        mono: false,
    };

    /// Constructs a mix from bounded `0..=100` integer percentages.
    #[must_use]
    pub fn from_percentages(
        master_pct: u8,
        fm_pct: u8,
        psg_pct: u8,
        muted: bool,
        mono: bool,
    ) -> Self {
        Self {
            master: f32::from(master_pct.min(100)) / 100.0,
            fm: f32::from(fm_pct.min(100)) / 100.0,
            psg: f32::from(psg_pct.min(100)) / 100.0,
            muted,
            mono,
        }
    }

    /// Returns `true` when output reduces identically to the unscaled `fm + psg` path.
    #[must_use]
    pub fn is_unity(&self) -> bool {
        let one = 1.0f32.to_bits();
        !self.muted
            && !self.mono
            && self.master.to_bits() == one
            && self.fm.to_bits() == one
            && self.psg.to_bits() == one
    }
}

impl Default for AudioMix {
    fn default() -> Self {
        Self::UNITY
    }
}

/// A live YM2612 + SN76489 machine with the PSIV bytecode driver in front of
/// it. It is intentionally single-threaded; the host audio bridge owns it on
/// its audio-output callback and asks for PCM frames as the ring buffer drains.
pub struct SoundMachine {
    driver: driver::Driver,
    ym: Ym2612,
    psg: Sn76489,
    log: RegisterLog,
    mix: AudioMix,
    mix_is_unity: bool,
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
        let mix = AudioMix::UNITY;
        Self {
            driver: driver::Driver::new(),
            ym: Ym2612::new(),
            psg: Sn76489::new(SAMPLE_RATE),
            log,
            mix,
            mix_is_unity: mix.is_unity(),
        }
    }

    /// Sets the active mixer balance (`master`, `fm`, `psg`, `muted`, `mono`).
    pub fn set_mix(&mut self, mix: AudioMix) {
        self.mix = mix;
        self.mix_is_unity = mix.is_unity();
    }

    /// Returns the active mixer configuration.
    #[must_use]
    pub fn mix(&self) -> AudioMix {
        self.mix
    }

    /// Loads the extraction-facing sequence and resets all chip state.
    pub fn load(&mut self, sequence: SoundSequence) {
        self.driver.load(sequence);
        self.reset_chips();
    }

    /// Loads all extracted music/SFX records and their raw DAC samples.
    pub fn load_bank(&mut self, bank: SoundBank) {
        self.driver.load_bank(bank);
        self.reset_chips();
    }

    fn reset_chips(&mut self) {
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

    /// Executes retail `StopAllSound` ([`SOUND_STOP_ALL`]) immediately,
    /// silencing active chip music/SFX channels and clearing queued requests.
    pub fn stop_all(&mut self) {
        self.driver
            .stop_all(&mut self.ym, &mut self.psg, &mut self.log);
    }

    /// Runs one 60 Hz driver update and returns the first mixed sample from
    /// that update.  The audio bridge normally uses [`Self::render_frames`].
    pub fn tick(&mut self) -> StereoFrame {
        self.driver.tick(&mut self.ym, &mut self.psg, &mut self.log);
        let frame = self.render_one();
        self.driver.samples_until_tick = self.driver.samples_until_tick.saturating_sub(1);
        frame
    }

    /// Renders native-rate stereo frames. The driver tick is scheduled from
    /// the exact sample clock so the host frame loop does not become the
    /// sequencer clock.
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
        if self.mix_is_unity {
            return StereoFrame {
                left: (fm[0] + psg[0]).clamp(-1.0, 1.0),
                right: (fm[1] + psg[1]).clamp(-1.0, 1.0),
            };
        }
        if self.mix.muted {
            return StereoFrame::default();
        }
        let mut left = (fm[0] * self.mix.fm + psg[0] * self.mix.psg) * self.mix.master;
        let mut right = (fm[1] * self.mix.fm + psg[1] * self.mix.psg) * self.mix.master;
        if self.mix.mono {
            let mid = (left + right) * 0.5;
            left = mid;
            right = mid;
        }
        StereoFrame {
            left: left.clamp(-1.0, 1.0),
            right: right.clamp(-1.0, 1.0),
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
    use super::{AudioMix, Chip, FmVoice, SoundMachine, SoundSequence, SoundTrack, StereoFrame};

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

    #[test]
    fn unity_mix_is_bit_identical_and_mute_preserves_tick_timing() {
        let mut baseline = SoundMachine::new();
        baseline.load(SoundSequence::fixture_tone());
        baseline.start();
        let base_frames = baseline.render_frames(1_500);

        let mut unity = SoundMachine::new();
        unity.set_mix(AudioMix::from_percentages(50, 50, 50, false, true));
        assert!(!unity.mix_is_unity);
        unity.set_mix(AudioMix::UNITY);
        assert!(unity.mix().is_unity());
        assert!(unity.mix_is_unity);
        unity.load(SoundSequence::fixture_tone());
        unity.start();
        let unity_frames = unity.render_frames(1_500);

        for (a, b) in base_frames.iter().zip(&unity_frames) {
            assert_eq!(a.left.to_bits(), b.left.to_bits());
            assert_eq!(a.right.to_bits(), b.right.to_bits());
        }

        let mut muted = SoundMachine::new();
        muted.set_mix(AudioMix {
            muted: true,
            ..AudioMix::UNITY
        });
        muted.load(SoundSequence::fixture_tone());
        muted.start();
        let muted_frames = muted.render_frames(1_500);
        assert!(muted_frames.iter().all(|f| *f == StereoFrame::default()));
        assert_eq!(muted.tick_count(), baseline.tick_count());
    }

    #[test]
    fn channel_scaling_master_and_mono_fold_work() {
        let mut half = SoundMachine::new();
        half.load(SoundSequence::fixture_tone());
        half.set_mix(AudioMix::from_percentages(50, 100, 100, false, true));
        half.start();
        let frames = half.render_frames(2_205);
        assert!(frames.iter().any(|f| f.left.abs() > 0.0005));
        for f in &frames {
            assert_eq!(f.left.to_bits(), f.right.to_bits());
        }

        let mut fm_zero = SoundMachine::new();
        fm_zero.load(SoundSequence::fixture_tone());
        fm_zero.set_mix(AudioMix::from_percentages(100, 0, 100, false, false));
        fm_zero.start();
        let fm_zero_frames = fm_zero.render_frames(1_500);
        assert!(fm_zero_frames.iter().all(|f| *f == StereoFrame::default()));
    }

    fn peak_to_peak(frames: &[StereoFrame]) -> f32 {
        let Some((first, rest)) = frames.split_first() else {
            return 0.0;
        };
        let (mut min_l, mut max_l) = (first.left, first.left);
        let (mut min_r, mut max_r) = (first.right, first.right);
        for frame in rest {
            min_l = min_l.min(frame.left);
            max_l = max_l.max(frame.left);
            min_r = min_r.min(frame.right);
            max_r = max_r.max(frame.right);
        }
        (max_l - min_l).max(max_r - min_r)
    }

    #[test]
    fn stop_all_silences_active_chip_playback_immediately() {
        let sequence = SoundSequence::new(
            0x84,
            0,
            vec![FmVoice::fixture()],
            Vec::new(),
            vec![
                SoundTrack::fm(
                    0,
                    vec![
                        0xef, 0x00, 0x8c, 0x02, 0x8e, 0x02, 0x90, 0x02, 0x92, 0x02, 0x94, 0x02,
                        0x96, 0x02, 0xf2,
                    ],
                ),
                SoundTrack::psg(
                    0,
                    vec![
                        0x8d, 0x02, 0x8f, 0x02, 0x91, 0x02, 0x93, 0x02, 0x95, 0x02, 0x97, 0x02,
                        0xf2,
                    ],
                ),
            ],
        );
        let mut machine = SoundMachine::with_register_trace();
        machine.load(sequence);
        machine.start();
        let active = machine.render_frames(1_500);
        assert!(
            peak_to_peak(&active) > 0.1,
            "fixture must produce audible signal before stop, got {}",
            peak_to_peak(&active)
        );

        // Negative control: 0xFF is outside the driver's dispatch table and leaves audio playing.
        let _ = machine.take_register_log();
        machine.play(0xFF);
        let ignored = machine.render_frames(1_500);
        assert!(
            peak_to_peak(&ignored) > 0.1,
            "0xFF does not stop active playback, got {}",
            peak_to_peak(&ignored)
        );
        assert!(
            !machine.take_register_log().is_empty(),
            "0xFF must keep the sequencer emitting chip writes"
        );

        // Immediate stop_all emits chip key-off / silence writes right away.
        machine.stop_all();
        let stop_writes = machine.take_register_log();
        assert!(
            stop_writes
                .iter()
                .any(|w| w.chip == Chip::Ym2612 && w.register == 0x28),
            "expected YM2612 key-off writes on stop_all"
        );
        assert!(
            stop_writes.iter().any(|w| {
                w.chip == Chip::Ym2612 && (0x40..=0x4e).contains(&w.register) && w.value == 0x7f
            }),
            "expected YM2612 total-level attenuation writes on stop_all"
        );
        for psg_silence in [0x9f_u8, 0xbf, 0xdf, 0xff] {
            assert!(
                stop_writes
                    .iter()
                    .any(|w| w.chip == Chip::Sn76489 && w.value == psg_silence),
                "expected SN76489 silence write {psg_silence:#04x} on stop_all"
            );
        }

        let stopped = machine.render_frames(2_205);
        assert!(
            machine.take_register_log().is_empty(),
            "expected no further chip register writes while stopped"
        );
        // YM2612's discrete DAC ladder carries a steady non-zero DC bias even when muted,
        // so chip silence is measured as AC peak-to-peak collapse once envelopes settle.
        assert!(
            peak_to_peak(&stopped[1_000..]) < 1e-4,
            "expected silent AC tail after stop_all, got {}",
            peak_to_peak(&stopped[1_000..])
        );

        // Pure FM playback also produces real AC signal and silences on stop_all.
        let mut fm_only = SoundMachine::new();
        fm_only.load(SoundSequence::fixture_tone());
        fm_only.start();
        let fm_active = fm_only.render_frames(2_205);
        assert!(
            peak_to_peak(&fm_active) > 0.01,
            "FM fixture must produce audible AC signal before stop, got {}",
            peak_to_peak(&fm_active)
        );
        fm_only.stop_all();
        let fm_stopped = fm_only.render_frames(2_205);
        assert!(
            peak_to_peak(&fm_stopped[1_000..]) < 1e-4,
            "expected silent FM AC tail after stop_all, got {}",
            peak_to_peak(&fm_stopped[1_000..])
        );
    }
}
