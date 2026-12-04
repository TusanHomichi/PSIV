//! Chip writes: the driver's `WriteFM*`, `SendFMIns`, `RefreshFMVol`,
//! `GetFMFreq`/`GetPSGFreq` and PSG write routines.
//!
//! Every YM write goes through [`emit_fm_global`] (a port-0 register that is
//! not per channel) or [`emit_fm_channel`] (a channel-0 base register that
//! `WriteFMMain` offsets by the track's channel), so a caller cannot write an
//! already-offset register a second time or send a global to port 1.

use super::{ChipBus, TrackState};
use crate::sequence::{SequenceError, SoundSequence, TrackKind};
use crate::{Chip, RegisterWrite};

/// `FMFreqs` (`ps4.sound_driver.asm` after `DoFadeIn`).
pub(super) const FM_FREQS: [u16; 12] = [
    0x25e, 0x284, 0x2ab, 0x2d3, 0x2fe, 0x32d, 0x35c, 0x38f, 0x3c5, 0x3ff, 0x43c, 0x47c,
];
/// `PSGFreqs`.
const PSG_FREQS: [u16; 96] = [
    0x356, 0x326, 0x2f9, 0x2ce, 0x2a5, 0x280, 0x25c, 0x23a, 0x21a, 0x1fb, 0x1df, 0x1c4, 0x1ab,
    0x193, 0x17d, 0x167, 0x153, 0x140, 0x12e, 0x11d, 0x10d, 0x0fe, 0x0ef, 0x0e2, 0x0d6, 0x0c9,
    0x0be, 0x0b4, 0x0a9, 0x0a0, 0x097, 0x08f, 0x087, 0x07f, 0x078, 0x071, 0x06b, 0x065, 0x05f,
    0x05a, 0x055, 0x050, 0x04b, 0x047, 0x043, 0x040, 0x03c, 0x039, 0x036, 0x033, 0x030, 0x02d,
    0x02b, 0x028, 0x026, 0x024, 0x022, 0x020, 0x01f, 0x01d, 0x01b, 0x01a, 0x018, 0x017, 0x016,
    0x015, 0x013, 0x012, 0x011, 0x000, 0x000, 0x000, 0x000, 0x000, 0x000, 0x000, 0x000, 0x000,
    0x000, 0x000, 0x000, 0x000, 0x000, 0x000, 0x000, 0x000, 0x000, 0x000, 0x000, 0x000, 0x000,
    0x000, 0x000, 0x000, 0x000, 0x000,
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

/// `GetFMFreq` (`ps4.sound_driver.asm:193-209`): the note above `$80` plus
/// transpose, masked to seven bits, split into semitone and octave; the
/// octave is masked to the three block bits before it lands at bit 11.
/// Detune is not part of the stored frequency; [`fm_written_frequency`]
/// adds it when the frequency is written.
pub(super) fn fm_frequency(note: u8, transpose: i8) -> u16 {
    let index = note.wrapping_sub(0x80).wrapping_add(transpose as u8) & 0x7f;
    let octave = u16::from(index / 12) & 0x07;
    FM_FREQS[usize::from(index % 12)] | (octave << 11)
}

/// The value `DoModulationEnv` hands the frequency writers: the stored
/// frequency plus the sign-extended detune and modulation offset, as a
/// 16-bit add, kept to the chip's 14 bits.
pub(super) fn fm_written_frequency(state: &TrackState, modulation_offset: i16) -> u16 {
    state
        .frequency
        .wrapping_add(i16::from(state.detune) as u16)
        .wrapping_add(modulation_offset as u16)
        & FM_FREQUENCY_MASK
}

pub(super) fn psg_frequency(note: u8, transpose: i8) -> u16 {
    let note = (i16::from(note) - 0x81 + i16::from(transpose)).clamp(0, 95) as usize;
    PSG_FREQS[note]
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
    let (port, channel) = fm_port_channel(state.channel);
    emit_ym(bus, port, base + channel, value);
}

/// `SendFMFreq`/`RefreshFMFreq` for one written frequency: FM3 in special
/// mode gets its four operator frequencies (`SendSpcFM3Freq`), any other
/// channel `$A4` then `$A0`.
pub(super) fn emit_fm_frequency(state: &TrackState, bus: &mut ChipBus<'_>, frequency: u16) {
    if state.channel == 2 && bus.fm3.enabled {
        let offsets = if state.is_sfx {
            bus.fm3.sfx
        } else {
            bus.fm3.music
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
    state.frequency = 0;
    state.fm_voice = Some(index);
    state.fm_algorithm = voice.algorithm;
    state.fm_levels = voice.levels;
    emit_fm_channel(state, bus, 0xb0, voice.algorithm);
    for (register, value) in FM_OPERATOR_REGS.into_iter().zip(voice.operators) {
        emit_fm_channel(state, bus, register, value);
    }
    for (slot, (register, level)) in FM_VOLUME_REGS.into_iter().zip(voice.levels).enumerate() {
        let value = if is_carrier(state.fm_algorithm, slot) {
            level.wrapping_add(state.volume_delta as u8)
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
    let Ok(volume) = u8::try_from(state.volume_delta) else {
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

pub(super) fn key_on(state: &TrackState, bus: &mut ChipBus<'_>) {
    emit_fm_global(bus, 0x28, 0xf0 | fm_key_channel(state.channel));
}

pub(super) fn note_off(state: &TrackState, bus: &mut ChipBus<'_>) {
    if state.source.dac {
        bus.dac.mute();
        return;
    }
    match state.source.kind {
        TrackKind::Fm => emit_fm_global(bus, 0x28, fm_key_channel(state.channel)),
        // `PSGNoteOff`: the channel byte ORed with `$1F`.
        TrackKind::Psg => emit_psg(bus, 0x9f | (state.channel << 5)),
    }
}

/// `RefreshPSGFreq`: the noise channel's frequency goes to tone 3 (`$C0`),
/// whose rate noise mode 3 follows.
pub(super) fn emit_psg_frequency(state: &TrackState, bus: &mut ChipBus<'_>) {
    let channel = state.channel.min(2) << 5;
    let low = 0x80 | channel | (state.frequency as u8 & 0x0f);
    let high = (state.frequency >> 4) as u8 & 0x3f;
    emit_psg(bus, low);
    emit_psg(bus, high);
}

pub(super) fn emit_psg_volume(state: &TrackState, bus: &mut ChipBus<'_>) {
    let attenuation = i16::from(state.psg_volume).clamp(0, 15) as u8;
    emit_psg(bus, 0x90 | (state.channel << 5) | attenuation);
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

pub(super) fn emit_psg(bus: &mut ChipBus<'_>, value: u8) {
    bus.psg.write(value);
    bus.log.push(RegisterWrite {
        tick: bus.tick,
        chip: Chip::Sn76489,
        port: 0,
        register: 0,
        value,
    });
}
