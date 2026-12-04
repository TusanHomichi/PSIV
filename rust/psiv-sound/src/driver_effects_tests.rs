//! Regression tests for the sound commands and effect slots: `PlayMusic`,
//! `PlaySFX`, `PlaySpecialSFX`, `StopSFX`, `StopSpcSFX`, `FadeOut`,
//! `DoFadeOut`, `StopAllSound` and `cfF2_TrkEnd`'s hand-back
//! (`ps4.sound_driver.asm:602-1144`, `:1783-1856`).

use crate::{
    Chip, DRIVER_TICK_HZ, DacSample, FmVoice, RegisterWrite, SAMPLE_RATE, SequenceError, SoundBank,
    SoundMachine, SoundSequence, SoundTrack,
};

/// FM4's `$28` key code.
const FM4: u8 = 4;

fn sequence(id: u8, tracks: Vec<SoundTrack>) -> SoundSequence {
    SoundSequence::new(id, 0, vec![FmVoice::fixture()], Vec::new(), tracks)
}

/// Voice 0, then `count` notes `$81` of `length` frames, then `F2`.
fn notes(length: u8, count: usize) -> Vec<u8> {
    let mut bytes = vec![0xef, 0x00];
    for _ in 0..count {
        bytes.extend([0x81, length]);
    }
    bytes.push(0xf2);
    bytes
}

/// `count` PSG notes `$81` of `length` frames, then `F2`.
fn psg_notes(length: u8, count: usize) -> Vec<u8> {
    let mut bytes = Vec::new();
    for _ in 0..count {
        bytes.extend([0x81, length]);
    }
    bytes.push(0xf2);
    bytes
}

