use self::Event::{Load, Start, Stop};
use super::Channel::{Effect, Music};
use super::Playback::{Chip, External};
use super::*;
use crate::{SOUND_STOP_ALL, SoundMachine, SoundSequence};
use psiv_data::sound::SOUND_FORMAT_VERSION;
use psiv_data::{AudioSettings, AudioSourceMode, PackOverlay, SoundFiles};
use psiv_testkit::{TempDir, scratch_dir};
use std::{fs, path::Path};

#[derive(Debug, PartialEq, Eq)]
enum Event {
    Load(Channel, String),
    Start(Channel, u8),
    Stop(Channel),
}

fn load_event(ch: Channel, name: &str) -> Event {
    Load(ch, name.into())
}

#[derive(Default)]
struct Spy {
    events: Vec<Event>,
    fail: bool,
}

impl ExternalAudio for Spy {
    type Stream = u8;
    fn load(&mut self, ch: Channel, path: &Path) -> Option<u8> {
        self.events
            .push(Load(ch, path.file_name()?.to_str()?.into()));
        (!self.fail).then_some(self.events.len() as u8)
    }
    fn start(&mut self, ch: Channel, stream: u8) {
        self.events.push(Start(ch, stream));
    }
    fn stop(&mut self, ch: Channel) {
        self.events.push(Stop(ch));
    }
}

struct Harness {
    dir: TempDir,
    pack: PackOverlay,
    settings: AudioSettings,
    router: CueRouter,
    machine: SoundMachine,
    spy: Spy,
}

impl Harness {
    fn new(label: &str) -> Self {
        let dir = scratch_dir(label);
        for rel in ["bgm/0x81.ogg", "bgm/0x84.ogg", "sfx/0xB5.wav"] {
            let p = dir.join("audio").join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, b"stub").unwrap();
        }
        Self {
            pack: PackOverlay::base(dir.path()),
            dir,
            settings: AudioSettings::default(),
            router: CueRouter::new(&SoundFiles::default()),
            machine: SoundMachine::new(),
            spy: Spy::default(),
        }
    }
    fn play(&mut self, id: u8) -> Playback {
        self.router.play(
            id,
            &self.settings,
            &self.pack,
            &mut self.machine,
            &mut self.spy,
        )
    }
    fn check(&mut self, id: u8, expected: Playback, want: &[Event]) {
        assert_eq!(self.play(id), expected);
        assert_eq!(std::mem::take(&mut self.spy.events), want);
    }
    fn reset(&mut self, want: &[Event]) {
        self.router.reset(&SoundFiles::default(), &mut self.spy);
        assert_eq!(std::mem::take(&mut self.spy.events), want);
    }
    fn prime(&mut self, ids: &[u8]) {
        self.spy.fail = false;
        for &id in ids {
            assert_eq!(self.play(id), External);
        }
        self.spy.events.clear();
    }
    fn ac_span(&mut self, skip: usize) -> f32 {
        let (mut lo, mut hi) = (f32::INFINITY, f32::NEG_INFINITY);
        for f in &self.machine.render_frames(2_205)[skip..] {
            (lo, hi) = (lo.min(f.left), hi.max(f.left));
        }
        hi - lo
    }
    fn check_symbol_bank(&mut self, files: &SoundFiles) {
        let song = format!("{}.ogg", files.music(0xB4).unwrap().symbol);
        let special = format!("{}.wav", files.sfx(0xF8).unwrap().symbol);
        for (folder, name) in [("bgm", &song), ("sfx", &special)] {
            fs::write(self.dir.join("audio").join(folder).join(name), b"stub").unwrap();
        }
        self.router.reset(files, &mut self.spy);
        self.check(0xB4, External, &[load_event(Music, &song), Start(Music, 1)]);
        self.check(
            0xF8,
            External,
            &[load_event(Effect, &special), Start(Effect, 1)],
        );
        self.check(0xFC, Chip, &[]);
        self.check(0xFD, Chip, &[Stop(Effect)]);
        self.reset(&[Stop(Music)]);
        // No numeric overrides exist for these IDs in the synthetic pack.
        self.check(0xB4, Chip, &[]);
        self.check(0xF8, Chip, &[]);
    }
}

