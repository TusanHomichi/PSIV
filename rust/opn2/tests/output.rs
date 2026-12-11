//! The output stage: panning, the channel 6 DAC, the two DAC ladders, the
//! status flags, the bus ports and reset.

mod common;

use common::{
    Operator, bin_amplitude, chip, key, render, render_left, rms, set_operator, set_pitch, sine,
    voice_on,
};
use opn2::{ChipVariant, Opn2};

fn pan(value: u8) -> Vec<[i32; 2]> {
    let mut chip = sine(4, 640, 1);
    chip.write_register(0, 0xB4, value);
    render(&mut chip, 2000)
}

#[test]
fn pan_bits_route_each_side() {
    let peak =
        |samples: &[[i32; 2]], side: usize| samples.iter().map(|frame| frame[side].abs()).max();
    let left = pan(0x80);
    assert_eq!((peak(&left, 0), peak(&left, 1)), (Some(256), Some(0)));
    let right = pan(0x40);
    assert_eq!((peak(&right, 0), peak(&right, 1)), (Some(0), Some(256)));
    let both = pan(0xC0);
    assert!(both.iter().all(|frame| frame[0] == frame[1]));
    assert_eq!(peak(&both, 0), Some(256));
    assert!(pan(0x00).iter().all(|frame| *frame == [0, 0]));
}

#[test]
fn reset_leaves_every_channel_panned_to_both_sides() {
    // `sine` never writes `$B4`.
    let samples = render(&mut sine(4, 640, 1), 2000);
    assert!(samples.iter().all(|frame| frame[0] == frame[1]));
    assert!(samples.iter().any(|frame| frame[0] != 0));
}

#[test]
fn the_dac_replaces_channel_6_with_8_bit_pcm() {
    let mut chip = chip();
    chip.write_register(0, 0x2B, 0x80);
    for (value, level) in [(0xFF, 254), (0x80, 0), (0x7F, -2), (0x00, -256)] {
        chip.write_register(0, 0x2A, value);
        assert_eq!(
            chip.clock_native_sample(),
            [level, level],
            "DAC {value:#04x}"
        );
    }
    chip.write_register(1, 0xB6, 0x80);
    chip.write_register(0, 0x2A, 0xFF);
    assert_eq!(chip.clock_native_sample(), [254, 0], "`$B6` pans the DAC");
    chip.write_register(0, 0x2B, 0x00);
    assert_eq!(
        chip.clock_native_sample(),
        [0, 0],
        "disabled: channel 6 is FM again"
    );
}

#[test]
fn the_dac_silences_channel_6_fm() {
    let mut chip = chip();
    set_operator(&mut chip, 5, 3, Operator::SINE);
    chip.write_register(1, 0xB2, 0x07);
    set_pitch(&mut chip, 5, 4, 640);
    key(&mut chip, 5, 0xF);
    assert!(
        render_left(&mut chip, 500)
            .iter()
            .any(|&value| value.abs() > 200.0)
    );
    chip.write_register(0, 0x2A, 0x90);
    chip.write_register(0, 0x2B, 0x80);
    assert!(
        render_left(&mut chip, 500)
            .iter()
            .all(|&value| value == 32.0)
    );
}

/// A sine on S4 at a total level, on one variant.
fn tone(variant: ChipVariant, total_level: u8) -> Vec<f64> {
    let silent = Operator::SILENT;
    let s4 = Operator::SINE.with_total_level(total_level);
    render_left(
        &mut voice_on(variant, 7, 0, [silent, silent, silent, s4], 4, 640),
        8192,
    )
}

#[test]
fn the_ladders_differ_when_quiet_and_agree_at_full_scale() {
    let quiet_cmos = rms(&tone(ChipVariant::Ym3438Cmos, 0x50));
    let quiet_discrete = rms(&tone(ChipVariant::Ym2612Discrete, 0x50));
    assert!(
        quiet_discrete > 1.5 * quiet_cmos,
        "{quiet_discrete:.3} vs {quiet_cmos:.3}"
    );

    let loud_cmos = tone(ChipVariant::Ym3438Cmos, 0);
    let loud_discrete = tone(ChipVariant::Ym2612Discrete, 0);
    let ratio = bin_amplitude(&loud_discrete, 40.0) / bin_amplitude(&loud_cmos, 40.0);
    assert!((ratio - 1.0).abs() < 0.01, "{ratio:.4}");
    let extremes = |signal: &[f64]| {
        let max = signal.iter().copied().fold(f64::MIN, f64::max);
        let min = signal.iter().copied().fold(f64::MAX, f64::min);
        (max, min)
    };
    // The discrete ladder's five silent channels add their +1 offset too.
    assert_eq!(extremes(&loud_cmos), (255.0, -256.0));
    assert_eq!(extremes(&loud_discrete), (256.0 + 5.0, -256.0 + 5.0));
}

