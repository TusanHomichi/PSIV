//! Pure external mod audio path builder and chip/external routing policy.
//!
//! Resolves `.ogg` / `.wav` overrides under active mods' `assets/audio/bgm/`
//! and `assets/audio/sfx/` directories in mod priority order (highest-priority
//! mod wins, using `PackOverlay::resolve_candidates` so `<symbol>.ogg`
//! beats `0x<id>.wav`, etc., within higher-priority mods before lower-priority
//! mods). Note: `SoundFiles::load_overlay` treats `sound/` specially and
//! refuses `sound/` without `sound/index.json`, which is why external mod audio
//! lives under `assets/audio/`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::{AudioMix, SoundMachine};
use kit_ui::AudioBus;
use psiv_data::{AudioSettings, AudioSourceMode, PackOverlay, SoundFiles};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SoundKind {
    Bgm,
    Sfx,
    Control,
}

/// Historical fallback for synthetic packs with no record for this byte.
/// Actual music and effect records take precedence, including music above
/// 0x9F and special effects 0xF8..=0xFA (PlaySoundID in ps4.sound_driver.asm).
fn unlisted_kind(id: u8) -> SoundKind {
    if (0x81..=0x9F).contains(&id) {
        SoundKind::Bgm
    } else if !(0x81..0xF8).contains(&id) {
        SoundKind::Control
    } else {
        SoundKind::Sfx
    }
}

/// Candidate pack-relative asset paths for `id` (`<symbol>.ogg`, `<symbol>.wav`,
/// `0x<ID>.ogg`, `0x<ID>.wav`), ordered by preference within each mod.
fn candidate_paths(kind: SoundKind, id: u8, symbol: Option<&str>) -> Vec<String> {
    let subdir = match kind {
        SoundKind::Bgm => "audio/bgm",
        SoundKind::Sfx => "audio/sfx",
        SoundKind::Control => return Vec::new(),
    };
    let mut out = Vec::with_capacity(4);
    if let Some(sym) = symbol.filter(|s| !s.is_empty()) {
        out.push(format!("{subdir}/{sym}.ogg"));
        out.push(format!("{subdir}/{sym}.wav"));
    }
    let hex = format!("0x{id:02X}");
    out.push(format!("{subdir}/{hex}.ogg"));
    out.push(format!("{subdir}/{hex}.wav"));
    out
}

/// Resolved external audio cue parameters passed to [`ExternalAudio::load_cue`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExternalCueRequest {
    /// On-disk audio file label resolved from the winning mounted pack layer.
    pub path: PathBuf,
    /// Bounded raw audio bytes read directly through `BoundedPackSource`
    /// (`O_NOFOLLOW` + 16 MiB cap), eliminating direct `File::open` reopens.
    pub bytes: Option<Vec<u8>>,
    /// Logical mixing bus from `audio_cues/*.json` (or `Music`/`Sfx` default).
    pub bus: AudioBus,
    /// Per-cue gain multiplier percentage (`100` = unity gain, `0..=200`).
    pub volume_pct: u16,
    /// Pitch shift in cents (`0` = unmodified, `-1200..=1200`).
    pub pitch_cents: i16,
    /// Whether playback loops.
    pub looping: bool,
}

impl ExternalCueRequest {
    /// Converts `pitch_cents` to a linear playback speed multiplier
    /// (`2^(pitch_cents / 1200)`), clamped to a safe positive range.
    #[must_use]
    pub fn playback_speed(&self) -> f32 {
        2.0_f32.powf(f32::from(self.pitch_cents) / 1200.0)
    }

    /// Combines a channel percentage (`0..=100`) with this cue's `volume_pct`
    /// (`0..=200`) as a linear gain multiplier (`1.0` = unity).
    #[must_use]
    pub fn linear_gain(&self, channel_pct: u8) -> f32 {
        (f32::from(channel_pct.min(100)) / 100.0) * (f32::from(self.volume_pct.min(200)) / 100.0)
    }
}

