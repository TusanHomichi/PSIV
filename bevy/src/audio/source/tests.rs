use std::fs;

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
    let chip = Chip::new(machine);
    let mut decoder = chip.decoder();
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
    let (Clip::Effect(first_pcm), Clip::Effect(second_pcm)) = (&first, &second) else {
        panic!("expected cached effect clips");
    };
    assert!(Arc::ptr_eq(first_pcm, second_pcm));

    let mut dec_a = first.decoder();
    let mut dec_b = second.decoder();
    let mut dec_c = first.decoder();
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
            Some(Clip::Effect(_))
        ));
    }
    assert_eq!(external.cache.len(), MAX_EFFECT_CACHE);

    // A cache hit does not refresh the FIFO eviction order.
    assert!(matches!(
        external.load(Channel::Effect, &paths[0]),
        Some(Clip::Effect(_))
    ));

    // Loading past the cap evicts the oldest inserted path and keeps the cache bounded.
    assert!(matches!(
        external.load(Channel::Effect, &paths[MAX_EFFECT_CACHE]),
        Some(Clip::Effect(_))
    ));
    assert_eq!(external.cache.len(), MAX_EFFECT_CACHE);
    assert!(external.cache.get(&paths[0]).is_none());
    assert!(external.cache.get(&paths[1]).is_some());
    assert!(external.cache.get(&paths[MAX_EFFECT_CACHE]).is_some());

    // Retained entries still load from cache after their files disappear.
    fs::remove_file(&paths[1]).unwrap();
    assert!(matches!(
        external.load(Channel::Effect, &paths[1]),
        Some(Clip::Effect(_))
    ));

    // Rewriting the evicted oldest path decodes it again and evicts the next-oldest entry.
    fs::remove_file(&paths[0]).unwrap();
    fs::write(&paths[0], wav_bytes(1, 44_100, &[-8192, 8192])).unwrap();
    assert!(matches!(
        external.load(Channel::Effect, &paths[0]),
        Some(Clip::Effect(_))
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

    let mut decoder = clip.decoder();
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
        let mut next_decoder = next_clip.decoder();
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

    let cases = [
        Vec::new(),
        b"not a wav".to_vec(),
        wav_bytes(1, 22_050, &[]),
        wav_bytes(1, 0, &[8192, -8192]),
    ];
    for bytes in cases {
        fs::write(&path, &bytes).unwrap();
        for channel in [Channel::Music, Channel::Effect] {
            assert!(external.load(channel, &path).is_none());
        }
    }
    assert!(external.cache.is_empty());
}
