//! Native Bevy desktop launcher host owning OS/portable path discovery
//! (`PSIV_DATA_DIR`, `portable.txt`, OS user-data directories), first-run
//! `PackSetup` ROM scanning / in-process `psiv-pack` building, startup
//! `ModErrorScreen` recovery, and live single-window transitions into gameplay.

mod hot_reload;
pub mod mods_cli;
mod self_check;
#[cfg(test)]
mod slice9_tests;
#[cfg(test)]
mod tests;
mod transition;

pub use hot_reload::DevHotReloadResource;
pub use self_check::{run_self_check, run_self_check_cli};

use std::ffi::{OsStr, OsString};
use std::fmt;
use std::num::NonZeroU64;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use bevy::app::AppExit;
use bevy::gilrs::GilrsPlugin;
use bevy::log::LogPlugin;
use bevy::prelude::*;
use bevy::render::RenderPlugin;
use bevy::render::pipelined_rendering::PipelinedRenderingPlugin;
use bevy::window::{ExitCondition, FileDragAndDrop};
use bevy::winit::WinitSettings;
use kit_bevy_host::{AdapterPolicy, AdapterReceipt, DEFAULT_FIXED_HZ};
use psiv_data::mods::{MigrationScan, ModCatalog, ModError};
use psiv_data::{
    CommandUiArt, ModSettings, PackOverlay, PlayerSettings, SoundFiles, ValidatedPack,
};
use psiv_frame::HEIGHT;
use psiv_frame::WIDTH;
use psiv_shell::install::{
    APP_USER_DIR_NAME, HostOs, Install, ModSourceMode, PackPaths, StartupPack, pack_load_problem,
    prepare_sandbox_pack, resolve_mod_source, resolve_os_user_data_dir,
    resolve_pack_directory_with_session,
};
use psiv_shell::mod_boot::{ModBootFailure, boot as mod_boot_resolve, migration_scan};
use psiv_shell::mod_ui::{ModErrorView, ModTitleState};
use psiv_shell::pack_setup_scan::{rom_search_dirs, scan_rom_candidates};
use psiv_shell::save_dir::{SaveProfileNotice, resolve_session_save};
use psiv_shell::settings_store::{SettingsLocation, resolve_settings_location};
use psiv_sound::SoundBank;

use self::transition::LauncherHost;
use crate::live_planes::{LivePlanesResource, install_live_planes_display};
use crate::session_host::{DisplayPath, PsivSessionResource, install_session_schedules};
use crate::shell::{SetupState, ShellInitialOverlay, ShellState, install_setup_ui, install_shell};
use crate::windowed::mods::active_mod_ids_from_overlay;
use crate::windowed::presentation::install_windowed_presentation;
use crate::windowed::settings::{SettingsState, primary_window_from_settings};
use crate::windowed::{
    MAX_WINDOW_SCALE, MIN_WINDOW_SCALE, WindowedExitReason, apply_window_settings_to_session,
    install_window_policies,
};

/// Active high-level screen inside [`psiv-bevy`](crate::launcher).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LauncherMode {
    PackSetup,
    ModError,
    Playing,
}

impl LauncherMode {
    /// Canonical lowercase label for CLI output and diagnostics.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PackSetup => "pack_setup",
            Self::ModError => "mod_error",
            Self::Playing => "playing",
        }
    }
}

impl fmt::Display for LauncherMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Captured OS environment and argv snapshot driving [`resolve_launcher_paths`].
#[derive(Debug, Clone)]
pub struct LauncherEnv {
    pub exe_path: Option<PathBuf>,
    pub fallback_user_data_root: Option<PathBuf>,
    pub host_os: HostOs,
    pub xdg_data_home: Option<OsString>,
    pub home: Option<OsString>,
    pub appdata: Option<OsString>,
    pub userprofile: Option<OsString>,
    pub data_dir_env: Option<OsString>,
    pub runtime_pack_env: Option<OsString>,
    pub mods_env: Option<OsString>,
    pub save_dir_env: Option<OsString>,
    pub settings_env: Option<OsString>,
    pub screenshot_dir_env: Option<OsString>,
    pub dev_env: Option<OsString>,
    pub argv: Vec<OsString>,
}

