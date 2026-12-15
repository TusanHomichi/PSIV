//! Exercise the live chip bank on local inputs without starting a client.

use std::sync::OnceLock;

use psiv_data::GameData;
use psiv_sound::{Chip, DRIVER_TICK_HZ, RegisterWrite, SAMPLE_RATE, SoundBank, SoundMachine};

fn piata_bank() -> Option<&'static SoundBank> {
    static BANK: OnceLock<Option<SoundBank>> = OnceLock::new();
    BANK.get_or_init(|| {
        let pack = psiv_testkit::runtime_pack("manifest.json")?;
        let data = GameData::load(&pack).expect("retail pack loads");
        Some(SoundBank::try_from(data.sound()).expect("sound records resolve"))
    })
    .as_ref()
}

fn real_track_log() -> Option<Vec<RegisterWrite>> {
    let bank = piata_bank()?;
    let mut machine = SoundMachine::with_register_trace();
    machine.load_bank(bank.clone());
    machine.play(0x84);
    let frames = (SAMPLE_RATE / DRIVER_TICK_HZ) as usize * 3;
    let _ = machine.render_frames(frames);
    assert!(
        machine.last_error().is_none(),
        "real track failed: {:?}",
        machine.last_error()
    );
    Some(machine.take_register_log())
}

#[test]
fn real_piata_track_first_ticks_are_deterministic_and_include_dac() {
    let Some(first) = real_track_log() else {
        return;
    };
    let second = real_track_log().unwrap();
    assert_eq!(first, second);
    assert!(first.iter().any(|write| {
        write.chip == Chip::Ym2612 && write.register == 0x2b && write.value == 0x80
    }));
    assert!(
        first
            .iter()
            .any(|write| write.chip == Chip::Ym2612 && write.register == 0x2a)
    );
}

#[test]
fn debug_track_bank_contains_the_pack_path() {
    let Some(bank) = piata_bank() else { return };
    assert!(bank.sequences.iter().any(|sequence| sequence.id == 0x84));
    assert!(bank.sequences.iter().any(|sequence| sequence.id == 0xf2));
}

#[test]
fn every_extracted_record_can_start_three_driver_ticks() {
    let Some(bank) = piata_bank() else { return };
    let ids: Vec<u8> = bank.sequences.iter().map(|sequence| sequence.id).collect();
    let frames = (SAMPLE_RATE / DRIVER_TICK_HZ) as usize * 3;
    for id in ids {
        let mut machine = SoundMachine::new();
        machine.load_bank(bank.clone());
        machine.play(id);
        let _ = machine.render_frames(frames);
        assert!(
            machine.last_error().is_none(),
            "extracted record {id:#04x} failed: {:?}",
            machine.last_error()
        );
    }
}

/// Renders `seconds` of one retail record as raw PCM bits.
fn retail_pcm(
    bank: &SoundBank,
    machine: &mut SoundMachine,
    id: u8,
    seconds: usize,
) -> Vec<(u32, u32)> {
    machine.load_bank(bank.clone());
    machine.play(id);
    let pcm = machine
        .render_frames(SAMPLE_RATE as usize * seconds)
        .into_iter()
        .map(|frame| (frame.left.to_bits(), frame.right.to_bits()))
        .collect();
    assert!(machine.last_error().is_none(), "{:?}", machine.last_error());
    pcm
}

fn audible(pcm: &[(u32, u32)]) -> bool {
    pcm.iter()
        .any(|&(left, right)| f32::from_bits(left) != 0.0 || f32::from_bits(right) != 0.0)
}

fn run_ticks(machine: &mut SoundMachine, ticks: usize) {
    for _ in 0..ticks {
        let _ = machine.tick();
    }
}

/// The last value each tick wrote to one YM register: what the channel
/// plays with that frame.
fn ym_settled(log: &[RegisterWrite], port: u8, register: u8) -> Vec<u8> {
    let mut settled: Vec<(u64, u8)> = Vec::new();
    for write in log.iter().filter(|write| {
        write.chip == Chip::Ym2612 && write.port == port && write.register == register
    }) {
        match settled.last_mut() {
            Some(last) if last.0 == write.tick => last.1 = write.value,
            _ => settled.push((write.tick, write.value)),
        }
    }
    settled.into_iter().map(|(_, value)| value).collect()
}

