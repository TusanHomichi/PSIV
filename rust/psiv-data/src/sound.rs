//! Typed loading for the extracted `runtime-pack/sound` records.
//!
//! This module stops at resolved cartridge data: raw track tails, local FM
//! voices, retail PSG volume and modulation envelope bytes, and DAC sample
//! banks. The sound crate
//! owns interpretation and chip output; this crate owns the pack schema and
//! file provenance; [`schema`] is the files' shape, shared with the pack
//! builder.

use serde::Deserialize;
use serde::de::DeserializeOwned;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub mod schema;

pub use schema::SOUND_FORMAT_VERSION;

/// The channel family named by an extracted track descriptor.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SoundTrackKind {
    /// YM2612 FM channel.
    Fm,
    /// SN76489 PSG channel.
    Psg,
}

/// One track with its raw command stream and resolved descriptor metadata.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SoundTrackRecord {
    /// FM or PSG family.
    pub kind: SoundTrackKind,
    /// Logical channel: FM `0..=5` for FM1..FM6 (the music DAC track is FM6),
    /// PSG `0..=2` for the tone channels and `3` for noise. Decoded from the
    /// SFX channel byte or the music descriptor's position.
    pub channel: u8,
    /// Complete raw record bytes, retained so relative calls can reach shared
    /// subroutines before the track pointer.
    pub bytes: Vec<u8>,
    /// Record-relative command cursor from the extracted track pointer.
    pub start_offset: usize,
    /// First statically referenced FM voice, if the track has one.
    pub initial_voice: Option<u8>,
    /// Initial transpose byte interpreted as signed two's-complement.
    pub initial_transpose: i8,
    /// Initial volume/attenuation byte.
    pub initial_volume: i8,
    /// PSG volume-envelope table index, if this is a PSG track.
    pub psg_envelope: Option<usize>,
    /// Modulation-envelope table index a music PSG descriptor starts with
    /// (its `+4` byte, 1-based, `0` for none), if it selects one.
    pub modulation_envelope: Option<usize>,
    /// Header tick multiplier.
    pub tick_multiplier: u8,
    /// True for the music DAC track, the first FM descriptor (`UpdateDACTrack`).
    pub dac: bool,
}

/// One extracted music or SFX record.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SoundRecord {
    /// Retail sound ID.
    pub id: u8,
    /// Retail symbol from the pointer table.
    pub symbol: String,
    /// The music header's tempo byte (`+5`), loaded into `$2(a6)` by
    /// `PlayMusic`; zero for an effect, which never sets the tempo.
    pub tempo: u8,
    /// Resolved local FM voice records.
    pub voices: Vec<Vec<u8>>,
    /// Resolved track descriptors and raw command tails.
    pub tracks: Vec<SoundTrackRecord>,
}

/// All extracted sound files in a runtime pack.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SoundFiles {
    music: BTreeMap<u8, SoundRecord>,
    sfx: BTreeMap<u8, SoundRecord>,
    volume_envelopes: Vec<Vec<u8>>,
    modulation_envelopes: Vec<Vec<u8>>,
    dac_samples: BTreeMap<u8, Vec<u8>>,
}

impl SoundFiles {
    /// Load `sound/` when present. Older synthetic packs without a sound
    /// directory remain valid and expose an empty sound set.
    pub fn load(pack_dir: &Path) -> Result<Self, crate::DataError> {
        Self::load_overlay(&crate::mods::PackOverlay::base(pack_dir))
    }

