//! Pure external mod audio path builder and chip/external routing policy.
//!
//! Resolves `.ogg` / `.wav` overrides under active mods' `assets/audio/bgm/`
//! and `assets/audio/sfx/` directories in mod priority order (highest-priority
//! mod wins, using `PackOverlay::resolve_first_by_mod_priority` so `<symbol>.ogg`
//! beats `0x<id>.wav`, etc., within higher-priority mods before lower-priority
//! mods). Note: `SoundFiles::load_overlay` treats `sound/` specially and
//! refuses `sound/` without `sound/index.json`, which is why external mod audio
//! lives under `assets/audio/`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::{AudioMix, SoundMachine};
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

#[derive(Clone, Debug, PartialEq, Eq)]
enum AudioPlaybackPlan {
    /// Play via native FM/PSG `SoundMachine` (`id` may be BGM, SFX, or control).
    Chip,
    /// Decode the resolved mod file in the host.
    ExternalFile(PathBuf),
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
            let candidates = candidate_paths(kind, id, symbol);
            if let Some(path) = overlay.resolve_first_by_mod_priority(&candidates) {
                AudioPlaybackPlan::ExternalFile(path)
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
        self.stop_music(output);
        self.stop_effect(output);
        *self = Self::new(files);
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
        if let AudioPlaybackPlan::ExternalFile(path) =
            plan_sound_playback(settings, overlay, id, kind, symbol)
        {
            match kind {
                SoundKind::Bgm => {
                    if let Some(stream) = output.load(Channel::Music, &path) {
                        machine.stop_all();
                        self.stop_effect(output);
                        output.start(Channel::Music, stream);
                        self.music = true;
                        return Playback::External;
                    }
                }
                SoundKind::Sfx => {
                    if let Some(stream) = output.load(Channel::Effect, &path) {
                        output.start(Channel::Effect, stream);
                        self.effect = Some(id);
                        return Playback::External;
                    }
                }
                SoundKind::Control => unreachable!("control bytes never resolve to files"),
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
            AudioPlaybackPlan::ExternalFile(mod_high.join("assets/audio/bgm/0x81.wav"))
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
}
