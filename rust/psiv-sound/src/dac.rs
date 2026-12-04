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
//! DAC uses it. The pitch-to-rate model keeps the 29-entry `zPitchJumpTbl`'s
//! relative timing.

use std::collections::BTreeMap;
use std::sync::Arc;

use crate::{Chip, RegisterLog, RegisterWrite, Ym2612};

const DAC_Z80_CLOCK_HZ: f64 = 3_579_545.0;
const PITCH_DELAYS: [u8; 29] = [
    24, 23, 22, 21, 20, 18, 18, 18, 17, 16, 15, 14, 13, 12, 11, 11, 10, 9, 9, 8, 8, 8, 6, 7, 6, 5,
    6, 5, 2,
];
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
    /// Phase advance per output frame at `pitch`.
    phase_step: f64,
}

impl DacPlayer {
    pub(crate) fn new() -> Self {
        let pitch = FIRST_PITCH;
        Self {
            samples: BTreeMap::new(),
            active: None,
            request: 0,
            volume_control: 0,
            pitch,
            volume: 0x10,
            pan: 0xc0,
            loop_enabled: false,
            reverse: false,
            saved_sound: 0,
            mode: 0,
            phase_step: phase_step(pitch),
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
    }

    pub(crate) fn set_mode(&mut self, value: u8) {
        self.mode = value;
    }

    /// `cfEE_DACSound`: save the sound and ask the Z80 for it.
    pub(crate) fn play_sound(&mut self, sound: u8) {
        self.saved_sound = sound;
        self.request = sound;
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
        self.phase_step = phase_step(note);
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
        active.phase += self.phase_step;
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

fn phase_step(pitch: u8) -> f64 {
    let delay = PITCH_DELAYS
        .get(usize::from(pitch.saturating_sub(FIRST_PITCH)))
        .copied()
        .unwrap_or(PITCH_DELAYS[0]);
    let sample_hz = DAC_Z80_CLOCK_HZ / (75.0 + f64::from(delay) * 4.0);
    sample_hz / f64::from(crate::SAMPLE_RATE)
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
