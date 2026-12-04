//! Modulation and the frequency writers: `cfF0_ModSetup`, the per-note
//! reload in `FinishTrkUpdate` (`ps4.sound_driver.asm:230-250`),
//! `DoModulation` (`:277`), `DoModulationEnv` (`:335`) and the
//! `SendFMFreq`/`RefreshFMFreq`/`SendPSGFreq`/`RefreshPSGFreq` that call it.

use super::output::{do_note_off, emit_fm_frequency, emit_psg_frequency};
use super::{ChipBus, PSG_REST_BIT, TrackState};
use crate::sequence::{SequenceError, SoundSequence, TrackKind};

/// Bit 7 of `$A(a5)`: `cfF0_ModSetup`'s sweep is on.
const SWEEP: u8 = 0x80;
/// The selector bits of `$A(a5)`: a modulation envelope, 1-based, or none.
const ENVELOPE_SELECTOR: u8 = 0x7f;
/// `ModEnv_Off` returns with the `$83` it read still in `d6`, and the caller
/// writes it as the frequency.
const ENVELOPE_OFF: u16 = 0x83;

/// A track's modulation state in sound RAM.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Modulation {
    /// `$A(a5)`: [`SWEEP`] and the envelope selector. `cfF0_ModSetup` sets
    /// the flag; `cfF1_ModTypePFM`/`cfF4_ModType` and a music PSG
    /// descriptor's `+4` byte replace the whole byte.
    control: u8,
    /// The `F0` operands `$14(a5)` points at: wait, step wait, step and
    /// steps, which every note reloads.
    setup: Option<[u8; 4]>,
    /// `$18(a5)`: frames before the sweep starts.
    wait: u8,
    /// `$19(a5)`: frames to the next step.
    step_wait: u8,
    /// `$1A(a5)`: the signed step, negated each time the sweep turns.
    step: u8,
    /// `$1B(a5)`: steps before the sweep turns.
    steps: u8,
    /// `$1C(a5)`: the sweep's running sum, a word.
    offset: u16,
    /// `$26(a5)`: the envelope's read index.
    envelope_cursor: u8,
    /// `$3(a5)`: what each envelope step is multiplied by. Every note clears
    /// it and only `$84` raises it, so an envelope without `$84` moves no
    /// pitch; its `$83` still ends the note.
    multiplier: u8,
}

impl Modulation {
    /// A track's modulation at `PlayMusic`/`PlaySFX`: the envelope a music
    /// PSG descriptor selects, if any. [`SoundSequence::validate`] keeps the
    /// index within the seven selector bits.
    pub(super) fn new(envelope: Option<usize>) -> Self {
        let control = envelope.map_or(0, |index| (index as u8).wrapping_add(1) & ENVELOPE_SELECTOR);
        Self {
            control,
            ..Self::default()
        }
    }

    /// `cfF0_ModSetup`: the sweep is on, its operands are kept for every
    /// later note, and the counters start from them now.
    pub(super) fn set_up(&mut self, operands: [u8; 4]) {
        self.control |= SWEEP;
        self.setup = Some(operands);
        self.load(operands);
    }

    /// `cfF4_ModType` (and `cfF1_ModTypePFM`'s pick of it): the whole of
    /// `$A(a5)`, sweep flag included. Retail reads a missing envelope
    /// through `ModEnvPtrs`' neighbours and a sweep without `F0` through a
    /// null pointer; both stop the track here.
    pub(super) fn set_control(
        &mut self,
        sequence: &SoundSequence,
        value: u8,
    ) -> Result<(), SequenceError> {
        if let Some(index) = usize::from(value & ENVELOPE_SELECTOR).checked_sub(1) {
            sequence.check_modulation_envelope(index)?;
        }
        if value & SWEEP != 0 && self.setup.is_none() {
            return Err(SequenceError::MissingModulationSetup);
        }
        self.control = value;
        Ok(())
    }

    /// `FinishTrkUpdate`'s part for a note that is not held: the envelope
    /// restarts with no multiplier, and a sweep reloads from its `F0`.
    pub(super) fn restart(&mut self) {
        self.envelope_cursor = 0;
        self.multiplier = 0;
        if let Some(operands) = self.sweep() {
            self.load(operands);
        }
    }

    /// `DoModulation` (`ps4.sound_driver.asm:277-304`), between notes: after
    /// the wait, every step wait adds the step to the sum; when the steps
    /// run out they reload in full (the first run is half, `lsr.b #1`) and
    /// the step turns round, a triangle about the note. A zero step wait
    /// wraps and waits 256 frames.
    pub(super) fn advance(&mut self) {
        let Some([_, step_wait, _, steps]) = self.sweep() else {
            return;
        };
        if self.wait != 0 {
            self.wait -= 1;
            return;
        }
        self.step_wait = self.step_wait.wrapping_sub(1);
        if self.step_wait != 0 {
            return;
        }
        self.step_wait = step_wait;
        if self.steps == 0 {
            self.steps = steps;
            self.step = self.step.wrapping_neg();
            return;
        }
        self.steps -= 1;
        self.offset = self.offset.wrapping_add(i16::from(self.step as i8) as u16);
    }

    /// `tst.b $A(a5)`: a sweep or an envelope makes the refresh writers send
    /// the frequency every frame between notes.
    fn is_on(&self) -> bool {
        self.control != 0
    }