impl LauncherEnv {
    /// Reads the current OS process environment and executable location.
    #[must_use]
    pub fn from_process() -> Self {
        Self {
            exe_path: std::env::current_exe().ok(),
            fallback_user_data_root: std::env::current_dir().ok(),
            host_os: HostOs::current(),
            xdg_data_home: std::env::var_os("XDG_DATA_HOME"),
            home: std::env::var_os("HOME"),
            appdata: std::env::var_os("APPDATA"),
            userprofile: std::env::var_os("USERPROFILE"),
            data_dir_env: std::env::var_os(psiv_shell::install::DATA_DIR_ENV),
            runtime_pack_env: std::env::var_os("PSIV_RUNTIME_PACK"),
            mods_env: std::env::var_os("PSIV_MODS"),
            save_dir_env: std::env::var_os(psiv_shell::save_dir::SAVE_DIR_ENV),
            settings_env: std::env::var_os(psiv_shell::settings_store::SETTINGS_ENV),
            screenshot_dir_env: std::env::var_os(psiv_shell::shell_hud::SCREENSHOT_DIR_ENV),
            dev_env: std::env::var_os(psiv_shell::hot_reload::DEV_ENV),
            argv: std::env::args_os().collect(),
        }
    }
}

/// Configuration for one desktop launcher run.
#[derive(Debug, Clone)]
pub struct LauncherConfig {
    pub cli_rom: Option<PathBuf>,
    pub pack_override: Option<PathBuf>,
    pub sandbox: bool,
    pub data_dir_override: Option<PathBuf>,
    pub save_dir_override: Option<PathBuf>,
    pub settings_override: Option<PathBuf>,
    pub window_scale: Option<u8>,
    pub adapter: AdapterPolicy,
    pub max_frames: Option<NonZeroU64>,
    pub max_steps: Option<NonZeroU64>,
    pub open_setup: bool,
    pub dev: bool,
    pub env: LauncherEnv,
}

impl LauncherConfig {
    /// Validates static CLI/launcher bounds before touching files or GPU.
    ///
    /// # Errors
    ///
    /// Returns an error if `window_scale` is out of range, `--sandbox` conflicts
    /// with `--pack`/`--runtime-pack` or `--open-setup`, or `--open-setup` is
    /// combined with `--max-steps` without `--max-frames`.
    pub fn validate(&self) -> Result<(), String> {
        if let Some(scale) = self.window_scale
            && !(MIN_WINDOW_SCALE..=MAX_WINDOW_SCALE).contains(&scale)
        {
            return Err(format!(
                "window scale {scale} out of range ({MIN_WINDOW_SCALE}..={MAX_WINDOW_SCALE})"
            ));
        }
        if self.sandbox && self.pack_override.is_some() {
            return Err("--sandbox conflicts with explicit --pack / --runtime-pack".to_owned());
        }
        if self.sandbox && self.open_setup {
            return Err("--sandbox conflicts with --open-setup".to_owned());
        }
        if self.open_setup && self.max_steps.is_some() && self.max_frames.is_none() {
            return Err(
                "--open-setup pauses simulation steps; use --max-frames for bounded verification"
                    .to_owned(),
            );
        }
        Ok(())
    }

    pub(crate) fn is_interactive(&self) -> bool {
        self.max_frames.is_none() && self.max_steps.is_none()
    }
}

/// Resolved filesystem layout for one desktop launcher pass.
#[derive(Debug, Clone)]
pub struct ResolvedLauncherPaths {
    pub install: Install,
    pub data_root: PathBuf,
    pub pack_paths: PackPaths,
    pub pack_overridden: bool,
    pub mod_source: ModSourceMode,
    pub settings_location: SettingsLocation,
}

fn non_empty_override<'a>(
    explicit: Option<&'a PathBuf>,
    env: Option<&'a OsString>,
) -> Option<&'a OsStr> {
    explicit
        .map(|p| p.as_os_str())
        .or_else(|| env.map(OsString::as_os_str))
        .filter(|value| !value.is_empty())
}

