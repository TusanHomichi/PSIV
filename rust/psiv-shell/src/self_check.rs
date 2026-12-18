//! Engine-free built-in `--self-check` deterministic smoke verification
//! rules, simulation digest, settings round-trip, save-dir writability probe,
//! and sound synthesis checks shared across Godot and Bevy hosts (#134).

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use psiv_data::{GameData, PsivSettings};
use psiv_pack::rom::sha256;
use psiv_runtime::{Pad, Session};
use psiv_sound::{SAMPLE_RATE, SoundBank, SoundMachine};

use crate::install::Install;
use crate::save_dir;
use crate::settings_store::SettingsStore;

/// CLI flag that triggers built-in deterministic self-check mode.
pub const SELF_CHECK_FLAG: &str = "--self-check";

/// Number of deterministic field simulation frames executed during self-check.
pub const SELF_CHECK_FRAMES: usize = 60;

/// Returns true if `--self-check` was passed in either engine args or user args.
#[must_use]
pub fn is_self_check_requested(args: &[String], user_args: &[String]) -> bool {
    args.iter()
        .chain(user_args.iter())
        .any(|arg| arg == SELF_CHECK_FLAG)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckItem {
    pub name: &'static str,
    pub ok: bool,
    pub detail: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SelfCheckReport {
    pub items: Vec<CheckItem>,
}

impl SelfCheckReport {
    #[must_use]
    pub fn passed(&self) -> bool {
        self.items.iter().all(|item| item.ok)
    }

    #[must_use]
    pub fn exit_code(&self) -> i32 {
        if self.passed() { 0 } else { 1 }
    }

    #[must_use]
    pub fn format(&self) -> String {
        let verdict = if self.passed() { "PASS" } else { "FAIL" };
        let mut out = format!("PSIV self-check: {verdict}\n");
        for item in &self.items {
            let tag = if item.ok { "PASS" } else { "FAIL" };
            out.push_str(&format!("  [{tag}] {}: {}\n", item.name, item.detail));
        }
        out
    }
}

/// Deterministic summary produced by running [`SELF_CHECK_FRAMES`] simulation
/// frames on a loaded [`GameData`] pack.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SimCheckSummary {
    pub map_id: u16,
    pub map_label: String,
    pub frames: usize,
    pub party_cell: (u16, u16),
    pub digest: String,
}

/// Resolves the pack to test for `--self-check`: the active runtime pack if a
/// manifest exists there, otherwise a `packs/sandbox` fallback relative to the
/// checkout, executable, data root, or working directory.
#[must_use]
pub fn resolve_self_check_pack(
    install: &Install,
    selected_pack: &Path,
    executable: Option<&Path>,
    cwd: Option<&Path>,
) -> Option<(PathBuf, &'static str)> {
    if selected_pack.join("manifest.json").is_file() {
        return Some((selected_pack.to_path_buf(), "active"));
    }
    let mut fallbacks = Vec::new();
    fallbacks.push(install.data_root().join("packs/sandbox"));
    if let Some(exe_dir) = executable.and_then(Path::parent) {
        fallbacks.push(exe_dir.join("packs/sandbox"));
    }
    if let Some(dir) = cwd {
        fallbacks.push(dir.join("packs/sandbox"));
    }
    for candidate in fallbacks {
        if candidate.join("manifest.json").is_file() {
            return Some((candidate, "sandbox-fallback"));
        }
    }
    None
}

/// Constructs a field [`Session`] over `data`, advances `frames` deterministic
/// ticks, and hashes map id, frame count, party position/stats, camera, and
/// CRAM words into a SHA-256 digest.
///
/// # Errors
///
/// Returns an error if `Session::start(data).field()` fails.
pub fn run_simulation_check(data: &GameData, frames: usize) -> Result<SimCheckSummary, String> {
    let mut session = Session::start(data.clone()).field()?;
    for _ in 0..frames {
        let _ = session.frame(Pad::NEUTRAL);
    }
    let rt = session.runtime();
    let map_id = rt.map_id().0;
    let map_label = rt
        .map_record()
        .map(psiv_data::MapRecord::label)
        .unwrap_or_else(|| format!("{map_id:#05x}"));
    let cell = rt.state().cell();
    let cam = rt.camera().position();
    let cram = rt.cram();

    let mut buf = Vec::with_capacity(256);
    buf.extend_from_slice(&map_id.to_le_bytes());
    buf.extend_from_slice(&session.main_frame_count().to_le_bytes());
    buf.extend_from_slice(&cell.x.to_le_bytes());
    buf.extend_from_slice(&cell.y.to_le_bytes());
    buf.push(rt.state().facing() as u8);
    buf.extend_from_slice(&rt.game().money().to_le_bytes());
    for slot in rt.game().party() {
        match slot {
            Some(id) => {
                buf.push(id.0);
                if let Some(stats) = rt.game().roster().get(id) {
                    buf.extend_from_slice(&stats.level.to_le_bytes());
                    buf.extend_from_slice(&stats.curr_hp.to_le_bytes());
                    buf.extend_from_slice(&stats.max_hp.to_le_bytes());
                    buf.extend_from_slice(&stats.curr_tp.to_le_bytes());
                    buf.extend_from_slice(&stats.max_tp.to_le_bytes());
                }
            }
            None => buf.push(0xFF),
        }
    }
    buf.extend_from_slice(&cam.0.to_le_bytes());
    buf.extend_from_slice(&cam.1.to_le_bytes());
    buf.push(u8::from(cram.live));
    for word in cram.words {
        buf.extend_from_slice(&word.to_le_bytes());
    }

    let digest = sha256(&buf);
    Ok(SimCheckSummary {
        map_id,
        map_label,
        frames,
        party_cell: (cell.x, cell.y),
        digest,
    })
}

/// Verifies the `settings.json` JSON round-trip without mutating disk files.
///
/// # Errors
///
/// Returns an error if serialization, deserialization, or round-trip equality fails.
pub fn check_settings_round_trip(settings: &PsivSettings) -> Result<String, String> {
    let sanitized = PsivSettings::new(settings.mods.clone(), settings.game.sanitized());
    let json = serde_json::to_string_pretty(&sanitized).map_err(|e| e.to_string())?;
    let reparsed: PsivSettings = serde_json::from_str(&json).map_err(|e| e.to_string())?;
    if reparsed != sanitized {
        return Err("settings round-trip mismatch".to_owned());
    }
    Ok(format!(
        "format_version={} round-trip ok",
        reparsed.format_version()
    ))
}

struct ProbeFileGuard(PathBuf);

impl Drop for ProbeFileGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Verifies that `save_dir` is writable using an isolated probe file that is
/// removed immediately on drop and never touches `.sram` saves.
///
/// # Errors
///
/// Returns an error if `save_dir` cannot be created or written/read back.
pub fn check_save_dir_writable(save_dir: &Path) -> Result<String, String> {
    std::fs::create_dir_all(save_dir)
        .map_err(|e| format!("cannot create {}: {e}", save_dir.display()))?;
    let probe = save_dir.join(format!(".psiv_self_check.{}.probe", std::process::id()));
    let _guard = ProbeFileGuard(probe.clone());
    let marker = b"psiv-self-check-probe";
    std::fs::write(&probe, marker)
        .map_err(|e| format!("cannot write probe in {}: {e}", save_dir.display()))?;
    let read_back = std::fs::read(&probe)
        .map_err(|e| format!("cannot read probe in {}: {e}", save_dir.display()))?;
    if read_back != marker {
        return Err("probe contents mismatch".to_owned());
    }
    Ok(format!("writable ({})", save_dir.display()))
}

/// Verifies sound-bank resolution and 64 samples of pure Rust FM/PSG synthesis.
///
/// # Errors
///
/// Returns an error if building the bank fails, samples are non-finite, or the
/// sound machine reports an error.
pub fn check_sound_synth(data: &GameData) -> Result<String, String> {
    let bank = SoundBank::try_from(data.sound()).map_err(|error| error.to_string())?;
    let seq_count = bank.sequences.len();
    let mut machine = SoundMachine::new();
    machine.load_bank(bank);
    let rendered = machine.render_frames(64);
    if rendered.len() != 64
        || rendered
            .iter()
            .any(|f| !f.left.is_finite() || !f.right.is_finite())
    {
        return Err("sound synthesizer produced non-finite samples".to_owned());
    }
    if let Some(err) = machine.last_error() {
        return Err(format!("sound machine error: {err:?}"));
    }
    Ok(format!("synth={} Hz sequences={seq_count}", SAMPLE_RATE))
}

/// Runs the shared pack-load and 60-frame simulation checks, returning `(pack_item, sim_item, loaded_data)`.
#[must_use]
pub fn run_pack_and_sim_checks(
    install: &Install,
    selected_pack: &Path,
    executable: Option<&Path>,
    cwd: Option<&Path>,
) -> (CheckItem, CheckItem, Option<GameData>) {
    let (pack_item, loaded_data) =
        match resolve_self_check_pack(install, selected_pack, executable, cwd) {
            Some((pack_path, source)) => match GameData::load(&pack_path) {
                Ok(data) => (
                    CheckItem {
                        name: "pack",
                        ok: true,
                        detail: format!("{source} ({}, {} maps)", pack_path.display(), data.len()),
                    },
                    Some(data),
                ),
                Err(err) => (
                    CheckItem {
                        name: "pack",
                        ok: false,
                        detail: format!("failed to load {}: {err}", pack_path.display()),
                    },
                    None,
                ),
            },
            None => (
                CheckItem {
                    name: "pack",
                    ok: false,
                    detail: format!(
                        "no runtime pack at {} and no packs/sandbox fallback found",
                        selected_pack.display()
                    ),
                },
                None,
            ),
        };

    let sim_item = if let Some(data) = loaded_data.as_ref() {
        match run_simulation_check(data, SELF_CHECK_FRAMES) {
            Ok(sim) => CheckItem {
                name: "simulation",
                ok: true,
                detail: format!(
                    "map={} ({:#05x}) cell=({},{}) frames={} sha256={}",
                    sim.map_label,
                    sim.map_id,
                    sim.party_cell.0,
                    sim.party_cell.1,
                    sim.frames,
                    &sim.digest[..16]
                ),
            },
            Err(err) => CheckItem {
                name: "simulation",
                ok: false,
                detail: err,
            },
        }
    } else {
        CheckItem {
            name: "simulation",
            ok: false,
            detail: "skipped (pack failed to load)".to_owned(),
        }
    };

    (pack_item, sim_item, loaded_data)
}

/// Runs the shared settings round-trip check over an already-opened [`SettingsStore`].
#[must_use]
pub fn run_settings_check(store: &SettingsStore) -> CheckItem {
    match check_settings_round_trip(store.all()) {
        Ok(detail) => {
            let origin = store
                .path()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "ephemeral".to_owned());
            CheckItem {
                name: "settings",
                ok: true,
                detail: format!("{detail} ({origin})"),
            }
        }
        Err(err) => CheckItem {
            name: "settings",
            ok: false,
            detail: err,
        },
    }
}