    fn sweep(&self) -> Option<[u8; 4]> {
        self.setup.filter(|_| self.control & SWEEP != 0)
    }

    fn load(&mut self, [wait, step_wait, step, steps]: [u8; 4]) {
        self.wait = wait;
        self.step_wait = step_wait;
        self.step = step;
        self.steps = steps >> 1;
        self.offset = 0;
    }
}

/// `SendFMFreq`/`SendPSGFreq`, after a note or duration byte: a rest (an FM
/// frequency of 0, a PSG period with bit 15 set) rests the track; anything
/// else is written.
pub(super) fn send_frequency(
    sequence: &SoundSequence,
    state: &mut TrackState,
    bus: &mut ChipBus<'_>,
) -> Result<(), SequenceError> {
    let rest = match state.source.kind {
        TrackKind::Fm => state.frequency == 0,
        TrackKind::Psg => state.frequency & PSG_REST_BIT != 0,
    };
    if rest {
        state.rest = true;
        return Ok(());
    }
    write_frequency(sequence, state, bus)
}

/// `RefreshFMFreq`/`RefreshPSGFreq`, every frame between notes: only a track
/// with a sweep or an envelope writes, and it writes every frame, a changed
/// value or not.
pub(super) fn refresh_frequency(
    sequence: &SoundSequence,
    state: &mut TrackState,
    bus: &mut ChipBus<'_>,
) -> Result<(), SequenceError> {
    if !state.modulation.is_on() {
        return Ok(());
    }
    write_frequency(sequence, state, bus)
}

/// The shared tail (`loc_D0368`, `loc_D0E96`): nothing at rest or while
/// suppressed; otherwise `DoModulationEnv`'s word goes to the channel.
fn write_frequency(
    sequence: &SoundSequence,
    state: &mut TrackState,
    bus: &mut ChipBus<'_>,
) -> Result<(), SequenceError> {
    if state.rest || bus.muted {
        return Ok(());
    }
    let value = written_frequency(sequence, state, bus)?;
    match state.source.kind {
        TrackKind::Fm => emit_fm_frequency(state, bus, value),
        TrackKind::Psg => emit_psg_frequency(state, bus, value),
    }
    Ok(())
}

/// `DoModulationEnv` (`ps4.sound_driver.asm:335-402`): the selected
/// envelope's next step times the multiplier (`mulu.w`, of which only the
/// low word is kept), plus the sign-extended detune, the stored frequency,
/// and the sweep's sum while the sweep is on, all 16-bit adds. An envelope's
/// `$83` rests the track and silences it, and the `$83` itself is what the
/// caller writes.
fn written_frequency(
    sequence: &SoundSequence,
    state: &mut TrackState,
    bus: &mut ChipBus<'_>,
) -> Result<u16, SequenceError> {
    let mut value = 0_u16;
    if let Some(index) = usize::from(state.modulation.control & ENVELOPE_SELECTOR).checked_sub(1) {
        match envelope_step(sequence, index, &mut state.modulation)? {
            Some(product) => value = product,
            None => {
                state.rest = true;
                do_note_off(state, bus);
                return Ok(ENVELOPE_OFF);
            }
        }
    }
    value = value
        .wrapping_add(i16::from(state.detune) as u16)
        .wrapping_add(state.frequency);
    if state.modulation.control & SWEEP != 0 {
        value = value.wrapping_add(state.modulation.offset);
    }
    Ok(value)
}

/// `loc_D03C8..ModEnv_ChgMult`: read the byte at `$26(a5)` and advance. A
/// byte below `$80` or past `$84` is a signed step, returned times the
/// multiplier; `None` is `$83`, STOP. `$80` restarts, `$81` steps back to
/// re-read the byte before it, `$82` jumps to the index after it and `$84`
/// adds the byte after it to the multiplier; each reads again.
fn envelope_step(
    sequence: &SoundSequence,
    index: usize,
    modulation: &mut Modulation,
) -> Result<Option<u16>, SequenceError> {
    let overrun = SequenceError::ModulationEnvelopeOverrun { index };
    let bytes = &sequence
        .modulation_envelopes
        .get(index)
        .ok_or(SequenceError::MissingModulationEnvelope { index })?
        .bytes;
    // More reads than bytes without a step revisit an index: retail hangs.
    for _ in 0..=bytes.len() {
        let at = modulation.envelope_cursor;
        modulation.envelope_cursor = at.wrapping_add(1);
        let byte = |offset: usize| {
            bytes
                .get(usize::from(at) + offset)
                .copied()
                .ok_or_else(|| overrun.clone())
        };
        match byte(0)? {
            0x80 => modulation.envelope_cursor = 0,
            0x81 => modulation.envelope_cursor = at.wrapping_sub(1),
            0x82 => modulation.envelope_cursor = byte(1)?,
            0x83 => return Ok(None),
            0x84 => {
                modulation.multiplier = modulation.multiplier.wrapping_add(byte(1)?);
                modulation.envelope_cursor = at.wrapping_add(2);
            }
            step => {
                let product =
                    i16::from(step as i8).wrapping_mul(i16::from(modulation.multiplier as i8));
                return Ok(Some(product as u16));
            }
        }
    }
    Err(overrun)
}
