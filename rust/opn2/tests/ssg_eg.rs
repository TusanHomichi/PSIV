//! The eight SSG-EG shapes of the manual, heard at the output with AR 31 as
//! the manual requires.

mod common;

use common::{Operator, render_left, voice, window_peaks};

/// Block 5, F-number 0x400: 64 samples a cycle, so each 64-sample window
/// holds one full cycle and its peak is the envelope level.
const BLOCK: u8 = 5;
const FNUM: u16 = 0x400;
const WINDOW: usize = 64;
const WINDOWS: usize = 160;

/// The per-window envelope of S4 under an SSG-EG mode. D1R 21 at key code
/// 22 is rate 44: steps of 4 under SSG-EG, which land exactly on 0x200,
/// one decay pass in 768 samples (12 windows).
fn shape(ssg: u8) -> Vec<f64> {
    let s4 = Operator {
        am_decay: 21,
        sustain_release: 0xFF,
        ssg,
        ..Operator::SINE
    };
    let mut chip = voice(
        7,
        0,
        [Operator::SILENT, Operator::SILENT, Operator::SILENT, s4],
        BLOCK,
        FNUM,
    );
    window_peaks(&render_left(&mut chip, WINDOW * WINDOWS), WINDOW)
}

/// The number of window-to-window rises (or falls) of more than 12 dB.
fn jumps(peaks: &[f64], up: bool) -> usize {
    peaks
        .windows(2)
        .filter(|pair| {
            let (from, to) = (pair[0] + 1.0, pair[1] + 1.0);
            if up { to > 4.0 * from } else { from > 4.0 * to }
        })
        .count()
}

/// The number of times the envelope climbs through half level.
fn climbs(peaks: &[f64]) -> usize {
    peaks
        .windows(2)
        .filter(|pair| pair[0] < 128.0 && pair[1] >= 128.0)
        .count()
}

#[test]
fn mode_08_repeats_the_falling_saw() {
    let peaks = shape(0x08);
    assert!(peaks[0] >= 200.0);
    assert!(jumps(&peaks, true) >= 10, "{peaks:?}");
    assert_eq!(jumps(&peaks, false), 0, "{peaks:?}");
}

#[test]
fn mode_09_falls_once_then_stays_silent() {
    let peaks = shape(0x09);
    assert!(peaks[0] >= 200.0);
    let end = peaks
        .iter()
        .position(|&peak| peak == 0.0)
        .expect("falls silent");
    assert!((8..16).contains(&end), "silent from window {end}");
    assert!(peaks[end..].iter().all(|&peak| peak == 0.0));
}

#[test]
fn mode_0a_alternates_falling_and_rising() {
    let peaks = shape(0x0A);
    assert_eq!(jumps(&peaks, true) + jumps(&peaks, false), 0, "{peaks:?}");
    let saw = climbs(&shape(0x08));
    let triangle = climbs(&peaks);
    assert!(triangle >= 5, "{peaks:?}");
    assert!(
        saw.abs_diff(2 * triangle) <= 1,
        "a triangle period is two saw periods: {saw} vs {triangle}"
    );
}

#[test]
fn mode_0b_falls_once_then_holds_full_level() {
    let peaks = shape(0x0B);
    assert!(peaks[0] >= 200.0);
    let quiet = peaks.iter().position(|&peak| peak < 4.0).expect("falls");
    let held = peaks
        .iter()
        .position(|&peak| peak >= 254.0)
        .expect("returns to full level");
    assert!(quiet < held && held < 16, "{peaks:?}");
    assert!(peaks[held..].iter().all(|&peak| peak >= 254.0), "{peaks:?}");
}

#[test]
fn mode_0c_repeats_the_rising_saw() {
    let peaks = shape(0x0C);
    assert!(peaks[0] < 4.0, "inverted: starts quiet");
    assert!(jumps(&peaks, false) >= 10, "{peaks:?}");
    assert_eq!(jumps(&peaks, true), 0, "{peaks:?}");
}

#[test]
fn mode_0d_rises_once_then_holds_full_level() {
    let peaks = shape(0x0D);
    assert!(peaks[0] < 4.0);
    let top = peaks.iter().position(|&peak| peak >= 254.0).expect("rises");
    assert!(peaks[top..].iter().all(|&peak| peak >= 254.0), "{peaks:?}");
}

#[test]
fn mode_0e_alternates_rising_and_falling() {
    let peaks = shape(0x0E);
    assert!(peaks[0] < 4.0);
    assert_eq!(jumps(&peaks, true) + jumps(&peaks, false), 0, "{peaks:?}");
    assert!(climbs(&peaks) >= 5, "{peaks:?}");
}

#[test]
fn mode_0f_rises_once_then_stays_silent() {
    let peaks = shape(0x0F);
    assert!(peaks[0] < 4.0);
    let top = peaks
        .windows(2)
        .position(|pair| pair[1] < pair[0])
        .expect("the rise ends");
    assert!(peaks[top] > 150.0, "{peaks:?}");
    assert!(
        peaks[top + 2..].iter().all(|&peak| peak == 0.0),
        "{peaks:?}"
    );
}
