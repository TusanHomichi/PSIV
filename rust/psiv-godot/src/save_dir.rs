//! The one save-directory resolver.
//!
//! Every interactive vanilla launch uses Godot's per-OS user data directory
//! (`<user_data>/saves`). Where an active pack's saves go is the overlay's
//! [`SavePlacement`]: packs that only change art or audio keep the vanilla
//! folder; any pack that changes game data isolates its saves into
//! `<user_data>/saves/mods/<profile>/` (keyed by the save-affecting pack ids
//! in load order, not versions) so modded runs can never overwrite vanilla
//! saves. Scripted runs and opening input probes must name a separate directory with
//! `PSIV_SAVE_DIR` before any save access; an explicit `PSIV_SAVE_DIR` also
//! overrides both vanilla and modded interactive paths.

use godot::prelude::{godot_error, godot_print, godot_warn};
use kit_pack::saves::PROFILES_DIR;
use psiv_data::PackOverlay;
use psiv_data::mods::{LegacyProfile, ModProfile, ModProfileDiff, SavePlacement};
use psiv_runtime::SaveStore;

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

use crate::debug_config::{DebugVar, LaunchSelectors};
use godot::classes::Os;
use godot::obj::Singleton;

/// The environment variable that names a run's save directory.
pub(crate) const SAVE_DIR_ENV: &str = "PSIV_SAVE_DIR";

/// Godot's "run this script instead of the project's main scene" switch; the
/// command line of every `tools/native/native_*.gd` run carries it.
const SCRIPT_ARGUMENT: &str = "--script";

/// A run asked for a save directory that must not be guessed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SaveDirError;

impl std::fmt::Display for SaveDirError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "{SAVE_DIR_ENV} is unset: use a private run directory for automation \
             and copy the source save there if one is needed"
        )
    }
}

impl std::error::Error for SaveDirError {}

/// Check the opening probe before even loading settings or scanning slots.
/// Unlike a native script, the probe enters through the playable main scene.
pub(crate) fn check_opening_directory(
    selectors: &LaunchSelectors,
    save_dir: Option<&OsStr>,
) -> Result<(), SaveDirError> {
    require_run_directory(selectors.present(DebugVar::OpeningInput), save_dir)
}

fn require_run_directory(automated: bool, save_dir: Option<&OsStr>) -> Result<(), SaveDirError> {
    if automated && save_dir.is_none_or(OsStr::is_empty) {
        return Err(SaveDirError);
    }
    Ok(())
}

/// The save directory a run with `arguments` and `save_dir` uses; `placed`
/// is where the active packs' [`SavePlacement`] puts saves under the default
/// root (`<user_data>/saves`, or its profile folder).
///
/// Pure: no environment or filesystem access, so the rule is directly
/// testable. An empty `save_dir` counts as unset — `PSIV_SAVE_DIR=` must not
/// silently become the working directory.
pub(crate) fn resolve_save_directory<Argument: AsRef<OsStr>>(
    arguments: &[Argument],
    save_dir: Option<&OsStr>,
    placed: &Path,
) -> Result<PathBuf, SaveDirError> {
    let scripted = arguments
        .iter()
        .any(|argument| argument.as_ref() == OsStr::new(SCRIPT_ARGUMENT));
    require_run_directory(scripted, save_dir)?;
    Ok(save_dir
        .filter(|value| !value.is_empty())
        .map_or_else(|| placed.to_path_buf(), PathBuf::from))
}

/// In-game notice about where this run's saves are and what wrote them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SaveProfileNotice {
    /// The packs that wrote this folder's saves differ from the active ones.
    Diff(ModProfileDiff),
    /// The folder's `mod_profile.json` could not be read.
    Unreadable(String),
    /// An older release kept these packs' saves in another folder.
    Moved(LegacyProfile),
}

/// Result of resolving the run's save store and checking `mod_profile.json`.
pub(crate) struct ResolvedSaveStore {
    pub(crate) store: Option<SaveStore>,
    pub(crate) notice: Option<SaveProfileNotice>,
}

