//! Regression tests for modulation: `cfF0_ModSetup`, the per-note reload in
//! `FinishTrkUpdate`, `DoModulation`, `DoModulationEnv` and the frequency
//! refresh (`ps4.sound_driver.asm:230-402`, `:1360-1387`).

use super::driver_tests::fm_frequencies;
use super::output::{FM_FREQS, psg_frequency};
use crate::{
    Chip, FmVoice, ModulationEnvelope, RegisterWrite, SequenceError, SoundMachine, SoundSequence,
    SoundTrack,
};

/// The base frequency of note `$81`, the second semitone of octave 0.
const BASE: u16 = FM_FREQS[1];

fn machine(envelopes: &[&[u8]], track: SoundTrack) -> SoundMachine {
    let envelopes = envelopes
        .iter()
        .map(|bytes| ModulationEnvelope::from_bytes(bytes.to_vec()))
        .collect();
    let mut machine = SoundMachine::with_register_trace();
    machine.load(
        SoundSequence::new(0x81, 0, vec![FmVoice::fixture()], Vec::new(), vec![track])
            .with_modulation_envelopes(envelopes),
    );
    machine.start();
    machine
}

/// Runs `track` as music `$81` with `envelopes` for `ticks` ticks.
fn run(envelopes: &[&[u8]], track: SoundTrack, ticks: usize) -> Vec<RegisterWrite> {
    let mut machine = machine(envelopes, track);
    for _ in 0..ticks {
        let _ = machine.tick();
    }
    assert!(machine.last_error().is_none(), "{:?}", machine.last_error());
    machine.take_register_log()
}

/// The error a track stops with in its first `ticks` ticks.
fn error(envelopes: &[&[u8]], track: SoundTrack, ticks: usize) -> Option<SequenceError> {
    let mut machine = machine(envelopes, track);
    for _ in 0..ticks {
        let _ = machine.tick();
    }
    machine.last_error().cloned()
}

/// FM channel 0 with voice 0, then `body`.
fn fm(body: &[u8]) -> SoundTrack {
    SoundTrack::fm(0, [&[0xef, 0x00][..], body].concat())
}

fn offsets(frequencies: &[u16]) -> Vec<i32> {
    frequencies
        .iter()
        .map(|&frequency| i32::from(frequency) - i32::from(BASE))
        .collect()
}

/// Tone 1's periods, each latch with its data byte.
fn psg_periods(log: &[RegisterWrite]) -> Vec<u16> {
    let writes: Vec<u8> = log
        .iter()
        .filter(|write| write.chip == Chip::Sn76489)
        .map(|write| write.value)
        .collect();
    writes
        .windows(2)
        .filter(|pair| pair[0] & 0xf0 == 0xa0 && pair[1] & 0x80 == 0)
        .map(|pair| u16::from(pair[0] & 0x0f) | (u16::from(pair[1]) << 4))
        .collect()
}

fn key_offs(log: &[RegisterWrite]) -> Vec<u64> {
    log.iter()
        .filter(|write| write.chip == Chip::Ym2612 && write.register == 0x28 && write.value == 0)
        .map(|write| write.tick)
        .collect()
}

/// `F0 01 01 01 04`: a frame's wait, then a step every frame. The first run
/// is half the steps (`lsr.b #1`), every later one the full four, and the
/// step turns at each end, a triangle about the note. Every frame is written,
/// and the second note starts the sweep over from its `F0` operands.
#[test]
fn a_sweep_is_a_triangle_that_every_note_restarts() {
    let log = run(&[], fm(&[0xf0, 1, 1, 1, 4, 0x81, 12, 0x81, 12, 0xf2]), 16);
    assert_eq!(
        offsets(&fm_frequencies(&log)),
        [0, 0, 1, 2, 2, 1, 0, -1, -2, -2, -1, 0, 0, 0, 1, 2]
    );
    assert_eq!(key_offs(&log), [0, 12]);
}

/// A held note (`E7`) skips `FinishTrkUpdate`'s reload, so the sweep runs on
/// across it, and keeps its key down.
#[test]
fn a_held_note_keeps_its_sweep() {
    let log = run(
        &[],
        fm(&[0xf0, 0, 1, 1, 4, 0x81, 3, 0xe7, 0x81, 3, 0xf2]),
        6,
    );
    assert_eq!(offsets(&fm_frequencies(&log)), [0, 1, 2, 2, 2, 1]);
    assert_eq!(key_offs(&log), [0]);
}

