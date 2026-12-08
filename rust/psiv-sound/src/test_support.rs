//! Shared test fixtures for `psiv-sound` chip-register trace tests.

use crate::{Chip, FmVoice, RegisterWrite, SoundBank, SoundMachine, SoundSequence, SoundTrack};

pub(crate) fn sequence(id: u8, tempo: u8, tracks: Vec<SoundTrack>) -> SoundSequence {
    SoundSequence::new(id, tempo, vec![FmVoice::fixture()], Vec::new(), tracks)
}

/// Voice 0, then `count` notes `$81` of `length` frames, then `F2`.
pub(crate) fn fm_notes(length: u8, count: usize) -> Vec<u8> {
    let mut bytes = vec![0xef, 0x00];
    bytes.extend(raw_notes(length, count));
    bytes
}

/// `count` notes `$81` of `length` frames, then `F2`.
pub(crate) fn raw_notes(length: u8, count: usize) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(count * 2 + 1);
    for _ in 0..count {
        bytes.extend([0x81, length]);
    }
    bytes.push(0xf2);
    bytes
}

pub(crate) fn run_bank(
    bank: SoundBank,
    initial_play: Option<u8>,
    queued: &[(u64, u8)],
    ticks: u64,
) -> SoundMachine {
    let mut machine = SoundMachine::with_register_trace();
    machine.load_bank(bank);
    if let Some(id) = initial_play {
        machine.play(id);
    }
    for tick in 0..ticks {
        for &(_, id) in queued.iter().filter(|(at, _)| *at == tick) {
            machine.play(id);
        }
        let _ = machine.tick();
    }
    machine
}

pub(crate) fn trace_bank(
    bank: SoundBank,
    initial_play: Option<u8>,
    queued: &[(u64, u8)],
    ticks: u64,
) -> Vec<RegisterWrite> {
    let mut machine = run_bank(bank, initial_play, queued, ticks);
    assert!(machine.last_error().is_none(), "{:?}", machine.last_error());
    machine.take_register_log()
}

pub(crate) fn run_sequence(sequence: SoundSequence, ticks: usize) -> SoundMachine {
    let mut machine = SoundMachine::with_register_trace();
    machine.load(sequence);
    machine.start();
    for _ in 0..ticks {
        let _ = machine.tick();
    }
    machine
}

pub(crate) fn trace_sequence(sequence: SoundSequence, ticks: usize) -> Vec<RegisterWrite> {
    let mut machine = run_sequence(sequence, ticks);
    assert!(machine.last_error().is_none(), "{:?}", machine.last_error());
    machine.take_register_log()
}

pub(crate) fn key_ons_for(log: &[RegisterWrite], code: u8) -> Vec<u64> {
    log.iter()
        .filter(|write| write.chip == Chip::Ym2612 && write.register == 0x28)
        .filter(|write| write.value == 0xf0 | code)
        .map(|write| write.tick)
        .collect()
}

pub(crate) fn ym_writes(log: &[RegisterWrite]) -> Vec<(u8, u8, u8)> {
    log.iter()
        .filter(|write| write.chip == Chip::Ym2612)
        .map(|write| (write.port, write.register, write.value))
        .collect()
}

pub(crate) fn ym_port_reg(log: &[RegisterWrite], port: u8, register: u8) -> Vec<(u64, u8)> {
    log.iter()
        .filter(|write| write.chip == Chip::Ym2612)
        .filter(|write| write.port == port && write.register == register)
        .map(|write| (write.tick, write.value))
        .collect()
}

pub(crate) fn ym_reg(log: &[RegisterWrite], register: u8) -> Vec<(u8, u8)> {
    log.iter()
        .filter(|write| write.chip == Chip::Ym2612 && write.register == register)
        .map(|write| (write.port, write.value))
        .collect()
}