fn synthetic_sound_files(root: &Path) -> SoundFiles {
    let sound = root.join("sound");
    fs::create_dir_all(&sound).unwrap();
    let v = SOUND_FORMAT_VERSION;
    let rom = r#"{"sha256":"","size_bytes":0}"#;
    let region = r#"{"source_label":"","rom_offset":"","size_bytes":0,"raw_file":"","raw_sha256":"","raw_hex":""}"#;
    let raw = r#"{"rom_offset":"","end_offset_exclusive":"","size_bytes":0,"raw_file":"raw.bin","raw_sha256":""}"#;
    let record = |id: u8, sym: &str, hdr: &str| {
        format!(
            r#"{{"id":{id},"id_hex":"0x{id:02X}","symbol":"{sym}","record":{raw},"header":{hdr},"voices":[],"tracks":[]}}"#
        )
    };
    let music_rec = record(
        0xB4,
        "SynthHighBgm",
        r#"{"voice_table_relative":0,"voice_table_rom_offset":"","fm_channel_count":0,"psg_channel_count":0,"tick_multiplier":1,"tempo_reload":0,"header_size_bytes":0,"voice_count":0,"voice_padding_bytes":0}"#,
    );
    let sfx_rec = record(
        0xF8,
        "SynthSpecialSfx",
        r#"{"voice_table_relative":0,"voice_table_rom_offset":"","tick_multiplier":1,"track_count":0,"header_size_bytes":0,"voice_count":0,"voice_padding_bytes":0}"#,
    );
    let index = format!(r#"{{"format_version":{v}}}"#);
    let driver = format!(
        r#"{{"format_version":{v},"kind":"sound_driver","rom":{rom},"driver":{{"provenance":null,"timing":null,"command_vocabulary":null,"loop_commands":null,"fixed_constants":null,"regions":{{}},"envelopes":{{"modulation_control_bytes":{{}},"volume_control_bytes":{{}},"modulation":[],"volume":[]}},"pointer_tables":null,"dac":{{"z80_driver":{region},"bank_table":{region},"bank_table_entries":[],"bank_rom_bases":[],"table_entry_size_bytes":0,"table_word_encoding":"","banks":[]}}}}}}"#
    );
    let music = format!(
        r#"{{"format_version":{v},"kind":"music_records","rom":{rom},"records":{{"id_first":180,"records":[{music_rec}]}}}}"#
    );
    let sfx = format!(
        r#"{{"format_version":{v},"kind":"sfx_records","rom":{rom},"records":{{"regular":{{"id_first":181,"records":[]}},"special":{{"id_first":248,"records":[{sfx_rec}]}}}}}}"#
    );
    for (name, body) in [
        ("raw.bin", ""),
        ("index.json", index.as_str()),
        ("driver.json", driver.as_str()),
        ("music.json", music.as_str()),
        ("sfx.json", sfx.as_str()),
    ] {
        fs::write(sound.join(name), body).unwrap();
    }
    SoundFiles::load(root).unwrap()
}

#[test]
fn external_override_ordering_and_chip_tone_keep_or_stop() {
    let mut h = Harness::new("dispatch-order");
    h.machine.load(SoundSequence::fixture_tone());
    h.machine.start();
    assert!(h.ac_span(0) > 0.01);
    h.check(
        0xB5,
        External,
        &[load_event(Effect, "0xB5.wav"), Start(Effect, 1)],
    );
    assert!(h.ac_span(0) > 0.01);
    let bgm = [load_event(Music, "0x81.ogg"), Stop(Effect), Start(Music, 1)];
    h.check(0x81, External, &bgm);
    assert!(h.ac_span(1_000) < 1e-4);
    h.check(
        0xB5,
        External,
        &[load_event(Effect, "0xB5.wav"), Start(Effect, 1)],
    );
}

#[test]
fn synthetic_bank_routes_high_music_and_special_effects_by_symbol_until_reset() {
    let mut h = Harness::new("dispatch-synth-bank");
    let files = synthetic_sound_files(h.dir.path());
    h.check_symbol_bank(&files);
}

#[test]
fn the_loaded_bank_routes_high_music_and_special_effects_by_symbol_until_reset() {
    let Some(pack) = psiv_testkit::runtime_pack("sound/index.json") else {
        return;
    };
    let files = SoundFiles::load(&pack).unwrap();
    Harness::new("dispatch-bank").check_symbol_bank(&files);
}

#[test]
fn controls_and_reset_retire_matching_external_channels() {
    let mut h = Harness::new("dispatch-ctrl");
    h.prime(&[0x81, 0xB5]);
    for id in [0x00, 0x80, 0xFD, 0xFF] {
        h.check(id, Chip, &[]);
    }
    h.check(0xFC, Chip, &[Stop(Effect)]);
    h.check(0xFC, Chip, &[]);
    h.check(0xFB, Chip, &[Stop(Music)]);
    h.check(0xFB, Chip, &[]);
    h.prime(&[0x81, 0xB5]);
    h.check(SOUND_STOP_ALL, Chip, &[Stop(Music), Stop(Effect)]);
    h.prime(&[0x81, 0xB5]);
    h.reset(&[Stop(Music), Stop(Effect)]);
    h.reset(&[]);
    h.check(SOUND_STOP_ALL, Chip, &[]);
    h.prime(&[0xB5]);
    h.reset(&[Stop(Effect)]);
}

#[test]
fn decode_failure_missing_sample_and_chip_only_fall_back_to_chip() {
    let mut h = Harness::new("dispatch-fallback");
    h.machine.load(SoundSequence::fixture_tone());
    h.prime(&[0x81, 0xB5]);
    h.spy.fail = true;
    let fail = [load_event(Music, "0x84.ogg"), Stop(Music), Stop(Effect)];
    h.check(0x84, Chip, &fail);
    assert!(h.ac_span(0) > 0.01);
    h.prime(&[0x81]);
    h.spy.fail = true;
    h.check(0xB5, Chip, &[load_event(Effect, "0xB5.wav")]);
    h.prime(&[0x81, 0xB5]);
    h.check(0xB6, Chip, &[]);
    h.check(0x82, Chip, &[Stop(Music), Stop(Effect)]);
    h.prime(&[0x81, 0xB5]);
    h.settings.source_mode = AudioSourceMode::ChipOnly;
    h.check(0xB5, Chip, &[]);
    h.check(0x81, Chip, &[Stop(Music), Stop(Effect)]);
}
