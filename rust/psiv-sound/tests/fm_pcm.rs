//! The FM path's PCM, pinned from synthetic sequences: no ROM data.
//!
//! `SoundMachine` drives the workspace's clean-room `opn2` YM2612 through
//! the PSIV driver, resamples it to 44.1 kHz and applies the calibrated FM
//! gain. These tests pin that output bit for bit, so a change to the chip
//! model, the resampler, the gain or the clamp has to update them on
//! purpose.

use psiv_sound::{FmVoice, SoundMachine, SoundSequence, SoundTrack, StereoFrame};

/// One second at 44.1 kHz: both notes, their key-offs and their releases.
const FRAMES: usize = 44_100;

/// A native output level (the six channels' DAC levels summed, ±2048 full
/// scale) as `SoundMachine` outputs it: times the 33/16 FM gain.
fn level(native: i16) -> f32 {
    f32::from(native) / 2048.0 * 33.0 / 16.0
}

/// A silent chip: six channels on the discrete DAC ladder's +4 step.
const SILENT_NATIVE: i16 = 24;

/// Two-operator-pair voice (algorithm 4, feedback 5) with distinct
/// multipliers, rates and levels on every operator.
const PAIRS_VOICE: [u8; 25] = [
    0x2c, // algorithm 4, feedback 5
    0x02, 0x01, 0x04, 0x01, // DT/MUL
    0x1f, 0x1a, 0x1f, 0x14, // RS/AR
    0x05, 0x08, 0x03, 0x0a, // AM/D1R
    0x02, 0x01, 0x02, 0x01, // D2R
    0x27, 0x3a, 0x17, 0x2c, // SL/RR
    0x22, 0x0c, 0x28, 0x10, // TL
];

/// Every operator a carrier at full level (algorithm 7, TL 0).
const LOUDEST_VOICE: [u8; 25] = [
    0x07, // algorithm 7
    0x01, 0x01, 0x01, 0x01, // DT/MUL
    0x1f, 0x1f, 0x1f, 0x1f, // RS/AR
    0x00, 0x00, 0x00, 0x00, // AM/D1R
    0x00, 0x00, 0x00, 0x00, // D2R
    0x0f, 0x0f, 0x0f, 0x0f, // SL/RR
    0x00, 0x00, 0x00, 0x00, // TL
];

/// FM 1 plays the four-carrier fixture voice centred; FM 2 plays the
/// operator-pair voice on the left side only, a fifth above, and stops first.
fn two_voices() -> SoundSequence {
    SoundSequence::new(
        0x84,
        0,
        vec![
            FmVoice::fixture(),
            FmVoice::from_bytes(&PAIRS_VOICE).expect("a 25-byte voice"),
        ],
        Vec::new(),
        vec![
            SoundTrack::fm(0, vec![0xef, 0x00, 0x8c, 0x20, 0x80, 0x10, 0xf2]),
            SoundTrack::fm(
                1,
                vec![0xef, 0x01, 0xe0, 0x80, 0x93, 0x18, 0x80, 0x10, 0xf2],
            ),
        ],
    )
}

fn render(sequence: SoundSequence) -> Vec<StereoFrame> {
    let mut machine = SoundMachine::new();
    machine.load(sequence);
    machine.start();
    let frames = machine.render_frames(FRAMES);
    assert_eq!(machine.last_error(), None);
    frames
}

/// FNV-1a over every sample's bits, left then right.
fn checksum(frames: &[StereoFrame]) -> u64 {
    frames
        .iter()
        .flat_map(|frame| [frame.left, frame.right])
        .flat_map(|sample| sample.to_bits().to_le_bytes())
        .fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
        })
}

fn extremes(frames: &[StereoFrame]) -> (f32, f32) {
    frames
        .iter()
        .flat_map(|frame| [frame.left, frame.right])
        .fold((f32::MAX, f32::MIN), |(low, high), sample| {
            (low.min(sample), high.max(sample))
        })
}

#[test]
fn two_fm_voices_render_the_pinned_pcm() {
    let frames = render(two_voices());
    assert_eq!(checksum(&frames), 0x6ca3_706e_c8ba_8157);
    // The loudest samples land on native levels exactly, so they pin the
    // gain: -386 and +414 out of 2048.
    assert_eq!(extremes(&frames), (level(-386), level(414)));
}

#[test]
fn a_released_chip_rests_on_the_calibrated_silent_level() {
    let frames = render(two_voices());
    let silent = StereoFrame {
        left: level(SILENT_NATIVE),
        right: level(SILENT_NATIVE),
    };
    let tail = &frames[FRAMES - 4_410..];
    assert_eq!(tail.iter().find(|frame| **frame != silent), None);
}

#[test]
fn six_full_level_channels_clamp_to_16_bit_full_scale() {
    let tracks = (0..6)
        .map(|channel| SoundTrack::fm(channel, vec![0xef, 0x00, 0x8c + channel, 0x20, 0xf2]))
        .collect();
    let voices = vec![FmVoice::from_bytes(&LOUDEST_VOICE).expect("a 25-byte voice")];
    let frames = render(SoundSequence::new(0x84, 0, voices, Vec::new(), tracks));
    assert_eq!(extremes(&frames), (-1.0, 32_767.0 / 32_768.0));
}
