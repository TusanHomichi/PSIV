//! Regression tests for frame timing: `DoTempo`, `TickMultiplier`, and a
//! suppressed music track running on while an effect holds its channel
//! (`ps4.sound_driver.asm`).

use crate::{
    Chip, DacSample, FmVoice, RegisterWrite, SAMPLE_RATE, SoundBank, SoundMachine, SoundSequence,
    SoundTrack,
};

fn sequence(id: u8, tempo: u8, tracks: Vec<SoundTrack>) -> SoundSequence {
    SoundSequence::new(id, tempo, vec![FmVoice::fixture()], Vec::new(), tracks)
}

/// Plays `$81` from `bank`, queues each `(tick, id)` before that tick, and
/// returns the trace after `ticks` ticks.
fn run(bank: SoundBank, queued: &[(u64, u8)], ticks: u64) -> Vec<RegisterWrite> {
    let mut machine = SoundMachine::with_register_trace();
    machine.load_bank(bank);
    machine.play(0x81);
    for tick in 0..ticks {
        for &(_, id) in queued.iter().filter(|(at, _)| *at == tick) {
            machine.play(id);
        }
        let _ = machine.tick();
    }
    assert!(machine.last_error().is_none(), "{:?}", machine.last_error());
    machine.take_register_log()
}

fn key_ons(log: &[RegisterWrite], code: u8) -> Vec<u64> {
    log.iter()
        .filter(|write| write.chip == Chip::Ym2612 && write.register == 0x28)
        .filter(|write| write.value == 0xf0 | code)
        .map(|write| write.tick)
        .collect()
}

fn notes(length: u8, count: usize) -> Vec<u8> {
    let mut bytes = vec![0xef, 0x00];
    for _ in 0..count {
        bytes.extend([0x81, length]);
    }
    bytes.push(0xf2);
    bytes
}

/// Tempo 4 delays every music track a frame every fourth frame, so 6-frame
/// notes average 8. The tempo used to multiply every length, which made these
/// notes 24 frames long and most songs several times too slow.
#[test]
fn tempo_delays_music_one_frame_in_every_tempo_frames() {
    let song = sequence(0x81, 4, vec![SoundTrack::fm(0, notes(6, 3)).voice(0)]);
    let log = run(SoundBank::new(vec![song], Vec::new()), &[], 20);
    // PlayMusic loads the count on tick 0, after that frame's DoTempo, so
    // the delays fall on ticks 4, 8 and 12: one in the first note, two in
    // the second.
    assert_eq!(key_ons(&log, 0), vec![0, 7, 15]);
}

/// Tempo 0 never slows the music.
#[test]
fn tempo_zero_plays_at_full_speed() {
    let song = sequence(0x81, 0, vec![SoundTrack::fm(0, notes(6, 3)).voice(0)]);
    let log = run(SoundBank::new(vec![song], Vec::new()), &[], 20);
    assert_eq!(key_ons(&log, 0), vec![0, 6, 12]);
}

/// `cfEA_SetTempo` sets the tempo and restarts its count.
#[test]
fn ea_sets_the_tempo() {
    let mut bytes = vec![0xea, 0x02];
    bytes.extend(notes(4, 3));
    let song = sequence(0x81, 0, vec![SoundTrack::fm(0, bytes).voice(0)]);
    let log = run(SoundBank::new(vec![song], Vec::new()), &[], 20);
    // Half speed from tick 2 on: delays on every even tick.
    assert_eq!(key_ons(&log, 0), vec![0, 7, 15]);
}

/// `DoTempo` walks only the music tracks: an effect keeps its own lengths
/// under a slow song.
#[test]
fn effects_are_not_slowed_by_the_music_tempo() {
    let song = sequence(0x81, 2, vec![SoundTrack::fm(0, notes(40, 1)).voice(0)]);
    let effect = sequence(0xb5, 0, vec![SoundTrack::fm(4, notes(3, 3)).voice(0)]);
    let log = run(
        SoundBank::new(vec![song, effect], Vec::new()),
        &[(1, 0xb5)],
        12,
    );
    // FM5's key code is 5.
    assert_eq!(key_ons(&log, 5), vec![1, 4, 7]);
}

