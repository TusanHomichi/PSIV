//! How many native samples a register write written on a sample boundary
//! takes to reach the output, against black-box measurements of a chip:
//! DAC 0, pan 0, TL 1, MUL 2, FB 2, F-number 3, key-on 4 on S2-S4 and 5 on
//! S1, key-off 5. Also the key edges themselves: a key-off and key-on
//! written between two samples retrigger a note.

mod common;

use common::{
    Operator, chip, first_change, key, program_voice, render, set_algorithm, set_operator,
    set_pitch, write_channel_register, write_operator_register,
};
use opn2::Opn2;

/// Block 4, F-number 640: about 205 samples a cycle, so the tone rises
/// through its first quarter cycle in about 51 samples.
const BLOCK: u8 = 4;
const FNUM: u16 = 640;

/// Samples a write can take at most.
const LIMIT: usize = 64;

/// Channel 0 with one loud carrier (algorithm 7, the rest silent), keyed or
/// never keyed, then run for `settle` samples.
fn carrier(operator: usize, keyed: bool, settle: usize) -> Opn2 {
    let mut chip = chip();
    set_algorithm(&mut chip, 0, 7, 0);
    for index in 0..4 {
        let patch = if index == operator {
            Operator::SINE
        } else {
            Operator::SILENT
        };
        set_operator(&mut chip, 0, index, patch);
    }
    set_pitch(&mut chip, 0, BLOCK, FNUM);
    if keyed {
        key(&mut chip, 0, 0xF);
    }
    render(&mut chip, settle);
    chip
}

/// A tone on S4, settled near its peak.
fn tone() -> Opn2 {
    carrier(3, true, 40)
}

/// The latency of writes made just before the first sample.
fn latency(chip: &Opn2, write: impl Fn(&mut Opn2)) -> Option<usize> {
    first_change(chip, LIMIT, |chip, sample| {
        if sample == 0 {
            write(chip);
        }
    })
}

#[test]
fn the_dac_and_pan_act_on_the_next_sample() {
    let mut dac = chip();
    dac.write_register(0, 0x2B, 0x80);
    dac.write_register(0, 0x2A, 0xC0);
    render(&mut dac, 10);
    assert_eq!(
        latency(&dac, |chip| chip.write_register(0, 0x2A, 0x40)),
        Some(0)
    );
    assert_eq!(
        latency(&dac, |chip| chip.write_register(0, 0x2B, 0x00)),
        Some(0)
    );
    assert_eq!(
        latency(&tone(), |chip| write_channel_register(chip, 0, 0xB4, 0x80)),
        Some(0)
    );
}

#[test]
fn total_level_is_heard_a_sample_later() {
    let write = |chip: &mut Opn2| write_operator_register(chip, 0, 3, 0x40, 0x10);
    assert_eq!(latency(&tone(), write), Some(1));
}

#[test]
fn multiple_is_heard_two_samples_later() {
    let write = |chip: &mut Opn2| write_operator_register(chip, 0, 3, 0x30, 0x02);
    assert_eq!(latency(&tone(), write), Some(2));
}

#[test]
fn feedback_is_heard_two_samples_later() {
    let write = |chip: &mut Opn2| set_algorithm(chip, 0, 7, 7);
    assert_eq!(latency(&carrier(0, true, 40), write), Some(2));
}

#[test]
fn an_fnum_change_is_heard_three_samples_after_its_high_byte() {
    // `$A4` only latches. `$A0`, a sample later, commits the F-number,
    // which then takes the MUL path. Doubling the F-number moves the phase
    // far enough in one sample to be heard at once.
    let [high, low] = (2 * FNUM).to_be_bytes();
    let pair = first_change(&tone(), LIMIT, |chip, sample| match sample {
        0 => write_channel_register(chip, 0, 0xA4, (BLOCK << 3) | high),
        1 => write_channel_register(chip, 0, 0xA0, low),
        _ => {}
    });
    assert_eq!(pair, Some(3));
    let latched_only = latency(&tone(), |chip| {
        write_channel_register(chip, 0, 0xA4, (BLOCK << 3) | high);
    });
    assert_eq!(latched_only, None, "`$A4` alone changes nothing");
    let together = latency(&tone(), |chip| {
        write_channel_register(chip, 0, 0xA4, (BLOCK << 3) | high);
        write_channel_register(chip, 0, 0xA0, low);
    });
    assert_eq!(together, Some(2), "from `$A0`, the MUL path");
}

