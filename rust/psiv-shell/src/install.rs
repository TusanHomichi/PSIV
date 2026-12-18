//! What kind of run this is, and where it keeps its runtime pack and saves.
//!
//! An installed game (an exported build, Godot's `template` feature) keeps the
//! pack and the saves in the per-user data folder Godot names for the project
//! (`config/custom_user_dir_name` in `project.godot`): a release folder may be
//! read-only, and a game started from a launcher has no useful working
//! directory. It builds the pack in-process via `psiv-pack` (#216). A checkout run (the editor binary, from a run root or the
//! editor) reads the checkout's `runtime-pack`. Every launch keeps saves in
//! Godot's per-user data directory (`save_dir.rs`). `PSIV_RUNTIME_PACK` names a pack for either.
//!
//! The rules are pure functions of their inputs, so they are tested here;
//! host adapters feed OS/engine paths into [`Install::resolve`].

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

/// The environment variable that names a runtime pack directory.
const PACK_ENV: &str = "PSIV_RUNTIME_PACK";

/// Per-user application directory name matching Godot's `custom_user_dir_name`.
pub const APP_USER_DIR_NAME: &str = "PSIV";

/// Target desktop OS family governing default per-user data directories.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostOs {
    Linux,
    MacOs,
    Windows,
}

impl HostOs {
    /// Returns the compiled host OS family.
    #[must_use]
    pub const fn current() -> Self {
        if cfg!(target_os = "macos") {
            Self::MacOs
        } else if cfg!(windows) {
            Self::Windows
        } else {
            Self::Linux
        }
    }
}

fn non_empty_path(raw: Option<&OsStr>) -> Option<PathBuf> {
    raw.filter(|value| !value.is_empty()).map(PathBuf::from)
}

/// Resolves the platform's per-user PSIV data directory:
/// - Linux: `$XDG_DATA_HOME/PSIV`, else `$HOME/.local/share/PSIV`
/// - macOS: `$HOME/Library/Application Support/PSIV`
/// - Windows: `%APPDATA%\PSIV`, else `%USERPROFILE%\AppData\Roaming\PSIV`
/// - Fallback: `<fallback_root>/PSIV` if all platform env vars are unset/empty
#[must_use]
pub fn resolve_os_user_data_dir(
    os: HostOs,
    xdg_data_home: Option<&OsStr>,
    home: Option<&OsStr>,
    appdata: Option<&OsStr>,
    userprofile: Option<&OsStr>,
    fallback_root: Option<&Path>,
) -> Option<PathBuf> {
    let resolved = match os {
        HostOs::Linux => non_empty_path(xdg_data_home)
            .or_else(|| non_empty_path(home).map(|h| h.join(".local/share"))),
        HostOs::MacOs => {
            non_empty_path(home).map(|h| h.join("Library").join("Application Support"))
        }
        HostOs::Windows => non_empty_path(appdata)
            .or_else(|| non_empty_path(userprofile).map(|u| u.join("AppData").join("Roaming"))),
    };
    resolved
        .or_else(|| fallback_root.map(Path::to_path_buf))
        .map(|base| base.join(APP_USER_DIR_NAME))
}

/// Resolves the active host's OS per-user PSIV data directory from process env vars.
#[must_use]
pub fn current_os_user_data_dir(fallback_root: Option<&Path>) -> Option<PathBuf> {
    let xdg = std::env::var_os("XDG_DATA_HOME");
    let home = std::env::var_os("HOME");
    let appdata = std::env::var_os("APPDATA");
    let userprofile = std::env::var_os("USERPROFILE");
    resolve_os_user_data_dir(
        HostOs::current(),
        xdg.as_deref(),
        home.as_deref(),
        appdata.as_deref(),
        userprofile.as_deref(),
        fallback_root,
    )
}

/// The environment variable that opts into a portable data root for
/// `runtime-pack`, `saves`, `mods`, and `settings.json`.
pub const DATA_DIR_ENV: &str = "PSIV_DATA_DIR";

