//! The LFO heard at the output: AM depth per AMS, PM depth per PMS, and
//! both switched off.

mod common;

use common::{
    Operator, crossing_frequency, decibels, native_rate, render_left, voice, window_peaks,
    write_channel_register,
};
use opn2::Opn2;

/// LFO rate 0: one counter step every 109 samples, 128 steps a cycle.
const STEP: usize = 109;
const CYCLE: usize = 128 * STEP;

/// S4 alone on channel 0 with the LFO set by `$22` and the channel's
/// AMS/PMS by `$B4`.
fn lfo_voice(lfo: u8, ams_pms: u8, s4: Operator, block: u8, fnum: u16) -> Opn2 {
    let mut chip = voice(
        7,
        0,
        [Operator::SILENT, Operator::SILENT, Operator::SILENT, s4],
        block,
        fnum,
    );
    write_channel_register(&mut chip, 0, 0xB4, 0xC0 | ams_pms);
    chip.write_register(0, 0x22, lfo);
    chip
}

/// The peak-to-trough AM depth in dB over one LFO cycle, with S4 at a
/// 64-sample cycle so each window peak is the level.
fn am_depth(lfo: u8, ams: u8, am_enabled: bool) -> f64 {
    let s4 = Operator {
        am_decay: if am_enabled { 0x80 } else { 0 },
        ..Operator::SINE
    };
    let mut chip = lfo_voice(lfo, ams << 4, s4, 5, 0x400);
    let peaks = window_peaks(&render_left(&mut chip, CYCLE), 64);
    let loudest = peaks.iter().copied().fold(0.0, f64::max);
    let quietest = peaks.iter().copied().fold(f64::MAX, f64::min);
    decibels(loudest / quietest)
}

#[test]
fn ams_gives_the_manuals_tremolo_depths() {
    // 126, 63 and 15 attenuation steps of 3/32 dB: the manual's 11.8, 5.9
    // and 1.4 dB.
    for (ams, expected) in [(1u8, 1.41), (2, 5.91), (3, 11.81)] {
        let depth = am_depth(0x08, ams, true);
        assert!((depth - expected).abs() < 0.15, "AMS {ams}: {depth:.3} dB");
    }
}

#[test]
fn am_needs_both_ams_and_the_operator_am_bit() {
    assert!(am_depth(0x08, 0, true) < 0.01);
    assert!(am_depth(0x08, 3, false) < 0.01);
}

#[test]
fn a_disabled_lfo_holds_am_at_full_depth() {
    // Nemesis's notes: with the LFO off, AM-enabled operators still sit at
    // a fixed deep attenuation.
    assert!(am_depth(0x00, 3, true) < 0.01, "no tremolo");
    let level = |am_enabled: bool| {
        let s4 = Operator {
            am_decay: if am_enabled { 0x80 } else { 0 },
            ..Operator::SINE
        };
        let mut chip = lfo_voice(0x00, 0x30, s4, 5, 0x400);
        window_peaks(&render_left(&mut chip, 64 * 10), 64)[5]
    };
    let drop = decibels(level(false) / level(true));
    assert!((drop - 11.81).abs() < 0.15, "{drop:.3} dB");
}

/// F-number 0x780 at block 5: a 34-sample cycle, so the two PM steps at
/// the triangle's peak hold about 25 cycles to time. The F-number is low
/// enough that the deepest vibrato stays inside 11 bits.
const PM_BLOCK: u8 = 5;
const PM_FNUM: u16 = 0x780;

/// The tone's frequency during PM step `first_step` and the one after it,
/// which share the triangle's peak magnitude.
fn frequency_during(pms: u8, lfo: u8, first_step: usize) -> f64 {
    frequency_at(PM_BLOCK, PM_FNUM, pms, lfo, first_step)
}

fn frequency_at(block: u8, fnum: u16, pms: u8, lfo: u8, first_step: usize) -> f64 {
    let mut chip = lfo_voice(lfo, pms, Operator::SINE, block, fnum);
    let signal = render_left(&mut chip, CYCLE);
    // A PM step lasts 4 LFO counter steps.
    let start = first_step * 4 * STEP + 8;
    let end = (first_step + 2) * 4 * STEP - 8;
    crossing_frequency(&signal[start..end], native_rate())
}

#[test]
fn pms_gives_vibrato_proportional_to_the_fnum() {
    let plain = common::expected_frequency(PM_BLOCK, PM_FNUM, 1);
    // The offset is (fnum >> 4) × depth × 7 / 256 at the peak, rounded
    // toward minus infinity: depths 0, 1, 2, 3, 4, 6, 12, 24 for PMS 0-7.
    for (pms, depth) in [0, 1, 2, 3, 4, 6, 12, 24].into_iter().enumerate() {
        let product = i32::from(PM_FNUM >> 4) * depth * 7;
        let (up, down) = (product >> 8, (-product) >> 8);
        let pms = u8::try_from(pms).expect("PMS");
        let high = frequency_during(pms, 0x08, 7);
        let low = frequency_during(pms, 0x08, 23);
        for (measured, offset) in [(high, up), (low, down)] {
            let expected = plain * f64::from(i32::from(PM_FNUM) + offset) / f64::from(PM_FNUM);
            assert!(
                (measured / expected - 1.0).abs() < 0.0002,
                "PMS {pms} offset {offset}: {measured:.4} Hz vs {expected:.4} Hz"
            );
        }
    }
}

#[test]
fn pms_7_peaks_at_seven_eighths_of_the_manuals_80_cents() {
    let plain = common::expected_frequency(PM_BLOCK, PM_FNUM, 1);
    let cents = 1200.0 * (frequency_during(7, 0x08, 7) / plain).log2();
    assert!((cents - 70.0).abs() < 1.5, "{cents:.2} cents");
}

#[test]
fn vibrato_past_the_top_fnum_wraps_to_a_low_tone() {
    // Nemesis's notes: the vibrato sum is an 11-bit result, so 0x7F0 plus
    // the PMS 7 peak of 83 wraps to F-number 67.
    let measured = frequency_at(7, 0x7F0, 7, 0x08, 7);
    let expected = common::expected_frequency(7, 67, 1);
    assert!(
        (measured / expected - 1.0).abs() < 0.001,
        "{measured:.3} Hz vs {expected:.3} Hz"
    );
}

#[test]
fn a_disabled_lfo_leaves_the_pitch_alone() {
    let plain = common::expected_frequency(PM_BLOCK, PM_FNUM, 1);
    for step in [7, 23] {
        let measured = frequency_during(7, 0x00, step);
        assert!((measured / plain - 1.0).abs() < 0.0002, "{measured:.4} Hz");
    }
}