    /// Load `sound/` through a [`crate::PackOverlay`].
    pub fn load_overlay(overlay: &crate::mods::PackOverlay) -> Result<Self, crate::DataError> {
        let root = overlay.logical_path("sound");
        let index_path = overlay.logical_path("sound/index.json");
        if !overlay.is_file("sound/index.json") {
            if overlay_has_sound(overlay) {
                return Err(sound_error(index_path, "sound directory has no index.json"));
            }
            return Ok(Self::default());
        }
        // The game reads nothing from the index but its version.
        let index_text = overlay.read_text_data("sound/index.json")?;
        check_header(&index_path, &index_text)?;

        let driver: schema::DriverFile = read_file(overlay, "sound/driver.json")?;
        let envelopes = &driver.driver.envelopes;
        let volume_envelopes = load_envelopes(overlay, &root, &envelopes.volume, "volume")?;
        let modulation_envelopes =
            load_envelopes(overlay, &root, &envelopes.modulation, "modulation")?;
        let dac_samples = load_dac_samples(overlay, &driver.driver.dac)?;

        let music_path = overlay.logical_path("sound/music.json");
        let music_file: schema::MusicFile = read_file(overlay, "sound/music.json")?;
        let mut music = BTreeMap::new();
        for value in &music_file.records.records {
            let record = load_record(
                overlay,
                &root,
                value,
                value.header.tick_multiplier,
                value.header.tempo_reload,
                false,
            )?;
            insert_record(&mut music, record, &music_path)?;
        }

        let sfx_path = overlay.logical_path("sound/sfx.json");
        let sfx_file: schema::SfxFile = read_file(overlay, "sound/sfx.json")?;
        let mut sfx = BTreeMap::new();
        for group in [&sfx_file.records.regular, &sfx_file.records.special] {
            for value in &group.records {
                let record =
                    load_record(overlay, &root, value, value.header.tick_multiplier, 0, true)?;
                insert_record(&mut sfx, record, &sfx_path)?;
            }
        }

        Ok(Self {
            music,
            sfx,
            volume_envelopes,
            modulation_envelopes,
            dac_samples,
        })
    }

    /// Find an extracted music record.
    pub fn music(&self, id: u8) -> Option<&SoundRecord> {
        self.music.get(&id)
    }

    /// Find an extracted regular or special SFX record.
    pub fn sfx(&self, id: u8) -> Option<&SoundRecord> {
        self.sfx.get(&id)
    }

    /// All music records in retail ID order.
    pub fn music_records(&self) -> impl Iterator<Item = &SoundRecord> {
        self.music.values()
    }

    /// All SFX records in retail ID order.
    pub fn sfx_records(&self) -> impl Iterator<Item = &SoundRecord> {
        self.sfx.values()
    }

    /// Raw volume-envelope streams, indexed by the retail `F5` selector.
    pub fn volume_envelopes(&self) -> &[Vec<u8>] {
        &self.volume_envelopes
    }

    /// Raw modulation-envelope streams (`ModEnvPtrs`), indexed by the retail
    /// `F1`/`F4` selector minus one.
    pub fn modulation_envelopes(&self) -> &[Vec<u8>] {
        &self.modulation_envelopes
    }

    /// Raw DAC sample streams keyed by their Z80-visible sound ID (`$81..$91`).
    pub fn dac_samples(&self) -> impl Iterator<Item = (u8, &[u8])> {
        self.dac_samples
            .iter()
            .map(|(id, bytes)| (*id, bytes.as_slice()))
    }

    /// Whether this pack has no extracted sound records.
    pub fn is_empty(&self) -> bool {
        self.music.is_empty() && self.sfx.is_empty()
    }
}

fn load_record<H>(
    overlay: &crate::mods::PackOverlay,
    root: &Path,
    value: &schema::Record<H>,
    tick_multiplier: u8,
    tempo: u8,
    is_sfx: bool,
) -> Result<SoundRecord, crate::DataError> {
    let tick_multiplier = tick_multiplier.max(1);
    let raw_rel = format!("sound/{}", value.record.raw_file);
    let raw = overlay.read_bytes_data(&raw_rel)?;
    let voices = parse_voices(&value.voices, root)?;
    let tracks = value
        .tracks
        .iter()
        .map(|track| load_track(track, &raw, tick_multiplier, is_sfx, root))
        .collect::<Result<_, _>>()?;
    Ok(SoundRecord {
        id: value.id,
        symbol: value.symbol.clone(),
        tempo,
        voices,
        tracks,
    })
}

