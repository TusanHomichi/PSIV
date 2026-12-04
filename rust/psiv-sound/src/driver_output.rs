//! Chip writes: the driver's `WriteFM*`, `SendFMIns`, `RefreshFMVol`,
//! `GetFMFreq`/`GetPSGFreq` and PSG write routines.
//!
//! Every YM write goes through [`emit_fm_global`] (a port-0 register that is
//! not per channel) or [`emit_fm_channel`] (a channel-0 base register that
//! `WriteFMMain` offsets by the track's channel), so a caller cannot write an
//! already-offset register a second time or send a global to port 1.

use super::{ChipBus, Role, TrackState};
use crate::sequence::{SequenceError, SoundSequence, TrackKind};
use crate::{Chip, RegisterWrite};

/// `FMFreqs` (`ps4.sound_driver.asm` after `DoFadeIn`).
pub(super) const FM_FREQS: [u16; 12] = [
    0x25e, 0x284, 0x2ab, 0x2d3, 0x2fe, 0x32d, 0x35c, 0x38f, 0x3c5, 0x3ff, 0x43c, 0x47c,
];
/// `PSGFreqs`, closed by a `$0000` entry.
const PSG_FREQS: [u16; 70] = [
    0x356, 0x326, 0x2f9, 0x2ce, 0x2a5, 0x280, 0x25c, 0x23a, 0x21a, 0x1fb, 0x1df, 0x1c4, 0x1ab,
    0x193, 0x17d, 0x167, 0x153, 0x140, 0x12e, 0x11d, 0x10d, 0x0fe, 0x0ef, 0x0e2, 0x0d6, 0x0c9,
    0x0be, 0x0b4, 0x0a9, 0x0a0, 0x097, 0x08f, 0x087, 0x07f, 0x078, 0x071, 0x06b, 0x065, 0x05f,
    0x05a, 0x055, 0x050, 0x04b, 0x047, 0x043, 0x040, 0x03c, 0x039, 0x036, 0x033, 0x030, 0x02d,
    0x02b, 0x028, 0x026, 0x024, 0x022, 0x020, 0x01f, 0x01d, 0x01b, 0x01a, 0x018, 0x017, 0x016,
    0x015, 0x013, 0x012, 0x011, 0x000,
];
/// `FMInsOperators`.
const FM_OPERATOR_REGS: [u8; 20] = [
    0x30, 0x38, 0x34, 0x3c, 0x50, 0x58, 0x54, 0x5c, 0x60, 0x68, 0x64, 0x6c, 0x70, 0x78, 0x74, 0x7c,
    0x80, 0x88, 0x84, 0x8c,
];
/// `Volume_Ops`: total level, operators 1-4 in algorithm order.
const FM_VOLUME_REGS: [u8; 4] = [0x40, 0x48, 0x44, 0x4c];
/// `FMAlgo_OpMask`: bit `n` set when [`FM_VOLUME_REGS`]`[n]` is a carrier
/// under that algorithm, the only operators volume changes move.
const FM_ALGO_OP_MASK: [u8; 8] = [0x08, 0x08, 0x08, 0x08, 0x0a, 0x0e, 0x0e, 0x0f];
/// `SpcFM3Regs`: high/low frequency register pairs for FM3's four operators
/// in special mode, written to port 0 without a channel offset.
const SPC_FM3_REGS: [(u8, u8); 4] = [(0xad, 0xa9), (0xac, 0xa8), (0xae, 0xaa), (0xa6, 0xa2)];
/// The YM2612 block+F-number is 14 bits: `$A4` bits 6-7 are unused.
const FM_FREQUENCY_MASK: u16 = 0x3fff;
/// Envelope reads per update before a restart/jump loop is given up on.
const ENVELOPE_READS: usize = 8;

/// `GetFMFreq` (`ps4.sound_driver.asm:193-209`): the note above `$80` plus
/// transpose, masked to seven bits, split into semitone and octave; the
/// octave is masked to the three block bits before it lands at bit 11.
/// Detune is not part of the stored frequency; `DoModulationEnv` adds it
/// when the frequency is written.
pub(super) fn fm_frequency(note: u8, transpose: i8) -> u16 {
    let index = note.wrapping_sub(0x80).wrapping_add(transpose as u8) & 0x7f;
    let octave = u16::from(index / 12) & 0x07;
    FM_FREQS[usize::from(index % 12)] | (octave << 11)
}