/// Sentinel file placed beside the executable to opt into portable mode.
pub const PORTABLE_SENTINEL: &str = "portable.txt";

/// The environment variable that names explicit mod directories (OS path list
/// separator: `:` on Linux/macOS, `;` on Windows) or `"none"` / `"0"` to
/// disable automatic mod discovery.
const MODS_ENV: &str = "PSIV_MODS";

/// The pack's directory name, in the user data folder and in a checkout.
const PACK_NAME: &str = "runtime-pack";

/// The mods directory name, in the user data folder and in a checkout.
const MODS_NAME: &str = "mods";

/// How this run was started.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Install {
    /// An exported build: `user_data` is Godot's user data folder.
    Installed {
        user_data: PathBuf,
        executable: PathBuf,
    },
    /// The editor binary running the project: `root` is the directory that
    /// holds `godot/` (a checkout, or a run root).
    Checkout { root: PathBuf },
}

/// Resolves an opt-in portable data root:
/// 1. `PSIV_DATA_DIR` when set and non-empty.
/// 2. The directory containing `executable` when a `portable.txt` sentinel file
///    exists beside it.
///
/// Returns `None` when neither is active.
pub fn resolve_portable_data_root(
    data_dir_env: Option<&OsStr>,
    executable: Option<&Path>,
) -> Option<PathBuf> {
    if let Some(dir) = data_dir_env.filter(|value| !value.is_empty()) {
        return Some(PathBuf::from(dir));
    }
    let exe_dir = executable?.parent()?;
    exe_dir
        .join(PORTABLE_SENTINEL)
        .is_file()
        .then(|| exe_dir.to_path_buf())
}

impl Install {
    /// Pure resolver backing host detection: applies opt-in portable data
    /// root resolution (`PSIV_DATA_DIR` or `portable.txt` beside `executable`).
    pub fn resolve(
        is_template: bool,
        user_data: PathBuf,
        executable: PathBuf,
        checkout_root: PathBuf,
        data_dir_env: Option<&OsStr>,
    ) -> Self {
        let portable_root = resolve_portable_data_root(data_dir_env, Some(&executable));
        if is_template {
            Install::Installed {
                user_data: portable_root.unwrap_or(user_data),
                executable,
            }
        } else {
            Install::Checkout {
                root: portable_root.unwrap_or(checkout_root),
            }
        }
    }

    /// The active data root (`user_data` for installed builds, `root` for
    /// checkouts, or the portable root when opted in).
    pub fn data_root(&self) -> &Path {
        match self {
            Install::Installed { user_data, .. } => user_data,
            Install::Checkout { root } => root,
        }
    }

    /// The exported build's executable path; `None` for a checkout.
    pub fn executable(&self) -> Option<&Path> {
        match self {
            Install::Installed { executable, .. } => Some(executable),
            Install::Checkout { .. } => None,
        }
    }

    /// The user data folder of an installed game; `None` for a checkout.
    pub fn user_data(&self) -> Option<&Path> {
        match self {
            Install::Installed { user_data, .. } => Some(user_data),
            Install::Checkout { .. } => None,
        }
    }

    /// The pack this run reads, before `PSIV_RUNTIME_PACK` is applied.
    fn default_pack(&self) -> PathBuf {
        match self {
            Install::Installed { user_data, .. } => user_data.join(PACK_NAME),
            Install::Checkout { root } => root.join(PACK_NAME),
        }
    }

    /// The mods directory for this install (`<user_data>/mods` or `<root>/mods`).
    pub fn mods_dir(&self) -> PathBuf {
        match self {
            Install::Installed { user_data, .. } => user_data.join(MODS_NAME),
            Install::Checkout { root } => root.join(MODS_NAME),
        }
    }
}

