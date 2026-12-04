//! Cartridge DAC playback.
//!
//! The 68k driver talks to the Z80 DAC driver (`ps4.dac_driver.asm`) through
//! a mailbox at Z80 `$1F00..$1F06`; this module keeps that mailbox and runs
//! the Z80's side of it once per output frame:
//!
//! | Z80 address | Field | Written by |
//! | --- | --- | --- |
//! | `$1F00` | [`DacPlayer::request`] | `cfEE_DACSound`, `DoDACNote`, `MuteDAC` |
//! | `$1F01` | volume control | `cfE3_DACVolCtrl` |
//! | `$1F02` | pitch | `DoDACNote` (pitch mode) |
//! | `$1F03` | volume | `cfFC_DACVolume` |
//! | `$1F04` | pan | `cfED_DACPan` |
//! | `$1F05` | loop | `cfE4_DACLoop` |
//! | `$1F06` | reverse | `cfFA_DACReverse` |
//!
//! The 68k-side DAC state the driver keeps in sound RAM, the saved sound
//! `$2B(a6)` and the note mode `$2C(a6)`, lives here too, because only the
//! DAC uses it. Sample rates come from the Z80 loops' instruction timings;
//! the bus waits of reading samples through the 68k bank window are not
//! counted.

use std::collections::BTreeMap;
use std::sync::Arc;

use crate::{Chip, RegisterLog, RegisterWrite, Ym2612};

const DAC_Z80_CLOCK_HZ: f64 = 3_579_545.0;
/// `zPitchJumpTbl`'s targets: runs of NOPs that fall through into each other
/// and into `zDoDACSample` at [`DELAY_END`], so pitch `$81 + i` waits
/// `DELAY_END - PITCH_TARGETS[i]` NOPs.
const PITCH_TARGETS: [u16; 29] = [
    0x1aa, 0x1c2, 0x1d9, 0x1ef, 0x204, 0x218, 0x22a, 0x23c, 0x24e, 0x25f, 0x26f, 0x27e, 0x28c,
    0x299, 0x2a5, 0x2b0, 0x2bb, 0x2c5, 0x2ce, 0x2d7, 0x2df, 0x2e7, 0x2ef, 0x2f5, 0x2fc, 0x302,
    0x307, 0x30d, 0x312,
];
const DELAY_END: u16 = 0x314;
/// T-states of one raw-loop sample besides its NOPs: `zDoDACSample` (104),
/// `zloc_32C` and its padding (32 + 81), and `zDoSampleDelay` (122).
const RAW_SAMPLE_T_STATES: u32 = 339;
/// T-states of one `zDAC_VolCtrl` sample (`zloc_395..zloc_3FB` and its
/// padding) besides the four volume-bit tests and the `$10` check.
const VOLUME_SAMPLE_T_STATES: u32 = 355;
/// The lowest pitch `zDoSampleDelay` accepts: it subtracts `$81` and cancels
/// on a borrow (`ps4.dac_driver.asm` `zDoSampleDelay`, `jp m, zloc_450`).
const FIRST_PITCH: u8 = 0x81;

struct ActiveSample {
    /// Shared with the bank: starting a sample is a reference-count bump,
    /// not a copy of its PCM.
    bytes: Arc<[u8]>,
    cursor: usize,
    phase: f64,
    /// `$1F01`'s sign when the sample started: the Z80 picks the
    /// volume-controlled loop (`zDAC_VolCtrl`) or the raw one once per sample.
    volume_controlled: bool,
    /// `$1F06` when the sample started: `zReadDACTbl` patches INC/DEC DE then.
    reverse: bool,
}

/// A YM2612 DAC stream driven by the extracted sample bank.
pub(crate) struct DacPlayer {
    samples: BTreeMap<u8, Arc<[u8]>>,
    active: Option<ActiveSample>,
    /// `$1F00`: zero when idle; a sound `$01..$7F` the Z80 has not taken yet;
    /// bit 7 set once it has. A value with bit 7 clear cancels the sample
    /// that is playing (`jp p, zReadyLoop` after every sample).
    request: u8,
    volume_control: u8,
    pitch: u8,
    volume: u8,
    pan: u8,
    loop_enabled: bool,
    reverse: bool,
    /// `$2B(a6)`: the sound `cfEE_DACSound` (or a sound-mode note) last asked
    /// for, re-sent on every DAC-track note (`loc_D01A0`).
    saved_sound: u8,
    /// `$2C(a6)`: `$01` makes DAC-track notes choose the sound; anything else
    /// makes them set the pitch (`cfFD_DACMode`, `DoDACNote`).
    mode: u8,
    /// Phase advance per output frame of the raw loop at `pitch`.
    phase_step: f64,
    /// Phase advance per output frame of the volume-controlled loop, whose
    /// length depends on `volume` and not on the pitch.
    volume_step: f64,
}

