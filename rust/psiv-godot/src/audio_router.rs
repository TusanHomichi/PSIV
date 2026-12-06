//! Pure external mod audio path builder and chip/external routing policy.
//!
//! Resolves `.ogg` / `.wav` overrides under active mods' `assets/audio/bgm/`
//! and `assets/audio/sfx/` directories in mod priority order (highest-priority
//! mod wins, using `PackOverlay::resolve_first_by_mod_priority` so `<symbol>.ogg`
//! beats `0x<id>.wav`, etc., within higher-priority mods before lower-priority
//! mods). Note: `SoundFiles::load_overlay` treats `sound/` specially and
//! refuses `sound/` without `sound/index.json`, which is why external mod audio
//! lives under `assets/audio/`.

use std::path::PathBuf;

use psiv_data::{AudioSettings, AudioSourceMode, PackOverlay};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SoundKind {
    Bgm,
    Sfx,
    Control,
}

/// Classifies a cartridge `Sound_Index` byte into BGM (`0x81..=0x9F`),
/// SFX (`0xA0..=0xF7`), or control/fade/stop (`0xF8..=0xFF`, `<= 0x80`).
pub(crate) fn classify_sound(id: u8, is_known_music: bool) -> SoundKind {
    if is_known_music || (0x81..=0x9F).contains(&id) {
        SoundKind::Bgm
    } else if !(0x81..0xF8).contains(&id) {
        SoundKind::Control
    } else {
        SoundKind::Sfx
    }
}

/// Candidate pack-relative asset paths for `id` (`<symbol>.ogg`, `<symbol>.wav`,
/// `0x<ID>.ogg`, `0x<ID>.wav`), ordered by preference within each mod.
pub(crate) fn candidate_paths(kind: SoundKind, id: u8, symbol: Option<&str>) -> Vec<String> {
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
pub(crate) enum AudioPlaybackPlan {
    /// Play via native FM/PSG `SoundMachine` (`id` may be BGM, SFX, or control).
    Chip,
    /// Play via Godot external `AudioStreamPlayer` from the resolved mod file.
    ExternalFile(PathBuf),
}

/// Decides how a cue (`id`) plays given `settings`, `overlay`, `kind`, and optional `symbol`.
pub(crate) fn plan_sound_playback(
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
pub(crate) fn stops_external_bgm(id: u8, kind: SoundKind) -> bool {
    kind == SoundKind::Bgm || matches!(id, 0xFB | psiv_sound::SOUND_STOP_ALL)
}

/// Whether a cue stops an active external SFX override (`active_sfx_id`).
///
/// Matches retail `PlaySoundID` (`ps4.sound_driver.asm:602-633`):
/// - `PlayMusic` (`SoundKind::Bgm`), `FadeOut` (`0xFB`), and `StopAllSound` (`0xFE`) stop
///   both regular (`0xB5..=0xF7`) and special (`0xF8..=0xFA`) SFX.
/// - `StopSFX` (`0xFC`) stops regular SFX while leaving special SFX (`0xF8..=0xFA`) playing.
/// - `StopSpcSFX` (`0xFD`) stops special SFX (`0xF8..=0xFA`) while leaving regular SFX playing.
/// - `<= 0x80` (`DoSoundQueue` ignored) and `0xFF` leave active SFX playing.
pub(crate) fn stops_external_sfx(id: u8, kind: SoundKind, active_sfx_id: Option<u8>) -> bool {
    let Some(active_id) = active_sfx_id else {
        return false;
    };
    let is_special = (0xF8..=0xFA).contains(&active_id);
    if kind == SoundKind::Bgm || matches!(id, 0xFB | psiv_sound::SOUND_STOP_ALL) {
        true
    } else if id == 0xFC {
        !is_special
    } else if id == 0xFD {
        is_special
    } else {
        false
    }
}

/// Converts a `[0..=100]` volume percentage into Godot dB (`0%` -> `-80.0` dB).
pub(crate) fn pct_to_db(pct: u8, muted: bool) -> f32 {
    if muted || pct == 0 {
        return -80.0;
    }
    let lin = (f32::from(pct.min(100))) / 100.0;
    20.0 * lin.log10()
}

#[cfg(test)]
mod tests {
    use super::*;
    use psiv_data::mods::{ModManifest, discover_mods, init_mod_dir};
    use std::fs;

    #[test]
    fn external_audio_prefers_higher_priority_mod_over_filename_extension() {
        let scratch = psiv_testkit::scratch_dir("audio-router-prio");
        let base = scratch.join("runtime-pack");
        let mods = scratch.join("mods");
        psiv_pack::sandbox::build_sandbox_pack(&base).unwrap();

        let mod_low = mods.join("mod-low");
        let mut m1 = ModManifest::new("mod-low", "Low", "1.0.0");
        m1.order = 10;
        init_mod_dir(&mod_low, &m1).unwrap();
        fs::create_dir_all(mod_low.join("assets/audio/bgm")).unwrap();
        fs::write(mod_low.join("assets/audio/bgm/Title.ogg"), b"ogg-low").unwrap();

        let mod_high = mods.join("mod-high");
        let mut m2 = ModManifest::new("mod-high", "High", "1.0.0");
        m2.order = 20;
        init_mod_dir(&mod_high, &m2).unwrap();
        fs::create_dir_all(mod_high.join("assets/audio/bgm")).unwrap();
        fs::write(mod_high.join("assets/audio/bgm/0x81.wav"), b"wav-high").unwrap();

        let active = discover_mods(&mods).unwrap();
        let overlay = PackOverlay::load(&base, &active).unwrap();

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
    fn pct_to_db_handles_zero_mute_and_unity() {
        assert_eq!(pct_to_db(0, false), -80.0);
        assert_eq!(pct_to_db(100, true), -80.0);
        assert!((pct_to_db(100, false) - 0.0).abs() < 1e-5);
        assert!((pct_to_db(50, false) - -6.0206).abs() < 0.01);
    }

    #[test]
    fn stops_external_bgm_matches_retail_music_control_ids() {
        assert!(stops_external_bgm(0x81, SoundKind::Bgm));
        assert!(stops_external_bgm(0xFB, SoundKind::Control));
        assert!(stops_external_bgm(
            psiv_sound::SOUND_STOP_ALL,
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
            (psiv_sound::SOUND_STOP_ALL, SoundKind::Control),
            (0x81, SoundKind::Bgm),
        ] {
            assert!(!stops_external_sfx(id, kind, None));
        }

        // Regular SFX (0xB5..=0xF7)
        for (id, kind) in [
            (0x81, SoundKind::Bgm),
            (0xFB, SoundKind::Control),
            (0xFC, SoundKind::Control),
            (psiv_sound::SOUND_STOP_ALL, SoundKind::Control),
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
            (psiv_sound::SOUND_STOP_ALL, SoundKind::Control),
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
