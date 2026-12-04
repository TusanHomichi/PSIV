//! Regression tests that pin the driver to `ps4.sound_driver.asm`.

use super::SAMPLES_PER_TICK;
use super::driver_tests::fm_frequencies;
use super::output::{FM_FREQS, fm_frequency};
use crate::{
    Chip, FmVoice, RegisterWrite, SequenceError, SoundBank, SoundMachine, SoundSequence, SoundTrack,
};

fn voice(algorithm: u8, levels: [u8; 4]) -> FmVoice {
    FmVoice {
        algorithm,
        levels,
        ..FmVoice::fixture()
    }
}

/// Runs `tracks` as music `$81` for `ticks` driver ticks.
fn run(voices: Vec<FmVoice>, tracks: Vec<SoundTrack>, ticks: usize) -> SoundMachine {
    let mut machine = SoundMachine::with_register_trace();
    machine.load(SoundSequence::new(0x81, 0, voices, Vec::new(), tracks));
    machine.start();
    for _ in 0..ticks {
        let _ = machine.tick();
    }
    machine
}

fn ym(log: &[RegisterWrite]) -> Vec<(u8, u8, u8)> {
    log.iter()
        .filter(|write| write.chip == Chip::Ym2612)
        .map(|write| (write.port, write.register, write.value))
        .collect()
}

fn psg(log: &[RegisterWrite]) -> Vec<u8> {
    log.iter()
        .filter(|write| write.chip == Chip::Sn76489)
        .map(|write| write.value)
        .collect()
}

fn key_ons(log: &[RegisterWrite]) -> Vec<(u64, u8)> {
    log.iter()
        .filter(|write| write.register == 0x28 && write.value & 0xf0 != 0)
        .map(|write| (write.tick, write.value))
        .collect()
}

/// `GetFMFreq`: semitone from `FMFreqs`, octave masked to three bits at bit
/// 11. Octave 2 and up used to be clamped to `$0FFF`.
#[test]
fn fm_frequency_keeps_every_octave_in_the_block_bits() {
    for octave in 0..8_u16 {
        for semitone in 0..12_u16 {
            let index = octave * 12 + semitone;
            if index == 0 {
                continue;
            }
            let note = 0x80 + index as u8;
            assert_eq!(
                fm_frequency(note, 0),
                FM_FREQS[usize::from(semitone)] | (octave << 11),
                "note {note:#04x}"
            );
        }
    }
    // Octaves 8-10 wrap within the block (`andi.w #7`): $E0 is index 96.
    assert_eq!(fm_frequency(0xe0, 0), FM_FREQS[0]);
    assert_eq!(fm_frequency(0xff, 0), FM_FREQS[7] | (2 << 11));
    // Transpose wraps within seven bits: index 1 - 2 = 127.
    assert_eq!(fm_frequency(0x81, -2), FM_FREQS[7] | (2 << 11));
}

/// The modulation writes keep the note's block: an octave-3 note stays in
/// block 3 as its F-number climbs.
#[test]
fn modulation_keeps_the_block_of_an_octave_two_note() {
    let note = 0x80 + 3 * 12 + 1;
    let machine = &mut run(
        vec![FmVoice::fixture()],
        vec![SoundTrack::fm(
            0,
            vec![0xef, 0, 0xf0, 0, 0, 1, 8, note, 0x10, 0xf2],
        )],
        8,
    );
    let written = fm_frequencies(&machine.take_register_log());
    let base = FM_FREQS[1] | (3 << 11);
    assert_eq!(written.first(), Some(&base));
    assert!(written.contains(&(base + 1)), "{written:x?}");
    assert!(written.iter().all(|frequency| frequency >> 11 == 3));
}

/// The opening idiom of the retail tracks: a GOSUB over a GOTO that loops
/// back to it. The GOSUB's displacement counts from its second byte, so `+4`
/// reaches the note after the GOTO.
#[test]
fn gosub_over_goto_reaches_the_subroutine() {
    let machine = &mut run(
        vec![FmVoice::fixture()],
        vec![SoundTrack::fm(
            0,
            vec![0xef, 0, 0xf8, 0x00, 0x04, 0xf6, 0xff, 0xfb, 0x81, 1, 0xf9],
        )],
        3,
    );
    assert!(machine.last_error().is_none(), "{:?}", machine.last_error());
    let log = machine.take_register_log();
    assert_eq!(key_ons(&log), vec![(0, 0xf0), (1, 0xf0), (2, 0xf0)]);
    assert_eq!(fm_frequencies(&log), vec![FM_FREQS[1]; 3]);
}

/// `E0` and `E9` write `$B4` at the track's channel offset and port, and
/// `E9`'s `$22` goes to port 0 whatever the channel. `E0` keeps AMS/FMS.
#[test]
fn pan_and_lfo_write_the_channel_register_and_the_global() {
    let machine = &mut run(
        Vec::new(),
        vec![SoundTrack::fm(4, vec![0xe9, 0x08, 0x37, 0xe0, 0x40, 0xf2])],
        1,
    );
    assert_eq!(
        ym(&machine.take_register_log()),
        vec![
            (0, 0x22, 0x08),
            (1, 0xb5, 0xf7),
            (1, 0xb5, 0x77),
            (0, 0x28, 0x05)
        ]
    );
}