/// Pure resolver mapping OS user-data directories, portable opt-in (`PSIV_DATA_DIR`,
/// `portable.txt`), and CLI/env overrides to the launcher's active directories.
#[must_use]
pub fn resolve_launcher_paths(
    config: &LauncherConfig,
    session_pack_override: Option<&Path>,
    session_ignore_mods: bool,
) -> ResolvedLauncherPaths {
    let data_dir_env = non_empty_override(
        config.data_dir_override.as_ref(),
        config.env.data_dir_env.as_ref(),
    );
    let os_user_data = resolve_os_user_data_dir(
        config.env.host_os,
        config.env.xdg_data_home.as_deref(),
        config.env.home.as_deref(),
        config.env.appdata.as_deref(),
        config.env.userprofile.as_deref(),
        config.env.fallback_user_data_root.as_deref(),
    )
    .unwrap_or_else(|| PathBuf::from(APP_USER_DIR_NAME));
    let executable = config.env.exe_path.clone().unwrap_or_default();
    let install = Install::resolve(true, os_user_data, executable, PathBuf::new(), data_dir_env);
    let data_root = install.data_root().to_path_buf();

    let pack_env = non_empty_override(
        config.pack_override.as_ref(),
        config.env.runtime_pack_env.as_ref(),
    );
    let selected_pack =
        resolve_pack_directory_with_session(pack_env, session_pack_override, &install);
    let pack_overridden = session_pack_override.is_some() || pack_env.is_some();
    let pack_paths = PackPaths::of(selected_pack);

    let mod_source = resolve_mod_source(
        config.env.mods_env.as_deref(),
        session_ignore_mods,
        &install,
    );
    let settings_env = non_empty_override(
        config.settings_override.as_ref(),
        config.env.settings_env.as_ref(),
    );
    let settings_location =
        resolve_settings_location(&config.env.argv, settings_env, false, &install);

    ResolvedLauncherPaths {
        install,
        data_root,
        pack_paths,
        pack_overridden,
        mod_source,
        settings_location,
    }
}

/// Summary metrics and exit state recorded during one [`run_launcher`] run.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LauncherOutcome {
    pub mode: Option<LauncherMode>,
    pub exit_reason: Option<WindowedExitReason>,
    pub presented_frames: u64,
    pub setup_frames: u64,
    pub mod_error_frames: u64,
    pub sim_steps: u64,
    pub hot_reload_count: u64,
    pub screenshot_count: u64,
    pub active_pack: Option<PathBuf>,
    pub active_mods: Vec<String>,
    pub save_dir: Option<PathBuf>,
    pub data_root: PathBuf,
    pub adapter: Option<AdapterReceipt>,
    pub fatal_error: Option<String>,
}

pub(crate) struct ReadyDesktopSession {
    pub(crate) session: PsivSessionResource,
    pub(crate) live_planes: LivePlanesResource,
    pub(crate) sound_bank: SoundBank,
    pub(crate) sound_files: SoundFiles,
    pub(crate) paths: ResolvedLauncherPaths,
    pub(crate) source: ModSourceMode,
    pub(crate) save_dir: PathBuf,
    pub(crate) save_notice: Option<SaveProfileNotice>,
    pub(crate) active_mods: Vec<String>,
    pub(crate) session_pack_override: Option<PathBuf>,
}

pub(crate) enum BootAttempt {
    Ready {
        settings_state: SettingsState,
        session: Box<ReadyDesktopSession>,
    },
    PackSetup {
        settings_state: SettingsState,
        paths: Box<ResolvedLauncherPaths>,
        problem: Option<String>,
    },
    ModError {
        settings_state: SettingsState,
        paths: Box<ResolvedLauncherPaths>,
        failure: Box<ModBootFailure>,
        view: Box<ModErrorView>,
    },
}

fn load_startup_validated(
    overlay: &PackOverlay,
    mut mod_validated: Option<ValidatedPack>,
) -> Result<ValidatedPack, psiv_data::DataError> {
    if let Some(ref mut v) = mod_validated {
        if v.command_ui_art.is_none() {
            v.command_ui_art = Some(CommandUiArt::load_overlay(overlay)?);
        }
        return Ok(v.clone());
    }
    let startup = StartupPack::load(overlay, None)?;
    Ok(ValidatedPack {
        game_data: startup.data,
        battle_files: startup.battle,
        command_ui_art: Some(startup.command_art),
        damage_digit_art: None,
    })
}

pub(crate) fn evaluate_boot_attempt(
    config: &LauncherConfig,
    session_pack_override: Option<&Path>,
    session_ignore_mods: bool,
    mods_override: Option<&ModSettings>,
) -> Result<BootAttempt, String> {
    evaluate_boot_attempt_with_state(
        config,
        session_pack_override,
        session_ignore_mods,
        mods_override,
        None,
        None,
    )
}