/// Requests each `(tick, id)` before that tick and returns the trace after
/// `ticks` ticks. The driver keeps one request (`$9(a6)`), so each tick takes
/// at most one; a music start restarts the trace's tick count.
fn run(sequences: Vec<SoundSequence>, queued: &[(u64, u8)], ticks: u64) -> Vec<RegisterWrite> {
    let mut machine = SoundMachine::with_register_trace();
    machine.load_bank(SoundBank::new(sequences, Vec::new()));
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

fn ym_at(log: &[RegisterWrite], tick: u64) -> Vec<(u8, u8, u8)> {
    log.iter()
        .filter(|write| write.chip == Chip::Ym2612 && write.tick == tick)
        .map(|write| (write.port, write.register, write.value))
        .collect()
}

fn psg_at(log: &[RegisterWrite], tick: u64) -> Vec<u8> {
    log.iter()
        .filter(|write| write.chip == Chip::Sn76489 && write.tick == tick)
        .map(|write| write.value)
        .collect()
}

/// The ticks and values of the PSG latches whose top nibble is `latch`.
fn psg_latches(log: &[RegisterWrite], latch: u8) -> Vec<(u64, u8)> {
    log.iter()
        .filter(|write| write.chip == Chip::Sn76489 && write.value & 0xf0 == latch)
        .map(|write| (write.tick, write.value))
        .collect()
}

/// The ticks of total-level writes to FM1 (`$40-$4C` on port 0).
fn fm1_volume_ticks(log: &[RegisterWrite]) -> Vec<u64> {
    let mut ticks: Vec<u64> = log
        .iter()
        .filter(|write| write.chip == Chip::Ym2612 && write.port == 0)
        .filter(|write| (0x40..=0x4c).contains(&write.register) && write.register & 3 == 0)
        .map(|write| write.tick)
        .collect();
    ticks.dedup();
    ticks
}

/// `StopAllSound`'s writes: `$2B`/`$27`, every FM channel keyed off, every
/// total level `$7F` on both ports.
fn stop_all_ym() -> Vec<(u8, u8, u8)> {
    let mut writes = vec![(0, 0x2b, 0x80), (0, 0x27, 0x00)];
    for channel in [2, 1, 0] {
        writes.extend([(0, 0x28, channel), (0, 0x28, channel + 4)]);
    }
    for channel in 0..3 {
        for operator in 0..4 {
            let register = 0x40 + channel + 4 * operator;
            writes.extend([(0, register, 0x7f), (1, register, 0x7f)]);
        }
    }
    writes
}

/// `$FB` at tick 4: `$6(a6)` waits a frame, then every other frame raises
/// each playing music FM track and PSG1/PSG2 a step, fourteen times (ticks 6
/// to 32), and the fifteenth step (tick 34) is `StopAllSound`, after which
/// nothing is written. Music PSG3 is never faded.
#[test]
fn a_fade_steps_every_other_frame_then_stops_all_sound() {
    let song = sequence(
        0x81,
        vec![
            SoundTrack::fm(0, notes(200, 1)).voice(0),
            SoundTrack::psg(0, psg_notes(200, 1)),
            SoundTrack::psg(2, psg_notes(200, 1)),
        ],
    );
    let log = run(vec![song], &[(0, 0x81), (4, 0xfb)], 40);
    let raises: Vec<u64> = (1..=14).map(|step| 4 + 2 * step).collect();
    // The voice at 0, the raises, then `StopAllSound`'s `$7F`s.
    assert_eq!(fm1_volume_ticks(&log), [&[0], &raises[..], &[34]].concat());
    // `PlayMusic`'s silence and the note at 0, the raises, `SilencePSG`.
    let psg1: Vec<(u64, u8)> = (1..=14)
        .map(|step| (4 + 2 * step, 0x90 | step as u8))
        .collect();
    assert_eq!(
        psg_latches(&log, 0x90),
        [&[(0, 0x9f), (0, 0x90)], &psg1[..], &[(34, 0x9f)]].concat()
    );
    assert_eq!(psg_latches(&log, 0xd0), [(0, 0xd0), (34, 0xdf)]);
    assert_eq!(ym_at(&log, 34), stop_all_ym());
    assert_eq!(psg_at(&log, 34), [0x9f, 0xbf, 0xdf, 0xff]);
    assert!(log.iter().all(|write| write.tick <= 34));
}

/// A faded FM volume that turns negative, or a PSG volume that reaches
/// `$10`, stops its track at once: no more volume writes and no more notes.
#[test]
fn a_fade_stops_a_track_that_runs_out_of_volume() {
    let song = sequence(
        0x81,
        vec![
            SoundTrack::fm(0, notes(4, 50)).voice(0).volume(0x7d),
            SoundTrack::psg(0, psg_notes(4, 50)).volume(0x0d),
        ],
    );
    let log = run(vec![song], &[(0, 0x81), (1, 0xfb)], 20);
    // Raised at 3 (`$7E`) and 5 (`$7F`); stopped at 7, before its note at 8.
    assert_eq!(key_ons(&log, 0), [0, 4]);
    assert_eq!(fm1_volume_ticks(&log), [0, 3, 5]);
    // `PlayMusic`'s silence, the note, the raises at 3 (`$E`, which the note
    // at 4 sends again) and 5 (`$F`); stopped at 7.
    assert_eq!(
        psg_latches(&log, 0x90),
        [(0, 0x9f), (0, 0x9d), (3, 0x9e), (4, 0x9e), (5, 0x9f)]
    );
}

/// The request waiting when the fade's last step runs is dropped with the
/// rest of sound RAM; one made a frame later plays.
#[test]
fn the_fade_end_drops_a_waiting_request() {
    let songs = || {
        vec![
            sequence(0x81, vec![SoundTrack::fm(0, notes(200, 1)).voice(0)]),
            sequence(0x82, vec![SoundTrack::fm(4, notes(4, 1)).voice(0)]),
        ]
    };
    // The fade from tick 1 ends at 31.
    let dropped = run(songs(), &[(0, 0x81), (1, 0xfb), (31, 0x82)], 40);
    assert!(key_ons(&dropped, 5).is_empty());
    let played = run(songs(), &[(0, 0x81), (1, 0xfb), (32, 0x82)], 40);
    assert_eq!(key_ons(&played, 5), [0]);
}

/// `$FE` is `StopAllSound`; the Z80 is not told, so a DAC sample plays to
/// its end, and the fade's `clr.b $40(a6)` stops the DAC track the same
/// way, without cutting its sample.
#[test]
fn stopping_all_sound_lets_a_dac_sample_finish() {
    for request in [0xfe, 0xfb] {
        let song = sequence(
            0x81,
            vec![
                SoundTrack::fm(
                    5,
                    vec![0xe3, 0x01, 0xee, 0x01, 0x81, 0x02, 0x81, 0x02, 0xf2],
                )
                .dac(),
            ],
        );
        let bank = SoundBank::new(
            vec![song],
            vec![DacSample {
                id: 0x81,
                bytes: vec![0xc0; 4096],
            }],
        );
        let mut machine = SoundMachine::with_register_trace();
        machine.load_bank(bank);
        machine.play(0x81);
        for tick in 0..8_u64 {
            if tick == 1 {
                machine.play(request);
            }
            let _ = machine.render_frames((SAMPLE_RATE / DRIVER_TICK_HZ) as usize);
        }
        let log = machine.take_register_log();
        let samples: Vec<u64> = log
            .iter()
            .filter(|write| write.register == 0x2a)
            .map(|write| write.tick)
            .collect();
        assert!(samples.contains(&3), "{request:#04x}: {samples:?}");
    }
}

/// A special effect holds music FM4 while it plays; `$FD` keys it off and
/// gives FM4 back, voice and all, and the music's next note sounds.
#[test]
fn fd_gives_a_special_effect_s_channel_back_to_the_music() {
    let bank = vec![
        sequence(0x81, vec![SoundTrack::fm(3, notes(4, 6)).voice(0)]),
        sequence(0xf8, vec![SoundTrack::fm(3, notes(3, 3)).voice(0)]),
    ];
    let log = run(bank, &[(0, 0x81), (1, 0xf8), (6, 0xfd)], 22);
    assert_eq!(key_ons(&log, FM4), [0, 1, 4, 8, 12, 16, 20]);
    // The key-off, then the music's voice again (FM4's `$B0` is on port 1).
    let stop = ym_at(&log, 6);
    assert_eq!(stop.first(), Some(&(0, 0x28, FM4)));
    assert!(
        stop.iter()
            .any(|&(port, register, _)| port == 1 && register == 0xb0)
    );
}

/// A special effect that ends on its own (`F2`) hands nothing back: music
/// FM4 stays held for the rest of the song.
#[test]
fn a_special_effect_that_ends_leaves_music_fm4_held() {
    let bank = vec![
        sequence(0x81, vec![SoundTrack::fm(3, notes(4, 6)).voice(0)]),
        sequence(0xf8, vec![SoundTrack::fm(3, notes(3, 3)).voice(0)]),
    ];
    let log = run(bank, &[(0, 0x81), (1, 0xf8)], 22);
    assert_eq!(key_ons(&log, FM4), [0, 1, 4, 7]);
}

/// A regular FM4 effect over a special one holds it; when the regular
/// effect ends the special effect gets FM4 back and plays on, and the
/// music stays held.
#[test]
fn an_fm4_effect_over_a_special_effect_hands_fm4_back_to_it() {
    let bank = vec![
        sequence(0x81, vec![SoundTrack::fm(3, notes(4, 8)).voice(0)]),
        sequence(0xf8, vec![SoundTrack::fm(3, notes(2, 10)).voice(0)]),
        sequence(0xb5, vec![SoundTrack::fm(3, notes(3, 1)).voice(0)]),
    ];
    let log = run(bank, &[(0, 0x81), (1, 0xf8), (4, 0xb5)], 24);
    assert_eq!(key_ons(&log, FM4), [0, 1, 3, 4, 7, 9, 11, 13, 15, 17, 19]);
}

/// Regular and special effects have separate slots and lifetimes: `$FC`
/// stops the regular effect and leaves the special one playing, `$FD` the
/// other way round.
#[test]
fn regular_and_special_effects_stop_separately() {
    let bank = || {
        vec![
            sequence(0xb5, vec![SoundTrack::fm(0, notes(2, 6)).voice(0)]),
            sequence(0xf8, vec![SoundTrack::fm(3, notes(2, 6)).voice(0)]),
        ]
    };
    let log = run(bank(), &[(0, 0xb5), (1, 0xf8), (3, 0xfc)], 12);
    assert_eq!(key_ons(&log, 0), [0, 2]);
    assert_eq!(key_ons(&log, FM4), [1, 3, 5, 7, 9, 11]);
    let log = run(bank(), &[(0, 0xb5), (1, 0xf8), (4, 0xfd)], 12);
    assert_eq!(key_ons(&log, 0), [0, 2, 4, 6, 8, 10]);
    assert_eq!(key_ons(&log, FM4), [1, 3]);
}

/// `StopSFX` writes `$27 = 0`, cuts the effect, and gives tone 1 back to
/// the music. Tone 3 goes to the special PSG slot even with nothing there,
/// so music PSG3 stays held.
#[test]
fn stop_sfx_hands_tone_3_to_the_special_slot() {
    let bank = vec![
        sequence(
            0x81,
            vec![
                SoundTrack::psg(0, psg_notes(4, 6)),
                SoundTrack::psg(2, psg_notes(4, 6)),
            ],
        ),
        sequence(
            0xb5,
            vec![
                SoundTrack::psg(0, psg_notes(20, 1)),
                SoundTrack::psg(2, psg_notes(20, 1)),
            ],
        ),
    ];
    let log = run(bank, &[(0, 0x81), (1, 0xb5), (3, 0xfc)], 20);
    assert_eq!(ym_at(&log, 3), [(0, 0x27, 0x00)]);
    assert_eq!(psg_at(&log, 3), [0x9f, 0xdf]);
    // `PlayMusic`'s silence and the music's note at 0, the effect at 1, its
    // cut at 3, then the music's notes.
    let tone1: Vec<u64> = psg_latches(&log, 0x90)
        .iter()
        .map(|&(tick, _)| tick)
        .collect();
    assert_eq!(tone1, [0, 0, 1, 3, 4, 8, 12, 16]);
    let tone3: Vec<u64> = psg_latches(&log, 0xd0)
        .iter()
        .map(|&(tick, _)| tick)
        .collect();
    assert_eq!(tone3, [0, 1, 1, 3]);
}

/// `PlaySFX` replaces only the effect slots its tracks take: a second
/// effect on FM1 cuts the first one's FM1 track and leaves its tone 1
/// track playing.
#[test]
fn an_effect_replaces_only_the_slots_it_takes() {
    let bank = vec![
        sequence(
            0xb5,
            vec![
                SoundTrack::fm(0, notes(2, 6)).voice(0),
                SoundTrack::psg(0, psg_notes(2, 6)),
            ],
        ),
        sequence(0xb6, vec![SoundTrack::fm(0, notes(3, 2)).voice(0)]),
    ];
    let log = run(bank, &[(0, 0xb5), (3, 0xb6)], 14);
    assert_eq!(key_ons(&log, 0), [0, 2, 3, 6]);
    // Six notes, then its `F2` cut.
    let tone1: Vec<u64> = psg_latches(&log, 0x90)
        .iter()
        .map(|&(tick, _)| tick)
        .collect();
    assert_eq!(tone1, [0, 2, 4, 6, 8, 10, 12]);
}

/// An effect on tone 3 (`$C0`) silences tone 3 and noise as it starts.
#[test]
fn an_effect_on_tone_3_silences_tone_3_and_noise() {
    let bank = vec![sequence(0xb5, vec![SoundTrack::psg(2, psg_notes(2, 1))])];
    let log = run(bank, &[(0, 0xb5)], 1);
    assert_eq!(psg_at(&log, 0)[..2], [0xdf, 0xff]);
}

/// An effect ending on FM3 writes `$27 = 0`.
#[test]
fn an_effect_ending_on_fm3_clears_the_fm3_mode() {
    let bank = vec![sequence(
        0xb5,
        vec![SoundTrack::fm(2, notes(2, 1)).voice(0)],
    )];
    let log = run(bank, &[(0, 0xb5)], 3);
    assert_eq!(ym_at(&log, 2), [(0, 0x28, 0x02), (0, 0x27, 0x00)]);
}

/// `PlayMusic` stops the effects (`$27 = 0`), clears the music (`$27 = 0`
/// again), then keys off each music FM slot by the channel byte it holds,
/// `$00` for an empty one, and silences `$160`, PSG1, PSG2 and noise.
#[test]
fn play_music_keys_off_and_silences_its_slots() {
    let bank = vec![sequence(
        0x81,
        vec![
            SoundTrack::fm(0, notes(2, 1)).voice(0),
            SoundTrack::fm(4, notes(2, 1)).voice(0),
            SoundTrack::psg(0, psg_notes(2, 1)),
        ],
    )];
    let log = run(bank, &[(0, 0x81)], 1);
    assert_eq!(
        ym_at(&log, 0)[..7],
        [
            (0, 0x27, 0),
            (0, 0x27, 0),
            (0, 0x28, 0),
            (0, 0x28, 0),
            (0, 0x28, 0),
            (0, 0x28, 0),
            (0, 0x28, 5),
        ]
    );
    assert_eq!(psg_at(&log, 0)[..4], [0x1f, 0x9f, 0x1f, 0xff]);
}

/// `$FE` writes `StopAllSound`'s registers and silences the PSG.
#[test]
fn stop_all_sound_silences_every_channel() {
    let bank = vec![sequence(
        0x81,
        vec![SoundTrack::fm(0, notes(4, 4)).voice(0)],
    )];
    let log = run(bank, &[(0, 0x81), (2, 0xfe)], 8);
    assert_eq!(ym_at(&log, 2), stop_all_ym());
    assert_eq!(psg_at(&log, 2), [0x9f, 0xbf, 0xdf, 0xff]);
    assert!(log.iter().all(|write| write.tick <= 2));
}

/// A regular effect that fails with a runtime `SequenceError` still cuts its
/// note and hands the held music channel back cleanly.
#[test]
fn an_effect_that_errors_releases_its_held_music_channel() {
    let bank = vec![
        sequence(0x81, vec![SoundTrack::fm(0, notes(4, 5)).voice(0)]),
        sequence(
            0xb5,
            vec![SoundTrack::fm(0, vec![0xef, 0x00, 0x81, 0x02, 0xef]).voice(0)],
        ),
    ];
    let mut machine = SoundMachine::with_register_trace();
    machine.load_bank(SoundBank::new(bank, Vec::new()));
    for tick in 0..14 {
        match tick {
            0 => machine.play(0x81),
            1 => machine.play(0xb5),
            _ => {}
        }
        let _ = machine.tick();
    }
    assert!(
        matches!(
            machine.last_error(),
            Some(SequenceError::UnexpectedEnd { command: 0xef, .. })
        ),
        "{:?}",
        machine.last_error()
    );
    let log = machine.take_register_log();
    assert!(ym_at(&log, 3).contains(&(0, 0x28, 0x00)));
    assert_eq!(key_ons(&log, 0), [0, 1, 4, 8, 12]);
}

/// A regular effect that reaches the end of its byte stream without `F2`
/// still cuts its note and hands the held music channel back.
#[test]
fn an_effect_ending_at_eof_without_f2_releases_its_held_music_channel() {
    let bank = vec![
        sequence(0x81, vec![SoundTrack::fm(0, notes(4, 5)).voice(0)]),
        sequence(
            0xb5,
            vec![SoundTrack::fm(0, vec![0xef, 0x00, 0x81, 0x02]).voice(0)],
        ),
    ];
    let log = run(bank, &[(0, 0x81), (1, 0xb5)], 14);
    assert!(ym_at(&log, 3).contains(&(0, 0x28, 0x00)));
    assert_eq!(key_ons(&log, 0), [0, 1, 4, 8, 12]);
}