#[test]
fn key_codes_skip_three_for_the_second_bank() {
    let tracks = (0..6)
        .map(|channel| SoundTrack::fm(channel, vec![0xef, 0, 0x81, 1, 0xf2]))
        .collect();
    let machine = &mut run(vec![FmVoice::fixture()], tracks, 1);
    let codes: Vec<u8> = key_ons(&machine.take_register_log())
        .into_iter()
        .map(|(_, code)| code)
        .collect();
    assert_eq!(codes, vec![0xf0, 0xf1, 0xf2, 0xf4, 0xf5, 0xf6]);
}

/// `cfFE_SpcFM3Mode`: `$27 = $40` on port 0, then FM3's next frequency goes
/// to its four operator registers with the selected offsets.
#[test]
fn fm3_special_mode_writes_the_operator_frequencies() {
    let machine = &mut run(
        vec![FmVoice::fixture()],
        vec![SoundTrack::fm(
            2,
            vec![0xef, 0, 0xfe, 0, 1, 2, 3, 0x81, 1, 0xf2],
        )],
        1,
    );
    let writes = ym(&machine.take_register_log());
    let mode = writes
        .iter()
        .position(|write| *write == (0, 0x27, 0x40))
        .expect("special mode on");
    // DoFMNoteOff keys FM3 off before its note.
    assert_eq!(writes[mode + 1], (0, 0x28, 0x02));
    let after_mode = mode + 1;
    let frequency = FM_FREQS[1];
    let expected: Vec<(u8, u8, u8)> = [
        (0xad, 0xa9, 0x000),
        (0xac, 0xa8, 0x180),
        (0xae, 0xaa, 0x1f4),
        (0xa6, 0xa2, 0x260),
    ]
    .into_iter()
    .flat_map(|(high, low, offset)| {
        let value = frequency + offset;
        [(0, high, (value >> 8) as u8), (0, low, value as u8)]
    })
    .collect();
    assert_eq!(writes[after_mode + 1..after_mode + 9], expected[..]);
}

#[test]
fn an_fm3_selector_past_the_table_is_an_error() {
    let machine = run(
        Vec::new(),
        vec![SoundTrack::fm(2, vec![0xfe, 0, 1, 2, 4, 0xf2])],
        1,
    );
    assert_eq!(
        machine.last_error(),
        Some(&SequenceError::InvalidFm3Selector { value: 4 })
    );
}

/// `FF 00` with a non-zero type has four more operands, not five: the note
/// after them plays.
#[test]
fn pan_animation_consumes_four_operands() {
    let machine = &mut run(
        vec![FmVoice::fixture()],
        vec![SoundTrack::fm(
            0,
            vec![0xef, 0, 0xff, 0, 1, 2, 1, 3, 3, 0x81, 1, 0xf2],
        )],
        1,
    );
    assert!(machine.last_error().is_none());
    assert_eq!(key_ons(&machine.take_register_log()), vec![(0, 0xf0)]);
}

/// A track on the noise channel (`$E0`) sends its frequency to tone 3 and
/// its volume to the noise attenuator; `F3` moves a PSG track there.
#[test]
fn the_noise_channel_uses_tone_three_for_its_frequency() {
    let machine = &mut run(Vec::new(), vec![SoundTrack::psg(3, vec![0x81, 1, 0xf2])], 1);
    assert!(machine.last_error().is_none());
    assert_eq!(psg(&machine.take_register_log()), vec![0xc6, 0x35, 0xf0]);

    let machine = &mut run(
        Vec::new(),
        vec![SoundTrack::psg(2, vec![0xf3, 0xe7, 0x81, 1, 0xf2])],
        1,
    );
    assert_eq!(
        psg(&machine.take_register_log()),
        vec![0xe7, 0xc6, 0x35, 0xf0]
    );
}

/// `SendFMIns` adds the volume to the algorithm's carriers only, as a byte
/// add that wraps; `RefreshFMVol` rewrites only carriers and skips one whose
/// level plus volume carries out of the byte.
#[test]
fn volume_moves_only_carriers() {
    // Algorithm 4: the carriers are operators 2 and 4 ($48, $4C).
    let machine = &mut run(
        vec![voice(4, [0x10, 0x11, 0x80, 0xfd])],
        vec![SoundTrack::fm(0, vec![0xef, 0, 0xe6, 0x02, 0x81, 1, 0xf2]).volume(4)],
        1,
    );
    let levels_written: Vec<(u8, u8)> = ym(&machine.take_register_log())
        .into_iter()
        .filter(|(_, register, _)| (0x40..=0x4f).contains(register))
        .map(|(_, register, value)| (register, value))
        .collect();
    assert_eq!(
        levels_written,
        vec![
            (0x40, 0x10),
            (0x48, 0x15),
            (0x44, 0x80),
            (0x4c, 0x01),
            (0x48, 0x17),
        ]
    );
}