/// Process-scoped pack override selected in-session (for example the no-ROM
/// Sandbox launcher on `PackSetup`). Overridden by an explicit `PSIV_RUNTIME_PACK`.
static SESSION_PACK_OVERRIDE: Mutex<Option<PathBuf>> = Mutex::new(None);

pub fn set_session_pack_override(pack: Option<PathBuf>) {
    *SESSION_PACK_OVERRIDE
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = pack;
}

pub fn session_pack_override() -> Option<PathBuf> {
    SESSION_PACK_OVERRIDE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

/// Locates or generates the MIT zero-ROM starter pack (`packs/sandbox`) for
/// the current install.
pub fn prepare_sandbox_pack(install: &Install) -> Result<PathBuf, String> {
    let candidates: Vec<PathBuf> = match install {
        Install::Checkout { root } => vec![root.join("packs/sandbox")],
        Install::Installed {
            user_data,
            executable,
        } => {
            let mut list = Vec::new();
            if let Some(dir) = executable.parent() {
                list.push(dir.join("packs/sandbox"));
            }
            list.push(user_data.join("packs/sandbox"));
            list
        }
    };
    for candidate in &candidates {
        if candidate.join("manifest.json").is_file() {
            return Ok(candidate.clone());
        }
    }
    let target = match install {
        Install::Checkout { root } => root.join("packs/sandbox"),
        Install::Installed { user_data, .. } => user_data.join("packs/sandbox"),
    };
    psiv_pack::sandbox::build_sandbox_pack(&target).map_err(|e| e.to_string())?;
    Ok(target)
}

/// Process-scoped bypass set when the player clicks "Launch Unmodified" on the
/// mod load error screen; cleared on explicit retry or mod reload.
static SESSION_IGNORE_MODS: AtomicBool = AtomicBool::new(false);

pub fn set_session_ignore_mods(ignore: bool) {
    SESSION_IGNORE_MODS.store(ignore, Ordering::Relaxed);
}

pub fn session_ignore_mods() -> bool {
    SESSION_IGNORE_MODS.load(Ordering::Relaxed)
}

/// Underlying mod source selected before applying a session bypass.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IgnoredModSource {
    /// Automatic discovery from `<install>/mods/`.
    Directory { mods_dir: PathBuf },
    /// Explicit mod folder list supplied via `PSIV_MODS=...` (read-only in-game).
    ExplicitPaths { paths: Vec<PathBuf> },
}

/// How mods are selected for this run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModSourceMode {
    /// No mod directory or explicit mod paths were configured for this launch.
    Unconfigured,
    /// Automatic discovery from `<install>/mods/`, in the order `settings.json` keeps.
    Directory { mods_dir: PathBuf },
    /// Explicitly disabled via `PSIV_MODS=none` (or `0` / `off` / `false`).
    DisabledByEnv { raw: String },
    /// Explicit mod folder list supplied via `PSIV_MODS=...` (read-only in-game).
    ExplicitPaths { paths: Vec<PathBuf> },
    /// Temporarily bypassed for this session from the mod load error screen,
    /// preserving the underlying source and its read-only policy.
    IgnoredForSession { underlying: IgnoredModSource },
}

/// Resolves the active mod selection mode from `PSIV_MODS`, the session bypass
/// flag, and the install's `mods/` directory. Pure function.
pub fn resolve_mod_source(
    override_mods: Option<&OsStr>,
    session_ignored: bool,
    install: &Install,
) -> ModSourceMode {
    let mods_dir = install.mods_dir();
    if let Some(raw) = override_mods.filter(|v| !v.is_empty()) {
        let trimmed = raw.to_string_lossy().trim().to_owned();
        let lower = trimmed.to_ascii_lowercase();
        if matches!(lower.as_str(), "none" | "0" | "off" | "false") {
            return ModSourceMode::DisabledByEnv { raw: trimmed };
        }
        let paths: Vec<PathBuf> = std::env::split_paths(raw)
            .filter(|dir| !dir.as_os_str().is_empty())
            .collect();
        return if session_ignored {
            ModSourceMode::IgnoredForSession {
                underlying: IgnoredModSource::ExplicitPaths { paths },
            }
        } else {
            ModSourceMode::ExplicitPaths { paths }
        };
    }
    if session_ignored {
        ModSourceMode::IgnoredForSession {
            underlying: IgnoredModSource::Directory { mods_dir },
        }
    } else {
        ModSourceMode::Directory { mods_dir }
    }
}