pub(crate) fn evaluate_boot_attempt_with_state(
    config: &LauncherConfig,
    session_pack_override: Option<&Path>,
    session_ignore_mods: bool,
    mods_override: Option<&ModSettings>,
    settings_override: Option<&PlayerSettings>,
    live_snapshot: Option<&psiv_runtime::LiveSessionSnapshot>,
) -> Result<BootAttempt, String> {
    let mut effective_override = session_pack_override.map(Path::to_path_buf);
    let initial_paths =
        resolve_launcher_paths(config, effective_override.as_deref(), session_ignore_mods);
    if config.sandbox
        && !config.open_setup
        && effective_override.is_none()
        && config.pack_override.is_none()
    {
        match prepare_sandbox_pack(&initial_paths.install) {
            Ok(sandbox_path) => effective_override = Some(sandbox_path),
            Err(err) => {
                let settings_state = match settings_override {
                    Some(live_settings) => SettingsState::neutral(live_settings.clone()),
                    None => SettingsState::open(
                        initial_paths.settings_location.clone(),
                        &MigrationScan::default(),
                    ),
                };
                return Ok(BootAttempt::PackSetup {
                    settings_state,
                    paths: Box::new(initial_paths),
                    problem: Some(err),
                });
            }
        }
    }

    let paths = resolve_launcher_paths(config, effective_override.as_deref(), session_ignore_mods);
    let base_pack = &paths.pack_paths.read;
    let folder: Result<ModCatalog, ModError> =
        psiv_shell::mod_boot::folder_catalog(&paths.install, base_pack);
    let scan = migration_scan(&folder);
    let settings_state = match (mods_override, settings_override) {
        // Hot-reload validation provides its in-memory mods and settings snapshot
        // so malformed or legacy settings files on disk are never migrated or quarantined.
        (Some(_), Some(live_settings)) => SettingsState::neutral(live_settings.clone()),
        _ => SettingsState::open(paths.settings_location.clone(), &scan),
    };

    if config.open_setup && mods_override.is_none() {
        return Ok(BootAttempt::PackSetup {
            settings_state,
            paths: Box::new(paths),
            problem: None,
        });
    }

    let mods_to_boot = mods_override.unwrap_or_else(|| settings_state.mods());
    let mut mod_boot =
        match mod_boot_resolve(paths.mod_source.clone(), folder, base_pack, mods_to_boot) {
            Ok(boot) => boot,
            Err(failure) => {
                let view = ModErrorView::from_failure(&failure, settings_state.can_save());
                return Ok(BootAttempt::ModError {
                    settings_state,
                    paths: Box::new(paths),
                    failure,
                    view: Box::new(view),
                });
            }
        };

    let validated = match load_startup_validated(&mod_boot.overlay, mod_boot.validated.take()) {
        Ok(v) => v,
        Err(err) => {
            let problem = pack_load_problem(base_pack, &err);
            return Ok(BootAttempt::PackSetup {
                settings_state,
                paths: Box::new(paths),
                problem,
            });
        }
    };

    let data_dir_env = non_empty_override(
        config.data_dir_override.as_ref(),
        config.env.data_dir_env.as_ref(),
    );
    let save_dir_env = non_empty_override(
        config.save_dir_override.as_ref(),
        config.env.save_dir_env.as_ref(),
    );
    let save_plan = resolve_session_save(
        &mod_boot.overlay,
        paths.install.data_root(),
        paths.install.executable().unwrap_or_else(|| Path::new("")),
        data_dir_env,
        save_dir_env,
        &config.env.argv,
    )
    .map_err(|e| e.to_string())?;

    let active_mods = active_mod_ids_from_overlay(&mod_boot.overlay);
    let mut session = match live_snapshot {
        Some(snapshot) => PsivSessionResource::load_desktop_overlay_from_snapshot(
            mod_boot.overlay.clone(),
            Some(validated),
            Some(save_plan.store),
            snapshot,
        )?,
        None => PsivSessionResource::load_desktop_overlay(
            mod_boot.overlay.clone(),
            Some(validated),
            Some(save_plan.store),
            true,
        )?,
    };
    let effective_settings = settings_override
        .cloned()
        .unwrap_or_else(|| settings_state.settings().clone());
    apply_window_settings_to_session(&mut session, &effective_settings);
    let live_planes =
        LivePlanesResource::load(session.session().runtime().dialogue_pack(), session.pack())?;
    let sound_files = session.session().runtime().data().sound().clone();
    let sound_bank = crate::audio::build_sound_bank(&sound_files)?;

    Ok(BootAttempt::Ready {
        settings_state,
        session: Box::new(ReadyDesktopSession {
            session,
            live_planes,
            sound_bank,
            sound_files,
            paths,
            source: mod_boot.source,
            save_dir: save_plan.directory,
            save_notice: save_plan.notice,
            active_mods,
            session_pack_override: effective_override,
        }),
    })
}