/// A zero step wait is not "every frame": `subq.b #1, $19(a5)` wraps it, so
/// the first step lands on the 256th frame between notes. Held notes (`E7`)
/// carry the sweep that far; their own frames (127 and 254) read a note and
/// do not count, so that is tick 258.
#[test]
fn a_zero_step_wait_waits_256_frames() {
    let log = run(
        &[],
        fm(&[
            0xf0, 0, 0, 1, 4, 0x81, 0x7f, 0xe7, 0x81, 0x7f, 0xe7, 0x81, 0x7f, 0xf2,
        ]),
        260,
    );
    let offsets = offsets(&fm_frequencies(&log));
    assert_eq!(offsets.len(), 260);
    assert!(
        offsets[..258].iter().all(|&offset| offset == 0),
        "{offsets:?}"
    );
    assert_eq!(offsets[258..], [1, 1]);
}

/// Without a sweep or an envelope, `RefreshFMFreq` writes nothing between
/// notes: one write per note.
#[test]
fn an_unmodulated_note_is_written_once() {
    let log = run(&[], fm(&[0x81, 4, 0x81, 4, 0xf2]), 8);
    assert_eq!(fm_frequencies(&log), [BASE, BASE]);
}

/// `F4` with bit 7 clear turns the sweep off for later notes but keeps its
/// operands; `F4 $80` turns it back on without another `F0`.
#[test]
fn f4_turns_the_sweep_off_and_on() {
    let log = run(
        &[],
        fm(&[
            0xf0, 0, 1, 1, 4, 0x81, 2, 0xf4, 0x00, 0x81, 2, 0xf4, 0x80, 0x81, 2, 0xf2,
        ]),
        6,
    );
    assert_eq!(offsets(&fm_frequencies(&log)), [0, 1, 0, 0, 1]);
}

/// `$84` adds to the multiplier, which every note clears, and `$81` re-reads
/// the step before it: with no `$84` an envelope moves no pitch.
#[test]
fn an_envelope_step_is_times_a_multiplier_each_note_clears() {
    let log = run(
        &[&[0x84, 2, 1, 2, 0x81]],
        fm(&[0xf4, 0x01, 0x81, 4, 0x81, 2, 0xf2]),
        6,
    );
    assert_eq!(offsets(&fm_frequencies(&log)), [2, 4, 4, 4, 2, 4]);
    let flat = run(&[&[1, 2, 0x81]], fm(&[0xf4, 0x01, 0x81, 3, 0xf2]), 3);
    assert_eq!(offsets(&fm_frequencies(&flat)), [0, 0, 0]);
}

/// `$80` restarts the envelope without clearing the multiplier, so each pass
/// through its `$84` raises it again.
#[test]
fn an_envelope_restart_raises_the_multiplier_again() {
    let log = run(
        &[&[0x84, 1, 1, 2, 0x80]],
        fm(&[0xf4, 0x01, 0x81, 5, 0xf2]),
        5,
    );
    assert_eq!(offsets(&fm_frequencies(&log)), [1, 2, 2, 4, 3]);
}

/// `$82 n` goes on from index `n`, past the `$84` at the start.
#[test]
fn an_envelope_jump_goes_to_its_index() {
    let log = run(
        &[&[0x84, 1, 5, 1, 0x82, 3]],
        fm(&[0xf4, 0x01, 0x81, 4, 0xf2]),
        4,
    );
    assert_eq!(offsets(&fm_frequencies(&log)), [5, 1, 1, 1]);
}

/// Steps and multipliers are signed bytes, and `mulu.w`'s low word is the
/// signed product: `-2 * 3` and `-2 * -1`.
#[test]
fn envelope_steps_and_multipliers_are_signed() {
    let log = run(
        &[&[0x84, 3, 0xfe, 0x84, 0xfc, 0xfe, 0x81]],
        fm(&[0xf4, 0x01, 0x81, 2, 0xf2]),
        2,
    );
    assert_eq!(offsets(&fm_frequencies(&log)), [-6, 2]);
}

/// `$83` rests the track and keys it off (`DoFMNoteOff`), and the caller
/// writes the `$83` it read as the frequency; nothing more until the next
/// note.
#[test]
fn an_envelope_stop_keys_off_and_writes_its_own_byte() {
    let log = run(
        &[&[0x84, 1, 1, 0x83]],
        fm(&[0xf4, 0x01, 0x81, 4, 0x81, 1, 0xf2]),
        5,
    );
    assert_eq!(fm_frequencies(&log), [BASE + 1, 0x0083, BASE + 1]);
    assert_eq!(key_offs(&log), [0, 1, 4]);
}