/// Candidate logical `audio_cues/*.json` cue IDs for `id`, ordered by specificity.
fn logical_cue_ids(kind: SoundKind, id: u8, symbol: Option<&str>) -> Vec<String> {
    let prefix = match kind {
        SoundKind::Bgm => "bgm",
        SoundKind::Sfx => "sfx",
        SoundKind::Control => return Vec::new(),
    };
    let mut out = Vec::with_capacity(3);
    if let Some(sym) = symbol.filter(|s| !s.is_empty()) {
        out.push(format!("{prefix}.{sym}"));
        out.push(sym.to_owned());
    }
    out.push(format!("{prefix}.0x{id:02X}"));
    out
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum AudioPlaybackPlan {
    /// Play via native FM/PSG `SoundMachine` (`id` may be BGM, SFX, or control).
    Chip,
    /// Decode the resolved mod file in the host.
    ExternalCue(ExternalCueRequest),
}

/// Decides how a cue (`id`) plays given `settings`, `overlay`, `kind`, and optional `symbol`.
fn plan_sound_playback(
    settings: &AudioSettings,
    overlay: &PackOverlay,
    id: u8,
    kind: SoundKind,
    symbol: Option<&str>,
) -> AudioPlaybackPlan {
    if kind == SoundKind::Control {
        return AudioPlaybackPlan::Chip;
    }
    match settings.source_mode {
        AudioSourceMode::ChipOnly => AudioPlaybackPlan::Chip,
        AudioSourceMode::ModThenChip => {
            for cue_id in logical_cue_ids(kind, id, symbol) {
                if let Some((cue, path, bounded)) = overlay.resolve_audio_cue_bounded(&cue_id) {
                    let Ok(bytes) = bounded else {
                        return AudioPlaybackPlan::Chip;
                    };
                    return AudioPlaybackPlan::ExternalCue(ExternalCueRequest {
                        path,
                        bytes: Some(bytes),
                        bus: cue.bus,
                        volume_pct: cue.volume_pct,
                        pitch_cents: cue.pitch_cents,
                        looping: cue.looping,
                    });
                }
            }
            let candidates = candidate_paths(kind, id, symbol);
            if let Some((path, bounded)) = overlay.resolve_candidates_bounded(&candidates) {
                let Ok(bytes) = bounded else {
                    return AudioPlaybackPlan::Chip;
                };
                let (bus, looping) = match kind {
                    SoundKind::Bgm => (AudioBus::Music, true),
                    SoundKind::Sfx => (AudioBus::Sfx, false),
                    SoundKind::Control => unreachable!(),
                };
                AudioPlaybackPlan::ExternalCue(ExternalCueRequest {
                    path,
                    bytes: Some(bytes),
                    bus,
                    volume_pct: 100,
                    pitch_cents: 0,
                    looping,
                })
            } else {
                AudioPlaybackPlan::Chip
            }
        }
    }
}

/// Whether a cue routed to the chip path stops or replaces an active external BGM override.
///
/// Matches retail `DoSoundQueue` (`id <= 0x80` ignored; `ps4.sound_driver.asm:577-599`) and
/// `PlaySoundID` (`0xFB` fade out and `0xFE` stop-all stop music; SFX, special SFX
/// `0xF8..=0xFA`, `0xFC` stop SFX, `0xFD` stop special SFX, and `0xFF` leave music playing).
fn stops_external_bgm(id: u8, kind: SoundKind) -> bool {
    kind == SoundKind::Bgm || matches!(id, 0xFB | crate::SOUND_STOP_ALL)
}

/// Whether a cue stops an active external SFX override (`active_sfx_id`).
///
/// Matches retail `PlaySoundID` (`ps4.sound_driver.asm:602-633`):
/// - `PlayMusic` (`SoundKind::Bgm`), `FadeOut` (`0xFB`), and `StopAllSound` (`0xFE`) stop
///   both regular (`0xB5..=0xF7`) and special (`0xF8..=0xFA`) SFX.
/// - `StopSFX` (`0xFC`) stops regular SFX while leaving special SFX (`0xF8..=0xFA`) playing.
/// - `StopSpcSFX` (`0xFD`) stops special SFX (`0xF8..=0xFA`) while leaving regular SFX playing.
/// - `<= 0x80` (`DoSoundQueue` ignored) and `0xFF` leave active SFX playing.
fn stops_external_sfx(id: u8, kind: SoundKind, active_sfx_id: Option<u8>) -> bool {
    let Some(active_id) = active_sfx_id else {
        return false;
    };
    let is_special = (0xF8..=0xFA).contains(&active_id);
    if kind == SoundKind::Bgm || matches!(id, 0xFB | crate::SOUND_STOP_ALL) {
        true
    } else if id == 0xFC {
        !is_special
    } else if id == 0xFD {
        is_special
    } else {
        false
    }
}

/// One looping music stream and one single-shot effect can coexist.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Channel {
    Music,
    Effect,
}

