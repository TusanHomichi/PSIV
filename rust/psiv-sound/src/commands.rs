//! The coordination-flag handlers (`cfHandler`, `ps4.sound_driver.asm:1480`
//! onward), one arm per opcode `$E0..$FF`.

use super::output::{
    apply_voice, emit_fm_channel, emit_fm_global, emit_psg, note_off, refresh_fm_volume,
};
use super::pan::PanAnimation;
use super::{ChipBus, Role, TickContext, TrackState};
use crate::sequence::{PSG_NOISE_CHANNEL, SequenceError, SoundSequence, TrackKind};

/// `FM3_FreqVals`: the operator offsets `cfFE_SpcFM3Mode` selects.
const FM3_FREQ_VALS: [u16; 4] = [0x0000, 0x0180, 0x01f4, 0x0260];

pub(super) fn command(
    sequence: &SoundSequence,
    state: &mut TrackState,
    context: &mut TickContext,
    opcode: u8,
    bus: &mut ChipBus<'_>,
) -> Result<bool, SequenceError> {
    let fm = state.source.kind == TrackKind::Fm;
    match opcode {
        // cfE0_Pan: keep AMS/FMS ($37), replace the L/R bits; PSG ignores it.
        0xe0 => {
            let value = take_byte(state, opcode)?;
            if fm {
                state.pan = value | (state.pan & 0x37);
                emit_fm_channel(state, bus, 0xb4, state.pan);
            }
        }
        0xe1 => state.detune = take_byte(state, opcode)? as i8,
        0xe2 => state.communication = take_byte(state, opcode)?,
        0xe3 => bus.dac.set_volume_control(take_byte(state, opcode)?),
        0xe4 => bus.dac.set_loop(take_byte(state, opcode)?),
        // cfE5_ChgPFMVol (`ps4.sound_driver.asm:1566-1576`): the first
        // operand is the PSG change (the second is skipped); an FM track
        // falls into cfE6_ChgFMVol, which reads the second. Both are byte
        // adds to `$9(a5)`, wrapping.
        0xe5 => {
            let psg_change = take_byte(state, opcode)? as i8;
            let fm_change = take_byte(state, opcode)? as i8;
            if fm {
                state.volume = state.volume.wrapping_add(fm_change);
                refresh_fm_volume(state, bus);
            } else {
                state.volume = state.volume.wrapping_add(psg_change);
            }
        }
        0xe6 => {
            state.volume = state.volume.wrapping_add(take_byte(state, opcode)? as i8);
            if fm {
                refresh_fm_volume(state, bus);
            }
        }
        0xe7 => state.hold = true,
        // cfE8_NoteStop: the countdown and the length every note reloads.
        0xe8 => {
            let length = take_byte(state, opcode)?;
            state.note_stop = length;
            state.note_stop_length = length;
        }
        // cfE9_SetLFO: the first operand goes to the LFO register $22 on
        // port 0, the second (AMS/FMS) joins the pan's L/R bits in $B4.
        0xe9 => {
            let lfo = take_byte(state, opcode)?;
            let sensitivity = take_byte(state, opcode)?;
            if fm {
                emit_fm_global(bus, 0x22, lfo);
                state.pan = (state.pan & 0xc0) | sensitivity;
                emit_fm_channel(state, bus, 0xb4, state.pan);
            }
        }
        // cfEA_SetTempo: both the tempo and its counter, `$2(a6)`/`$1(a6)`.
        0xea => context.tempo = Some(take_byte(state, opcode)?),
        0xeb => context.queue_sound(take_byte(state, opcode)?),
        // cfEC_ChgPSGVol: a byte add only; the next note or envelope step
        // sends it.
        0xec => state.volume = state.volume.wrapping_add(take_byte(state, opcode)? as i8),
        0xed => bus.dac.set_pan(take_byte(state, opcode)?),
        0xee => {
            let sound = take_byte(state, opcode)?;
            if bus.muted {
                bus.dac.save_sound(sound);
            } else {
                bus.dac.play_sound(sound);
            }
        }
        0xef => {
            let index = usize::from(take_byte(state, opcode)?);
            apply_voice(sequence, state, index, bus)?;
        }
        // cfF0_ModSetup: wait, step wait, step and steps, kept for every
        // later note.
        0xf0 => {
            let mut operands = [0; 4];
            for operand in &mut operands {
                *operand = take_byte(state, opcode)?;
            }
            state.modulation.set_up(operands);
        }
        // cfF1_ModTypePFM: like E5, the first operand is the PSG value and
        // an FM track falls into cfF4_ModType on the second.
        0xf1 => {
            let psg_type = take_byte(state, opcode)?;
            let fm_type = take_byte(state, opcode)?;
            let value = if fm { fm_type } else { psg_type };
            state.modulation.set_control(sequence, value)?;
        }
        // cfF2_TrkEnd: the track stops and its note is cut (the hold bit is
        // cleared first); a regular effect then hands its channel back,
        // which the driver does before the next track runs.
        0xf2 => {
            state.hold = false;
            note_off(state, bus);
            state.active = false;
            if state.role == Role::Sfx {
                context.release = Some((state.source.kind, state.channel));
            }
            return Ok(false);
        }
        // cfF3_PSGNoise: the track moves to the noise channel ($E0) and the
        // operand, a full noise-control latch byte, is written as is.
        0xf3 => {
            let value = take_byte(state, opcode)?;
            if state.source.kind == TrackKind::Psg {
                state.channel = PSG_NOISE_CHANNEL;
                state.noise = value;
                emit_psg(bus, value);
            }
        }
        0xf4 => {
            let value = take_byte(state, opcode)?;
            state.modulation.set_control(sequence, value)?;
        }
        // cfF5_SetPSGIns: only the envelope changes; the next note restarts
        // its index (`FinishTrkUpdate`).
        0xf5 => {
            let selector = take_byte(state, opcode)?;
            let Some(index) = selector.checked_sub(1).map(usize::from) else {
                state.psg_envelope = None;
                return Ok(true);
            };
            if index >= sequence.psg_envelopes.len() {
                return Err(SequenceError::MissingEnvelope { index });
            }
            state.psg_envelope = Some(index);
        }
        0xf6 => jump(state, opcode)?,
        0xf7 => loop_command(state, opcode)?,
        0xf8 => gosub(state, opcode)?,
        0xf9 => return_command(state)?,
        0xfa => bus.dac.set_reverse(take_byte(state, opcode)?),
        // cfFB_Transpose: a wrapping byte add to `$8(a5)`.
        0xfb => {
            state.transpose = state
                .transpose
                .wrapping_add(take_byte(state, opcode)? as i8)
        }
        0xfc => bus.dac.set_volume(take_byte(state, opcode)?),
        0xfd => bus.dac.set_mode(take_byte(state, opcode)?),
        // cfFE_SpcFM3Mode (`ps4.sound_driver.asm:1946-1962`): four operator
        // offsets into the music or effect table (music also raises the
        // special-mode flag), then $27 = $40 on port 0. The FM3 operator
        // frequencies are written when FM3 next sends its frequency.
        0xfe => {
            let mut offsets = [0; 4];
            for offset in &mut offsets {
                let selector = take_byte(state, opcode)?;
                *offset = *FM3_FREQ_VALS
                    .get(usize::from(selector))
                    .ok_or(SequenceError::InvalidFm3Selector { value: selector })?;
            }
            if state.role == Role::Music {
                bus.fm3.music = offsets;
                bus.fm3.enabled = true;
            } else {
                bus.fm3.sfx = offsets;
            }
            emit_fm_global(bus, 0x27, 0x40);
        }
        0xff => {
            let meta = take_byte(state, opcode)?;
            if meta != 0 {
                return Err(SequenceError::UnsupportedMeta { value: meta });
            }
            // cf00_PanAnim (`ps4.sound_driver.asm:1967-1975`): the type, then
            // the table, first step, last step and delay. Retail branches
            // into the data after the handler on a zero type (`loc_D1534`);
            // here it turns the animation off and reads nothing more.
            let kind = take_byte(state, opcode)?;
            state.pan_animation = if kind == 0 {
                PanAnimation::default()
            } else {
                let mut operands = [0; 4];
                for operand in &mut operands {
                    *operand = take_byte(state, opcode)?;
                }
                PanAnimation::new(kind, operands)?
            };
        }
        _ => {}
    }
    Ok(true)
}