impl DacPlayer {
    pub(crate) fn new() -> Self {
        let pitch = FIRST_PITCH;
        let volume = 0x10;
        Self {
            samples: BTreeMap::new(),
            active: None,
            request: 0,
            volume_control: 0,
            pitch,
            volume,
            pan: 0xc0,
            loop_enabled: false,
            reverse: false,
            saved_sound: 0,
            mode: 0,
            phase_step: rate_step(raw_sample_t_states(pitch)),
            volume_step: rate_step(volume_sample_t_states(volume)),
        }
    }

    pub(crate) fn load_samples(&mut self, samples: impl IntoIterator<Item = (u8, Vec<u8>)>) {
        self.samples = samples
            .into_iter()
            .map(|(id, bytes)| (id, Arc::from(bytes)))
            .collect();
        self.stop();
    }

    /// `ClearMusicTrks` and `StopAllSound` clear sound RAM, `$2B(a6)` and
    /// `$2C(a6)` included; the Z80 mailbox is Z80 RAM and keeps its values.
    pub(crate) fn reset_session(&mut self) {
        self.saved_sound = 0;
        self.mode = 0;
    }

    /// `cfE3_DACVolCtrl`: `$00` keeps the Z80 from starting a sample, a
    /// positive value plays samples raw, a negative one scales them by
    /// `$1F03`.
    pub(crate) fn set_volume_control(&mut self, value: u8) {
        self.volume_control = value;
    }

    pub(crate) fn set_loop(&mut self, value: u8) {
        self.loop_enabled = value != 0;
    }

    pub(crate) fn set_pan(&mut self, value: u8) {
        self.pan = value;
    }

    pub(crate) fn set_reverse(&mut self, value: u8) {
        self.reverse = value != 0;
    }

    pub(crate) fn set_volume(&mut self, value: u8) {
        self.volume = value;
        self.volume_step = rate_step(volume_sample_t_states(value));
    }

    pub(crate) fn set_mode(&mut self, value: u8) {
        self.mode = value;
    }

    /// `cfEE_DACSound`: save the sound and ask the Z80 for it.
    pub(crate) fn play_sound(&mut self, sound: u8) {
        self.saved_sound = sound;
        self.request = sound;
    }

    /// Updates `$2B(a6)` for a suppressed DAC track without asking the Z80 to
    /// play it while an FM6 SFX owns channel 5.
    pub(crate) fn save_sound(&mut self, sound: u8) {
        self.saved_sound = sound;
    }

    /// `loc_D01A0`: ask again for the saved sound, restarting it.
    pub(crate) fn retrigger(&mut self) {
        self.request = self.saved_sound;
    }

    /// `MuteDAC`: an empty request, which the Z80 takes as "stop".
    pub(crate) fn mute(&mut self) {
        self.request = 0;
    }

    /// `DoDACNote` (`ps4.sound_driver.asm:117-145`). Returns whether the note
    /// left the track at rest (`FinishDACTrkUpd`): a `$80` note in either
    /// mode.
    pub(crate) fn note(&mut self, note: u8) -> bool {
        if self.mode == 1 {
            // loc_D015C: the note picks the sound; `$80` asks for none.
            let sound = note.wrapping_sub(0x80);
            self.saved_sound = sound;
            self.request = sound;
            return note == 0x80;
        }
        let rest = note == 0x80;
        if rest {
            self.mute();
        }
        // loc_D0148: the note is the pitch, rest included.
        self.pitch = note;
        self.phase_step = rate_step(raw_sample_t_states(note));
        rest
    }

    /// Clears the mailbox and the sample, for driver-level stops and loads.
    pub(crate) fn stop(&mut self) {
        self.request = 0;
        self.active = None;
    }

    /// Runs the Z80 for one native-rate output frame: take a new request,
    /// then emit zero or more PCM bytes.
    pub(crate) fn render(&mut self, ym: &mut Ym2612, log: &mut RegisterLog, tick: u64) {
        self.poll_request(ym, log, tick);
        let raw_pitch_ok = self.pitch >= FIRST_PITCH;
        let Some(active) = self.active.as_mut() else {
            return;
        };
        if !active.volume_controlled && !raw_pitch_ok {
            // zDoSampleDelay cancels playback on a pitch below $81; the
            // request stays taken, so the sample restarts from its first
            // byte once the pitch is valid again (zReadyLoop).
            self.active = None;
            return;
        }
        active.phase += if active.volume_controlled {
            self.volume_step
        } else {
            self.phase_step
        };
        let mut finished = false;
        while active.phase >= 1.0 {
            active.phase -= 1.0;
            let raw = active.bytes[active.cursor];
            let value = if active.volume_controlled {
                scale(raw, self.volume)
            } else {
                raw
            };
            write_ym(ym, log, tick, 0, 0x2a, value);
            if !advance(active, self.loop_enabled) {
                finished = true;
                break;
            }
        }
        if finished {
            // zloc_358: a finished, unlooped sample clears the request.
            self.active = None;
            self.request = 0;
        }
    }

