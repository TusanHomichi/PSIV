use std::fs;

use bevy::audio::{Decodable as _, Source as _};
use psiv_sound::SoundSequence;

use super::*;
use crate::audio::tests::{Scratch, wav_bytes};

const CHIP_TEST_FRAMES: usize = 512 * 4 + 157;

fn assert_chip_matches_reference(sequence: SoundSequence) -> Vec<StereoFrame> {
    let mut reference = SoundMachine::new();
    reference.load(sequence.clone());
    reference.start();
    let expected = reference.render_frames(CHIP_TEST_FRAMES);

    let mut machine = SoundMachine::new();
    machine.load(sequence);
    machine.start();
    let (_handle, chip_asset) = Chip::new(machine);
    let mut decoder = chip_asset.decoder();
    assert_eq!(decoder.channels().get(), 2);
    assert_eq!(decoder.sample_rate().get(), 44_100);
    assert_eq!(decoder.sample_rate().get(), SAMPLE_RATE);
    assert_eq!(decoder.total_duration(), None);
    assert_eq!(decoder.current_span_len(), None);

    // Pull odd-sized chunks across 4 StereoStream 512-frame (1024-sample) boundaries.
    let total_samples = CHIP_TEST_FRAMES * 2;
    let mut actual = Vec::with_capacity(total_samples);
    for pull in [1, 1_023, 513, 1_535, total_samples - 3_072] {
        actual.extend(decoder.by_ref().take(pull));
    }
    assert_eq!(actual.len(), total_samples);

    for (pair, frame) in actual.as_chunks::<2>().0.iter().zip(&expected) {
        assert_eq!(pair[0].to_bits(), frame.left.to_bits());
        assert_eq!(pair[1].to_bits(), frame.right.to_bits());
    }
    assert!(
        expected
            .iter()
            .any(|frame| (frame.left.abs() + frame.right.abs()) > 0.001)
    );
    expected
}

#[test]
fn chip_decoder_matches_sound_machine_across_stream_boundaries_and_preserves_stereo() {
    assert_chip_matches_reference(SoundSequence::fixture_tone());

    // Pan FM1 hard-left (0x80) so left != right and swapped/duplicated channels fail.
    let mut left_only = SoundSequence::fixture_tone();
    left_only.tracks[0].initial_pan = 0x80;
    let panned = assert_chip_matches_reference(left_only);
    assert!(
        panned
            .iter()
            .any(|frame| frame.left.to_bits() != frame.right.to_bits())
    );
}

#[test]
fn external_effect_caches_decoded_pcm_with_independent_cursors() {
    let dir = Scratch::new("effect-cache");
    let path = dir.0.join("sfx.wav");
    fs::write(&path, wav_bytes(2, 22_050, &[8192, -8192, 16384, -16384])).unwrap();

    let mut external = External::default();
    let first = external.load(Channel::Effect, &path).expect("load effect");
    assert_eq!(external.cache.len(), 1);

    // Removing the file proves the second load comes from the cache, not disk.
    fs::remove_file(&path).unwrap();
    let second = external
        .load(Channel::Effect, &path)
        .expect("load cached effect");
    assert_eq!(external.cache.len(), 1);
    let (ClipKind::Pcm(first_pcm), ClipKind::Pcm(second_pcm)) = (&first.kind, &second.kind) else {
        panic!("expected cached effect clips");
    };
    assert!(Arc::ptr_eq(&first_pcm.pcm, &second_pcm.pcm));

    let mut dec_a = first_pcm.decoder();
    let mut dec_b = second_pcm.decoder();
    let mut dec_c = first_pcm.decoder();
    for decoder in [&dec_a, &dec_b, &dec_c] {
        assert_eq!(decoder.channels().get(), 2);
        assert_eq!(decoder.sample_rate().get(), 22_050);
        assert_eq!(decoder.current_span_len(), Some(4));
    }

    assert_eq!(dec_a.next(), Some(0.25));
    assert_eq!(dec_b.by_ref().take(2).collect::<Vec<_>>(), [0.25, -0.25]);
    assert_eq!(
        dec_a.by_ref().take(3).collect::<Vec<_>>(),
        [-0.25, 0.5, -0.5]
    );
    assert_eq!(dec_a.next(), None);
    assert_eq!(dec_b.by_ref().take(2).collect::<Vec<_>>(), [0.5, -0.5]);
    assert_eq!(dec_b.next(), None);
    assert_eq!(
        dec_c.by_ref().take(4).collect::<Vec<_>>(),
        [0.25, -0.25, 0.5, -0.5]
    );
    assert_eq!(dec_c.next(), None);
}