/// FM4's writes: its key-on/off and its registers (port 1, channel 0).
fn fm4_writes(log: &[RegisterWrite]) -> Vec<(u8, u8)> {
    log.iter()
        .filter(|write| write.chip == Chip::Ym2612)
        .filter(|write| {
            (write.register == 0x28 && write.value & 0x07 == 4)
                || (write.port == 1 && write.register >= 0x30 && write.register & 3 == 0)
        })
        .map(|write| (write.register, write.value))
        .collect()
}

/// Every retail record runs a minute of driver ticks without a sequence
/// error: the 52 songs `$81-$B4` on their own, the 67 effects `$B5-$F7`
/// and the 3 special effects `$F8-$FA` over `$91`, and `$FB` and `$FD`
/// over `$91` with `$F9` playing.
#[test]
fn every_retail_sound_runs_a_minute_without_an_error() {
    let Some(bank) = piata_bank() else { return };
    let ids: Vec<u8> = bank.sequences.iter().map(|sequence| sequence.id).collect();
    let count =
        |range: std::ops::RangeInclusive<u8>| ids.iter().filter(|id| range.contains(id)).count();
    assert_eq!(
        (count(0x81..=0xb4), count(0xb5..=0xf7), count(0xf8..=0xfa)),
        (52, 67, 3)
    );
    for id in ids.iter().copied().chain([0xfb, 0xfd]) {
        let mut machine = SoundMachine::new();
        machine.load_bank(bank.clone());
        if id > 0xb4 {
            machine.play(0x91);
            run_ticks(&mut machine, 60);
        }
        if id > 0xfa {
            machine.play(0xf9);
            run_ticks(&mut machine, 60);
        }
        machine.play(id);
        run_ticks(&mut machine, 60 * 60);
        assert!(
            machine.last_error().is_none(),
            "{id:#04x}: {:?}",
            machine.last_error()
        );
    }
}

/// The only retail pan animation, `FF 00 01 02 01 03 03` (`$91` FM3,
/// `$92` FM5, `$95` FM3): type 1 moves `$B4`'s L/R bits one step every
/// three notes, through table 2 and on into table 3's first byte, so the
/// channel's notes go `$C0`, `$80`, `$C0`, `$40` three at a time. A voice
/// change (`SetVoice`) rewrites `$B4` from `$27(a5)` before the note's
/// step in the same frame, so each frame's last write is the one heard.
#[test]
fn retail_pan_animation_moves_the_channel_note_by_note() {
    let Some(bank) = piata_bank() else { return };
    const CYCLE: [u8; 4] = [0x80, 0xc0, 0x40, 0xc0];
    for (id, port, register) in [(0x91, 0, 0xb6), (0x92, 1, 0xb5), (0x95, 0, 0xb6)] {
        let mut machine = SoundMachine::with_register_trace();
        machine.load_bank(bank.clone());
        machine.play(id);
        run_ticks(&mut machine, 60 * 30);
        assert!(machine.last_error().is_none(), "{:?}", machine.last_error());
        let pans = ym_settled(&machine.take_register_log(), port, register);
        let first = pans
            .iter()
            .position(|&value| value & 0xc0 == 0x80)
            .unwrap_or_else(|| panic!("{id:#04x} never panned: {pans:x?}"));
        let steps = &pans[first..];
        assert!(steps.len() >= 48, "{id:#04x}: {pans:x?}");
        for (note, value) in steps.iter().enumerate() {
            assert_eq!(
                value & 0xc0,
                CYCLE[note / 3 % 4],
                "{id:#04x} note {note}: {steps:x?}"
            );
        }
    }
}