fn load_track(
    value: &schema::Track,
    raw: &[u8],
    tick_multiplier: u8,
    is_sfx: bool,
    root: &Path,
) -> Result<SoundTrackRecord, crate::DataError> {
    let initial = &value.initial;
    let offset = value.source.record_relative_offset as usize;
    if offset >= raw.len() {
        return Err(sound_error(
            root.to_owned(),
            format!("track pointer {offset} is outside its raw record"),
        ));
    }
    let (kind, channel, dac) = if is_sfx {
        let channel_byte = initial.channel_byte.ok_or_else(|| {
            sound_error(root.to_owned(), "channel_byte is not an unsigned integer")
        })?;
        let (kind, channel) =
            sfx_channel(channel_byte).map_err(|message| sound_error(root.to_owned(), message))?;
        (kind, channel, false)
    } else {
        music_channel(value.kind, value.index)
            .map_err(|message| sound_error(root.to_owned(), message))?
    };
    let initial_voice = value.instruments_used.first().copied();
    let psg_envelope = initial
        .volume_envelope
        .and_then(|value| value.checked_sub(1))
        .map(usize::from);
    let modulation_envelope = modulation_envelope(initial.modulation_envelope)
        .map_err(|message| sound_error(root.to_owned(), message))?;
    Ok(SoundTrackRecord {
        kind,
        channel,
        bytes: raw.to_vec(),
        start_offset: offset,
        initial_voice,
        initial_transpose: initial.transpose as i8,
        initial_volume: initial.volume as i8,
        psg_envelope,
        modulation_envelope,
        tick_multiplier,
        dac,
    })
}

/// A music PSG descriptor's `+4` byte, which `PlayMusic` copies to `$A(a5)`:
/// the low seven bits select a modulation envelope, 1-based. Bit 7 would
/// turn the `F0` sweep on with no `F0` behind it, so retail would read its
/// parameters through a null pointer; that is refused.
fn modulation_envelope(byte: Option<u8>) -> Result<Option<usize>, String> {
    match byte {
        Some(byte) if byte & 0x80 != 0 => Err(format!(
            "modulation envelope byte {byte:#04x} turns modulation on without F0"
        )),
        byte => Ok(byte.and_then(|byte| byte.checked_sub(1)).map(usize::from)),
    }
}

/// Decodes an SFX descriptor's channel byte (`PlaySFX`,
/// `ps4.sound_driver.asm:757-825`).
///
/// With bit 7 clear it is the YM2612 key-on channel code: `0..=2` for FM1-3
/// and `4..=6` for FM4-6, as `$28` and `WriteFMMain` read it; `3` and `7`
/// name no channel. With bit 7 set it is a PSG latch, `$80`/`$A0`/`$C0` for
/// the tone channels and `$E0` for noise.
fn sfx_channel(channel_byte: u8) -> Result<(SoundTrackKind, u8), String> {
    if channel_byte & 0x80 != 0 {
        if channel_byte & 0x1f != 0 {
            return Err(format!(
                "PSG channel byte {channel_byte:#04x} is not a channel latch"
            ));
        }
        return Ok((SoundTrackKind::Psg, (channel_byte >> 5) & 0x03));
    }
    match channel_byte {
        0..=2 | 4..=6 => {
            let bank = if channel_byte & 0x04 != 0 { 3 } else { 0 };
            Ok((SoundTrackKind::Fm, (channel_byte & 0x03) + bank))
        }
        _ => Err(format!(
            "FM channel byte {channel_byte:#04x} names no YM2612 channel"
        )),
    }
}

/// Maps a music descriptor to its channel (`PlayMusic`'s `FMInitBytes` and
/// `PSGInitBytes`, `ps4.sound_driver.asm:635-755`): the first FM descriptor
/// is the DAC track on FM6, the next five are FM1-FM5, and the PSG
/// descriptors are the three tone channels in order.
fn music_channel(
    family: schema::TrackFamily,
    index: u8,
) -> Result<(SoundTrackKind, u8, bool), String> {
    match (family, index) {
        (schema::TrackFamily::Fm, 0) => Ok((SoundTrackKind::Fm, 5, true)),
        (schema::TrackFamily::Fm, 1..=5) => Ok((SoundTrackKind::Fm, index - 1, false)),
        (schema::TrackFamily::Psg, 0..=2) => Ok((SoundTrackKind::Psg, index, false)),
        (schema::TrackFamily::Sfx, _) => Err("unknown music track kind \"sfx\"".into()),
        (_, _) => Err(format!("music track index {index} has no channel")),
    }
}

fn parse_voices(voices: &[schema::Voice], root: &Path) -> Result<Vec<Vec<u8>>, crate::DataError> {
    voices
        .iter()
        .map(|voice| {
            let bytes = parse_hex(&voice.raw_hex)
                .map_err(|message| sound_error(root.to_owned(), message))?;
            if bytes.len() != 25 {
                return Err(sound_error(
                    root.to_owned(),
                    format!("FM voice has {} bytes, expected 25", bytes.len()),
                ));
            }
            Ok(bytes)
        })
        .collect()
}