/// Resolves the active save directory and probes writability without touching `.sram` saves.
#[must_use]
pub fn run_save_dir_check<A: AsRef<OsStr>>(
    raw_args: &[A],
    save_override: Option<&OsStr>,
    default_saves: &Path,
) -> CheckItem {
    match save_dir::resolve_save_directory(raw_args, save_override, default_saves) {
        Ok(dir) => match check_save_dir_writable(&dir) {
            Ok(detail) => CheckItem {
                name: "save_dir",
                ok: true,
                detail,
            },
            Err(err) => CheckItem {
                name: "save_dir",
                ok: false,
                detail: err,
            },
        },
        Err(err) => CheckItem {
            name: "save_dir",
            ok: false,
            detail: err.to_string(),
        },
    }
}

/// Combines host audio health with sound-bank synthesis verification for `--self-check`.
#[must_use]
pub fn run_audio_check(
    host_audio_ok: bool,
    host_audio_prefix: &str,
    host_audio_err_prefix: &str,
    loaded_data: Option<&GameData>,
) -> CheckItem {
    let synth_res = loaded_data
        .map(check_sound_synth)
        .unwrap_or_else(|| Ok("synth=skipped (no pack)".to_owned()));
    match synth_res {
        Ok(synth_detail) => CheckItem {
            name: "audio",
            ok: host_audio_ok,
            detail: format!("{host_audio_prefix} {synth_detail}"),
        },
        Err(err) => CheckItem {
            name: "audio",
            ok: false,
            detail: format!("{host_audio_err_prefix} {err}"),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn argument_detection_finds_self_check_in_engine_or_user_args() {
        assert!(!is_self_check_requested(&[], &[]));
        assert!(!is_self_check_requested(
            &["--headless".to_owned()],
            &["--verbose".to_owned()]
        ));
        assert!(is_self_check_requested(
            &["--headless".to_owned(), "--self-check".to_owned()],
            &[]
        ));
        assert!(is_self_check_requested(
            &["--headless".to_owned()],
            &["--self-check".to_owned()]
        ));
    }

    #[test]
    fn pure_simulation_settings_save_probe_and_synth_pass_deterministically_on_sandbox() {
        let sandbox = psiv_testkit::sandbox_pack();
        let data = GameData::load(&sandbox).expect("sandbox loads");

        let first = run_simulation_check(&data, SELF_CHECK_FRAMES).expect("first sim");
        let second = run_simulation_check(&data, SELF_CHECK_FRAMES).expect("second sim");
        assert_eq!(
            first, second,
            "self-check simulation digest must be deterministic"
        );
        assert_eq!(first.frames, SELF_CHECK_FRAMES);
        assert_eq!(first.digest.len(), 64);

        let settings_detail = check_settings_round_trip(&PsivSettings::default()).unwrap();
        assert!(
            settings_detail.contains("round-trip ok"),
            "{settings_detail}"
        );

        let scratch = psiv_testkit::scratch_dir("self-check-save-probe");
        let save_detail = check_save_dir_writable(&scratch).unwrap();
        assert!(save_detail.contains("writable"), "{save_detail}");
        // Probe file must be cleaned up immediately on drop.
        assert_eq!(
            std::fs::read_dir(&scratch).unwrap().count(),
            0,
            "save probe must leave no residual files"
        );

        let synth_detail = check_sound_synth(&data).unwrap();
        assert!(synth_detail.contains("synth="), "{synth_detail}");

        let report = SelfCheckReport {
            items: vec![
                CheckItem {
                    name: "simulation",
                    ok: true,
                    detail: first.digest,
                },
                CheckItem {
                    name: "settings",
                    ok: true,
                    detail: settings_detail,
                },
            ],
        };
        assert!(report.passed());
        assert_eq!(report.exit_code(), 0);
        assert!(report.format().starts_with("PSIV self-check: PASS\n"));
    }

    #[test]
    fn resolve_self_check_pack_falls_back_to_sandbox_when_active_pack_is_absent() {
        let scratch = psiv_testkit::scratch_dir("self-check-pack-fallback");
        let repo_root = psiv_testkit::repo_root();
        let install = Install::Checkout {
            root: scratch.to_path_buf(),
        };
        let missing = scratch.join("runtime-pack");

        let resolved = resolve_self_check_pack(&install, &missing, None, Some(&repo_root))
            .expect("should fall back to packs/sandbox");
        assert_eq!(resolved.0, repo_root.join("packs/sandbox"));
        assert_eq!(resolved.1, "sandbox-fallback");
    }

    #[test]
    fn self_check_report_formats_failures_and_unwritable_save_dir() {
        let scratch = psiv_testkit::scratch_dir("self-check-failures");
        let not_a_dir = scratch.join("occupied-file");
        std::fs::write(&not_a_dir, b"occupied").unwrap();

        let save_item = run_save_dir_check::<&str>(&[], Some(not_a_dir.as_os_str()), &scratch);
        assert_eq!(save_item.name, "save_dir");
        assert!(!save_item.ok);

        let audio_fail = run_audio_check(false, "driver=bad", "driver=bad", None);
        assert!(!audio_fail.ok);

        let report = SelfCheckReport {
            items: vec![
                CheckItem {
                    name: "pack",
                    ok: true,
                    detail: "ok".to_owned(),
                },
                save_item,
                audio_fail,
            ],
        };
        assert!(!report.passed());
        assert_eq!(report.exit_code(), 1);
        let formatted = report.format();
        assert!(formatted.starts_with("PSIV self-check: FAIL\n"));
        assert!(formatted.contains("  [PASS] pack: ok\n"));
        assert!(formatted.contains("  [FAIL] save_dir:"));
        assert!(formatted.contains("  [FAIL] audio:"));
    }
}