pub(super) fn take_byte(state: &mut TrackState, opcode: u8) -> Result<u8, SequenceError> {
    let Some(value) = state.source.bytes.get(state.cursor).copied() else {
        return Err(SequenceError::UnexpectedEnd {
            command: opcode,
            cursor: state.cursor,
        });
    };
    state.cursor += 1;
    Ok(value)
}

fn take_offset(state: &mut TrackState, opcode: u8) -> Result<i16, SequenceError> {
    Ok(i16::from_be_bytes([
        take_byte(state, opcode)?,
        take_byte(state, opcode)?,
    ]))
}

/// The target of a relative branch whose displacement was just read.
///
/// `cfF6_GoTo` (`ps4.sound_driver.asm:1874-1880`) reads the big-endian word,
/// leaving `a4` past it, then does `adda.w d0, a4` and `subq.w #1, a4`: the
/// displacement counts from the displacement's second byte. `cfF7_Loop` and
/// `cfF8_GoSub` branch through the same code.
fn resolve_relative_jump(state: &TrackState, offset: i16) -> Result<usize, SequenceError> {
    let target = state.cursor as isize - 1 + isize::from(offset);
    if target < 0 || target as usize >= state.source.bytes.len() {
        return Err(SequenceError::InvalidJump {
            cursor: state.cursor,
            target,
        });
    }
    Ok(target as usize)
}