/// The device thread may own the synthesizer. Only these commands need
/// access to it, never file lookup or decoding.
pub trait ChipOutput {
    fn play(&mut self, id: u8);
    fn stop_all(&mut self);
}

impl ChipOutput for SoundMachine {
    fn play(&mut self, id: u8) {
        SoundMachine::play(self, id);
    }

    fn stop_all(&mut self) {
        SoundMachine::stop_all(self);
    }
}

/// The host owns the codec, stream cache, output device and gain conversion.
/// A missing player or undecodable file leaves the chip path available.
pub trait ExternalAudio {
    type Stream;

    fn load(&mut self, channel: Channel, path: &Path) -> Option<Self::Stream>;
    /// Loads a resolved external cue carrying bus, volume, pitch, and looping
    /// metadata. Defaults to [`Self::load`] for simple hosts and test spies.
    fn load_cue(&mut self, channel: Channel, cue: &ExternalCueRequest) -> Option<Self::Stream> {
        self.load(channel, &cue.path)
    }
    fn start(&mut self, channel: Channel, stream: Self::Stream);
    fn stop(&mut self, channel: Channel);
}

/// Where the cue was dispatched. Chip commands can also silence external audio.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Playback {
    Chip,
    External,
}

/// Cue classification and active external streams for a single session.
pub struct CueRouter {
    symbols: BTreeMap<u8, (SoundKind, String)>,
    music: bool,
    effect: Option<u8>,
}

impl CueRouter {
    #[must_use]
    pub fn new(files: &SoundFiles) -> Self {
        let records = files
            .music_records()
            .map(|r| (r, SoundKind::Bgm))
            .chain(files.sfx_records().map(|r| (r, SoundKind::Sfx)));
        Self {
            symbols: records
                .map(|(r, kind)| (r.id, (kind, r.symbol.clone())))
                .collect(),
            music: false,
            effect: None,
        }
    }

    /// Retire the old bank's overrides before replacing the stream cache.
    pub fn reset(&mut self, files: &SoundFiles, output: &mut impl ExternalAudio) {
        self.stop_all_external(output);
        *self = Self::new(files);
    }

    /// Immediately stops all active external music, ambient, and effect voices
    /// (for example when switching from `ModThenChip` back to `ChipOnly`).
    pub fn stop_all_external(&mut self, output: &mut impl ExternalAudio) {
        self.stop_music(output);
        self.stop_effect(output);
    }

    fn stop_music(&mut self, output: &mut impl ExternalAudio) {
        if std::mem::take(&mut self.music) {
            output.stop(Channel::Music);
        }
    }

    fn stop_effect(&mut self, output: &mut impl ExternalAudio) {
        if self.effect.take().is_some() {
            output.stop(Channel::Effect);
        }
    }