/// This run's mod source: `PSIV_MODS`, then the session bypass, then the
/// install's mods folder.
pub fn current_mod_source(install: &Install) -> ModSourceMode {
    let override_mods = std::env::var_os(MODS_ENV);
    resolve_mod_source(override_mods.as_deref(), session_ignore_mods(), install)
}

/// The runtime pack a run reads: an explicit in-session choice (such as
/// launching Sandbox from `PackSetup`), else `PSIV_RUNTIME_PACK` when set and
/// non-empty, else the install's default pack.
pub fn resolve_pack_directory_with_session(
    override_dir: Option<&OsStr>,
    session_override: Option<&Path>,
    install: &Install,
) -> PathBuf {
    if let Some(directory) = session_override {
        return directory.to_path_buf();
    }
    if let Some(directory) = override_dir.filter(|value| !value.is_empty()) {
        return PathBuf::from(directory);
    }
    install.default_pack()
}

/// The runtime pack a run reads: `PSIV_RUNTIME_PACK` when it is set and not
/// empty, else the install's own.
#[cfg(test)]
pub fn resolve_pack_directory(override_dir: Option<&OsStr>, install: &Install) -> PathBuf {
    resolve_pack_directory_with_session(override_dir, None, install)
}

/// The run's pack directory, and whether `PSIV_RUNTIME_PACK` chose it.
pub fn pack_directory(install: &Install) -> (PathBuf, bool) {
    let override_dir = std::env::var_os(PACK_ENV).filter(|value| !value.is_empty());
    let session = session_pack_override();
    (
        resolve_pack_directory_with_session(override_dir.as_deref(), session.as_deref(), install),
        override_dir.is_some() || session.is_some(),
    )
}

/// Where a run reads the pack it selected, and where a rebuild writes it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackPaths {
    /// The selection resolved once, so a build swapping a new version in
    /// while the run reads cannot mix two versions.
    pub read: PathBuf,
    /// The selection itself: the builder swaps the new pack in under this
    /// name, never writing into the version it names, which other runs may
    /// be reading.
    pub rebuild: PathBuf,
}

impl PackPaths {
    pub fn of(selected: PathBuf) -> Self {
        Self {
            read: selected.canonicalize().unwrap_or_else(|_| selected.clone()),
            rebuild: selected,
        }
    }
}

/// What a run starts from: the one definition of a pack a run
/// can use, for the boot itself and for the base-pack check that runs before
/// any mod is validated ([`crate::mod_boot::boot`]). A pack that fails it goes to
/// `PackSetup`, never to a later failure: the battle command art is part of
/// it because `configure_battles` cannot present a battle without it.
pub struct StartupPack {
    pub data: psiv_data::GameData,
    /// The battle records mod validation already loaded; `None` has
    /// `configure_battles` load them through the overlay.
    pub battle: Option<psiv_data::BattleFiles>,
    pub command_art: psiv_data::CommandUiArt,
}

impl StartupPack {
    /// Reuses what mod validation loaded (`validated`), else loads `overlay`.
    pub fn load(
        overlay: &psiv_data::PackOverlay,
        validated: Option<psiv_data::ValidatedPack>,
    ) -> Result<Self, psiv_data::DataError> {
        let Some(validated) = validated else {
            let pack = Self {
                data: psiv_data::GameData::load_overlay(overlay)?,
                battle: None,
                command_art: psiv_data::CommandUiArt::load_overlay(overlay)?,
            };
            // Report missing, old or incomplete data first. Even with valid
            // data, a broken descriptor leaves the save directory unknown.
            overlay.require_root()?;
            return Ok(pack);
        };
        let command_art = match validated.command_ui_art {
            Some(art) => art,
            None => psiv_data::CommandUiArt::load_overlay(overlay)?,
        };
        Ok(Self {
            data: validated.game_data,
            battle: validated.battle_files,
            command_art,
        })
    }
}