fn attempt_parts(attempt: &BootAttempt) -> (&SettingsState, &ResolvedLauncherPaths) {
    match attempt {
        BootAttempt::Ready {
            settings_state,
            session,
        } => (settings_state, &session.paths),
        BootAttempt::PackSetup {
            settings_state,
            paths,
            ..
        }
        | BootAttempt::ModError {
            settings_state,
            paths,
            ..
        } => (settings_state, paths),
    }
}

pub(crate) fn scan_first_candidate(
    install: &Install,
    exe_path: Option<&Path>,
) -> Option<psiv_shell::pack_setup_scan::RomCandidate> {
    let exe_dir = install
        .executable()
        .and_then(Path::parent)
        .or_else(|| exe_path.and_then(Path::parent));
    let dirs = rom_search_dirs(exe_dir, install.data_root());
    scan_rom_candidates(&dirs).into_iter().next()
}

pub(crate) fn launcher_title(mode: LauncherMode, sandbox: bool) -> &'static str {
    match (mode, sandbox) {
        (_, true) => "PSIV Sandbox (Bevy)",
        (LauncherMode::PackSetup | LauncherMode::ModError, false) => "PSIV Setup",
        (LauncherMode::Playing, false) => "PSIV",
    }
}

/// Validates config, resolves portable/OS paths, performs initial pack/mod boot
/// discovery, and constructs the unified Bevy [`App`] with a pluggable plugin setup.
pub(crate) fn build_launcher_app_with(
    config: &LauncherConfig,
    register_audio_sources: bool,
    configure_plugins: impl FnOnce(&mut App, &str, &PlayerSettings, bool) -> Result<(), String>,
) -> Result<(App, Arc<Mutex<LauncherOutcome>>), String> {
    config.validate()?;
    let attempt = evaluate_boot_attempt(config, None, false, None)?;
    let (settings_state_ref, initial_paths_ref) = attempt_parts(&attempt);
    let initial_settings = settings_state_ref.settings().clone();
    let data_root = initial_paths_ref.data_root.clone();
    let interactive = config.is_interactive();

    let initial_mode = match &attempt {
        BootAttempt::Ready { .. } => LauncherMode::Playing,
        BootAttempt::PackSetup { .. } => LauncherMode::PackSetup,
        BootAttempt::ModError { .. } => LauncherMode::ModError,
    };

    let mut app = App::new();
    configure_plugins(
        &mut app,
        launcher_title(initial_mode, config.sandbox),
        &initial_settings,
        interactive,
    )?;
    if !app.world().contains_resource::<Messages<FileDragAndDrop>>() {
        app.add_message::<FileDragAndDrop>();
    }
    if !app.world().contains_resource::<Messages<AppExit>>() {
        app.add_message::<AppExit>();
    }

    let width = std::num::NonZeroU32::new(WIDTH as u32).ok_or("invalid display width")?;
    let height = std::num::NonZeroU32::new(HEIGHT as u32).ok_or("invalid display height")?;
    install_live_planes_display(&mut app, width, height).map_err(|e| e.to_string())?;
    install_session_schedules(&mut app, DisplayPath::LivePlanes);

    let (
        settings_state,
        initial_mod_title,
        ready_session,
        setup_payload,
        mod_error_view,
        override_pack,
        initial_source,
    ) = match attempt {
        BootAttempt::Ready {
            settings_state,
            session,
        } => {
            let source = session.source.clone();
            let title = ModTitleState::from_store(
                session.source.clone(),
                &session.paths.pack_paths.read,
                session.session.pack(),
                settings_state.store(),
            )
            .with_saves(Some(session.save_dir.clone()), session.save_notice.clone());
            let o = session.session_pack_override.clone();
            (
                settings_state,
                Some(title),
                Some(*session),
                None,
                None,
                o,
                Some(source),
            )
        }
        BootAttempt::PackSetup {
            settings_state,
            paths,
            problem,
        } => (
            settings_state,
            None,
            None,
            Some((*paths, problem)),
            None,
            None,
            None,
        ),
        BootAttempt::ModError {
            settings_state,
            view,
            ..
        } => (settings_state, None, None, None, Some(*view), None, None),
    };

    let verification_neutral = settings_state.is_verification_neutral();
    install_window_policies(&mut app, settings_state, config.max_steps);
    install_windowed_presentation(&mut app, &initial_settings.graphics, verification_neutral)?;
    install_shell(
        &mut app,
        initial_settings.clone(),
        ShellInitialOverlay::None,
        initial_mod_title,
    );
    app.world_mut()
        .resource_mut::<crate::shell::CornerHudState>()
        .set_suppressed(verification_neutral);
    app.world_mut()
        .resource_mut::<crate::shell::ToastState>()
        .set_suppressed(verification_neutral);
    let screenshot_dir = psiv_shell::shell_hud::resolve_screenshot_dir(
        config.env.screenshot_dir_env.as_deref(),
        &data_root,
    );
    crate::shell::install_screenshot_capture(&mut app, screenshot_dir, verification_neutral);
    install_setup_ui(&mut app, &initial_settings);
    if interactive {
        crate::audio::install_standby(
            &mut app,
            initial_settings.audio.clone(),
            register_audio_sources,
        );
    }
    if let Some((notice, is_err)) = app.world().get_resource::<SettingsState>().and_then(|s| {
        if let Some(err) = s.status_note() {
            Some((err, true))
        } else {
            s.load_notice().map(|n| (n, false))
        }
    }) && let Some(mut toast) = app
        .world_mut()
        .get_resource_mut::<crate::shell::ToastState>()
    {
        if is_err {
            toast.push(
                crate::shell::ToastTone::Warning,
                "Settings Not Saved",
                &notice,
            );
        } else {
            toast.push(crate::shell::ToastTone::Info, "Settings", &notice);
        }
    }

    let mut host_outcome = LauncherOutcome {
        mode: Some(initial_mode),
        data_root,
        ..LauncherOutcome::default()
    };
    let mut active_build = None;

    if let Some(mut ready) = ready_session {
        ready.live_planes.mark_for_reload();
        if interactive
            && let Some(mut audio) = app.world_mut().get_resource_mut::<crate::audio::Output>()
        {
            audio.reload(ready.sound_bank, &ready.sound_files, &mut ready.session);
        }
        host_outcome.active_pack = Some(ready.paths.pack_paths.read.clone());
        host_outcome.active_mods = ready.active_mods.clone();
        host_outcome.save_dir = Some(ready.save_dir.clone());
        let pack_for_pres = ready.session.pack().clone();
        app.insert_resource(ready.live_planes);
        app.insert_resource(ready.session);
        crate::windowed::mod_presentation::apply_pack_presentation(app.world_mut(), &pack_for_pres);
    } else if let Some((paths, problem)) = setup_payload {
        let candidate = scan_first_candidate(&paths.install, config.env.exe_path.as_deref());
        if let Some(ref c) = candidate {
            println!(
                "pack setup: discovered verified ROM at {}",
                c.path.display()
            );
        }
        println!(
            "pack setup: no usable runtime pack at {}; asking for the ROM",
            paths.pack_paths.rebuild.display()
        );
        host_outcome.active_pack = Some(paths.pack_paths.rebuild.clone());
        {
            let mut setup = app.world_mut().resource_mut::<SetupState>();
            setup.show_pack_setup(
                paths.install.clone(),
                paths.pack_paths.rebuild.clone(),
                paths.pack_overridden,
                problem,
                candidate,
            );
        }
        app.world_mut().resource_mut::<ShellState>().open_setup();
        if let Some(rom) = config.cli_rom.clone() {
            println!(
                "pack setup: building {} in-process from {}",
                paths.pack_paths.rebuild.display(),
                rom.display()
            );
            let status_text = psiv_shell::pack_setup::format_build_status(&rom, false, None, 0);
            app.world_mut()
                .resource_mut::<SetupState>()
                .set_build_progress(
                    false,
                    Some(psiv_shell::pack_setup::progress_percent(None)),
                    status_text,
                );
            active_build = Some(psiv_shell::pack_setup::InProcessBuild::start(
                rom,
                paths.pack_paths.rebuild.clone(),
            ));
        }
    } else if let Some(view) = mod_error_view {
        app.world_mut()
            .resource_mut::<SetupState>()
            .show_mod_error(view);
        app.world_mut().resource_mut::<ShellState>().open_setup();
    }

    let outcome = Arc::new(Mutex::new(host_outcome));
    let host = LauncherHost::new(
        config.clone(),
        initial_mode,
        override_pack,
        false,
        active_build,
        Arc::clone(&outcome),
    );
    transition::install_launcher_systems(&mut app, host);
    let dev_flags: Vec<String> = if config.dev {
        vec![psiv_shell::hot_reload::DEV_FLAG.to_owned()]
    } else {
        Vec::new()
    };
    let argv_strings: Vec<String> = config
        .env
        .argv
        .iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let dev_enabled = psiv_shell::hot_reload::is_dev_mode_enabled(
        &dev_flags,
        &argv_strings,
        config.env.dev_env.as_deref(),
        verification_neutral,
    );
    hot_reload::install_dev_hot_reload(&mut app, dev_enabled, initial_source.as_ref());
    Ok((app, outcome))
}

