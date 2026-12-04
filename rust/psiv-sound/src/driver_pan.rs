//! Pan animation: `cf00_PanAnim` (`FF 00`, `ps4.sound_driver.asm:1967-1975`)
//! sets it up, `StartPanAnim` (`:430`) runs on each new FM note and
//! `DoPanAnim` (`:446`) between notes, stepping `$B4`'s L/R bits through a
//! table of `PanAnimPtrs`.

use super::output::emit_fm_channel;
use super::{ChipBus, TrackState};
use crate::sequence::SequenceError;

/// `loc_D053C`, `loc_D053E` and `loc_D0541`: the three tables back to back.
/// A step past its table's end reads on into the next, as retail does.
const PAN_DATA: [u8; 9] = [0x40, 0x80, 0x40, 0xc0, 0x80, 0xc0, 0x80, 0xc0, 0x40];
/// `PanAnimPtrs`: each table's start in [`PAN_DATA`].
const PAN_TABLES: [usize; 3] = [0, 2, 5];
/// The highest type `StartPanAnim`'s jump table holds.
const LAST_KIND: u8 = 3;
/// `$27(a5)`'s AMS/FMS bits, kept under each animated L/R pair.
const SENSITIVITY_BITS: u8 = 0x37;

/// A track's pan animation in sound RAM.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct PanAnimation {
    /// `$1F(a5)`: 0 none; 1 steps once per note; 2 restarts on each note,
    /// steps between notes too and stops after the last step; 3 the same
    /// but starts over.
    kind: u8,
    /// `$20(a5)`: the table, 1-based.
    table: u8,
    /// `$21(a5)`: the step last sent, 1-based.
    step: u8,
    /// `$22(a5)`: the last step before the animation ends or starts over,
    /// counted from 0.
    last: u8,
    /// `$23(a5)`: frames (or, for type 1, notes) each step is held.
    delay: u8,
    /// `$24(a5)`: how long the current step has been held; equal to
    /// [`Self::delay`] when the next step is due.
    counter: u8,
}

impl PanAnimation {
    /// `cf00_PanAnim`'s operands after a non-zero type. Retail jumps past
    /// `StartPanAnim`'s table into code for a type past 3; that stops the
    /// track here.
    pub(super) fn new(
        kind: u8,
        [table, step, last, delay]: [u8; 4],
    ) -> Result<Self, SequenceError> {
        if kind > LAST_KIND {
            return Err(SequenceError::UnsupportedPanAnimation { kind });
        }
        Ok(Self {
            kind,
            table,
            step,
            last,
            delay,
            counter: delay,
        })
    }
}

/// `StartPanAnim`, after a new note's frequency: type 1 takes its next step,
/// types 2 and 3 restart and take their first. Nothing at rest.
pub(super) fn start(state: &mut TrackState, bus: &mut ChipBus<'_>) -> Result<(), SequenceError> {
    if state.rest {
        return Ok(());
    }
    match state.pan_animation.kind {
        1 => step(state, bus),
        2 | 3 => {
            // PanAni_Restart.
            state.pan_animation.counter = state.pan_animation.delay;
            state.pan_animation.step = 0;
            step(state, bus)
        }
        _ => Ok(()),
    }
}

/// `DoPanAnim`, every frame between notes: types 2 and 3 step on. Nothing at
/// rest.
pub(super) fn update(state: &mut TrackState, bus: &mut ChipBus<'_>) -> Result<(), SequenceError> {
    if state.rest {
        return Ok(());
    }
    match state.pan_animation.kind {
        2 | 3 => step(state, bus),
        _ => Ok(()),
    }
}

/// `PanAni_Continue`: when the step is due, move to the next one, ending
/// type 2 or starting the others over past the last step (`cmp.b` and
/// `bpl`, a signed byte compare). Then send the step's L/R bits with the
/// track's AMS/FMS (`$27(a5)` itself is left alone), through
/// `WriteFMMain_Z`, which skips a suppressed track, and count the frame.
fn step(state: &mut TrackState, bus: &mut ChipBus<'_>) -> Result<(), SequenceError> {
    let animation = &mut state.pan_animation;
    if animation.counter == animation.delay {
        if (animation.last.wrapping_sub(animation.step) as i8) < 0 {
            if animation.kind == 2 {
                return Ok(());
            }
            animation.step = 0;
        }
        animation.counter = 0;
        animation.step = animation.step.wrapping_add(1);
    }
    let bits = pan_bits(animation.table, animation.step)?;
    animation.counter = animation.counter.wrapping_add(1);
    let value = bits | (state.pan & SENSITIVITY_BITS);
    emit_fm_channel(state, bus, 0xb4, value);
    Ok(())
}

/// `PanAnimPtrs[table - 1][step - 1]`. Retail reads whatever lies outside
/// the tables; that stops the track here.
fn pan_bits(table: u8, step: u8) -> Result<u8, SequenceError> {
    usize::from(table)
        .checked_sub(1)
        .and_then(|table| PAN_TABLES.get(table))
        .and_then(|start| (start + usize::from(step)).checked_sub(1))
        .and_then(|index| PAN_DATA.get(index))
        .copied()
        .ok_or(SequenceError::InvalidPanAnimation { table, step })
}