/// `GetPSGFreq` (`ps4.sound_driver.asm:1346-1354`): the note above `$81`
/// plus transpose, a byte add masked to seven bits, indexes `PSGFreqs`. Past
/// the table retail reads the code after it as periods; the port sends
/// period 0, which the table's last entry also is.
pub(super) fn psg_frequency(note: u8, transpose: i8) -> u16 {
    let index = note.wrapping_sub(0x81).wrapping_add(transpose as u8) & 0x7f;
    PSG_FREQS.get(usize::from(index)).copied().unwrap_or(0)
}

/// The YM2612 port and in-port channel of a logical FM channel `0..=5`.
pub(super) fn fm_port_channel(channel: u8) -> (u8, u8) {
    (channel / 3, channel % 3)
}

/// The `$28` key-on/off channel code of a logical FM channel: the retail
/// channel byte, `0..=2` then `4..=6`.
pub(super) fn fm_key_channel(channel: u8) -> u8 {
    if channel < 3 { channel } else { channel + 1 }
}

/// `WriteFMI`: a register that is the same for every channel (`$22`, `$27`,
/// `$28`, `$2A`, `$2B`), always on port 0.
pub(super) fn emit_fm_global(bus: &mut ChipBus<'_>, register: u8, value: u8) {
    debug_assert!(
        (0x20..0x30).contains(&register),
        "{register:#04x} is not a global"
    );
    emit_ym(bus, 0, register, value);
}

/// `WriteFMMain`: a channel-0 base register (`$30..$8F` per operator,
/// `$A0..$B6`) offset to the track's channel, on its port.
pub(super) fn emit_fm_channel(state: &TrackState, bus: &mut ChipBus<'_>, base: u8, value: u8) {
    debug_assert!(
        ((0x30..=0x8f).contains(&base) || (0xa0..=0xb6).contains(&base)) && base & 0x03 == 0,
        "{base:#04x} is not a channel-0 base register"
    );
    // WriteFMMain_Z skips a suppressed track.
    if bus.muted {
        return;
    }
    let (port, channel) = fm_port_channel(state.channel);
    emit_ym(bus, port, base + channel, value);
}

/// `SendFMFreq`/`RefreshFMFreq` for one `DoModulationEnv` word, kept to the
/// chip's 14 bits: FM3 in special mode gets its four operator frequencies
/// (`SendSpcFM3Freq`, with the music offsets for a music track and the
/// effect offsets for any other), any other channel `$A4` then `$A0`.
pub(super) fn emit_fm_frequency(state: &TrackState, bus: &mut ChipBus<'_>, frequency: u16) {
    if bus.muted {
        return;
    }
    let frequency = frequency & FM_FREQUENCY_MASK;
    if state.channel == 2 && bus.fm3.enabled {
        let offsets = if state.role == Role::Music {
            bus.fm3.music
        } else {
            bus.fm3.sfx
        };
        for ((high, low), offset) in SPC_FM3_REGS.into_iter().zip(offsets) {
            let value = frequency.wrapping_add(offset) & FM_FREQUENCY_MASK;
            emit_ym(bus, 0, high, (value >> 8) as u8);
            emit_ym(bus, 0, low, value as u8);
        }
        return;
    }
    emit_fm_channel(state, bus, 0xa4, (frequency >> 8) as u8);
    emit_fm_channel(state, bus, 0xa0, frequency as u8);
}

/// `SendFMIns` (`ps4.sound_driver.asm:1669-1709`): algorithm, the twenty
/// operator bytes, total levels with the track volume added (a byte add,
/// wrapping as `add.b` does) to the algorithm's carriers only, then pan.
pub(super) fn apply_voice(
    sequence: &SoundSequence,
    state: &mut TrackState,
    index: usize,
    bus: &mut ChipBus<'_>,
) -> Result<(), SequenceError> {
    if state.source.kind != TrackKind::Fm {
        return Ok(());
    }
    let Some(voice) = sequence.fm_voices.get(index) else {
        return Err(SequenceError::MissingVoice { index });
    };
    state.fm_voice = Some(index);
    state.fm_algorithm = voice.algorithm;
    state.fm_levels = voice.levels;
    emit_fm_channel(state, bus, 0xb0, voice.algorithm);
    for (register, value) in FM_OPERATOR_REGS.into_iter().zip(voice.operators) {
        emit_fm_channel(state, bus, register, value);
    }
    for (slot, (register, level)) in FM_VOLUME_REGS.into_iter().zip(voice.levels).enumerate() {
        let value = if is_carrier(state.fm_algorithm, slot) {
            level.wrapping_add(state.volume as u8)
        } else {
            level
        };
        emit_fm_channel(state, bus, register, value);
    }
    emit_fm_channel(state, bus, 0xb4, state.pan);
    Ok(())
}