    /// Resolve and decode before changing playback. Replacing music retires
    /// chip voices and the current effect. An effect can play over music.
    pub fn play(
        &mut self,
        id: u8,
        settings: &AudioSettings,
        overlay: &PackOverlay,
        machine: &mut impl ChipOutput,
        output: &mut impl ExternalAudio,
    ) -> Playback {
        let (kind, symbol) = match self.symbols.get(&id) {
            Some((kind, symbol)) => (*kind, Some(symbol.as_str())),
            None => (unlisted_kind(id), None),
        };
        if let AudioPlaybackPlan::ExternalCue(req) =
            plan_sound_playback(settings, overlay, id, kind, symbol)
        {
            let target_channel = match req.bus {
                AudioBus::Music | AudioBus::Ambient => Channel::Music,
                AudioBus::Sfx | AudioBus::Voice | AudioBus::Ui => Channel::Effect,
            };
            match target_channel {
                Channel::Music => {
                    if let Some(stream) = output.load_cue(Channel::Music, &req) {
                        machine.stop_all();
                        self.stop_effect(output);
                        output.start(Channel::Music, stream);
                        self.music = true;
                        return Playback::External;
                    }
                }
                Channel::Effect => {
                    if let Some(stream) = output.load_cue(Channel::Effect, &req) {
                        output.start(Channel::Effect, stream);
                        self.effect = Some(id);
                        return Playback::External;
                    }
                }
            }
        }
        if stops_external_bgm(id, kind) {
            self.stop_music(output);
        }
        if stops_external_sfx(id, kind, self.effect) {
            self.stop_effect(output);
        }
        machine.play(id);
        Playback::Chip
    }
}

/// Apply the same focus mute, channel percentages and integer rounding to
/// the synthesizer and both external players, including during hot reload.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OutputLevels {
    pub chip: AudioMix,
    pub music_pct: u8,
    pub effect_pct: u8,
}

impl OutputLevels {
    #[must_use]
    pub fn new(settings: &AudioSettings, unfocus_muted: bool) -> Self {
        let master = u16::from(settings.master_pct.min(100));
        let gain = |pct: u8| (master * u16::from(pct.min(100)) / 100) as u8;
        Self {
            chip: AudioMix::from_percentages(
                settings.master_pct,
                settings.fm_pct,
                settings.psg_pct,
                settings.muted || unfocus_muted,
                settings.mono,
            ),
            music_pct: gain(settings.bgm_pct),
            effect_pct: gain(settings.sfx_pct),
        }
    }
}

#[cfg(test)]
mod dispatch;

#[cfg(test)]
mod tests {
    use super::*;
    use psiv_data::mods::load_paths;

    #[test]
    fn external_audio_prefers_higher_priority_mod_over_filename_extension() {
        let scratch = psiv_testkit::scratch_dir("audio-router-prio");
        let base = psiv_testkit::sandbox_pack();
        let mods = scratch.path();
        for (id, name) in [("mod-high", "0x81.wav"), ("mod-low", "Title.ogg")] {
            let dir = mods.join(id);
            let audio = dir.join("assets/audio/bgm");
            std::fs::create_dir_all(&audio).unwrap();
            let manifest = format!(
                r#"{{"schema_version":1,"id":"{id}","name":"{id}","version":"1.0.0","kind":"overlay"}}"#
            );
            std::fs::write(dir.join("mod.json"), manifest).unwrap();
            std::fs::write(audio.join(name), id).unwrap();
        }
        let mod_high = mods.join("mod-high");

        let in_order = [mods.join("mod-low"), mod_high.clone()];
        let (overlay, _) = load_paths(&base, &in_order).unwrap();

        let mut settings = AudioSettings {
            source_mode: AudioSourceMode::ModThenChip,
            ..Default::default()
        };
        let plan = plan_sound_playback(&settings, &overlay, 0x81, SoundKind::Bgm, Some("Title"));
        assert_eq!(
            plan,
            AudioPlaybackPlan::ExternalCue(ExternalCueRequest {
                path: mod_high.join("assets/audio/bgm/0x81.wav"),
                bytes: Some(b"mod-high".to_vec()),
                bus: AudioBus::Music,
                volume_pct: 100,
                pitch_cents: 0,
                looping: true,
            })
        );

        // Missing track falls back to Chip in ModThenChip.
        assert_eq!(
            plan_sound_playback(&settings, &overlay, 0x82, SoundKind::Bgm, Some("Missing")),
            AudioPlaybackPlan::Chip
        );
        // ChipOnly bypasses external replacements.
        settings.source_mode = AudioSourceMode::ChipOnly;
        assert_eq!(
            plan_sound_playback(&settings, &overlay, 0x81, SoundKind::Bgm, Some("Title")),
            AudioPlaybackPlan::Chip
        );
        // Control commands always pass through to stop/fade audio cleanly.
        assert_eq!(
            plan_sound_playback(&settings, &overlay, 0xFD, SoundKind::Control, None),
            AudioPlaybackPlan::Chip
        );
    }