/// A retail special effect (`$F8-$FA`, all on FM4) over `$91` holds the
/// song's FM4: the channel hears exactly what it hears with no song
/// playing. `$FD` then gives FM4 back and the song's FM4 notes return,
/// while on its own the effect leaves FM4 silent.
#[test]
fn retail_special_effects_hold_fm4_until_fd() {
    let Some(bank) = piata_bank() else { return };
    for id in 0xf8..=0xfa {
        let mut over = SoundMachine::with_register_trace();
        over.load_bank(bank.clone());
        over.play(0x91);
        run_ticks(&mut over, 120);
        let _ = over.take_register_log();
        over.play(id);
        run_ticks(&mut over, 240);
        let during = over.take_register_log();
        over.play(0xfd);
        run_ticks(&mut over, 600);
        let after = over.take_register_log();
        assert!(over.last_error().is_none(), "{:?}", over.last_error());

        let mut alone = SoundMachine::with_register_trace();
        alone.load_bank(bank.clone());
        alone.play(id);
        run_ticks(&mut alone, 240);
        let alone_during = alone.take_register_log();
        alone.play(0xfd);
        run_ticks(&mut alone, 600);
        let alone_after = alone.take_register_log();

        assert!(!fm4_writes(&during).is_empty(), "{id:#04x}");
        assert_eq!(fm4_writes(&during), fm4_writes(&alone_during), "{id:#04x}");
        let key_ons = |log: &[RegisterWrite]| {
            fm4_writes(log)
                .into_iter()
                .filter(|&(register, value)| register == 0x28 && value == 0xf4)
                .count()
        };
        assert!(key_ons(&after) > 0, "{id:#04x}: the song's FM4 stayed held");
        assert_eq!(key_ons(&alone_after), 0, "{id:#04x}");
    }
}

/// `$FB` over a retail song fades it and ends in `StopAllSound`: half a
/// second later nothing writes but the DAC finishing its sample.
#[test]
fn a_retail_fade_ends_in_silence() {
    let Some(bank) = piata_bank() else { return };
    let mut machine = SoundMachine::with_register_trace();
    machine.load_bank(bank.clone());
    machine.play(0x84);
    run_ticks(&mut machine, 120);
    machine.play(0xfb);
    // Fourteen raises every other frame, then `StopAllSound` at +30.
    run_ticks(&mut machine, 31);
    let fading = machine.take_register_log();
    assert!(machine.last_error().is_none(), "{:?}", machine.last_error());
    assert!(
        fading
            .iter()
            .any(|write| write.chip == Chip::Ym2612 && write.register == 0x2b),
        "the fade never reached StopAllSound"
    );
    run_ticks(&mut machine, 30);
    let after: Vec<_> = machine
        .take_register_log()
        .into_iter()
        .filter(|write| write.register != 0x2a)
        .collect();
    assert!(after.is_empty(), "{after:?}");
}

/// #92: the live machine the bridge builds keeps no chip-write trace, and
/// tracing never changes one PCM bit. `$84` drives the DAC (YM `$2A`, the
/// write that grew the old always-on trace); `$F5` is a battle SFX.
#[test]
fn the_live_machine_keeps_no_trace_and_tracing_changes_no_pcm() {
    let Some(bank) = piata_bank() else { return };
    for (id, dac) in [(0x84, true), (0xf5, false)] {
        let mut traced = SoundMachine::with_register_trace();
        let mut live = SoundMachine::new();
        let traced_pcm = retail_pcm(bank, &mut traced, id, 3);
        let live_pcm = retail_pcm(bank, &mut live, id, 3);
        let log = traced.take_register_log();
        assert!(!log.is_empty(), "{id:#04x} wrote nothing");
        if dac {
            assert!(
                log.iter()
                    .any(|write| write.chip == Chip::Ym2612 && write.register == 0x2a),
                "{id:#04x} never wrote the DAC"
            );
        }
        assert!(audible(&traced_pcm), "{id:#04x} rendered silence");
        assert_eq!(live.register_log().writes(), None);
        assert_eq!(traced_pcm, live_pcm, "the trace changed {id:#04x}'s PCM");
    }
}
