//! Regression tests for pan animation: `cf00_PanAnim`, `StartPanAnim`,
//! `DoPanAnim` and `PanAni_Continue` (`ps4.sound_driver.asm:430-545`,
//! `:1967-1975`).

use crate::{
    Chip, FmVoice, RegisterWrite, SequenceError, SoundBank, SoundMachine, SoundSequence, SoundTrack,
};

fn sequence(id: u8, tracks: Vec<SoundTrack>) -> SoundSequence {
    SoundSequence::new(id, 0, vec![FmVoice::fixture()], Vec::new(), tracks)
}

/// Requests each `(tick, id)` before that tick and returns the machine after
/// `ticks` ticks.
fn machine(sequences: Vec<SoundSequence>, queued: &[(u64, u8)], ticks: u64) -> SoundMachine {
    let mut machine = SoundMachine::with_register_trace();
    machine.load_bank(SoundBank::new(sequences, Vec::new()));
    for tick in 0..ticks {
        for &(_, id) in queued.iter().filter(|(at, _)| *at == tick) {
            machine.play(id);
        }
        let _ = machine.tick();
    }
    machine
}

/// Runs `body` as music `$81` on FM1 and returns its `$B4` writes.
fn pans(body: &[u8], ticks: u64) -> Vec<(u64, u8)> {
    let mut machine = machine(
        vec![sequence(0x81, vec![SoundTrack::fm(0, body.to_vec())])],
        &[(0, 0x81)],
        ticks,
    );
    assert!(machine.last_error().is_none(), "{:?}", machine.last_error());
    b4(&machine.take_register_log(), 0, 0xb4)
}

fn b4(log: &[RegisterWrite], port: u8, register: u8) -> Vec<(u64, u8)> {
    log.iter()
        .filter(|write| write.chip == Chip::Ym2612)
        .filter(|write| write.port == port && write.register == register)
        .map(|write| (write.tick, write.value))
        .collect()
}

fn values(writes: &[(u64, u8)]) -> Vec<u8> {
    writes.iter().map(|&(_, value)| value).collect()
}

/// `count` one-frame notes, then `F2`.
fn notes(count: usize) -> Vec<u8> {
    let mut bytes = Vec::new();
    for _ in 0..count {
        bytes.extend([0x81, 1]);
    }
    bytes.push(0xf2);
    bytes
}

/// The retail operands (`$91` FM3, `$92` FM5, `$95` FM3): type 1, table 2,
/// from step 1, three steps, each held three notes. Step 4 reads on into
/// table 3 (`$C0`), as the cartridge does, before the steps start over.
#[test]
fn type_one_steps_once_per_note_and_reads_into_the_next_table() {
    let body = [&[0xff, 0x00, 0x01, 0x02, 0x01, 0x03, 0x03][..], &notes(13)].concat();
    let writes = pans(&body, 13);
    assert_eq!(
        values(&writes),
        [
            0xc0, 0xc0, 0xc0, 0x80, 0x80, 0x80, 0xc0, 0xc0, 0xc0, 0x40, 0x40, 0x40, 0xc0
        ]
    );
    assert_eq!(
        writes.iter().map(|&(tick, _)| tick).collect::<Vec<_>>(),
        (0..13).collect::<Vec<_>>()
    );
}

/// `StartPanAnim` skips a rest, so type 1 does not count it.
#[test]
fn type_one_skips_a_rest() {
    let body = [
        0xff, 0x00, 0x01, 0x02, 0x01, 0x03, 0x01, 0x81, 1, 0x80, 1, 0x81, 1, 0xf2,
    ];
    assert_eq!(pans(&body, 3), [(0, 0xc0), (2, 0x80)]);
}

/// Type 2 restarts at every note and steps between notes too, then stops
/// after its last step, sending nothing more until the next note.
#[test]
fn type_two_restarts_each_note_and_stops_after_its_last_step() {
    let body = [
        0xff, 0x00, 0x02, 0x01, 0x00, 0x01, 0x01, 0x81, 4, 0x81, 4, 0xf2,
    ];
    assert_eq!(pans(&body, 8), [(0, 0x40), (1, 0x80), (4, 0x40), (5, 0x80)]);
}

/// Type 3 starts over after its last step. Every frame writes, each step
/// held for its delay.
#[test]
fn type_three_starts_over_and_writes_every_frame() {
    let body = [0xff, 0x00, 0x03, 0x01, 0x00, 0x01, 0x02, 0x81, 6, 0xf2];
    assert_eq!(
        values(&pans(&body, 6)),
        [0x40, 0x40, 0x80, 0x80, 0x40, 0x40]
    );
}

/// Each step keeps the AMS/FMS bits of `$27(a5)` that `E9` set.
#[test]
fn the_animation_keeps_the_ams_fms_bits() {
    let body = [
        0xe9, 0x08, 0x37, 0xff, 0x00, 0x03, 0x01, 0x00, 0x01, 0x01, 0x81, 3, 0xf2,
    ];
    assert_eq!(values(&pans(&body, 3)), [0xf7, 0x77, 0xb7, 0x77]);
}

/// A suppressed track sends no step (`WriteFMMain_Z`) but counts on, so it
/// comes back from the effect where it would have been: type 1 on table 1
/// alternates `$40` and `$80` note by note, and the notes at ticks 2-4 are
/// counted unheard.
#[test]
fn a_held_track_counts_its_steps_without_writing_them() {
    let body = [&[0xff, 0x00, 0x01, 0x01, 0x00, 0x01, 0x01][..], &notes(8)].concat();
    let song = sequence(0x81, vec![SoundTrack::fm(4, body)]);
    let effect = sequence(0xb5, vec![SoundTrack::fm(4, vec![0x81, 2, 0xf2])]);
    let mut machine = machine(vec![song, effect], &[(0, 0x81), (2, 0xb5)], 8);
    assert!(machine.last_error().is_none(), "{:?}", machine.last_error());
    let writes = b4(&machine.take_register_log(), 1, 0xb5);
    assert_eq!(
        writes,
        [(0, 0x40), (1, 0x80), (5, 0x80), (6, 0x40), (7, 0x80)]
    );
}

/// Retail jumps past `StartPanAnim`'s table for a type past 3 and reads
/// outside `PanAnimPtrs` for a table or step out of range; the port stops
/// the track.
#[test]
fn an_unknown_type_or_step_stops_the_track() {
    for (body, error) in [
        (
            vec![0xff, 0x00, 0x04, 0x01, 0x00, 0x01, 0x01, 0x81, 1, 0xf2],
            SequenceError::UnsupportedPanAnimation { kind: 4 },
        ),
        (
            vec![0xff, 0x00, 0x01, 0x04, 0x00, 0x01, 0x01, 0x81, 1, 0xf2],
            SequenceError::InvalidPanAnimation { table: 4, step: 1 },
        ),
        (
            vec![0xff, 0x00, 0x01, 0x03, 0x09, 0x0a, 0x01, 0x81, 1, 0xf2],
            SequenceError::InvalidPanAnimation { table: 3, step: 10 },
        ),
    ] {
        let machine = machine(
            vec![sequence(0x81, vec![SoundTrack::fm(0, body)])],
            &[(0, 0x81)],
            1,
        );
        assert_eq!(machine.last_error(), Some(&error));
    }
}
