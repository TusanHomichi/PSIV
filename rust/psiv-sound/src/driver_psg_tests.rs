//! Regression tests for the volume path: `DoPSGNoteOn`, `DoVolumeEnv`,
//! `SendPSGVol`, `FinishTrkUpdate`, `DoNoteStop` and the volume adds
//! (`ps4.sound_driver.asm`).

use super::output::psg_frequency;
use crate::{
    Chip, FmVoice, PsgEnvelope, RegisterWrite, SequenceError, SoundMachine, SoundSequence,
    SoundTrack,
};

fn machine(envelopes: Vec<PsgEnvelope>, voices: Vec<FmVoice>, track: SoundTrack) -> SoundMachine {
    let mut machine = SoundMachine::with_register_trace();
    machine.load(SoundSequence::new(0x81, 0, voices, envelopes, vec![track]));
    machine.start();
    machine
}

/// Runs `track` as music `$81` for `ticks` driver ticks.
fn run(envelopes: Vec<PsgEnvelope>, track: SoundTrack, ticks: usize) -> Vec<RegisterWrite> {
    let mut machine = machine(envelopes, vec![FmVoice::fixture()], track);
    for _ in 0..ticks {
        let _ = machine.tick();
    }
    assert!(machine.last_error().is_none(), "{:?}", machine.last_error());
    machine.take_register_log()
}

fn envelope(bytes: &[u8]) -> Vec<PsgEnvelope> {
    vec![PsgEnvelope::from_bytes(bytes.to_vec())]
}

/// Tone 1's volume latches, `$90..$9F`.
fn volumes(log: &[RegisterWrite]) -> Vec<u8> {
    log.iter()
        .filter(|write| write.chip == Chip::Sn76489 && write.value & 0xf0 == 0x90)
        .map(|write| write.value)
        .collect()
}

/// The envelope step is added for each write only and restarts with every
/// note: volume 2 plus step 2 is `$94` on every write, across both notes.
/// The step used to be added into the track volume, so the channel grew
/// quieter every frame until it was silent for the rest of the song.
#[test]
fn envelope_steps_are_not_added_to_the_volume() {
    let log = run(
        envelope(&[2, 2, 0x81]),
        SoundTrack::psg(0, vec![0x81, 4, 0x81, 4, 0xf2])
            .volume(2)
            .envelope(0),
        8,
    );
    let volumes = volumes(&log);
    let sent: Vec<u8> = volumes.iter().copied().filter(|&v| v != 0x9f).collect();
    assert!(sent.len() >= 4, "{volumes:02x?}");
    assert!(sent.iter().all(|&v| v == 0x94), "{volumes:02x?}");
}

/// `cmpi.b #$10, d6` is unsigned: a negative volume plus its step is `$10`
/// or more and is sent as `$F`, silence. It used to clamp to `$0`, the
/// loudest attenuation.
#[test]
fn a_negative_volume_is_silent_not_loudest() {
    let log = run(
        envelope(&[0, 0x81]),
        SoundTrack::psg(0, vec![0x81, 2, 0xf2])
            .volume(-2)
            .envelope(0),
        2,
    );
    assert_eq!(volumes(&log).first(), Some(&0x9f));
}

/// `cfEC_ChgPSGVol` only adds to `$9(a5)`; the next note sends it.
#[test]
fn ec_waits_for_the_next_note() {
    let log = run(
        Vec::new(),
        SoundTrack::psg(0, vec![0x81, 2, 0xec, 0x02, 0x81, 2, 0xf2]),
        4,
    );
    assert_eq!(volumes(&log), vec![0x90, 0x92]);
}

/// A note stop rests the track, so the envelope sends nothing more until the
/// next note. The envelope used to bring the stopped note back a frame later.
#[test]
fn a_spent_note_stop_keeps_the_envelope_quiet() {
    let log = run(
        envelope(&[0, 0, 0, 0, 0, 0x81]),
        SoundTrack::psg(0, vec![0xe8, 0x01, 0x81, 5, 0xf2]).envelope(0),
        6,
    );
    assert_eq!(volumes(&log), vec![0x90, 0x9f, 0x9f]);
}

/// `$83` (OFF) silences the note and rests the track; stepping the index
/// back two makes it silence again every other frame.
#[test]
fn an_envelope_off_rests_the_track() {
    let log = run(
        envelope(&[0, 0x83]),
        SoundTrack::psg(0, vec![0x81, 4, 0xf2]).envelope(0),
        5,
    );
    assert_eq!(volumes(&log), vec![0x90, 0x9f, 0x9f, 0x9f]);
}