/// `RefreshFMVol` (`ps4.sound_driver.asm:1713-1753`): after a volume change,
/// rewrite the carriers' total levels. A negative volume writes nothing, and
/// a carrier whose level plus volume carries out of the byte is skipped.
pub(super) fn refresh_fm_volume(state: &TrackState, bus: &mut ChipBus<'_>) {
    let Ok(volume) = u8::try_from(state.volume) else {
        return;
    };
    for (slot, (register, level)) in FM_VOLUME_REGS.into_iter().zip(state.fm_levels).enumerate() {
        if !is_carrier(state.fm_algorithm, slot) {
            continue;
        }
        if let Some(value) = level.checked_add(volume) {
            emit_fm_channel(state, bus, register, value);
        }
    }
}

fn is_carrier(algorithm: u8, slot: usize) -> bool {
    FM_ALGO_OP_MASK[usize::from(algorithm & 0x07)] & (1 << slot) != 0
}

/// `DoFMNoteOn`; the caller has checked the rest bit.
pub(super) fn key_on(state: &TrackState, bus: &mut ChipBus<'_>) {
    if bus.muted {
        return;
    }
    emit_fm_global(bus, 0x28, 0xf0 | fm_key_channel(state.channel));
}

/// `DoFMNoteOff`/`DoPSGNoteOff`/`DoDACNoteStop`'s `MuteDAC`: the FM key-off
/// skips a held note (`btst #4`), the PSG and DAC ones do not; all skip a
/// suppressed track.
pub(super) fn do_note_off(state: &TrackState, bus: &mut ChipBus<'_>) {
    if state.source.kind == TrackKind::Fm && !state.source.dac && state.hold {
        return;
    }
    note_off(state, bus);
}

/// `FMNoteOff`/`PSGNoteOff`/`MuteDAC`, held or not; a suppressed track still
/// writes nothing.
pub(super) fn note_off(state: &TrackState, bus: &mut ChipBus<'_>) {
    // DoFMNoteOff/DoPSGNoteOff/DoDACNoteStop skip a suppressed track.
    if bus.muted {
        return;
    }
    if state.source.dac {
        bus.dac.mute();
        return;
    }
    match state.source.kind {
        TrackKind::Fm => emit_fm_global(bus, 0x28, fm_key_channel(state.channel)),
        // `PSGNoteOff`: the channel byte ORed with `$1F`.
        TrackKind::Psg => emit_psg(bus, psg_channel_byte(state.channel) | 0x1f),
    }
}

/// `SendPSGFreq`/`RefreshPSGFreq` for one `DoModulationEnv` word: the noise
/// channel's period goes to tone 3 (`$C0`), whose rate noise mode 3
/// follows; bits past the ten-bit period are dropped.
pub(super) fn emit_psg_frequency(state: &TrackState, bus: &mut ChipBus<'_>, period: u16) {
    let channel = state.channel.min(2) << 5;
    let low = 0x80 | channel | (period as u8 & 0x0f);
    let high = (period >> 4) as u8 & 0x3f;
    emit_psg(bus, low);
    emit_psg(bus, high);
}

/// `DoPSGNoteOn` (`ps4.sound_driver.asm:1391-1418`), after every PSG note:
/// the track volume, plus the volume envelope's next step if it has one.
pub(super) fn psg_note_on(sequence: &SoundSequence, state: &mut TrackState, bus: &mut ChipBus<'_>) {
    match state.psg_envelope {
        None => send_psg_volume(state, bus, state.volume as u8),
        Some(index) => step_volume_envelope(sequence, index, state, bus),
    }
}

