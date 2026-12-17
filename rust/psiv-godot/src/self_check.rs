//! Built-in `--self-check` deterministic smoke verification CLI mode (#134).
//!
//! Runs before any Godot scene nodes are allocated so exiting produces zero
//! leaked nodes and a deterministic `0` (PASS) or `1` (FAIL) process status.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use godot::classes::{AudioServer, Os};
use godot::obj::Singleton;
use godot::prelude::*;
use psiv_data::{GameData, PsivSettings};
use psiv_pack::rom::sha256;
use psiv_runtime::{Pad, Session};
use psiv_sound::{SAMPLE_RATE, SoundBank, SoundMachine};

use psiv_shell::install::{self, Install};
use psiv_shell::save_dir;

/// CLI flag that triggers built-in deterministic self-check mode.
pub(crate) const SELF_CHECK_FLAG: &str = "--self-check";

/// Number of deterministic field simulation frames executed during self-check.
pub(crate) const SELF_CHECK_FRAMES: usize = 60;

/// Returns true if `--self-check` was passed in either engine args or user args.
pub(crate) fn is_self_check_requested(args: &[String], user_args: &[String]) -> bool {
    args.iter()
        .chain(user_args.iter())
        .any(|arg| arg == SELF_CHECK_FLAG)
}

/// Checks Godot's `OS` command-line arguments for `--self-check`.
pub(crate) fn is_requested_from_os() -> bool {
    let os = Os::singleton();
    let collect = |arr: PackedStringArray| -> Vec<String> {
        arr.as_slice().iter().map(GString::to_string).collect()
    };
    is_self_check_requested(
        &collect(os.get_cmdline_args()),
        &collect(os.get_cmdline_user_args()),
    )
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CheckItem {
    pub(crate) name: &'static str,
    pub(crate) ok: bool,
    pub(crate) detail: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SelfCheckReport {
    pub(crate) items: Vec<CheckItem>,
}

impl SelfCheckReport {
    pub(crate) fn passed(&self) -> bool {
        self.items.iter().all(|item| item.ok)
    }

    pub(crate) fn exit_code(&self) -> i32 {
        if self.passed() { 0 } else { 1 }
    }

    pub(crate) fn format(&self) -> String {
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
pub(crate) struct SimCheckSummary {
    pub(crate) map_id: u16,
    pub(crate) map_label: String,
    pub(crate) frames: usize,
    pub(crate) party_cell: (u16, u16),
    pub(crate) digest: String,
}

/// Resolves the pack to test for `--self-check`: the active runtime pack if a
/// manifest exists there, otherwise a `packs/sandbox` fallback relative to the
/// checkout, executable, data root, or working directory.
pub(crate) fn resolve_self_check_pack(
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
pub(crate) fn run_simulation_check(
    data: &GameData,
    frames: usize,
) -> Result<SimCheckSummary, String> {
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
pub(crate) fn check_settings_round_trip(settings: &PsivSettings) -> Result<String, String> {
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
pub(crate) fn check_save_dir_writable(save_dir: &Path) -> Result<String, String> {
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

/// Verifies sound-bank resolution and 1 frame of pure Rust FM/PSG synthesis.
pub(crate) fn check_sound_synth(data: &GameData) -> Result<String, String> {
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

/// Runs the full `--self-check` suite, prints the 1-page verdict, and returns
/// process exit code `0` (PASS) or `1` (FAIL).
pub(crate) fn run_and_report() -> i32 {
    let mut items = Vec::new();
    let install = crate::install::current_install();
    let (selected_pack, _) = install::pack_directory(&install);
    let os = Os::singleton();
    let executable = PathBuf::from(os.get_executable_path().to_string());
    let cwd = std::env::current_dir().ok();

    // 1. Pack load (active pack or sandbox fallback).
    let loaded_data = match resolve_self_check_pack(
        &install,
        &selected_pack,
        Some(&executable),
        cwd.as_deref(),
    ) {
        Some((pack_path, source)) => match GameData::load(&pack_path) {
            Ok(data) => {
                items.push(CheckItem {
                    name: "pack",
                    ok: true,
                    detail: format!("{source} ({}, {} maps)", pack_path.display(), data.len()),
                });
                Some(data)
            }
            Err(err) => {
                items.push(CheckItem {
                    name: "pack",
                    ok: false,
                    detail: format!("failed to load {}: {err}", pack_path.display()),
                });
                None
            }
        },
        None => {
            items.push(CheckItem {
                name: "pack",
                ok: false,
                detail: format!(
                    "no runtime pack at {} and no packs/sandbox fallback found",
                    selected_pack.display()
                ),
            });
            None
        }
    };

    // 2. Deterministic simulation check + digest.
    if let Some(data) = loaded_data.as_ref() {
        match run_simulation_check(data, SELF_CHECK_FRAMES) {
            Ok(sim) => items.push(CheckItem {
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
            }),
            Err(err) => items.push(CheckItem {
                name: "simulation",
                ok: false,
                detail: err,
            }),
        }
    } else {
        items.push(CheckItem {
            name: "simulation",
            ok: false,
            detail: "skipped (pack failed to load)".to_owned(),
        });
    }

    // 3. Settings load and JSON round-trip.
    let folder = psiv_shell::mod_boot::folder_catalog(&install, &selected_pack);
    let store =
        crate::settings_store::load(&install, &psiv_shell::mod_boot::migration_scan(&folder));
    match check_settings_round_trip(store.all()) {
        Ok(detail) => {
            let origin = store
                .path()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "ephemeral".to_owned());
            items.push(CheckItem {
                name: "settings",
                ok: true,
                detail: format!("{detail} ({origin})"),
            });
        }
        Err(err) => items.push(CheckItem {
            name: "settings",
            ok: false,
            detail: err,
        }),
    }

    // 4. Save directory writability probe (isolated, never touches `.sram`).
    let user_data = PathBuf::from(os.get_user_data_dir().to_string());
    let data_dir_env = std::env::var_os(install::DATA_DIR_ENV);
    let portable_root =
        install::resolve_portable_data_root(data_dir_env.as_deref(), Some(&executable));
    let default_saves = save_dir::resolve_default_saves_dir(&user_data, portable_root.as_deref());
    let save_override = std::env::var_os("PSIV_SAVE_DIR");
    let raw_args: Vec<OsString> = std::env::args_os().collect();
    match save_dir::resolve_save_directory(&raw_args, save_override.as_deref(), &default_saves) {
        Ok(dir) => match check_save_dir_writable(&dir) {
            Ok(detail) => items.push(CheckItem {
                name: "save_dir",
                ok: true,
                detail,
            }),
            Err(err) => items.push(CheckItem {
                name: "save_dir",
                ok: false,
                detail: err,
            }),
        },
        Err(err) => items.push(CheckItem {
            name: "save_dir",
            ok: false,
            detail: err.to_string(),
        }),
    }

    // 5. Audio server init + synth check (compatible with `--audio-driver Dummy`).
    let audio_server = AudioServer::singleton();
    let driver = audio_server.get_driver_name().to_string();
    let mix_rate = audio_server.get_mix_rate();
    let buses = audio_server.get_bus_count();
    let synth_res = loaded_data
        .as_ref()
        .map(check_sound_synth)
        .unwrap_or_else(|| Ok("synth=skipped (no pack)".to_owned()));
    match synth_res {
        Ok(synth_detail) => items.push(CheckItem {
            name: "audio",
            ok: mix_rate.is_finite() && mix_rate > 0.0 && buses >= 1,
            detail: format!(
                "driver={driver} mix_rate={mix_rate:.0}Hz buses={buses} {synth_detail}"
            ),
        }),
        Err(err) => items.push(CheckItem {
            name: "audio",
            ok: false,
            detail: format!("driver={driver} {err}"),
        }),
    }

    let report = SelfCheckReport { items };
    let text = report.format();
    godot_print!("{text}");
    report.exit_code()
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
}