/// A held note (`E7`) keeps the envelope going; the next unheld note
/// restarts it.
#[test]
fn a_held_note_continues_the_envelope() {
    let log = run(
        envelope(&[1, 2, 3, 0x81]),
        SoundTrack::psg(0, vec![0x81, 1, 0xe7, 0x81, 1, 0x81, 1, 0xf2]).envelope(0),
        3,
    );
    assert_eq!(volumes(&log), vec![0x91, 0x92, 0x91]);
}

/// `FinishTrkUpdate` reloads `$12(a5)` from `$13(a5)` for every note, so a
/// note stop cuts each note, not only the first after `E8`.
#[test]
fn a_note_stop_cuts_every_note() {
    let mut machine = machine(
        Vec::new(),
        vec![FmVoice::fixture()],
        SoundTrack::fm(0, vec![0xe8, 0x02, 0x81, 4, 0x81, 4, 0xf2]).voice(0),
    );
    for _ in 0..8 {
        let _ = machine.tick();
    }
    let key_offs: Vec<u64> = machine
        .take_register_log()
        .iter()
        .filter(|write| write.register == 0x28 && write.value == 0x00)
        .map(|write| write.tick)
        .collect();
    // `DoFMNoteOff` keys off before each note, at ticks 0 and 4, and the
    // note stop two frames after each.
    assert_eq!(key_offs, vec![0, 2, 4, 6]);
}

/// `add.b` wraps: an FM volume pushed past `$7F` turns negative and
/// `RefreshFMVol` writes nothing, where a saturating add wrote `$7F`.
#[test]
fn fm_volume_adds_wrap() {
    let voice = FmVoice {
        algorithm: 0,
        levels: [0, 0, 0, 0x10],
        ..FmVoice::fixture()
    };
    let mut machine = machine(
        Vec::new(),
        vec![voice],
        SoundTrack::fm(0, vec![0xe6, 0x20, 0x81, 2, 0xf2])
            .voice(0)
            .volume(0x70),
    );
    let _ = machine.tick();
    let total_levels: Vec<u8> = machine
        .take_register_log()
        .iter()
        .filter(|write| write.chip == Chip::Ym2612 && write.register == 0x4c)
        .map(|write| write.value)
        .collect();
    // Only `SendFMIns`'s write, with the starting volume.
    assert_eq!(total_levels, vec![0x80]);
}

/// A track naming an envelope the sequence lacks is refused at load, rather
/// than playing its notes silently.
#[test]
fn a_missing_envelope_is_refused_at_load() {
    let machine = machine(
        Vec::new(),
        vec![FmVoice::fixture()],
        SoundTrack::psg(0, vec![0x81, 2, 0xf2]).envelope(0),
    );
    assert_eq!(
        machine.last_error(),
        Some(&SequenceError::MissingEnvelope { index: 0 })
    );
}

/// `GetPSGFreq` adds the transpose as a byte and masks it to seven bits, so a
/// note transposed below the table wraps past its end rather than clamping
/// to its first, highest-pitched entry.
#[test]
fn psg_notes_wrap_like_get_psg_freq() {
    assert_eq!(psg_frequency(0x81, 0), 0x356);
    // Music PSG tracks start with transposes like -36 ($DC).
    assert_eq!(psg_frequency(0x81 + 40, -36), psg_frequency(0x85, 0));
    assert_eq!(psg_frequency(0x81, -1), 0);
}

/// An index past `PSGFreqs` is a period, not a rest: music `$94` and `$AA`
/// play their noise percussion (`F3 E4`, a fixed noise rate) on such notes,
/// so their volume must still be sent. They used to be taken as rests and
/// left the drums silent.
#[test]
fn a_note_past_the_period_table_still_sounds() {
    let log = run(
        Vec::new(),
        SoundTrack::psg(2, vec![0xf3, 0xe4, 0x81 + 80, 2, 0xf2]),
        3,
    );
    let noise_volumes: Vec<u8> = log
        .iter()
        .filter(|write| write.chip == Chip::Sn76489 && write.value & 0xf0 == 0xf0)
        .map(|write| write.value)
        .collect();
    // The noise attenuation latch at volume 0, then F2's note off.
    assert_eq!(noise_volumes, vec![0xf0, 0xff]);
}