/// Compares `current` (the save-affecting packs; empty for the vanilla
/// folder) against `<directory>/mod_profile.json`, or—when using the default
/// save root (`default_saves: Some(...)`, i.e. no explicit `PSIV_SAVE_DIR`)
/// and `<directory>` has no sidecar yet—against the most recent prior profile
/// under `<default_saves>/mods/*/`, so adding, removing, or reordering mods
/// still surfaces a notice even though the active save path moved to a new
/// profile slug. `art_only` packs never affect saves, so a sidecar an older
/// release wrote while they were active is read without them.
pub(crate) fn inspect_save_profile_with_fallback(
    directory: &Path,
    default_saves: Option<&Path>,
    current: &ModProfile,
    art_only: &[&str],
) -> Option<SaveProfileNotice> {
    let diff = |previous: ModProfile| {
        let mut previous = previous;
        previous.mods.retain(|m| !art_only.contains(&m.id.as_str()));
        let diff = current.diff_against(&previous);
        (!diff.is_empty()).then_some(SaveProfileNotice::Diff(diff))
    };
    match ModProfile::read_from_dir(directory) {
        Ok(Some(previous)) => return diff(previous),
        Err(error) => return Some(SaveProfileNotice::Unreadable(error.to_string())),
        Ok(None) => {}
    }
    let default_saves = default_saves?;
    if current.mods.is_empty() && has_sram_saves(directory) {
        return None;
    }
    let mods_root = default_saves.join(PROFILES_DIR);
    let exclude = (!current.mods.is_empty()).then_some(directory);
    diff(latest_prior_mod_profile(&mods_root, exclude)?)
}

#[cfg(test)]
pub(crate) fn inspect_save_profile(
    directory: &Path,
    current: &ModProfile,
) -> Option<SaveProfileNotice> {
    inspect_save_profile_with_fallback(directory, None, current, &[])
}

fn has_sram_saves(dir: &Path) -> bool {
    std::fs::read_dir(dir).ok().is_some_and(|entries| {
        entries.flatten().any(|entry| {
            entry
                .path()
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("sram"))
        })
    })
}

fn latest_prior_mod_profile(
    mods_saves_root: &Path,
    exclude_dir: Option<&Path>,
) -> Option<ModProfile> {
    let entries = std::fs::read_dir(mods_saves_root).ok()?;
    let mut best: Option<(std::time::SystemTime, PathBuf, ModProfile)> = None;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() || exclude_dir.is_some_and(|excluded| excluded == path) {
            continue;
        }
        let sidecar = path.join(psiv_data::mods::MOD_PROFILE_FILE);
        let Ok(meta) = std::fs::metadata(&sidecar) else {
            continue;
        };
        let Ok(Some(profile)) = ModProfile::read_from_dir(&path) else {
            continue;
        };
        let modified = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
        let replace = match &best {
            None => true,
            Some((best_time, best_path, _)) => {
                modified > *best_time || (modified == *best_time && path > *best_path)
            }
        };
        if replace {
            best = Some((modified, path, profile));
        }
    }
    best.map(|(_, _, profile)| profile)
}

/// Resolves the default `saves` directory before `PSIV_SAVE_DIR` or mod
/// profile isolation: `<portable_root>/saves` when portable mode is active,
/// otherwise `<user_data>/saves`.
pub(crate) fn resolve_default_saves_dir(user_data: &Path, portable_root: Option<&Path>) -> PathBuf {
    portable_root.unwrap_or(user_data).join("saves")
}

/// The notice for a run whose saves go to `directory`: a folder an older
/// release used for these packs first (default root only), then a sidecar
/// mismatch.
pub(crate) fn save_notice(
    overlay: &PackOverlay,
    placement: &SavePlacement,
    directory: &Path,
    default_saves: Option<&Path>,
) -> Option<SaveProfileNotice> {
    if let Some(root) = default_saves
        && let Some(legacy) = LegacyProfile::find(overlay, placement, root)
    {
        return Some(SaveProfileNotice::Moved(legacy));
    }
    let current = placement
        .profile
        .clone()
        .unwrap_or_else(|| ModProfile::from_packs(&[]));
    let art_only: Vec<&str> = placement
        .plan
        .art_only
        .iter()
        .map(|id| id.as_str())
        .collect();
    inspect_save_profile_with_fallback(directory, default_saves, &current, &art_only)
}