#[test]
fn external_effect_cache_caps_at_64_entries_and_evicts_oldest_inserted() {
    assert_eq!(MAX_EFFECT_CACHE, 64);
    let dir = Scratch::new("effect-cache-cap");
    let mut paths = Vec::with_capacity(MAX_EFFECT_CACHE + 1);
    for index in 0..=MAX_EFFECT_CACHE {
        let path = dir.0.join(format!("sfx-{index}.wav"));
        fs::write(&path, wav_bytes(1, 22_050, &[8192, -8192, 16384, -16384])).unwrap();
        paths.push(path);
    }

    let mut external = External::default();
    for path in &paths[..MAX_EFFECT_CACHE] {
        assert!(matches!(
            external.load(Channel::Effect, path),
            Some(Clip {
                kind: ClipKind::Pcm(_),
                ..
            })
        ));
    }
    assert_eq!(external.cache.len(), MAX_EFFECT_CACHE);

    // A cache hit does not refresh the FIFO eviction order.
    assert!(matches!(
        external.load(Channel::Effect, &paths[0]),
        Some(Clip {
            kind: ClipKind::Pcm(_),
            ..
        })
    ));

    // Loading past the cap evicts the oldest inserted path and keeps the cache bounded.
    assert!(matches!(
        external.load(Channel::Effect, &paths[MAX_EFFECT_CACHE]),
        Some(Clip {
            kind: ClipKind::Pcm(_),
            ..
        })
    ));
    assert_eq!(external.cache.len(), MAX_EFFECT_CACHE);
    assert!(external.cache.get(&paths[0]).is_none());
    assert!(external.cache.get(&paths[1]).is_some());
    assert!(external.cache.get(&paths[MAX_EFFECT_CACHE]).is_some());

    // Retained entries still load from cache after their files disappear.
    fs::remove_file(&paths[1]).unwrap();
    assert!(matches!(
        external.load(Channel::Effect, &paths[1]),
        Some(Clip {
            kind: ClipKind::Pcm(_),
            ..
        })
    ));

    // Rewriting the evicted oldest path decodes it again and evicts the next-oldest entry.
    fs::remove_file(&paths[0]).unwrap();
    fs::write(&paths[0], wav_bytes(1, 44_100, &[-8192, 8192])).unwrap();
    assert!(matches!(
        external.load(Channel::Effect, &paths[0]),
        Some(Clip {
            kind: ClipKind::Pcm(_),
            ..
        })
    ));
    assert_eq!(external.cache.len(), MAX_EFFECT_CACHE);
    assert!(external.cache.get(&paths[0]).is_some());
    assert!(external.cache.get(&paths[1]).is_none());
}

#[test]
fn external_music_loops_pinned_open_file_after_pathname_replacement() {
    let dir = Scratch::new("music-loop");
    let path = dir.0.join("bgm.wav");
    fs::write(&path, wav_bytes(2, 22_050, &[8192, -8192, 16384, -16384])).unwrap();

    let mut external = External::default();
    let clip = external.load(Channel::Music, &path).expect("load music");
    assert!(external.cache.is_empty());

    #[cfg(unix)]
    let replaced = {
        let staging = dir.0.join("bgm-replaced.wav");
        fs::write(
            &staging,
            wav_bytes(2, 22_050, &[-16384, 16384, -8192, 8192]),
        )
        .unwrap();
        fs::rename(&staging, &path).unwrap();
        [-0.5_f32, 0.5, -0.25, 0.25]
    };

    let ClipKind::Music(music_asset) = clip.kind else {
        panic!("expected music clip");
    };
    let mut decoder = music_asset.decoder();
    assert_eq!(decoder.channels().get(), 2);
    assert_eq!(decoder.sample_rate().get(), 22_050);
    assert_eq!(decoder.total_duration(), None);
    let original = [0.25_f32, -0.25, 0.5, -0.5];
    assert_eq!(
        decoder.by_ref().take(12).collect::<Vec<_>>(),
        original.repeat(3)
    );

    #[cfg(unix)]
    {
        let next_clip = external
            .load(Channel::Music, &path)
            .expect("load replaced music");
        let ClipKind::Music(next_asset) = next_clip.kind else {
            panic!("expected replaced music clip");
        };
        let mut next_decoder = next_asset.decoder();
        assert_eq!(
            next_decoder.by_ref().take(8).collect::<Vec<_>>(),
            replaced.repeat(2)
        );
    }
}

