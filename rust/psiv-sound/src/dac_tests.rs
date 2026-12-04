//! The Z80 DAC driver's side of the mailbox (`ps4.dac_driver.asm`).

use super::{raw_sample_t_states, scale, volume_sample_t_states};
use crate::{
    Chip, DacSample, FmVoice, RegisterWrite, SAMPLE_RATE, SoundBank, SoundMachine, SoundSequence,
    SoundTrack,
};

const FRAMES_PER_TICK: usize = (SAMPLE_RATE / crate::DRIVER_TICK_HZ) as usize;

fn bank(track: SoundTrack) -> SoundBank {
    SoundBank::new(
        vec![SoundSequence::new(
            0x81,
            0,
            vec![FmVoice::fixture()],
            Vec::new(),
            vec![track],
        )],
        vec![
            DacSample {
                id: 0x81,
                bytes: vec![0xff, 0x00, 0x90, 0x10],
            },
            DacSample {
                id: 0x82,
                bytes: vec![0x11, 0x22, 0x33, 0x44],
            },
        ],
    )
}

/// Plays `track` as music `$81` for `ticks` driver ticks of frames.
fn play(track: SoundTrack, ticks: usize) -> Vec<RegisterWrite> {
    let mut machine = SoundMachine::with_register_trace();
    machine.load_bank(bank(track));
    machine.play(0x81);
    let _ = machine.render_frames(FRAMES_PER_TICK * ticks);
    assert!(machine.last_error().is_none(), "{:?}", machine.last_error());
    machine.take_register_log()
}

fn ym(log: &[RegisterWrite], register: u8) -> Vec<(u8, u8)> {
    log.iter()
        .filter(|write| write.chip == Chip::Ym2612 && write.register == register)
        .map(|write| (write.port, write.value))
        .collect()
}

fn dac_track(bytes: Vec<u8>) -> SoundTrack {
    SoundTrack::fm(5, bytes).dac()
}

/// The Z80 enables the DAC with `$2B` on port 0, pans it with `$B6` on port
/// 1, and with a positive `$1F01` writes the sample bytes to `$2A` raw,
/// whatever the volume.
#[test]
fn a_raw_sample_is_enabled_panned_and_written_unchanged() {
    let log = play(
        SoundTrack::fm(0, vec![0xe3, 0x01, 0xfc, 0x05, 0xee, 0x01, 0x7f]),
        1,
    );
    assert_eq!(ym(&log, 0x2b), vec![(0, 0x80)]);
    assert_eq!(ym(&log, 0xb6), vec![(1, 0xc0)]);
    assert_eq!(
        ym(&log, 0x2a),
        vec![(0, 0xff), (0, 0x00), (0, 0x90), (0, 0x10)]
    );
}

/// `$1F01 = 0` keeps the Z80 in `zReadyLoop`: a request waits until `E3`
/// enables the DAC.
#[test]
fn a_request_waits_for_the_dac_to_be_enabled() {
    let log = play(
        SoundTrack::fm(0, vec![0xee, 0x01, 0x01, 0xe3, 0x01, 0x7f]),
        2,
    );
    let first_write = log
        .iter()
        .find(|write| write.register == 0x2b)
        .expect("the sample starts once enabled");
    assert_eq!(first_write.tick, 2);
}

/// `zDAC_VolCtrl`: a negative `$1F01` scales each byte by `$1F03`.
#[test]
fn a_volume_controlled_sample_is_scaled() {
    let log = play(
        SoundTrack::fm(0, vec![0xe3, 0xff, 0xfc, 0x0f, 0xee, 0x01, 0x7f]),
        1,
    );
    assert_eq!(
        ym(&log, 0x2a),
        vec![(0, 0xf4), (0, 0x0b), (0, 0x8f), (0, 0x1a)]
    );
}

#[test]
fn the_volume_transform_follows_the_z80_shifts() {
    for raw in 0..=0xff {
        assert_eq!(scale(raw, 0x10), raw, "volume $10 plays {raw:#04x} raw");
    }
    // $7F halved four times: $3F + $1F + $0F + $07 = $74.
    assert_eq!(scale(0xff, 0x0f), 0xf4);
    assert_eq!(scale(0x00, 0x0f), 0x0b);
    assert_eq!(scale(0x90, 0x0f), 0x8f);
    assert_eq!(scale(0x10, 0x0f), 0x1a);
    assert_eq!(scale(0xff, 0x00), 0x80);
    assert_eq!(scale(0x00, 0x00), 0x7f);
    // Volume 8: only the first halving is added.
    assert_eq!(scale(0xff, 0x08), 0x80 + 0x3f);
}