/// Installs the shared Bevy desktop plugin stack (`DefaultPlugins`, window,
/// synchronous render pipeline, optional non-interactive audio/gamepad disable,
/// clear color, 60 Hz fixed clock, and continuous winit loop).
pub(crate) fn install_desktop_plugins(
    app: &mut App,
    primary_window: Window,
    adapter: AdapterPolicy,
    interactive: bool,
) {
    let mut plugins = DefaultPlugins
        .build()
        .disable::<LogPlugin>()
        .disable::<PipelinedRenderingPlugin>()
        .set(WindowPlugin {
            primary_window: Some(primary_window),
            exit_condition: ExitCondition::OnPrimaryClosed,
            close_when_requested: true,
            ..default()
        })
        .set(RenderPlugin {
            render_creation: adapter.wgpu_settings().into(),
            synchronous_pipeline_compilation: true,
            ..default()
        });
    if !interactive {
        plugins = plugins.disable::<GilrsPlugin>();
        plugins = plugins.disable::<bevy::audio::AudioPlugin>();
    }
    app.add_plugins(plugins);
    app.insert_resource(ClearColor(Color::BLACK));
    app.insert_resource(Time::<Fixed>::from_hz(DEFAULT_FIXED_HZ));
    app.insert_resource(WinitSettings::continuous());
}

