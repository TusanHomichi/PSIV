//! The PSG path's PCM, pinned from a synthetic sequence: no ROM data.
//!
//! `SoundMachine` drives the standalone `sn76489` PSG in Sega VDP mode
//! through the PSIV driver, resamples it with 16-tap BLEP to 44.1 kHz and
//! applies the calibrated PSG gain. Mixing `fm: 0` isolates the PSG path from
//! the discrete YM DAC bias so a change to the PSG chip model, the resampler,
//! the gain or the clamp has to update this test on purpose.

use psiv_sound::{AudioMix, PsgEnvelope, SoundMachine, SoundSequence, SoundTrack, StereoFrame};

/// One second at 44.1 kHz: tone envelope, noise percussion, and release tail.
const FRAMES: usize = 44_100;

fn psg_sequence() -> SoundSequence {
    SoundSequence::new(
        0x84,
        0,
        Vec::new(),
        vec![PsgEnvelope::from_bytes(vec![0, 1, 2, 4, 8, 0x81])],
        vec![
            SoundTrack::psg(0, vec![0x8e, 0x18, 0x93, 0x18, 0xf2]).envelope(0),
            SoundTrack::psg(2, vec![0xf3, 0xe4, 0x9a, 0x0c, 0x80, 0x24, 0xf2]),
        ],
    )
}

fn render(sequence: SoundSequence) -> Vec<StereoFrame> {
    let mut machine = SoundMachine::new();
    machine.set_mix(AudioMix {
        fm: 0.0,
        ..AudioMix::UNITY
    });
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
fn tone_and_noise_tracks_render_the_pinned_psg_pcm() {
    let frames = render(psg_sequence());
    let (low, high) = extremes(&frames);
    assert!(
        low < -0.1 && high > 0.1,
        "expected audible PSG swing: {low}..{high}"
    );
    assert_eq!(checksum(&frames), 0xa96f_6bde_c3db_0a31);
}

#[test]
fn a_stopped_psg_settles_to_exact_silence() {
    let frames = render(psg_sequence());
    let tail = &frames[FRAMES - 4_410..];
    assert_eq!(
        tail.iter().find(|frame| **frame != StereoFrame::default()),
        None
    );
}
