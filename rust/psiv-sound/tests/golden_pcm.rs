//! Golden PCM digests of rendered retail music and battle SFX (`#136`).
//!
//! Each entry hashes 10 seconds of stereo 44.1 kHz output from [`SoundMachine`]
//! using FNV-1a 64 over little-endian `f32::to_bits` (left then right). Only
//! output hashes live here — no ROM bytes, sequences, or audio samples.
//!
//! Reference digests are generated from a true unoptimized (`-O0`) build via
//! Cargo `--config` overrides (Cargo ignores `CARGO_PROFILE_TEST_PACKAGE_*`
//! environment variables) and verified identically under the workspace's
//! `opt-level = 3` audio overrides.
//!
//! To regenerate digests after an intentional sound-engine change:
//!
//! ```sh
//! cargo test --locked --manifest-path rust/Cargo.toml \
//!   --config 'profile.test.opt-level=0' \
//!   --config 'profile.test.package.psiv-sound.opt-level=0' \
//!   --config 'profile.test.package.opn2.opt-level=0' \
//!   --config 'profile.test.package.sn76489.opt-level=0' \
//!   -p psiv-sound --test golden_pcm print_golden_pcm_digests -- --ignored --nocapture
//! ```

use std::sync::OnceLock;

use kit_audio::verify::{analyze_stereo_pcm, pcm_fnv1a64, verify_block_size_invariance};
use psiv_data::GameData;
use psiv_sound::{Chip, SAMPLE_RATE, SoundBank, SoundMachine, SoundSequence, StereoFrame};

/// Ten seconds of stereo output at the native 44.1 kHz mixer rate.
const SECONDS: usize = 10;
const FRAMES: usize = SAMPLE_RATE as usize * SECONDS;

/// Peak-to-peak amplitude threshold above the discrete YM2612's constant DC
/// ladder offset required to treat rendered PCM as audible.
const AUDIBLE_PEAK_TO_PEAK: f32 = 1e-4;

#[derive(Debug, Clone, Copy)]
struct GoldenTrack {
    id: u8,
    label: &'static str,
    expect_dac: bool,
    digest: u64,
}

/// Pinned `-O0` reference digests: 4 retail music tracks (symbols from
/// `docs/sound/SOUND_DRIVER.md`: `$84` MotabiaTown, `$8C` FieldMotabia,
/// `$8F` MeetThemHeadOn, `$91` DungeonArrange1) plus 2 retail battle SFX
/// (`$D8` enemy attack and `$F5` weapon attack).
const GOLDEN_TRACKS: [GoldenTrack; 6] = [
    GoldenTrack {
        id: 0x84,
        label: "music 0x84 (MotabiaTown, DAC)",
        expect_dac: true,
        digest: 0x72a4_1a26_38ef_8ace,
    },
    GoldenTrack {
        id: 0x8c,
        label: "music 0x8c (FieldMotabia, DAC)",
        expect_dac: true,
        digest: 0xa782_3f50_eeda_3301,
    },
    GoldenTrack {
        id: 0x8f,
        label: "music 0x8f (MeetThemHeadOn, DAC)",
        expect_dac: true,
        digest: 0x3995_d08c_3768_fc96,
    },
    GoldenTrack {
        id: 0x91,
        label: "music 0x91 (DungeonArrange1, pan animation, DAC)",
        expect_dac: true,
        digest: 0x2272_e2c9_0a00_ce1c,
    },
    GoldenTrack {
        id: 0xd8,
        label: "battle sfx 0xd8 (enemy attack)",
        expect_dac: false,
        digest: 0x4a1c_b516_3f8b_5f3d,
    },
    GoldenTrack {
        id: 0xf5,
        label: "battle sfx 0xf5 (weapon attack)",
        expect_dac: false,
        digest: 0x569a_894b_e26d_6f75,
    },
];

fn retail_bank() -> Option<&'static SoundBank> {
    static BANK: OnceLock<Option<SoundBank>> = OnceLock::new();
    BANK.get_or_init(|| {
        let pack = psiv_testkit::runtime_pack("manifest.json")?;
        let data = GameData::load(&pack).expect("retail pack loads");
        Some(SoundBank::try_from(data.sound()).expect("sound records resolve"))
    })
    .as_ref()
}

fn interleaved_pcm(frames: &[StereoFrame]) -> Vec<f32> {
    let mut out = Vec::with_capacity(frames.len() * 2);
    for frame in frames {
        out.push(frame.left);
        out.push(frame.right);
    }
    out
}

fn fnv1a64_pcm(frames: &[StereoFrame]) -> u64 {
    pcm_fnv1a64(&interleaved_pcm(frames))
}

/// Returns `true` only when every sample is finite and either stereo channel
/// varies beyond the discrete YM2612's constant nonzero DC ladder offset.
fn is_audible_pcm(frames: &[StereoFrame]) -> bool {
    analyze_stereo_pcm(&interleaved_pcm(frames))
        .is_ok_and(|metrics| metrics.is_audible(AUDIBLE_PEAK_TO_PEAK))
}

struct RenderedTrack {
    digest: u64,
    audible: bool,
    wrote_dac: bool,
}