/// While an effect holds FM5, the music track there keeps reading in time
/// with its writes dropped (bit 2 of `(a5)`), so its next note after the
/// effect lands where it would have without the effect. The track used to
/// stop while suppressed and come back late.
#[test]
fn a_suppressed_music_track_keeps_its_place() {
    let song = sequence(0x81, 0, vec![SoundTrack::fm(4, notes(4, 4)).voice(0)]);
    let effect = sequence(0xb5, 0, vec![SoundTrack::fm(4, notes(6, 1)).voice(0)]);
    let log = run(
        SoundBank::new(vec![song, effect], Vec::new()),
        &[(1, 0xb5)],
        16,
    );
    // Music at 0, the effect at 1; the music's notes at 4 are muted, the
    // effect ends at 7, and the music's notes at 8 and 12 sound on time.
    assert_eq!(key_ons(&log, 5), vec![0, 1, 8, 12]);
}

/// `TickMultiplier` multiplies with byte adds: `$41` times 4 is `$104`,
/// which leaves a length of 4 frames.
#[test]
fn a_length_is_a_byte_product() {
    let mut track = SoundTrack::fm(0, notes(0x41, 2)).voice(0);
    track.tick_multiplier = 4;
    let song = sequence(0x81, 0, vec![track]);
    let log = run(SoundBank::new(vec![song], Vec::new()), &[], 8);
    assert_eq!(key_ons(&log, 0), vec![0, 4]);
}

/// A suppressed track's writes are dropped, FM and PSG alike: from the tick
/// after the effect's note to its end nothing reaches either chip, though
/// the music reads a note at tick 4; the music sounds again at tick 8.
#[test]
fn a_suppressed_music_track_writes_nothing() {
    for (song, effect) in [
        (
            SoundTrack::fm(4, notes(4, 4)).voice(0),
            SoundTrack::fm(4, notes(6, 1)).voice(0),
        ),
        (
            SoundTrack::psg(2, notes(4, 4)),
            SoundTrack::psg(2, notes(6, 1)),
        ),
    ] {
        let kind = song.kind;
        let bank = SoundBank::new(
            vec![
                sequence(0x81, 0, vec![song]),
                sequence(0xb5, 0, vec![effect]),
            ],
            Vec::new(),
        );
        let log = run(bank, &[(1, 0xb5)], 10);
        let during: Vec<_> = log
            .iter()
            .filter(|write| (2..=6).contains(&write.tick))
            .collect();
        assert!(during.is_empty(), "{kind:?}: {during:?}");
        assert!(log.iter().any(|write| write.tick == 8), "{kind:?}");
    }
}

/// While an FM6 SFX owns channel 5, a suppressed DAC music track keeps its
/// place without touching YM `$2A`/`$2B` or overwriting the active SFX.
#[test]
fn a_suppressed_dac_track_keeps_its_place_and_writes_nothing() {
    let song = sequence(
        0x81,
        0,
        vec![
            SoundTrack::fm(
                5,
                vec![
                    0xe3, 0x01, 0xee, 0x01, 0x81, 0x04, 0xee, 0x02, 0x85, 0x04, 0x04, 0xf2,
                ],
            )
            .dac(),
        ],
    );
    let effect = sequence(0xb5, 0, vec![SoundTrack::fm(5, notes(6, 1)).voice(0)]);
    let bank = SoundBank::new(
        vec![song, effect],
        vec![
            DacSample {
                id: 0x81,
                bytes: vec![0xc0; 256],
            },
            DacSample {
                id: 0x82,
                bytes: vec![0xd0; 256],
            },
        ],
    );
    let mut machine = SoundMachine::with_register_trace();
    machine.load_bank(bank);
    machine.play(0x81);
    for tick in 0..10_u64 {
        if tick == 1 {
            machine.play(0xb5);
        }
        let _ = machine.render_frames((SAMPLE_RATE / crate::DRIVER_TICK_HZ) as usize);
    }
    assert!(machine.last_error().is_none(), "{:?}", machine.last_error());
    let log = machine.take_register_log();
    assert!(
        log.iter()
            .any(|write| write.tick == 1 && write.register == 0x2a && write.value == 0xc0),
        "{log:?}"
    );
    let leaked: Vec<_> = log
        .iter()
        .filter(|write| {
            (2..=8).contains(&write.tick)
                && write.chip == Chip::Ym2612
                && (write.register == 0x2a || write.register == 0x2b)
        })
        .collect();
    assert!(
        leaked.is_empty(),
        "suppressed DAC leaked writes: {leaked:?}"
    );
    assert!(
        log.iter()
            .any(|write| write.tick == 9 && write.register == 0x2a && write.value == 0xd0),
        "{log:?}"
    );
}