    /// `zReadyLoop`: a request with bit 7 clear cancels the playing sample;
    /// a waiting request starts once `$1F01` is non-zero (and, on the raw
    /// path, the pitch is valid).
    fn poll_request(&mut self, ym: &mut Ym2612, log: &mut RegisterLog, tick: u64) {
        if self.request & 0x80 == 0 {
            self.active = None;
        }
        if self.request == 0 || self.active.is_some() || self.volume_control == 0 {
            return;
        }
        let volume_controlled = self.volume_control & 0x80 != 0;
        // The Z80 marks the request taken before it checks the pitch.
        self.request |= 0x80;
        if !volume_controlled && self.pitch < FIRST_PITCH {
            return;
        }
        let Some(bytes) = self.samples.get(&self.request).cloned() else {
            return;
        };
        if bytes.is_empty() {
            return;
        }
        // Reg $2B data $80 (DAC enable) on port 0, then reg $B6 (FM6 pan)
        // on port 1: `ld hl, 4000h` / `inc hl` walks 4000-4003.
        write_ym(ym, log, tick, 0, 0x2b, 0x80);
        write_ym(ym, log, tick, 1, 0xb6, self.pan);
        let cursor = if self.reverse { bytes.len() - 1 } else { 0 };
        self.active = Some(ActiveSample {
            bytes,
            cursor,
            phase: 0.0,
            volume_controlled,
            reverse: self.reverse,
        });
    }
}

/// T-states per raw-loop sample at `pitch`: four per NOP waited. A pitch past
/// `$9D` reads past `zPitchJumpTbl` in retail (retail data stops at `$9D`);
/// it plays at the slowest rate here.
fn raw_sample_t_states(pitch: u8) -> u32 {
    let target = PITCH_TARGETS
        .get(usize::from(pitch.saturating_sub(FIRST_PITCH)))
        .copied()
        .unwrap_or(PITCH_TARGETS[0]);
    RAW_SAMPLE_T_STATES + 4 * u32::from(DELAY_END - target)
}

/// T-states per volume-controlled sample: each volume bit 0-3 costs 27 when
/// set (`add a, b`) and 28 when clear (the taken `jr z`); a volume of `$10`
/// or more adds 2 (`ld a, (de)` against the taken `jr z`).
fn volume_sample_t_states(volume: u8) -> u32 {
    let bits: u32 = (0..4)
        .map(|bit| if volume & (1 << bit) != 0 { 27 } else { 28 })
        .sum();
    VOLUME_SAMPLE_T_STATES + bits + if volume & 0x10 != 0 { 2 } else { 0 }
}

fn rate_step(t_states: u32) -> f64 {
    DAC_Z80_CLOCK_HZ / f64::from(t_states) / f64::from(crate::SAMPLE_RATE)
}

/// The volume-controlled loop's sample transform (`zloc_395..zloc_3DB`).
///
/// A volume of `$10` or more plays the byte unchanged. Otherwise the
/// magnitude below the sign bit (complemented for a byte with bit 7 clear)
/// is halved once per volume bit, from bit 3 down, and each half whose bit is
/// set is added to `$80`; a byte with bit 7 clear is complemented back.
fn scale(raw: u8, volume: u8) -> u8 {
    if volume & 0x10 != 0 {
        return raw;
    }
    let negative = raw & 0x80 != 0;
    let mut magnitude = if negative { raw } else { !raw } & 0x7f;
    let mut scaled = 0x80_u8;
    for bit in [3, 2, 1, 0] {
        magnitude >>= 1;
        if volume & (1 << bit) != 0 {
            scaled = scaled.wrapping_add(magnitude);
        }
    }
    if negative { scaled } else { !scaled }
}

fn advance(active: &mut ActiveSample, loop_enabled: bool) -> bool {
    if active.reverse {
        if active.cursor > 0 {
            active.cursor -= 1;
            return true;
        }
    } else if active.cursor + 1 < active.bytes.len() {
        active.cursor += 1;
        return true;
    }
    if loop_enabled {
        active.cursor = if active.reverse {
            active.bytes.len() - 1
        } else {
            0
        };
        true
    } else {
        false
    }
}

fn write_ym(ym: &mut Ym2612, log: &mut RegisterLog, tick: u64, port: u8, register: u8, value: u8) {
    ym.write(port, register, value);
    log.push(RegisterWrite {
        tick,
        chip: Chip::Ym2612,
        port,
        register,
        value,
    });
}

#[cfg(test)]
#[path = "dac_tests.rs"]
mod dac_tests;