fn render_track(bank: &SoundBank, id: u8) -> RenderedTrack {
    let mut machine = SoundMachine::with_register_trace();
    machine.load_bank(bank.clone());
    machine.play(id);
    let frames = machine.render_frames(FRAMES);
    assert!(
        machine.last_error().is_none(),
        "record {id:#04x} failed: {:?}",
        machine.last_error()
    );
    let log = machine.take_register_log();
    let wrote_dac = log
        .iter()
        .any(|write| write.chip == Chip::Ym2612 && write.register == 0x2a);
    RenderedTrack {
        digest: fnv1a64_pcm(&frames),
        audible: is_audible_pcm(&frames),
        wrote_dac,
    }
}

fn check_tracks(bank: &SoundBank, tracks: &[GoldenTrack]) -> Result<(), Vec<String>> {
    let mut failures = Vec::new();
    for track in tracks {
        let rendered = render_track(bank, track.id);
        if !rendered.audible {
            failures.push(format!(
                "{}: rendered output was silent or non-finite",
                track.label
            ));
        }
        if track.expect_dac && !rendered.wrote_dac {
            failures.push(format!(
                "{}: expected YM2612 DAC writes to register 0x2a",
                track.label
            ));
        }
        if rendered.digest != track.digest {
            failures.push(format!(
                "{}: PCM digest mismatch: expected {:#018x}, got {:#018x}",
                track.label, track.digest, rendered.digest
            ));
        }
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(failures)
    }
}

#[test]
fn render_into_is_invariant_across_callback_and_irregular_block_sizes() {
    let mut sequence = SoundSequence::fixture_tone();
    // Pan FM1 hard-left so left and right channels diverge.
    sequence.tracks[0].initial_pan = 0x80;

    let rendered = verify_block_size_invariance(4_096, &[1, 13, 127, 512, 513], || {
        let mut machine = SoundMachine::new();
        machine.load(sequence.clone());
        machine.start();
        let mut scratch = Vec::new();
        move |interleaved_out: &mut [f32]| {
            let frames = interleaved_out.len() / 2;
            scratch.resize(frames, StereoFrame::default());
            machine.render_into(&mut scratch[..frames]);
            for (pair, frame) in interleaved_out
                .as_chunks_mut::<2>()
                .0
                .iter_mut()
                .zip(&scratch[..frames])
            {
                pair[0] = frame.left;
                pair[1] = frame.right;
            }
        }
    })
    .expect("untraced SoundMachine::render_into must be block-size invariant");

    let metrics = analyze_stereo_pcm(&rendered).expect("complete stereo frames");
    assert!(
        metrics.is_audible(AUDIBLE_PEAK_TO_PEAK),
        "fixture tone must render audible output"
    );
}

#[test]
fn idle_chip_and_non_finite_samples_are_not_audible() {
    // Runs without retail assets: an idle YM2612 outputs a constant nonzero DC
    // ladder offset that must never pass as audible signal.
    let mut idle = SoundMachine::new();
    let frames = idle.render_frames(4_410);
    assert!(
        frames.iter().any(|f| f.left != 0.0),
        "expected discrete YM2612 DC ladder offset on idle chip"
    );
    assert!(
        !is_audible_pcm(&frames),
        "constant YM2612 DC offset must not count as audible"
    );
    assert!(!is_audible_pcm(&[
        StereoFrame {
            left: 0.0,
            right: 0.0
        },
        StereoFrame {
            left: f32::NAN,
            right: 0.5
        },
    ]));
    assert!(!is_audible_pcm(&[
        StereoFrame {
            left: 0.0,
            right: 0.0
        },
        StereoFrame {
            left: f32::INFINITY,
            right: 0.5
        },
    ]));
}

#[test]
fn golden_retail_pcm_digests_match_reference() {
    let Some(bank) = retail_bank() else {
        eprintln!("golden_pcm: skipping (local runtime-pack absent)");
        return;
    };
    if let Err(failures) = check_tracks(bank, &GOLDEN_TRACKS) {
        panic!("golden retail PCM mismatch:\n{}", failures.join("\n"));
    }
}

#[test]
fn negative_control_wrong_golden_digest_fails() {
    let Some(bank) = retail_bank() else {
        eprintln!("golden_pcm: skipping negative control (local runtime-pack absent)");
        return;
    };
    let mut broken = GOLDEN_TRACKS[0];
    broken.digest ^= 1;
    let err = check_tracks(bank, &[broken]).expect_err("corrupted golden digest must fail");
    assert_eq!(err.len(), 1);
    assert!(
        err[0].contains("PCM digest mismatch"),
        "unexpected error: {}",
        err[0]
    );
}

#[test]
#[ignore = "prints -O0 reference digests for manual golden table updates"]
fn print_golden_pcm_digests() {
    let bank = retail_bank().expect("local runtime-pack required to print golden digests");
    for track in GOLDEN_TRACKS {
        let rendered = render_track(bank, track.id);
        println!(
            "id={:#04x} audible={} dac={} digest={:#018x} ({})",
            track.id, rendered.audible, rendered.wrote_dac, rendered.digest, track.label
        );
    }
}