#[test]
fn external_load_rejects_missing_empty_and_invalid_inputs() {
    let dir = Scratch::new("invalid");
    let path = dir.0.join("bad.wav");
    let mut external = External::default();

    for channel in [Channel::Music, Channel::Effect] {
        assert!(external.load(channel, &path).is_none());
    }

    let mut zero_rate_wav = wav_bytes(1, 22_050, &[8192, -8192]);
    // Corrupt sample rate (24..28) and byte rate (28..32) fields to zero.
    zero_rate_wav[24..32].fill(0);
    let cases = [
        Vec::new(),
        b"not a wav".to_vec(),
        wav_bytes(1, 22_050, &[]),
        zero_rate_wav,
    ];
    for bytes in cases {
        fs::write(&path, &bytes).unwrap();
        for channel in [Channel::Music, Channel::Effect] {
            assert!(external.load(channel, &path).is_none());
        }
    }
    assert!(external.cache.is_empty());
}

#[test]
fn chip_outbox_preserves_reload_cue_and_stop_all_order_under_saturation_and_retires_off_callback() {
    use std::num::NonZeroUsize;

    let rate = NonZeroU32::new(SAMPLE_RATE).unwrap();
    let config = LiveStreamConfig::new(rate)
        .with_queue_capacity(NonZeroUsize::new(1).unwrap())
        .with_max_commands_per_block(NonZeroUsize::new(1).unwrap());
    let (mut chip, asset) = Chip::with_config(SoundMachine::new(), config);
    let mut decoder = asset.decoder();

    // Saturate the 1-slot ring with an initial command, then queue a
    // pre-configured machine replacement followed by StopAll.
    chip.play(0x81);
    let mut replacement = SoundMachine::new();
    replacement.load(SoundSequence::fixture_tone());
    replacement.start();
    chip.replace_machine(replacement);
    chip.stop_all();
    assert_eq!(chip.outbox.len(), 2);

    // Block 1 drains the initial Play(0x81) from the ring; flushing advances
    // ReplaceMachine into the ring while StopAll remains queued behind it.
    let _ = decoder.by_ref().take(512 * 2).collect::<Vec<_>>();
    chip.flush();
    assert_eq!(chip.outbox.len(), 1);

    // Block 2 swaps in the pre-configured machine (audible fixture tone) and
    // returns the previous machine over retire_rx for main-thread teardown.
    let active_block: Vec<f32> = decoder.by_ref().take(512 * 2).collect();
    assert!(
        kit_audio::verify::analyze_stereo_pcm(&active_block)
            .unwrap()
            .is_audible(1e-4),
        "replaced machine must render its pre-loaded tone"
    );
    assert!(
        chip.retire_rx.lock().unwrap().try_recv().is_ok(),
        "previous machine must be returned for off-callback reclamation"
    );

    // Flushing delivers StopAll strictly after ReplaceMachine; after the
    // release transition block settles, output stays flat on the idle level.
    chip.flush();
    assert!(chip.outbox.is_empty());
    let _transition_block: Vec<f32> = decoder.by_ref().take(512 * 2).collect();
    let settled_block: Vec<f32> = decoder.by_ref().take(512 * 2).collect();
    assert!(
        !kit_audio::verify::analyze_stereo_pcm(&settled_block)
            .unwrap()
            .is_audible(1e-4),
        "StopAll queued under saturation must silence the chip"
    );
}