/// Builds the full windowed desktop launcher [`App`].
pub fn build_launcher_app(
    config: &LauncherConfig,
) -> Result<(App, Arc<Mutex<LauncherOutcome>>), String> {
    build_launcher_app_with(config, true, |app, title, settings, interactive| {
        let primary_window =
            primary_window_from_settings(title.to_owned(), &settings.graphics, config.window_scale);
        install_desktop_plugins(app, primary_window, config.adapter, interactive);
        Ok(())
    })
}

/// Runs the desktop launcher until exit or error, flushing settings on clean exit.
pub fn run_launcher(config: LauncherConfig) -> Result<LauncherOutcome, String> {
    let (mut app, outcome) = build_launcher_app(&config)?;
    let exit = app.run();
    let mut final_outcome = outcome
        .lock()
        .map(|guard| guard.clone())
        .unwrap_or_default();
    if let Some(err) = final_outcome.fatal_error.as_deref() {
        return Err(err.to_owned());
    }
    if exit.is_error() {
        return Err("launcher exited with non-zero Bevy AppExit".to_owned());
    }
    if let Some(mut settings) = app.world_mut().get_resource_mut::<SettingsState>() {
        crate::windowed::flush_settings_on_exit("psiv-bevy", &mut settings);
    }
    if final_outcome.exit_reason.is_none() {
        final_outcome.exit_reason = Some(WindowedExitReason::Closed);
    }
    Ok(final_outcome)
}