/// Only confirmed first-run absence is quiet. Keep the loader's diagnostic
/// for unreadable paths, broken links, and incomplete or malformed packs.
pub fn pack_load_problem(pack: &Path, error: &psiv_data::DataError) -> Option<String> {
    let missing_manifest = matches!(
        error,
        psiv_data::DataError::Io { path, source }
            if path == &pack.join("manifest.json")
                && source.kind() == std::io::ErrorKind::NotFound
    );
    let absent = missing_manifest
        && matches!(std::fs::symlink_metadata(pack), Err(e) if e.kind() == std::io::ErrorKind::NotFound);
    (!absent).then(|| error.to_string())
}

#[cfg(test)]
#[path = "install/pack_load_tests.rs"]
mod pack_load_tests;

/// How a checkout builds `psiv-pack` and runs it, from the repository root
/// (docs/DEVELOPMENT.md, "Prepare the local pack"); the ROM and the pack
/// directory follow.
pub const CHECKOUT_BUILDER: &str =
    "cargo run --release --manifest-path rust/Cargo.toml -p psiv-pack --";

/// What a checkout run with no usable pack tells its developer: a checkout
/// has no `psiv-pack` beside its executable (a run root holds only the
/// project and the library), so the pack is built the documented way, into
/// `named` (the directory `PSIV_RUNTIME_PACK` names) or the checkout's own.
pub fn checkout_instructions(named: Option<&Path>) -> String {
    let pack = named.map_or_else(|| PACK_NAME.to_owned(), |path| path.display().to_string());
    format!(
        "Build it from your checkout's root, then start the game again:\n\n\
         {CHECKOUT_BUILDER} /path/to/your/ROM {pack}"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn installed() -> Install {
        Install::Installed {
            user_data: PathBuf::from("/home/player/.local/share/PSIV"),
            executable: PathBuf::from("/games/psiv/psiv.x86_64"),
        }
    }

    fn checkout() -> Install {
        Install::Checkout {
            root: PathBuf::from("/src/PSIV"),
        }
    }

    /// A fresh scratch directory's guard, and its canonical path.
    fn scratch(name: &str) -> (psiv_testkit::TempDir, PathBuf) {
        let guard = psiv_testkit::scratch_dir(&format!("install-{name}"));
        let directory = guard.canonicalize().expect("scratch directory resolves");
        (guard, directory)
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_pack_is_read_from_its_version_and_rebuilt_under_its_link() {
        let (_scratch, directory) = scratch("linked");
        let version = directory.join(".runtime-pack.v1");
        std::fs::create_dir(&version).expect("version");
        let link = directory.join("runtime-pack");
        std::os::unix::fs::symlink(".runtime-pack.v1", &link).expect("link");
        assert_eq!(
            PackPaths::of(link.clone()),
            PackPaths {
                read: version,
                rebuild: link.clone()
            }
        );
        let dangling = directory.join("gone");
        std::os::unix::fs::symlink(".runtime-pack.v0", &dangling).expect("dangling link");
        assert_eq!(
            PackPaths::of(dangling.clone()),
            PackPaths {
                read: dangling.clone(),
                rebuild: dangling
            }
        );
    }

    #[test]
    fn a_missing_or_real_pack_is_read_and_rebuilt_where_it_is() {
        let (_scratch, directory) = scratch("plain");
        let missing = directory.join("runtime-pack");
        assert_eq!(PackPaths::of(missing.clone()).read, missing);
        std::fs::create_dir(&missing).expect("pack");
        assert_eq!(
            PackPaths::of(missing.clone()),
            PackPaths {
                read: missing.clone(),
                rebuild: missing
            }
        );
    }

    #[test]
    fn an_installed_game_reads_the_pack_in_its_user_data_folder() {
        assert_eq!(
            resolve_pack_directory(None, &installed()),
            PathBuf::from("/home/player/.local/share/PSIV/runtime-pack")
        );
    }

    #[test]
    fn a_checkout_reads_its_own_runtime_pack() {
        assert_eq!(
            resolve_pack_directory(None, &checkout()),
            PathBuf::from("/src/PSIV/runtime-pack")
        );
    }

    #[test]
    fn the_variable_names_the_pack_for_either_and_empty_counts_as_unset() {
        for install in [installed(), checkout()] {
            assert_eq!(
                resolve_pack_directory(Some(OsStr::new("/tmp/pack")), &install),
                PathBuf::from("/tmp/pack")
            );
            assert_eq!(
                resolve_pack_directory(Some(OsStr::new("")), &install),
                install.default_pack()
            );
            let unicode_pack = Path::new("player data/日本 (pack)");
            assert_eq!(
                resolve_pack_directory(Some(unicode_pack.as_os_str()), &install),
                unicode_pack
            );
        }
    }

    #[test]
    fn a_checkout_is_told_the_documented_command() {
        let text = checkout_instructions(None);
        assert!(
            text.ends_with(
                "cargo run --release --manifest-path rust/Cargo.toml -p psiv-pack -- \
                 /path/to/your/ROM runtime-pack"
            ),
            "{text}"
        );
        let text = checkout_instructions(Some(Path::new("/mods/pack")));
        assert!(
            text.ends_with(&format!("{CHECKOUT_BUILDER} /path/to/your/ROM /mods/pack")),
            "{text}"
        );
    }

    #[test]
    fn session_override_beats_env_and_env_beats_default() {
        let install = checkout();
        let session = PathBuf::from("/sandbox/pack");
        assert_eq!(
            resolve_pack_directory_with_session(
                Some(OsStr::new("/env/pack")),
                Some(&session),
                &install
            ),
            session
        );
        assert_eq!(
            resolve_pack_directory_with_session(Some(OsStr::new("/env/pack")), None, &install),
            PathBuf::from("/env/pack")
        );
        assert_eq!(
            resolve_pack_directory_with_session(None, Some(&session), &install),
            session
        );
        assert_eq!(
            resolve_pack_directory_with_session(None, None, &install),
            install.default_pack()
        );
    }

    #[test]
    fn portable_mode_resolves_from_env_or_sentinel_and_respects_pack_override() {
        let scratch = psiv_testkit::scratch_dir("install-portable");
        let exe_dir = scratch.join("bundle");
        std::fs::create_dir_all(&exe_dir).unwrap();
        let exe = exe_dir.join("psiv.x86_64");
        let user_data = scratch.join("os-user-data");
        let env_root = scratch.join("env-portable");

        // Neither env nor sentinel -> standard OS user_data.
        assert_eq!(resolve_portable_data_root(None, Some(&exe)), None);
        assert_eq!(
            resolve_portable_data_root(Some(OsStr::new("")), Some(&exe)),
            None
        );

        // Sentinel file beside executable activates portable root.
        std::fs::write(exe_dir.join(PORTABLE_SENTINEL), b"").unwrap();
        assert_eq!(
            resolve_portable_data_root(None, Some(&exe)),
            Some(exe_dir.clone())
        );
        let sentinel_install =
            Install::resolve(true, user_data.clone(), exe.clone(), PathBuf::new(), None);
        assert_eq!(sentinel_install.data_root(), exe_dir.as_path());
        assert_eq!(
            resolve_pack_directory(None, &sentinel_install),
            exe_dir.join(PACK_NAME)
        );
        assert_eq!(sentinel_install.mods_dir(), exe_dir.join(MODS_NAME));

        // PSIV_DATA_DIR takes priority over portable.txt.
        assert_eq!(
            resolve_portable_data_root(Some(env_root.as_os_str()), Some(&exe)),
            Some(env_root.clone())
        );
        let env_install = Install::resolve(
            true,
            user_data,
            exe,
            PathBuf::new(),
            Some(env_root.as_os_str()),
        );
        assert_eq!(env_install.data_root(), env_root.as_path());
        assert_eq!(
            resolve_pack_directory(None, &env_install),
            env_root.join(PACK_NAME)
        );
        assert_eq!(env_install.mods_dir(), env_root.join(MODS_NAME));

        // PSIV_RUNTIME_PACK always beats portable mode.
        let explicit_pack = scratch.join("explicit-pack");
        assert_eq!(
            resolve_pack_directory(Some(explicit_pack.as_os_str()), &env_install),
            explicit_pack
        );
    }

    #[test]
    fn os_user_data_dir_and_portable_precedence_match_platform_rules() {
        // Linux: XDG_DATA_HOME > HOME/.local/share > fallback
        assert_eq!(
            resolve_os_user_data_dir(
                HostOs::Linux,
                Some(OsStr::new("/xdg-data")),
                Some(OsStr::new("/home/player")),
                None,
                None,
                None,
            ),
            Some(PathBuf::from("/xdg-data/PSIV"))
        );
        assert_eq!(
            resolve_os_user_data_dir(
                HostOs::Linux,
                Some(OsStr::new("")),
                Some(OsStr::new("/home/player")),
                None,
                None,
                None,
            ),
            Some(PathBuf::from("/home/player/.local/share/PSIV"))
        );
        assert_eq!(
            resolve_os_user_data_dir(
                HostOs::Linux,
                None,
                Some(OsStr::new("")),
                None,
                None,
                Some(Path::new("/fallback")),
            ),
            Some(PathBuf::from("/fallback/PSIV"))
        );
        assert_eq!(
            resolve_os_user_data_dir(HostOs::Linux, None, None, None, None, None),
            None
        );

        // macOS: HOME/Library/Application Support > fallback
        assert_eq!(
            resolve_os_user_data_dir(
                HostOs::MacOs,
                Some(OsStr::new("/ignored-xdg")),
                Some(OsStr::new("/Users/player")),
                None,
                None,
                None,
            ),
            Some(
                PathBuf::from("/Users/player")
                    .join("Library")
                    .join("Application Support")
                    .join("PSIV")
            )
        );
        assert_eq!(
            resolve_os_user_data_dir(
                HostOs::MacOs,
                None,
                None,
                None,
                None,
                Some(Path::new("/tmp/root")),
            ),
            Some(PathBuf::from("/tmp/root/PSIV"))
        );

        // Windows: APPDATA > USERPROFILE/AppData/Roaming > fallback
        assert_eq!(
            resolve_os_user_data_dir(
                HostOs::Windows,
                None,
                None,
                Some(OsStr::new("C:/Users/player/AppData/Roaming")),
                Some(OsStr::new("C:/Users/other")),
                None,
            ),
            Some(PathBuf::from("C:/Users/player/AppData/Roaming/PSIV"))
        );
        assert_eq!(
            resolve_os_user_data_dir(
                HostOs::Windows,
                None,
                None,
                Some(OsStr::new("")),
                Some(OsStr::new("C:/Users/player")),
                None,
            ),
            Some(
                PathBuf::from("C:/Users/player")
                    .join("AppData")
                    .join("Roaming")
                    .join("PSIV")
            )
        );
        assert_eq!(
            resolve_os_user_data_dir(
                HostOs::Windows,
                None,
                None,
                None,
                None,
                Some(Path::new("C:/Fallback")),
            ),
            Some(PathBuf::from("C:/Fallback/PSIV"))
        );
    }
}