/// One envelope table, each stream at its index; `kind` names it in errors.
fn load_envelopes(
    overlay: &crate::mods::PackOverlay,
    root: &Path,
    values: &[schema::Envelope],
    kind: &str,
) -> Result<Vec<Vec<u8>>, crate::DataError> {
    let mut loaded = vec![Vec::new(); values.len()];
    for value in values {
        let index = value.index as usize;
        let rel = format!("sound/{}", value.raw_file);
        let path = overlay.logical_path(&rel);
        let bytes = overlay.read_bytes_data(&rel)?;
        if index >= loaded.len() {
            return Err(sound_error(
                path,
                format!("{kind} envelope index {index} is out of order"),
            ));
        }
        loaded[index] = bytes;
    }
    if loaded.iter().any(Vec::is_empty) {
        return Err(sound_error(
            root.to_owned(),
            format!("{kind}-envelope table has a missing stream"),
        ));
    }
    Ok(loaded)
}

fn load_dac_samples(
    overlay: &crate::mods::PackOverlay,
    dac: &schema::Dac,
) -> Result<BTreeMap<u8, Vec<u8>>, crate::DataError> {
    let mut samples = BTreeMap::new();
    for entry in dac.banks.iter().flat_map(|bank| &bank.samples) {
        let id = entry.sound_id;
        let rel = format!("sound/{}", entry.raw_file);
        let path = overlay.logical_path(&rel);
        let bytes = overlay.read_bytes_data(&rel)?;
        if samples.insert(id, bytes).is_some() {
            return Err(sound_error(
                path,
                format!("duplicate DAC sound id {id:#04x}"),
            ));
        }
    }
    Ok(samples)
}

fn insert_record(
    records: &mut BTreeMap<u8, SoundRecord>,
    record: SoundRecord,
    path: &Path,
) -> Result<(), crate::DataError> {
    if records.insert(record.id, record).is_some() {
        return Err(sound_error(path.to_owned(), "duplicate sound record id"));
    }
    Ok(())
}

/// A sound file whose `format_version` gates its shape.
trait SoundFile: DeserializeOwned {
    fn format_version(&self) -> u32;
}

impl SoundFile for schema::DriverFile {
    fn format_version(&self) -> u32 {
        self.format_version
    }
}

impl SoundFile for schema::MusicFile {
    fn format_version(&self) -> u32 {
        self.format_version
    }
}

impl SoundFile for schema::SfxFile {
    fn format_version(&self) -> u32 {
        self.format_version
    }
}

/// Only a file's `format_version`; serde skips every other field.
#[derive(Deserialize)]
struct VersionHeader {
    #[serde(default)]
    format_version: Option<serde_json::Number>,
}

/// Whether the pack has anything under `sound/`, in the base pack or a mod.
fn overlay_has_sound(overlay: &crate::mods::PackOverlay) -> bool {
    overlay.logical_path("sound").is_dir()
        || overlay
            .override_keys()
            .any(|rel_path| rel_path.starts_with("sound/"))
}

/// Read a sound file straight into its type. The version is still checked
/// before the shape: a file that does not fit is re-read for its version
/// alone, so a pack from another version is refused as one.
fn read_file<T: SoundFile>(
    overlay: &crate::mods::PackOverlay,
    rel: &str,
) -> Result<T, crate::DataError> {
    let path = overlay.logical_path(rel);
    let text = overlay.read_text_data(rel)?;
    match serde_json::from_str::<T>(&text) {
        Ok(file) => {
            check_version(&path, u64::from(file.format_version()))?;
            Ok(file)
        }
        Err(error) => {
            check_header(&path, &text)?;
            Err(crate::DataError::json(&path, error))
        }
    }
}

/// Checks a file's `format_version` without deserializing the rest of it.
fn check_header(path: &Path, text: &str) -> Result<(), crate::DataError> {
    let header: VersionHeader =
        serde_json::from_str(text).map_err(|error| crate::DataError::json(path, error))?;
    let found = header
        .format_version
        .and_then(|number| number.as_u64())
        .ok_or_else(|| sound_error(path.to_owned(), "format_version is missing"))?;
    check_version(path, found)
}