#[test]
fn timers_raise_status_flags() {
    let mut chip = chip();
    chip.write_register(0, 0x24, 0xFF);
    chip.write_register(0, 0x25, 0x00);
    chip.write_register(0, 0x26, 0xFF);
    chip.write_register(0, 0x27, 0x0F);
    let mut a = None;
    let mut b = None;
    for sample in 1..=100 {
        chip.clock_native_sample();
        let status = chip.read_status();
        if status & 1 != 0 && a.is_none() {
            a = Some(sample);
        }
        if status & 2 != 0 && b.is_none() {
            b = Some(sample);
        }
    }
    // NA 0x3FC counts 4 samples; NB 0xFF counts one 16-sample tick.
    assert_eq!((a, b), (Some(4), Some(16)));
    chip.write_register(0, 0x27, 0x3F);
    assert_eq!(chip.read_status() & 3, 0, "reset bits clear both flags");
}

#[test]
fn port_writes_match_register_writes() {
    let mut direct = sine(5, 0x3A1, 3);
    let mut ported = Opn2::new(ChipVariant::Ym3438Cmos);
    let writes: [(u8, u8, u8); 11] = [
        (0, 0xB0, 0x07),
        (0, 0x3C, 0x03),
        (0, 0x5C, 0x1F),
        (0, 0x8C, 0x0F),
        (0, 0x40, 0x7F),
        (0, 0x44, 0x7F),
        (0, 0x48, 0x7F),
        (0, 0xA4, (5 << 3) | 0x03),
        (0, 0xA0, 0xA1),
        (0, 0x28, 0xF0),
        (1, 0xB4, 0x00),
    ];
    for (bank, register, value) in writes {
        ported.write_port(bank * 2, register);
        ported.write_port(bank * 2 + 1, value);
    }
    direct.write_register(1, 0xB4, 0x00);
    assert_eq!(render(&mut direct, 3000), render(&mut ported, 3000));
}

/// A busy patch on several channels with LFO, SSG-EG and the DAC.
fn play_patch(chip: &mut Opn2) -> Vec<[i32; 2]> {
    chip.write_register(0, 0x22, 0x0B);
    for channel in 0..5 {
        common::set_algorithm(chip, channel, u8::try_from(channel).expect("small"), 5);
        for operator in 0..4 {
            let patch = Operator {
                detune_multiple: 0x31 + u8::try_from(operator).expect("small"),
                total_level: 0x10,
                key_scale_attack: 0x5A,
                am_decay: 0x88,
                sustain_rate: 0x05,
                sustain_release: 0x37,
                ssg: if operator == 1 { 0x0A } else { 0 },
            };
            set_operator(chip, channel, operator, patch);
        }
        common::write_channel_register(chip, channel, 0xB4, 0xF7);
        set_pitch(
            chip,
            channel,
            3,
            500 + 37 * u16::try_from(channel).expect("small"),
        );
        key(chip, channel, 0xF);
    }
    chip.write_register(0, 0x2B, 0x80);
    let mut samples = Vec::new();
    for value in 0..2000u32 {
        chip.write_register(0, 0x2A, u8::try_from(value & 0xFF).expect("byte"));
        samples.extend(render(chip, 3));
    }
    samples
}

#[test]
fn reset_returns_to_the_power_on_state() {
    let mut fresh = Opn2::new(ChipVariant::Ym2612Discrete);
    let first = play_patch(&mut fresh);
    let mut reused = fresh.clone();
    reused.reset();
    assert_eq!(play_patch(&mut reused), first);
    reused.reset();
    assert!(
        render(&mut reused, 1000)
            .iter()
            .all(|frame| *frame == [6, 6]),
        "silent after reset"
    );
    assert_eq!(reused.read_status(), 0);
}

#[test]
fn sixteen_bit_output_is_native_times_16() {
    let mut native = Opn2::new(ChipVariant::Ym2612Discrete);
    play_patch(&mut native);
    let mut wide = native.clone();
    for _ in 0..1000 {
        let frame = native.clock_native_sample();
        assert_eq!(
            wide.clock_sample_i16().map(i32::from),
            frame.map(|side| side * 16)
        );
    }
}