    #[test]
    fn external_percentages_are_bounded_like_the_chip_even_for_unchecked_settings() {
        let settings = AudioSettings {
            master_pct: 200,
            bgm_pct: 130,
            sfx_pct: 57,
            ..Default::default()
        };
        let levels = OutputLevels::new(&settings, false);
        assert_eq!(levels.chip.master, 1.0);
        assert_eq!(levels.music_pct, 100);
        assert_eq!(levels.effect_pct, 57);
    }

    #[test]
    fn output_levels_keep_integer_rounding_and_focus_mute() {
        let mut settings = AudioSettings {
            master_pct: 67,
            fm_pct: 43,
            psg_pct: 82,
            mono: true,
            bgm_pct: 75,
            sfx_pct: 41,
            muted: false,
            ..Default::default()
        };
        let levels = OutputLevels::new(&settings, false);
        assert_eq!(
            levels.chip,
            AudioMix::from_percentages(67, 43, 82, false, true)
        );
        assert_eq!((levels.music_pct, levels.effect_pct), (50, 27));
        let muted = OutputLevels::new(&settings, true);
        assert!(muted.chip.muted);
        settings.muted = true;
        assert_eq!(OutputLevels::new(&settings, false), muted);
    }

    #[test]
    fn stops_external_bgm_matches_retail_music_control_ids() {
        assert!(stops_external_bgm(0x81, SoundKind::Bgm));
        assert!(stops_external_bgm(0xFB, SoundKind::Control));
        assert!(stops_external_bgm(
            crate::SOUND_STOP_ALL,
            SoundKind::Control
        ));

        assert!(!stops_external_bgm(0x00, SoundKind::Control));
        assert!(!stops_external_bgm(0x80, SoundKind::Control));
        assert!(!stops_external_bgm(0xB5, SoundKind::Sfx));
        assert!(!stops_external_bgm(0xF8, SoundKind::Control));
        assert!(!stops_external_bgm(0xFC, SoundKind::Control));
        assert!(!stops_external_bgm(0xFD, SoundKind::Control));
        assert!(!stops_external_bgm(0xFF, SoundKind::Control));
    }

    #[test]
    fn stops_external_sfx_matches_retail_stop_commands() {
        for (id, kind) in [
            (0xFC, SoundKind::Control),
            (0xFD, SoundKind::Control),
            (crate::SOUND_STOP_ALL, SoundKind::Control),
            (0x81, SoundKind::Bgm),
        ] {
            assert!(!stops_external_sfx(id, kind, None));
        }

        // Regular SFX (0xB5..=0xF7)
        for (id, kind) in [
            (0x81, SoundKind::Bgm),
            (0xFB, SoundKind::Control),
            (0xFC, SoundKind::Control),
            (crate::SOUND_STOP_ALL, SoundKind::Control),
        ] {
            assert!(stops_external_sfx(id, kind, Some(0xC0)));
        }
        for (id, kind) in [
            (0xFD, SoundKind::Control),
            (0x00, SoundKind::Control),
            (0x80, SoundKind::Control),
            (0xB5, SoundKind::Sfx),
            (0xFF, SoundKind::Control),
        ] {
            assert!(!stops_external_sfx(id, kind, Some(0xC0)));
        }

        // Special SFX (0xF8..=0xFA)
        for (id, kind) in [
            (0x81, SoundKind::Bgm),
            (0xFB, SoundKind::Control),
            (0xFD, SoundKind::Control),
            (crate::SOUND_STOP_ALL, SoundKind::Control),
        ] {
            assert!(stops_external_sfx(id, kind, Some(0xF8)));
        }
        for (id, kind) in [
            (0xFC, SoundKind::Control),
            (0x00, SoundKind::Control),
            (0x80, SoundKind::Control),
            (0xB5, SoundKind::Sfx),
            (0xFF, SoundKind::Control),
        ] {
            assert!(!stops_external_sfx(id, kind, Some(0xF8)));
        }
    }