fn check_version(path: &Path, found: u64) -> Result<(), crate::DataError> {
    let found = u32::try_from(found).map_err(|_| {
        sound_error(
            path.to_owned(),
            format!("format_version {found} does not fit a u32"),
        )
    })?;
    if found != SOUND_FORMAT_VERSION {
        return Err(crate::DataError::FormatVersion {
            found,
            expected: SOUND_FORMAT_VERSION,
        });
    }
    Ok(())
}

/// Lowercase or uppercase hex pairs. Works on bytes, so a mod's non-ASCII
/// text is an error rather than a slice through a UTF-8 character.
fn parse_hex(raw: &str) -> Result<Vec<u8>, String> {
    let (pairs, odd) = raw.as_bytes().as_chunks::<2>();
    if !odd.is_empty() {
        return Err("hex payload has odd length".into());
    }
    pairs
        .iter()
        .enumerate()
        .map(|(pair, &[high, low])| {
            let invalid = || format!("invalid hex byte at offset {}", pair * 2);
            let high = hex_digit(high).ok_or_else(invalid)?;
            let low = hex_digit(low).ok_or_else(invalid)?;
            Ok((high << 4) | low)
        })
        .collect()
}

fn hex_digit(digit: u8) -> Option<u8> {
    char::from(digit)
        .to_digit(16)
        .and_then(|value| u8::try_from(value).ok())
}