fn jump(state: &mut TrackState, opcode: u8) -> Result<(), SequenceError> {
    let offset = take_offset(state, opcode)?;
    state.cursor = resolve_relative_jump(state, offset)?;
    Ok(())
}

/// `cfF7_Loop`: a counter loaded on first use, counted down, branching until
/// it reaches zero; the fall-through skips the displacement.
fn loop_command(state: &mut TrackState, opcode: u8) -> Result<(), SequenceError> {
    let index = usize::from(take_byte(state, opcode)? & 0x07);
    let count = take_byte(state, opcode)?;
    let offset = take_offset(state, opcode)?;
    if state.loop_counters[index] == 0 {
        state.loop_counters[index] = count;
    }
    state.loop_counters[index] = state.loop_counters[index].saturating_sub(1);
    if state.loop_counters[index] != 0 {
        state.cursor = resolve_relative_jump(state, offset)?;
    }
    Ok(())
}

/// `cfF8_GoSub` pushes the displacement's address and `cfF9_Return` resumes
/// two bytes past it, so the return point is the byte after the operands.
fn gosub(state: &mut TrackState, opcode: u8) -> Result<(), SequenceError> {
    let offset = take_offset(state, opcode)?;
    if state.call_depth >= super::CALL_STACK {
        return Err(SequenceError::CallStackOverflow);
    }
    let target = resolve_relative_jump(state, offset)?;
    state.call_stack[state.call_depth] = state.cursor;
    state.call_depth += 1;
    state.cursor = target;
    Ok(())
}

fn return_command(state: &mut TrackState) -> Result<(), SequenceError> {
    if state.call_depth == 0 {
        return Err(SequenceError::CallStackUnderflow);
    }
    state.call_depth -= 1;
    state.cursor = state.call_stack[state.call_depth];
    Ok(())
}