    #[test]
    fn audio_cue_table_routes_under_mod_then_chip_and_stays_untouched_under_chip_only() {
        let scratch = psiv_testkit::scratch_dir("audio-cue-table-router");
        let base = psiv_testkit::sandbox_pack();
        let mod_dir = scratch.join("cue-mod");
        std::fs::create_dir_all(mod_dir.join("patches/audio_cues")).unwrap();
        std::fs::create_dir_all(mod_dir.join("assets/audio/custom")).unwrap();
        std::fs::write(
            mod_dir.join("mod.json"),
            r#"{"schema_version":1,"id":"cue-mod","name":"Cue Mod","version":"1.0.0","kind":"overlay"}"#,
        )
        .unwrap();
        std::fs::write(
            mod_dir.join("patches/audio_cues/cues.json"),
            r#"{
                "cues": {
                    "bgm.Title": {
                        "bus": "ambient",
                        "asset_stem": "audio/custom/missing",
                        "fallback_stem": "audio/custom/title_ambient",
                        "volume_pct": 140,
                        "pitch_cents": 200,
                        "looping": true
                    },
                    "sfx.0xB5": {
                        "bus": "sfx",
                        "asset_stem": "audio/custom/loop_fx",
                        "volume_pct": 80,
                        "pitch_cents": -300,
                        "looping": true
                    }
                }
            }"#,
        )
        .unwrap();
        std::fs::write(
            mod_dir.join("assets/audio/custom/title_ambient.ogg"),
            b"stub-ogg",
        )
        .unwrap();
        std::fs::write(mod_dir.join("assets/audio/custom/loop_fx.wav"), b"stub-wav").unwrap();

        let (overlay, _) = load_paths(&base, std::slice::from_ref(&mod_dir)).unwrap();
        let mut settings = AudioSettings {
            source_mode: AudioSourceMode::ChipOnly,
            ..Default::default()
        };
        assert_eq!(
            plan_sound_playback(&settings, &overlay, 0x81, SoundKind::Bgm, Some("Title")),
            AudioPlaybackPlan::Chip
        );
        assert_eq!(
            plan_sound_playback(&settings, &overlay, 0xB5, SoundKind::Sfx, None),
            AudioPlaybackPlan::Chip
        );

        settings.source_mode = AudioSourceMode::ModThenChip;
        let bgm_plan =
            plan_sound_playback(&settings, &overlay, 0x81, SoundKind::Bgm, Some("Title"));
        assert_eq!(
            bgm_plan,
            AudioPlaybackPlan::ExternalCue(ExternalCueRequest {
                path: mod_dir.join("assets/audio/custom/title_ambient.ogg"),
                bytes: Some(b"stub-ogg".to_vec()),
                bus: AudioBus::Ambient,
                volume_pct: 140,
                pitch_cents: 200,
                looping: true,
            })
        );
        let sfx_plan = plan_sound_playback(&settings, &overlay, 0xB5, SoundKind::Sfx, None);
        assert_eq!(
            sfx_plan,
            AudioPlaybackPlan::ExternalCue(ExternalCueRequest {
                path: mod_dir.join("assets/audio/custom/loop_fx.wav"),
                bytes: Some(b"stub-wav".to_vec()),
                bus: AudioBus::Sfx,
                volume_pct: 80,
                pitch_cents: -300,
                looping: true,
            })
        );
        if let AudioPlaybackPlan::ExternalCue(req) = sfx_plan {
            assert!((req.linear_gain(50) - 0.4).abs() < 1e-6);
            assert!(req.playback_speed() < 1.0 && req.playback_speed() > 0.5);
        }
    }
}