fn sound_error(path: PathBuf, message: impl Into<String>) -> crate::DataError {
    crate::DataError::Sound {
        path,
        message: message.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        SoundFiles, SoundTrackKind, modulation_envelope, music_channel, parse_hex, schema,
        sfx_channel,
    };
    use crate::DataError;
    use crate::mods::PackOverlay;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};

    static NEXT_ABSENT_ID: AtomicUsize = AtomicUsize::new(0);

    /// An overlay whose base pack does not exist, holding only `files`.
    fn overlay(files: &[(&str, &str)]) -> PackOverlay {
        let mut overlay = PackOverlay::base(absent_pack());
        for (rel_path, text) in files {
            overlay.insert_memory_override((*rel_path).to_owned(), (*text).to_owned());
        }
        overlay
    }

    fn absent_pack() -> PathBuf {
        std::env::temp_dir().join(format!(
            "psiv-data-sound-tests-absent-pack-{}-{}",
            std::process::id(),
            NEXT_ABSENT_ID.fetch_add(1, Ordering::Relaxed),
        ))
    }

    #[test]
    fn hex_is_parsed_by_bytes() {
        assert_eq!(parse_hex("0aFf"), Ok(vec![0x0a, 0xff]));
        assert!(parse_hex("0a0").is_err());
        assert!(parse_hex("0g").is_err());
        // A two-byte character straddles the first pair: an error, not a
        // slice through the character.
        assert!(parse_hex("0\u{e9}0").is_err());
    }

    #[test]
    fn sfx_channel_bytes_decode_to_logical_channels() {
        let fm = |channel| Ok((SoundTrackKind::Fm, channel));
        let psg = |channel| Ok((SoundTrackKind::Psg, channel));
        assert_eq!(sfx_channel(0), fm(0));
        assert_eq!(sfx_channel(2), fm(2));
        assert_eq!(sfx_channel(4), fm(3));
        assert_eq!(sfx_channel(5), fm(4));
        assert_eq!(sfx_channel(6), fm(5));
        assert_eq!(sfx_channel(0x80), psg(0));
        assert_eq!(sfx_channel(0xc0), psg(2));
        assert_eq!(sfx_channel(0xe0), psg(3));
        for invalid in [3, 7, 8, 0x7f, 0x81, 0xcf] {
            assert!(sfx_channel(invalid).is_err(), "{invalid:#04x}");
        }
    }

    /// A music PSG descriptor's `+4` byte is a 1-based envelope selector;
    /// zero selects none, and a set bit 7 (modulation on with no `F0`) is
    /// refused.
    #[test]
    fn modulation_envelope_bytes_select_by_index() {
        assert_eq!(modulation_envelope(None), Ok(None));
        assert_eq!(modulation_envelope(Some(0)), Ok(None));
        assert_eq!(modulation_envelope(Some(1)), Ok(Some(0)));
        assert_eq!(modulation_envelope(Some(0x7f)), Ok(Some(0x7e)));
        for byte in [0x80, 0x81, 0xff] {
            assert!(modulation_envelope(Some(byte)).is_err(), "{byte:#04x}");
        }
    }

    #[test]
    fn music_descriptors_map_the_dac_track_to_fm6() {
        use schema::TrackFamily::{Fm, Psg, Sfx};
        assert_eq!(music_channel(Fm, 0), Ok((SoundTrackKind::Fm, 5, true)));
        for index in 1..=5 {
            assert_eq!(
                music_channel(Fm, index),
                Ok((SoundTrackKind::Fm, index - 1, false))
            );
        }
        for index in 0..=2 {
            assert_eq!(
                music_channel(Psg, index),
                Ok((SoundTrackKind::Psg, index, false))
            );
        }
        assert!(music_channel(Fm, 6).is_err());
        assert!(music_channel(Psg, 3).is_err());
        assert!(music_channel(Sfx, 0).is_err());
    }

    #[test]
    fn a_version_past_u32_is_refused_not_truncated() {
        // 2^32 + 1 would truncate to version 1.
        let overlay = overlay(&[("sound/index.json", r#"{"format_version": 4294967297}"#)]);
        match SoundFiles::load_overlay(&overlay) {
            Err(DataError::Sound { message, .. }) => assert!(message.contains("u32"), "{message}"),
            other => panic!("expected a sound error, got {other:?}"),
        }
    }

    #[test]
    fn another_version_is_refused_before_its_shape() {
        let overlay = overlay(&[
            ("sound/index.json", r#"{"format_version": 1}"#),
            ("sound/driver.json", r#"{"format_version": 9, "driver": 1}"#),
        ]);
        assert!(matches!(
            SoundFiles::load_overlay(&overlay),
            Err(DataError::FormatVersion { found: 9, .. })
        ));
        let overlay = overlay_without_version();
        match SoundFiles::load_overlay(&overlay) {
            Err(DataError::Sound { message, .. }) => assert!(message.contains("missing")),
            other => panic!("expected a missing-version error, got {other:?}"),
        }
    }

    fn overlay_without_version() -> PackOverlay {
        overlay(&[
            ("sound/index.json", r#"{"format_version": 1}"#),
            ("sound/driver.json", r#"{"driver": 1}"#),
        ])
    }

    /// A mod that adds sound files without an index is an error, even when
    /// the base pack has no `sound/` directory.
    #[test]
    fn mod_sound_files_without_an_index_are_refused() {
        assert_eq!(
            SoundFiles::load_overlay(&overlay(&[])).ok(),
            Some(SoundFiles::default())
        );
        let overlay = overlay(&[("sound/music.json", "{}")]);
        match SoundFiles::load_overlay(&overlay) {
            Err(DataError::Sound { message, .. }) => assert!(message.contains("index.json")),
            other => panic!("expected a missing-index error, got {other:?}"),
        }
    }

    /// The real pack's first music descriptor is the DAC track on FM6, and
    /// the SFX channel bytes `$04`/`$05` land on FM4/FM5.
    #[test]
    fn the_real_pack_decodes_retail_channels() {
        let pack = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../runtime-pack");
        if !pack.join("manifest.json").is_file() {
            eprintln!("runtime pack not present; skipping");
            return;
        }
        let sound = SoundFiles::load(&pack).expect("sound/ loads");
        for record in sound.music_records() {
            let dac: Vec<_> = record.tracks.iter().filter(|track| track.dac).collect();
            assert_eq!(dac.len(), 1, "{:#04x}", record.id);
            assert_eq!((dac[0].kind, dac[0].channel), (SoundTrackKind::Fm, 5));
        }
        let fm_channels: std::collections::BTreeSet<u8> = sound
            .sfx_records()
            .flat_map(|record| &record.tracks)
            .filter(|track| track.kind == SoundTrackKind::Fm)
            .map(|track| track.channel)
            .collect();
        assert_eq!(fm_channels.into_iter().collect::<Vec<_>>(), vec![3, 4]);
        // The tempo is the header byte: `MeetThemHeadOn` ($8F) has tempo 0,
        // full speed, which a clamp to 1 turned into a song that never moves.
        let tempo = |id| {
            sound
                .music_records()
                .find(|record| record.id == id)
                .map(|record| record.tempo)
        };
        assert_eq!((tempo(0x8f), tempo(0x84)), (Some(0), Some(5)));
        assert!(sound.sfx_records().all(|record| record.tempo == 0));
    }
}