/// The envelope, the detune and the sweep all add: `E1 03`, a two-step
/// envelope and a one-step sweep.
#[test]
fn detune_envelope_and_sweep_add() {
    let log = run(
        &[&[0x84, 1, 2, 0x81]],
        fm(&[0xe1, 3, 0xf0, 0, 1, 1, 4, 0xf4, 0x81, 0x81, 3, 0xf2]),
        3,
    );
    assert_eq!(offsets(&fm_frequencies(&log)), [5, 6, 7]);
}

/// On PSG the same word is the period: the sweep, the detune and a music
/// descriptor's envelope (`PlayMusic`'s `+4` byte, which needs no `F1`)
/// all add to it, and it is refreshed every frame.
#[test]
fn psg_modulation_moves_the_period() {
    let period = psg_frequency(0x81, 0);
    let swept = run(
        &[],
        SoundTrack::psg(1, vec![0xf0, 0, 1, 1, 4, 0x81, 3, 0xf2]),
        3,
    );
    assert_eq!(psg_periods(&swept), [period, period + 1, period + 2]);
    let detuned = run(&[], SoundTrack::psg(1, vec![0xe1, 0xfd, 0x81, 3, 0xf2]), 3);
    assert_eq!(psg_periods(&detuned), [period - 3]);
    let enveloped = run(
        &[&[0x84, 1, 2, 0x81]],
        SoundTrack::psg(1, vec![0x81, 3, 0xf2]).modulation_envelope(0),
        3,
    );
    assert_eq!(psg_periods(&enveloped), [period + 2; 3]);
}

/// `F1` takes its first operand on PSG and its second on FM.
#[test]
fn f1_picks_its_operand_by_track_kind() {
    let envelopes: &[&[u8]] = &[&[0x84, 1, 1, 0x81], &[0x84, 1, 2, 0x81]];
    let fm_log = run(envelopes, fm(&[0xf1, 0x01, 0x02, 0x81, 1, 0xf2]), 1);
    assert_eq!(offsets(&fm_frequencies(&fm_log)), [2]);
    let psg_log = run(
        envelopes,
        SoundTrack::psg(1, vec![0xf1, 0x01, 0x02, 0x81, 1, 0xf2]),
        1,
    );
    assert_eq!(psg_periods(&psg_log), [psg_frequency(0x81, 0) + 1]);
}

/// `$83` on PSG silences the channel (`DoPSGNoteOff`) and the period written
/// after it is `$083`.
#[test]
fn a_psg_envelope_stop_silences_the_channel() {
    let log = run(
        &[&[0x84, 1, 1, 0x83]],
        SoundTrack::psg(1, vec![0x81, 3, 0xf2]).modulation_envelope(0),
        3,
    );
    assert_eq!(psg_periods(&log), [psg_frequency(0x81, 0) + 1, 0x083]);
    let psg: Vec<u8> = log
        .iter()
        .filter(|write| write.chip == Chip::Sn76489 && write.tick == 1)
        .map(|write| write.value)
        .collect();
    assert_eq!(psg, [0xbf, 0xa3, 0x08]);
}

/// Retail reads a missing envelope through `ModEnvPtrs`' neighbours and a
/// sweep with no `F0` through a null pointer; the port stops the track, and
/// refuses a descriptor envelope at load.
#[test]
fn a_missing_envelope_or_setup_stops_the_track() {
    assert_eq!(
        error(&[&[0x81]], fm(&[0xf4, 0x02, 0x81, 1, 0xf2]), 1),
        Some(SequenceError::MissingModulationEnvelope { index: 1 })
    );
    assert_eq!(
        error(&[], fm(&[0xf4, 0x80, 0x81, 1, 0xf2]), 1),
        Some(SequenceError::MissingModulationSetup)
    );
    assert_eq!(
        error(
            &[],
            SoundTrack::psg(0, vec![0x81, 1, 0xf2]).modulation_envelope(0),
            0
        ),
        Some(SequenceError::MissingModulationEnvelope { index: 0 })
    );
}

/// An envelope that runs off its end, or loops without a step, would read
/// past it or hang on the cartridge; the port stops the track.
#[test]
fn an_envelope_overrun_or_endless_loop_stops_the_track() {
    for bytes in [&[0x84, 1][..], &[0x80][..], &[0x82, 0][..]] {
        assert_eq!(
            error(&[bytes], fm(&[0xf4, 0x01, 0x81, 4, 0xf2]), 1),
            Some(SequenceError::ModulationEnvelopeOverrun { index: 0 }),
            "{bytes:x?}"
        );
    }
}