#[test]
fn key_on_is_heard_after_4_samples_and_after_5_on_s1() {
    // The key-on restarts the phase at 0, where the 9-bit output is still
    // 0, so the first sample heard is the one after.
    for (operator, expected) in [(0, 5), (1, 4), (2, 4), (3, 4)] {
        let silent = carrier(operator, false, 30);
        let keyed = latency(&silent, |chip| key(chip, 0, 1 << operator));
        assert_eq!(keyed, Some(expected), "S{}", operator + 1);
    }
}

#[test]
fn s1_keys_on_a_sample_after_the_others() {
    // All four keyed at once: S1's first sound trails S2's by one sample.
    let heard = |operator: usize| {
        let silent = carrier(operator, false, 30);
        latency(&silent, |chip| key(chip, 0, 0xF)).expect("sounds")
    };
    assert_eq!(heard(0), heard(1) + 1);
    assert_eq!(heard(1), heard(2));
    assert_eq!(heard(2), heard(3));
}

#[test]
fn key_off_is_heard_after_5_samples_on_every_operator() {
    // A key-off reaches the envelope 2 samples after its write and is heard
    // at the first envelope update from there, one sample later through the
    // output latch. Updates fall on samples 2, 5, 8 and on from reset, so the
    // latency is 3, 5 or 4 for a write before samples 42, 43 and 44. The
    // measurement's write fell one sample past a multiple of 3, like 43.
    for operator in 0..4 {
        let latencies: Vec<Option<usize>> = (0..3)
            .map(|offset| {
                // The key write is at sample 0, so this is sample 42 + offset.
                let held = carrier(operator, true, 42 + offset);
                latency(&held, |chip| key(chip, 0, 0))
            })
            .collect();
        assert_eq!(latencies, [Some(3), Some(5), Some(4)], "S{}", operator + 1);
    }
}

/// One carrier decayed to a -12 dB plateau: D1R 20 down to SL 4, slow
/// enough that a new attack holds near full level for its first cycle.
fn plateau(operator: usize) -> Opn2 {
    let mut chip = chip();
    let mut operators = [Operator::SILENT; 4];
    operators[operator] = Operator {
        am_decay: 20,
        sustain_release: 0x4F,
        ..Operator::SINE
    };
    program_voice(&mut chip, 7, 0, operators, BLOCK, FNUM);
    render(&mut chip, 3000);
    chip
}

fn peak(samples: &[[i32; 2]]) -> i32 {
    samples
        .iter()
        .map(|frame| frame[0].abs())
        .max()
        .expect("samples")
}

#[test]
fn key_off_then_on_between_samples_retriggers() {
    // The edges reach S2-S4 together 2 samples on; S1 releases then and
    // attacks a sample later. Either way the restarted phase gives one
    // silent sample, then a new attack at full level.
    for (operator, attack) in [(0, 3), (1, 2), (2, 2), (3, 2)] {
        let mut reference = plateau(operator);
        let mut retriggered = reference.clone();
        key(&mut retriggered, 0, 0);
        key(&mut retriggered, 0, 0xF);
        let before = render(&mut reference, 300);
        let after = render(&mut retriggered, 300);
        let name = format!("S{}", operator + 1);
        assert_eq!(before[..3], after[..3], "{name}: nothing before the edges");
        assert_eq!(after[attack + 1], [0, 0], "{name}: the phase restarts");
        assert_ne!(after[attack + 2], [0, 0], "{name}: heard from here");
        assert!(peak(&before) < 70, "{name}: the plateau is -12 dB");
        assert!(peak(&after[..200]) > 200, "{name}: a new attack");
    }
}

#[test]
fn key_on_then_off_between_samples_leaves_no_note() {
    for operator in 0..4 {
        let mut chip = carrier(operator, false, 30);
        key(&mut chip, 0, 0xF);
        key(&mut chip, 0, 0);
        let samples = render(&mut chip, 2000);
        assert!(
            samples[1000..].iter().all(|frame| *frame == [0, 0]),
            "S{} is released",
            operator + 1
        );
    }
}

#[test]
fn csm_keys_channel_3_through_the_same_output_latch() {
    // NA 1023 overflows on the first sample; the CSM key reaches the
    // envelope at once, and the tone is heard two samples later, like a
    // key-on edge past the key path.
    let mut csm = chip();
    set_algorithm(&mut csm, 2, 7, 0);
    set_operator(&mut csm, 2, 3, Operator::SINE);
    set_pitch(&mut csm, 2, BLOCK, FNUM);
    csm.write_register(0, 0x24, 0xFF);
    csm.write_register(0, 0x25, 0x03);
    let heard = latency(&csm, |chip| chip.write_register(0, 0x27, 0x81));
    assert_eq!(heard, Some(2));
}