/// In pitch mode every DAC-track note, and every duration byte after one,
/// re-sends the saved sound (`loc_D01A0`), so each strikes the drum again.
#[test]
fn every_dac_note_strikes_the_saved_sound() {
    let log = play(dac_track(vec![0xe3, 0x01, 0xee, 0x01, 0x97, 2, 2, 0xf2]), 4);
    let starts: Vec<u64> = log
        .iter()
        .filter(|write| write.register == 0x2b)
        .map(|write| write.tick)
        .collect();
    assert_eq!(starts, vec![1, 3]);
}

/// `FD 01` makes DAC-track notes choose the sound: `$82` plays sample `$82`.
#[test]
fn sound_mode_notes_pick_the_sample() {
    let log = play(dac_track(vec![0xe3, 0x01, 0xfd, 0x01, 0x82, 0x7f]), 1);
    assert_eq!(
        ym(&log, 0x2a),
        vec![(0, 0x11), (0, 0x22), (0, 0x33), (0, 0x44)]
    );
}

/// A `$80` rest on the DAC track mutes the looping sample (`MuteDAC`). The
/// volume-controlled loop ignores the pitch, so only the mute stops it there;
/// the raw loop is also stopped by the rest's pitch of `$80`.
#[test]
fn a_dac_rest_mutes_the_sample() {
    for volume_control in [0x01, 0xff] {
        let mut machine = SoundMachine::with_register_trace();
        machine.load_bank(bank(dac_track(vec![
            0xe3,
            volume_control,
            0xe4,
            0x01,
            0xee,
            0x01,
            0x97,
            2,
            0x80,
            0x7f,
        ])));
        machine.play(0x81);
        let _ = machine.render_frames(FRAMES_PER_TICK);
        let _ = machine.take_register_log();
        // The rest is read on the tick that starts the third tick of frames.
        let _ = machine.render_frames(FRAMES_PER_TICK * 2);
        let log = machine.take_register_log();
        let last_sample_tick = log
            .iter()
            .filter(|write| write.register == 0x2a)
            .map(|write| write.tick)
            .max();
        assert_eq!(last_sample_tick, Some(2), "$1F01 = {volume_control:#04x}");
    }
}

/// `zPitchJumpTbl`'s NOP runs fall through into one another, so pitch `$81`
/// waits all 362 NOPs before `zDoDACSample` and `$9D` waits 2. Each pitch
/// used to wait only its own run, playing drums about five times too fast.
#[test]
fn raw_rates_count_every_nop_through_to_the_sample_write() {
    assert_eq!(raw_sample_t_states(0x81), 339 + 4 * 362);
    assert_eq!(raw_sample_t_states(0x9d), 339 + 4 * 2);
    // `$97`, the most used drum pitch: 37 NOPs, about 7.3 kHz.
    assert_eq!(raw_sample_t_states(0x97), 339 + 4 * 37);
}

/// `zDAC_VolCtrl` never reads `$1F02`; its rate follows its own length.
#[test]
fn the_volume_controlled_rate_follows_the_loop_length() {
    assert_eq!(volume_sample_t_states(0x0f), 355 + 4 * 27);
    assert_eq!(volume_sample_t_states(0x00), 355 + 4 * 28);
    assert_eq!(volume_sample_t_states(0x10), 355 + 4 * 28 + 2);
}

/// The volume-controlled loop plays at its own rate whatever the pitch: at
/// volume `$0F` that is 463 T-states, about 129 samples a frame, where the
/// default pitch `$81` would give the raw loop about 33.
#[test]
fn a_volume_controlled_sample_ignores_the_pitch_rate() {
    let mut machine = SoundMachine::with_register_trace();
    machine.load_bank(bank(SoundTrack::fm(
        0,
        vec![0xe3, 0xff, 0xfc, 0x0f, 0xe4, 0x01, 0xee, 0x01, 0x7f],
    )));
    machine.play(0x81);
    let _ = machine.render_frames(FRAMES_PER_TICK);
    let _ = machine.take_register_log();
    let _ = machine.render_frames(FRAMES_PER_TICK);
    let samples = ym(&machine.take_register_log(), 0x2a).len();
    assert!(
        (125..=132).contains(&samples),
        "{samples} samples in a frame"
    );
}