fn log_notice(notice: &SaveProfileNotice) {
    match notice {
        SaveProfileNotice::Diff(diff) => {
            if !diff.added.is_empty() {
                godot_warn!("mod save profile notice: added mods {:?}", diff.added);
            }
            if !diff.removed.is_empty() {
                godot_warn!("mod save profile notice: removed mods {:?}", diff.removed);
            }
            if diff.order_changed {
                godot_warn!("mod save profile notice: mod load order changed");
            }
            for (id, prev, curr) in &diff.version_changes {
                godot_print!(
                    "mod save profile notice: mod `{id}` version changed ({prev} -> {curr})"
                );
            }
        }
        SaveProfileNotice::Unreadable(error) => {
            godot_warn!("could not read existing mod save profile: {error}");
        }
        SaveProfileNotice::Moved(legacy) => {
            godot_warn!(
                "saves for these mods moved; an older release kept them in {}",
                legacy.dir.display()
            );
        }
    }
}

/// The run's save directory as a store, plus any notice to surface in-game.
///
/// The policy is the shell's (`save_dir.rs`): a scripted run that named no
/// directory gets no store, and the session refuses every slot operation
/// instead of falling back to a default path. Otherwise saves go where
/// `overlay`'s [`SavePlacement`] puts them unless `PSIV_SAVE_DIR` overrides
/// it, and a save-affecting profile keeps its `mod_profile.json` current.
pub(crate) fn session_store(overlay: &PackOverlay) -> ResolvedSaveStore {
    let override_dir = std::env::var_os(SAVE_DIR_ENV).filter(|value| !value.is_empty());
    let os = Os::singleton();
    let user_data = PathBuf::from(os.get_user_data_dir().to_string());
    let executable = PathBuf::from(os.get_executable_path().to_string());
    let data_dir_env = std::env::var_os(crate::install::DATA_DIR_ENV);
    let portable_root =
        crate::install::resolve_portable_data_root(data_dir_env.as_deref(), Some(&executable));
    let default_saves = resolve_default_saves_dir(&user_data, portable_root.as_deref());
    let arguments: Vec<OsString> = std::env::args_os().collect();
    let placement = SavePlacement::of(overlay, &default_saves);
    match resolve_save_directory(&arguments, override_dir.as_deref(), &placement.dir) {
        Ok(directory) => {
            let fallback_root = override_dir.is_none().then_some(default_saves.as_path());
            let notice = save_notice(overlay, &placement, &directory, fallback_root);
            if let Some(notice) = &notice {
                log_notice(notice);
            }
            let store = match placement.profile {
                None => SaveStore::new(directory),
                Some(profile) => {
                    godot_print!("modded save directory: {}", directory.display());
                    SaveStore::new(directory).with_mod_profile(profile)
                }
            };
            ResolvedSaveStore {
                store: Some(store),
                notice,
            }
        }
        Err(error) => {
            godot_error!("save slot scan refused: {error}");
            ResolvedSaveStore {
                store: None,
                notice: None,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use psiv_data::mods::{MOD_PROFILE_FORMAT_VERSION, ModProfileEntry};

    /// The profile of `mods` (`(id, version)`, load order).
    fn profile(mods: &[(&str, &str)]) -> ModProfile {
        ModProfile {
            format_version: MOD_PROFILE_FORMAT_VERSION,
            mods: mods
                .iter()
                .map(|(id, version)| ModProfileEntry {
                    id: (*id).to_owned(),
                    name: id.to_uppercase(),
                    version: (*version).to_owned(),
                })
                .collect(),
        }
    }

    fn profile_dir(root: &Path, slug: &str) -> PathBuf {
        root.join(PROFILES_DIR).join(slug)
    }

    const RUN_DIR: &str = "/tmp/psiv-run/saves";
    const INSTALLED: &str = "/home/player/.local/share/PSIV/saves";

    fn scripted() -> [&'static str; 2] {
        ["--script", "/repo/tools/native/native_continue.gd"]
    }

    #[test]
    fn opening_input_cannot_fall_back_to_the_players_saves() {
        let selectors = LaunchSelectors::from_lookup(
            |name| match name {
                "PSIV_DEBUG_OPENING_INPUT" => Some("up".into()),
                "PSIV_DEBUG_TITLE_AUTOSTART" | "PSIV_DEBUG_AUTOCLOSE_SCENE" => Some("1".into()),
                _ => None,
            },
            [],
        );
        assert!(selectors.opening_input_probe().unwrap().is_some());
        for omitted in [None, Some(OsStr::new(""))] {
            assert_eq!(
                check_opening_directory(&selectors, omitted),
                Err(SaveDirError)
            );
            assert_eq!(
                check_opening_directory(&LaunchSelectors::default(), omitted),
                Ok(())
            );
        }
        assert_eq!(
            check_opening_directory(&selectors, Some(OsStr::new(RUN_DIR))),
            Ok(())
        );
    }

    #[test]
    fn scripted_run_without_the_variable_is_refused() {
        let error =
            resolve_save_directory(&scripted(), None, Path::new(INSTALLED)).expect_err("refused");
        let message = error.to_string();
        assert!(message.contains(SAVE_DIR_ENV), "{message}");
        assert!(message.contains("copy the source save"), "{message}");
    }

    #[test]
    fn scripted_run_with_an_empty_variable_is_refused() {
        let error = resolve_save_directory(&scripted(), Some(OsStr::new("")), Path::new(INSTALLED))
            .expect_err("refused");
        assert_eq!(error, SaveDirError);
    }

    #[test]
    fn scripted_run_uses_the_named_directory() {
        let directory =
            resolve_save_directory(&scripted(), Some(OsStr::new(RUN_DIR)), Path::new(INSTALLED))
                .expect("named");
        assert_eq!(directory, PathBuf::from(RUN_DIR));
    }

    #[test]
    fn interactive_checkout_run_uses_godot_user_data() {
        let arguments = ["--path", "godot"];
        let directory =
            resolve_save_directory(&arguments, None, Path::new(INSTALLED)).expect("default");
        assert_eq!(directory, PathBuf::from(INSTALLED));
    }

    #[test]
    fn interactive_run_uses_the_named_directory() {
        let arguments = ["--path", "godot"];
        let directory =
            resolve_save_directory(&arguments, Some(OsStr::new(RUN_DIR)), Path::new(INSTALLED))
                .expect("named");
        assert_eq!(directory, PathBuf::from(RUN_DIR));
    }

    #[test]
    fn save_paths_preserve_spaces_parentheses_and_unicode() {
        let named = OsStr::new("player data/é 日本 (saves)");
        assert_eq!(
            resolve_save_directory(&scripted(), Some(named), Path::new(INSTALLED)),
            Ok(PathBuf::from(named))
        );
        assert_eq!(
            resolve_save_directory(&["--path", "godot"], None, Path::new(named)),
            Ok(PathBuf::from(named))
        );
    }

    #[test]
    fn installed_game_saves_in_its_user_data_folder() {
        let arguments = ["--main-pack", "psiv.pck"];
        let directory =
            resolve_save_directory(&arguments, None, Path::new(INSTALLED)).expect("installed");
        assert_eq!(directory, PathBuf::from(INSTALLED));
    }

    #[test]
    fn installed_game_still_honours_the_variable_and_the_scripted_rule() {
        let named = resolve_save_directory(
            &["--main-pack", "psiv.pck"],
            Some(OsStr::new(RUN_DIR)),
            Path::new(INSTALLED),
        )
        .expect("named");
        assert_eq!(named, PathBuf::from(RUN_DIR));
        let refused = resolve_save_directory(&scripted(), None, Path::new(INSTALLED));
        assert_eq!(refused, Err(SaveDirError));
    }

    #[test]
    fn a_profile_folder_is_used_unless_a_directory_is_named_and_scripts_must_name_one() {
        let installed = ["--main-pack", "psiv.pck"];
        let placed = profile_dir(Path::new(INSTALLED), "hard-mode");
        assert_eq!(
            resolve_save_directory(&installed, None, &placed),
            Ok(placed.clone())
        );
        assert_eq!(
            resolve_save_directory(&installed, Some(OsStr::new(RUN_DIR)), &placed),
            Ok(PathBuf::from(RUN_DIR))
        );
        assert_eq!(
            resolve_save_directory(&scripted(), None, &placed),
            Err(SaveDirError)
        );
    }

    #[test]
    fn inspect_save_profile_detects_diffs_and_stays_quiet_when_matching_or_absent() {
        let dir = psiv_testkit::scratch_dir("save-profile");
        let vanilla = profile(&[]);
        let alpha_beta = profile(&[("alpha", "1.0.0"), ("beta", "1.0.0")]);

        // Negative control 1: no mod_profile.json -> no notice (vanilla and first-run modded).
        assert_eq!(inspect_save_profile(&dir, &vanilla), None);
        assert_eq!(
            inspect_save_profile(&dir, &profile(&[("alpha", "1.0.0")])),
            None
        );

        alpha_beta.write_to_dir(&dir).unwrap();

        // Negative control 2: exact match produces no notice.
        assert_eq!(inspect_save_profile(&dir, &alpha_beta), None);

        // Version change + added + removed.
        let changed = profile(&[("alpha", "2.0.0"), ("gamma", "1.0.0")]);
        let notice = inspect_save_profile(&dir, &changed).expect("diff notice");
        match notice {
            SaveProfileNotice::Diff(diff) => {
                assert_eq!(diff.added, vec!["gamma"]);
                assert_eq!(diff.removed, vec!["beta"]);
                assert_eq!(
                    diff.version_changes,
                    vec![("alpha".into(), "1.0.0".into(), "2.0.0".into())]
                );
                assert!(!diff.order_changed);
            }
            other => panic!("expected Diff, got {other:?}"),
        }

        // Reorder only.
        let reordered = profile(&[("beta", "1.0.0"), ("alpha", "1.0.0")]);
        let reorder = inspect_save_profile(&dir, &reordered).expect("reorder notice");
        assert!(matches!(reorder, SaveProfileNotice::Diff(diff) if diff.order_changed));

        // Corrupt JSON sidecar surfaces Unreadable notice.
        std::fs::write(dir.join(psiv_data::mods::MOD_PROFILE_FILE), "{bad-json").unwrap();
        let corrupt = inspect_save_profile(&dir, &vanilla).expect("corrupt notice");
        assert!(
            matches!(corrupt, SaveProfileNotice::Unreadable(msg) if msg.contains("invalid JSON"))
        );
    }

    #[test]
    fn a_sidecar_written_with_art_only_mods_reads_without_them() {
        let dir = psiv_testkit::scratch_dir("save-profile-art-only");
        // An older release recorded every active mod, art included.
        profile(&[("art", "1.0.0"), ("data", "1.0.0")])
            .write_to_dir(&dir)
            .unwrap();
        let current = profile(&[("data", "1.0.0")]);
        assert!(
            inspect_save_profile_with_fallback(&dir, None, &current, &[]).is_some(),
            "negative control: read as is, `art` looks removed"
        );
        assert_eq!(
            inspect_save_profile_with_fallback(&dir, None, &current, &["art"]),
            None
        );
    }

    #[test]
    fn default_save_path_change_surfaces_prior_profile_mismatch_until_saved() {
        let root = psiv_testkit::scratch_dir("save-profile-fallback");
        let alpha = profile(&[("alpha", "1.0.0")]);
        let combo = profile(&[("alpha", "1.0.0"), ("beta", "1.0.0")]);
        let reordered = profile(&[("beta", "1.0.0"), ("alpha", "1.0.0")]);
        let inspect = |dir: &Path, current: &ModProfile| {
            inspect_save_profile_with_fallback(dir, Some(&root), current, &[])
        };

        // Player previously saved with `[alpha]` under `saves/mods/alpha/`.
        alpha.write_to_dir(&profile_dir(&root, "alpha")).unwrap();

        // Adding `beta` switches the default save directory to `saves/mods/alpha+beta/`
        // (no sidecar yet) and surfaces the Added notice against the prior profile.
        let combo_dir = profile_dir(&root, "alpha+beta");
        let added =
            inspect(&combo_dir, &combo).expect("adding beta should surface prior profile diff");
        assert!(
            matches!(&added, SaveProfileNotice::Diff(diff) if diff.added == vec!["beta"] && diff.removed.is_empty()),
            "{added:?}"
        );

        // Once the new profile saves its own sidecar, exact match becomes quiet again.
        combo.write_to_dir(&combo_dir).unwrap();
        assert_eq!(inspect(&combo_dir, &combo), None);

        // Reordering `[beta, alpha]` switches to `saves/mods/beta+alpha/` and surfaces order_changed.
        let reordered_dir = profile_dir(&root, "beta+alpha");
        let order_notice =
            inspect(&reordered_dir, &reordered).expect("reordering should surface order_changed");
        assert!(
            matches!(&order_notice, SaveProfileNotice::Diff(diff) if diff.order_changed || !diff.added.is_empty()),
            "{order_notice:?}"
        );

        // Disabling all mods with no vanilla `.sram` saves yet surfaces removal; once a vanilla
        // save exists in `saves/`, vanilla launches stay quiet.
        let removed_notice = inspect(&root, &profile(&[]))
            .expect("disabling all mods with no vanilla saves surfaces prior modded profile");
        assert!(
            matches!(&removed_notice, SaveProfileNotice::Diff(diff) if !diff.removed.is_empty()),
            "{removed_notice:?}"
        );
        std::fs::write(root.join("slot_1.sram"), b"vanilla-save").unwrap();
        assert_eq!(inspect(&root, &profile(&[])), None);

        // Explicit PSIV_SAVE_DIR (`default_saves: None`) never peeks at `<root>/mods/`.
        assert_eq!(
            inspect_save_profile_with_fallback(&reordered_dir, None, &reordered, &[]),
            None
        );
    }

    #[test]
    fn a_folder_an_older_release_used_is_noticed_first_and_only_on_the_default_root() {
        use crate::test_support::{install_mod, install_mod_with, sandbox_with_mods};
        let (scratch, _install, base, mods) = sandbox_with_mods("save-notice-moved", &[]);
        let art = install_mod(&mods, "art", &[("assets/sprites/hero.png", b"art")]);
        let start = install_mod_with(
            &mods,
            "start",
            &serde_json::json!({"game": {"psiv": {"entry_map": 0x011}}}),
            &[],
        );
        let (overlay, _) = psiv_data::mods::load_paths(&base, &[art, start]).unwrap();
        let saves = scratch.join("saves");
        let placement = SavePlacement::of(&overlay, &saves);
        // The sandbox is a root of its own, so it keys the profile too.
        assert_eq!(placement.dir, profile_dir(&saves, "sandbox+start"));
        let keyed: Vec<&str> = placement
            .profile
            .as_ref()
            .unwrap()
            .mods
            .iter()
            .map(|m| m.id.as_str())
            .collect();
        assert_eq!(keyed, ["sandbox", "start"], "art never keys a profile");

        // An older release kept `art+start` saves in their own folder.
        let old = profile_dir(&saves, "art+start");
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join("slot_1.sram"), b"save").unwrap();
        profile(&[("art", "1.0.0"), ("start", "1.0.0")])
            .write_to_dir(&old)
            .unwrap();

        let notice = save_notice(&overlay, &placement, &placement.dir, Some(&saves));
        let Some(SaveProfileNotice::Moved(legacy)) = notice else {
            panic!("{notice:?}");
        };
        assert_eq!(legacy.dir, old);
        assert_eq!(
            save_notice(&overlay, &placement, Path::new(RUN_DIR), None),
            None,
            "a named directory never looks for older folders"
        );
        legacy.acknowledge().unwrap();
        let after = save_notice(&overlay, &placement, &placement.dir, Some(&saves));
        assert!(
            !matches!(after, Some(SaveProfileNotice::Moved(_))),
            "said once: {after:?}"
        );
    }

    #[test]
    fn portable_mode_resolves_saves_under_portable_root_while_preserving_overrides_and_script_guard()
     {
        let user_data = Path::new("/home/player/.local/share/PSIV");
        let portable = Path::new("/usb/psiv-portable");
        let portable_saves = resolve_default_saves_dir(user_data, Some(portable));
        assert_eq!(portable_saves, portable.join("saves"));
        assert_eq!(
            resolve_default_saves_dir(user_data, None),
            user_data.join("saves")
        );

        // Interactive portable run saves under `<portable>/saves`.
        assert_eq!(
            resolve_save_directory(&["--main-pack", "psiv.pck"], None, &portable_saves),
            Ok(portable.join("saves"))
        );
        // `PSIV_SAVE_DIR` always takes precedence over portable mode.
        assert_eq!(
            resolve_save_directory(
                &["--main-pack", "psiv.pck"],
                Some(OsStr::new(RUN_DIR)),
                &portable_saves,
            ),
            Ok(PathBuf::from(RUN_DIR))
        );
        // Scripted runs without `PSIV_SAVE_DIR` are still refused in portable mode.
        assert_eq!(
            resolve_save_directory(&scripted(), None, &portable_saves),
            Err(SaveDirError)
        );
    }
}
