//! The envelope generator heard from outside: TL and SL steps, attack,
//! decay, sustain, release and key scaling.

mod common;

use common::{Operator, bin_amplitude, decibels, key, render_left, sine, voice, window_peaks};
use opn2::Opn2;

/// Block 4, F-number 640: 40 whole cycles per 8192 samples, key code 16.
const BLOCK: u8 = 4;
const FNUM: u16 = 640;
const WINDOW: usize = 8192;

fn s4_voice(s4: Operator) -> Opn2 {
    voice(
        7,
        0,
        [Operator::SILENT, Operator::SILENT, Operator::SILENT, s4],
        BLOCK,
        FNUM,
    )
}

/// The tone's level in dB against the full-level sine, after `settle`
/// samples.
fn level(s4: Operator, settle: usize) -> f64 {
    let amplitude = |patch| {
        let mut chip = s4_voice(patch);
        let signal = render_left(&mut chip, settle + WINDOW).split_off(settle);
        bin_amplitude(&signal, 40.0)
    };
    decibels(amplitude(s4) / amplitude(Operator::SINE))
}

/// Samples until the output falls silent for good, out of `limit`.
fn time_to_silence(chip: &mut Opn2, limit: usize) -> usize {
    let signal = render_left(chip, limit);
    let last = signal
        .iter()
        .rposition(|&value| value != 0.0)
        .expect("it sounded");
    assert!(last + 1 < limit, "still sounding after {limit} samples");
    last + 1
}

#[test]
fn each_total_level_step_is_three_quarters_of_a_decibel() {
    for total_level in 0..=40u8 {
        let measured = level(Operator::SINE.with_total_level(total_level), 0);
        let expected = -0.75 * f64::from(total_level);
        // Below -24 dB the tone spans fewer than 16 of the 9-bit output's
        // levels, and quantization blurs the measurement.
        let tolerance = if total_level <= 32 { 0.15 } else { 0.3 };
        assert!(
            (measured - expected).abs() < tolerance,
            "TL {total_level}: {measured:.3} dB"
        );
    }
}

#[test]
fn sustain_level_plateaus_fall_in_3_db_steps() {
    for sustain_level in 1..=8u8 {
        let s4 = Operator {
            am_decay: 24,
            sustain_release: (sustain_level << 4) | 0xF,
            ..Operator::SINE
        };
        let measured = level(s4, 4000);
        let expected = -3.0 * f64::from(sustain_level);
        assert!(
            (measured - expected).abs() < 0.3,
            "SL {sustain_level}: {measured:.3} dB"
        );
    }
}

#[test]
fn decay_rate_zero_holds_the_peak() {
    assert!(level(Operator::SINE, 20_000).abs() < 0.01);
}

#[test]
fn sustain_level_15_decays_to_silence() {
    let s4 = Operator {
        am_decay: 24,
        sustain_release: 0xFF,
        ..Operator::SINE
    };
    let time = time_to_silence(&mut s4_voice(s4), 10_000);
    assert!((1000..4000).contains(&time), "silent after {time} samples");
}

#[test]
fn sustain_rate_carries_on_past_the_plateau() {
    let held = Operator {
        am_decay: 24,
        sustain_release: 0x4F,
        ..Operator::SINE
    };
    let falling = Operator {
        sustain_rate: 20,
        ..held
    };
    assert!((level(held, 20_000) + 12.0).abs() < 0.3);
    time_to_silence(&mut s4_voice(falling), 60_000);
}

#[test]
fn release_fades_to_silence_and_stays_there() {
    let mut chip = sine(BLOCK, FNUM, 1);
    render_left(&mut chip, 1000);
    key(&mut chip, 0, 0);
    // RR 15 is rate 62 or more: 8 steps per update, 128 updates to 0x3FF.
    let time = time_to_silence(&mut chip, 2000);
    assert!(time <= 3 * 128, "silent after {time} samples");
    assert!(
        render_left(&mut chip, 20_000)
            .iter()
            .all(|&value| value == 0.0)
    );
}

/// Samples from key-off to silence for a release rate.
fn release_time(block: u8, fnum: u16, key_scale: u8, release_rate: u8) -> usize {
    let s4 = Operator {
        key_scale_attack: (key_scale << 6) | 0x1F,
        sustain_release: release_rate,
        ..Operator::SINE
    };
    let mut chip = voice(
        7,
        0,
        [Operator::SILENT, Operator::SILENT, Operator::SILENT, s4],
        block,
        fnum,
    );
    render_left(&mut chip, 100);
    key(&mut chip, 0, 0);
    time_to_silence(&mut chip, 400_000)
}

#[test]
fn two_release_rate_steps_quarter_the_release_time() {
    // RR 9 and 11 at key code 30 are rates 41 and 49: four rate steps per
    // doubling, so eight steps make the release four times faster. The
    // 16-sample cycle keeps the last audible peak close to the threshold.
    let slow = release_time(7, 0x400, 0, 9) as f64;
    let fast = release_time(7, 0x400, 0, 11) as f64;
    assert!((slow / fast - 4.0).abs() < 0.15, "{slow} vs {fast}");
}

#[test]
fn key_scaling_shortens_high_notes() {
    let times: Vec<usize> = (0..4)
        .map(|key_scale| release_time(7, 0x7FF, key_scale, 5))
        .collect();
    assert!(times.windows(2).all(|pair| pair[1] < pair[0]), "{times:?}");
    let low = release_time(0, 0x100, 3, 5);
    assert_eq!(
        low,
        release_time(0, 0x100, 0, 5),
        "key code 0 adds nothing at any KS"
    );
}

/// Window peaks of an attack from silence.
fn attack(attack_rate: u8) -> Vec<f64> {
    let s4 = Operator {
        key_scale_attack: attack_rate,
        ..Operator::SINE
    };
    // Block 5, F-number 0x400 is 64 samples a cycle, one per window.
    let mut chip = voice(
        7,
        0,
        [Operator::SILENT, Operator::SILENT, Operator::SILENT, s4],
        5,
        0x400,
    );
    window_peaks(&render_left(&mut chip, 64 * 1000), 64)
}

#[test]
fn attack_rises_to_full_level_and_each_two_rate_steps_halve_it() {
    let instant = attack(31);
    assert!(instant[0] >= 254.0, "AR 31 starts at the peak");
    let mut times = Vec::new();
    for attack_rate in [10, 12] {
        let peaks = attack(attack_rate);
        assert!(
            peaks.windows(2).all(|pair| pair[1] >= pair[0]),
            "AR {attack_rate} only rises"
        );
        let full = peaks
            .iter()
            .position(|&peak| peak >= 254.0)
            .expect("reaches full level");
        times.push(full as f64);
    }
    assert!((times[0] / times[1] - 2.0).abs() < 0.2, "{times:?}");
}

#[test]
fn attack_rate_zero_never_starts() {
    assert!(attack(0).iter().all(|&peak| peak == 0.0));
}