/// `cfE5_ChgPFMVol`: an FM track takes the second operand, a PSG track the
/// first.
#[test]
fn e5_routes_its_operands_by_track_kind() {
    let fm = &mut run(
        vec![voice(7, [0x10; 4])],
        vec![SoundTrack::fm(0, vec![0xef, 0, 0xe5, 0x01, 0xfc, 0x81, 1, 0xf2]).volume(8)],
        1,
    );
    let refreshed: Vec<u8> = ym(&fm.take_register_log())
        .into_iter()
        .filter(|(_, register, _)| (0x40..=0x4f).contains(register))
        .map(|(_, _, value)| value)
        .collect();
    assert_eq!(refreshed[4..], [0x14; 4]);

    let tone = &mut run(
        Vec::new(),
        vec![SoundTrack::psg(0, vec![0xe5, 0x02, 0xf0, 0x81, 1, 0xf2]).volume(1)],
        1,
    );
    assert_eq!(psg(&tone.take_register_log()).last(), Some(&0x93));
}

/// A duration byte with no note re-sounds the current note, and a note with
/// no duration byte keeps the track's last length.
#[test]
fn duration_bytes_re_strike_and_lengths_carry() {
    let machine = &mut run(
        vec![FmVoice::fixture()],
        vec![SoundTrack::fm(0, vec![0xef, 0, 0x81, 2, 2, 0x85, 0xf2])],
        7,
    );
    let log = machine.take_register_log();
    assert_eq!(key_ons(&log), vec![(0, 0xf0), (2, 0xf0), (4, 0xf0)]);
    let last_key_off = log
        .iter()
        .rfind(|write| write.register == 0x28 && write.value == 0)
        .expect("F2 keys off");
    assert_eq!(last_key_off.tick, 6);
}

#[test]
fn a_psg_rest_silences_the_channel() {
    let machine = &mut run(
        Vec::new(),
        vec![SoundTrack::psg(1, vec![0x81, 1, 0x80, 1, 0xf2])],
        2,
    );
    assert_eq!(
        psg(&machine.take_register_log()),
        vec![0xa6, 0x35, 0xb0, 0xbf]
    );
}

/// A dispatch inside a tick must not schedule a second tick on the next
/// frame: one tick's worth of frames is one tick.
#[test]
fn a_dispatched_song_ticks_once_per_tick_of_frames() {
    let music = SoundSequence::new(
        0x81,
        0,
        vec![FmVoice::fixture()],
        Vec::new(),
        vec![SoundTrack::fm(0, vec![0xef, 0, 0x81, 0x7f, 0xf2])],
    );
    let mut machine = SoundMachine::new();
    machine.load_bank(SoundBank::new(vec![music], Vec::new()));
    machine.play(0x81);
    let _ = machine.render_frames(SAMPLES_PER_TICK);
    assert_eq!(machine.tick_count(), 1);
}

/// When an SFX hands its channel back, the music track's voice is sent again
/// and nothing is keyed on until the track's next note.
#[test]
fn a_released_channel_gets_its_music_voice_back() {
    let music = SoundSequence::new(
        0x81,
        0,
        vec![voice(1, [0x10; 4])],
        Vec::new(),
        vec![SoundTrack::fm(0, vec![0xef, 0, 0x81, 0x7f, 0xf2])],
    );
    let sfx = SoundSequence::new(
        0xb5,
        0,
        vec![voice(2, [0x10; 4])],
        Vec::new(),
        vec![SoundTrack::fm(0, vec![0xef, 0, 0x85, 1, 0xf2])],
    );
    let mut machine = SoundMachine::with_register_trace();
    machine.load_bank(SoundBank::new(vec![music, sfx], Vec::new()));
    machine.play(0x81);
    let _ = machine.tick();
    machine.play(0xb5);
    let _ = machine.tick();
    let _ = machine.tick();
    assert!(machine.last_error().is_none());
    let log = machine.take_register_log();
    let algorithms: Vec<u8> = log
        .iter()
        .filter(|write| write.register == 0xb0)
        .map(|write| write.value)
        .collect();
    assert_eq!(algorithms, vec![1, 2, 1]);
    assert_eq!(key_ons(&log), vec![(0, 0xf0), (1, 0xf0)]);
}

#[test]
fn a_song_that_cannot_get_its_channels_is_reported() {
    let tracks = (0..7)
        .map(|_| SoundTrack::fm_auto(vec![0x81, 1, 0xf2]))
        .collect();
    let music = SoundSequence::new(0x81, 0, Vec::new(), Vec::new(), tracks);
    let mut machine = SoundMachine::new();
    machine.load_bank(SoundBank::new(vec![music], Vec::new()));
    assert!(machine.last_error().is_none());
    machine.play(0x81);
    let _ = machine.tick();
    assert!(matches!(
        machine.last_error(),
        Some(SequenceError::InvalidChannel { .. })
    ));
}