/// `DoVolumeEnv` (`ps4.sound_driver.asm:1388`), every frame between notes:
/// a track with a volume envelope sends its next step.
pub(super) fn psg_volume_envelope(
    sequence: &SoundSequence,
    state: &mut TrackState,
    bus: &mut ChipBus<'_>,
) {
    if let Some(index) = state.psg_envelope {
        step_volume_envelope(sequence, index, state, bus);
    }
}

/// The envelope step is added to the track volume for this write only
/// (`add.w d0, d6`; `$9(a5)` never changes), and a sum of `$10` or more is
/// sent as `$F`, silence.
fn step_volume_envelope(
    sequence: &SoundSequence,
    index: usize,
    state: &mut TrackState,
    bus: &mut ChipBus<'_>,
) {
    let Some(step) = envelope_step(sequence, index, state, bus) else {
        return;
    };
    let attenuation = (state.volume as u8).wrapping_add(step);
    send_psg_volume(state, bus, attenuation.min(0x0f));
}

/// `loc_D0EF0..VolEnv_Reset` (`ps4.sound_driver.asm:1400-1450`): read the
/// envelope byte at `$C(a5)` and advance. A byte below `$80`, or any byte
/// past `$83`, is the step. `$80` restarts and `$82` jumps to the index after
/// it, and both read again. `$81` (hold) and `$83` (off) step the index back
/// two, so the next frame re-reads the step before them, and send nothing;
/// `$83` also rests the track and silences it (`VolEnv_Off`). An index past
/// the envelope's bytes (retail reads on into ROM) sends nothing.
fn envelope_step(
    sequence: &SoundSequence,
    index: usize,
    state: &mut TrackState,
    bus: &mut ChipBus<'_>,
) -> Option<u8> {
    let controls = &sequence.psg_envelopes.get(index)?.controls;
    // Every restart or jump reads again; bound a pair that loops forever.
    for _ in 0..ENVELOPE_READS {
        let at = state.envelope_cursor;
        let value = *controls.get(usize::from(at))?;
        state.envelope_cursor = at.wrapping_add(1);
        match value {
            0x80 => state.envelope_cursor = 0,
            0x81 => {
                state.envelope_cursor = at.wrapping_sub(1);
                return None;
            }
            0x82 => state.envelope_cursor = *controls.get(usize::from(at) + 1)?,
            0x83 => {
                state.envelope_cursor = at.wrapping_sub(1);
                state.rest = true;
                note_off(state, bus);
                return None;
            }
            step => return Some(step),
        }
    }
    None
}

/// `SendPSGVol` (`ps4.sound_driver.asm:1419-1437`): nothing while the track
/// rests, nor for a held note whose note stop has run out; otherwise the
/// attenuation ORed with the channel byte, plus `$10` for the volume latch.
/// Retail adds rather than ORs, so a volume of `$10` or more sent without an
/// envelope spills into the latch's channel bits; that is kept.
pub(super) fn send_psg_volume(state: &TrackState, bus: &mut ChipBus<'_>, attenuation: u8) {
    if state.rest || (state.hold && state.note_stop_length != 0 && state.note_stop == 0) {
        return;
    }
    emit_psg(
        bus,
        (attenuation | psg_channel_byte(state.channel)).wrapping_add(0x10),
    );
}

/// `$1(a5)` on a PSG track: `$80`, `$A0`, `$C0`, or `$E0` for noise.
pub(super) fn psg_channel_byte(channel: u8) -> u8 {
    0x80 | (channel << 5)
}

pub(super) fn emit_ym(bus: &mut ChipBus<'_>, port: u8, register: u8, value: u8) {
    bus.ym.write(port, register, value);
    bus.log.push(RegisterWrite {
        tick: bus.tick,
        chip: Chip::Ym2612,
        port,
        register,
        value,
    });
}

/// A PSG write; every track-level PSG write skips a suppressed track.
pub(super) fn emit_psg(bus: &mut ChipBus<'_>, value: u8) {
    if bus.muted {
        return;
    }
    bus.psg.write(value);
    bus.log.push(RegisterWrite {
        tick: bus.tick,
        chip: Chip::Sn76489,
        port: 0,
        register: 0,
        value,
    });
}
