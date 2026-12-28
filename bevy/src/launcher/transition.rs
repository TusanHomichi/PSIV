//! Single-window runtime transition, file-drop / in-process build polling,
//! ModError recovery, live mod reload, adapter checks, and lifecycle systems
//! for [`super`].

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use bevy::app::AppExit;
use bevy::prelude::*;
use bevy::render::renderer::RenderAdapterInfo;
use bevy::window::FileDragAndDrop;
use kit_bevy_host::{AdapterPolicy, AdapterReceipt};
use psiv_data::ModSettings;
use psiv_shell::install::prepare_sandbox_pack;
use psiv_shell::mod_ui::ModTitleState;
use psiv_shell::mod_ui::manager_state::ModsRequest;
use psiv_shell::pack_setup::{
    InProcessBuild, failure as build_failure, format_build_status, progress as build_progress,
    progress_percent,
};

use super::{
    BootAttempt, LauncherConfig, LauncherMode, LauncherOutcome, ReadyDesktopSession,
    evaluate_boot_attempt, launcher_title, scan_first_candidate,
};
use crate::live_planes::{LivePlanesResource, clear_live_planes_on_error};
use crate::session_host::{HostUpdateSet, PsivSessionResource};
use crate::shell::{
    ModsState, ScreenshotState, SetupAction, SetupScreenMode, SetupState, ShellState, ToastState,
    ToastTone,
};
use crate::windowed::settings::{SettingsState, sync_live_settings_system};
use crate::windowed::{
    WindowedExitReason, WindowedPresentSet, apply_window_settings_to_session,
    flush_settings_on_exit, quit_shortcut_pressed,
};

#[derive(Resource)]
pub(crate) struct LauncherHost {
    config: LauncherConfig,
    mode: LauncherMode,
    session_sandbox: bool,
    session_pack_override: Option<PathBuf>,
    session_ignore_mods: bool,
    active_build: Option<InProcessBuild>,
    pending_drops: Vec<PathBuf>,
    outcome: Arc<Mutex<LauncherOutcome>>,
    adapter_checked: bool,
    adapter_policy: AdapterPolicy,
    max_frames: Option<std::num::NonZeroU64>,
    max_steps: Option<std::num::NonZeroU64>,
    presented_frames: u64,
    exit_sent: bool,
}

impl LauncherHost {
    pub(crate) fn new(
        config: LauncherConfig,
        mode: LauncherMode,
        session_pack_override: Option<PathBuf>,
        session_ignore_mods: bool,
        active_build: Option<InProcessBuild>,
        outcome: Arc<Mutex<LauncherOutcome>>,
    ) -> Self {
        let adapter_policy = config.adapter;
        let max_frames = config.max_frames;
        let max_steps = config.max_steps;
        let session_sandbox = config.sandbox;
        Self {
            config,
            mode,
            session_sandbox,
            session_pack_override,
            session_ignore_mods,
            active_build,
            pending_drops: Vec::new(),
            outcome,
            adapter_checked: false,
            adapter_policy,
            max_frames,
            max_steps,
            presented_frames: 0,
            exit_sent: false,
        }
    }

    pub(crate) fn mode(&self) -> LauncherMode {
        self.mode
    }

    pub(super) fn config(&self) -> &LauncherConfig {
        &self.config
    }

    pub(super) fn session_pack_override(&self) -> Option<&std::path::Path> {
        self.session_pack_override.as_deref()
    }

    pub(super) const fn session_ignore_mods(&self) -> bool {
        self.session_ignore_mods
    }

    pub(super) fn record_hot_reload(&mut self, count: u64) {
        if let Ok(mut guard) = self.outcome.lock() {
            guard.hot_reload_count = count;
        }
    }
}

pub(crate) fn install_launcher_systems(app: &mut App, host: LauncherHost) {
    app.insert_resource(host);
    app.configure_sets(
        Update,
        (
            WindowedPresentSet::Verify,
            WindowedPresentSet::SyncPresentation,
            WindowedPresentSet::Lifecycle,
        )
            .chain()
            .in_set(HostUpdateSet::Present),
    );
    app.add_systems(
        Update,
        (collect_dropped_files_system, launcher_step_system)
            .chain()
            .before(sync_live_settings_system)
            .in_set(HostUpdateSet::SyncSettings),
    );
    app.add_systems(
        Update,
        (
            verify_launcher_adapter_system.in_set(WindowedPresentSet::Verify),
            launcher_lifecycle_system.in_set(WindowedPresentSet::Lifecycle),
        ),
    );
}

fn collect_dropped_files_system(
    mut reader: MessageReader<FileDragAndDrop>,
    mut host: ResMut<LauncherHost>,
) {
    for ev in reader.read() {
        if let FileDragAndDrop::DroppedFile { path_buf, .. } = ev {
            host.pending_drops.push(path_buf.clone());
        }
    }
}

fn launcher_step_system(world: &mut World) {
    let drops = {
        let mut host = world.resource_mut::<LauncherHost>();
        std::mem::take(&mut host.pending_drops)
    };
    if let Some(path) = drops.into_iter().next() {
        let in_pack_setup = world.resource::<LauncherHost>().mode == LauncherMode::PackSetup
            && world.resource::<LauncherHost>().active_build.is_none();
        if in_pack_setup {
            start_pack_build(world, path);
        }
    }

    poll_active_build(world);

    let setup_action = world
        .get_resource_mut::<SetupState>()
        .and_then(|mut setup| setup.take_pending_action());
    if let Some(action) = setup_action {
        handle_setup_action(world, action);
    }

    let mods_request = if world.resource::<LauncherHost>().mode == LauncherMode::Playing {
        world
            .get_resource_mut::<ModsState>()
            .and_then(|mut mods| mods.take_pending_request())
    } else {
        None
    };
    if let Some(request) = mods_request
        && let Err(err) = execute_playing_mod_reload(world, request)
    {
        if let Some(mut mods) = world.get_resource_mut::<ModsState>() {
            mods.report_reload_error(err.clone());
        }
        if let Some(mut toast) = world.get_resource_mut::<ToastState>() {
            toast.push(ToastTone::Warning, "Mods Not Saved", &err);
        }
    }
}

fn start_pack_build(world: &mut World, rom: PathBuf) {
    let target_pack = {
        let setup = world.resource::<SetupState>();
        let SetupScreenMode::PackSetup { pack, .. } = setup.mode() else {
            return;
        };
        pack.clone()
    };
    println!(
        "pack setup: building {} in-process from {}",
        target_pack.display(),
        rom.display()
    );
    let build = InProcessBuild::start(rom.clone(), target_pack);
    {
        let mut setup = world.resource_mut::<SetupState>();
        setup.set_build_progress(
            false,
            Some(progress_percent(None)),
            format_build_status(&rom, false, None, 0),
        );
    }
    world.resource_mut::<LauncherHost>().active_build = Some(build);
}

fn poll_active_build(world: &mut World) {
    let finished = {
        let host = world.resource::<LauncherHost>();
        let Some(build) = host.active_build.as_ref() else {
            return;
        };
        let (done, _, _, lines) = build.snapshot();
        if !done {
            let secs = build.started().elapsed().as_secs();
            let prog = build_progress(&lines);
            let text = format_build_status(build.rom(), build.is_cancelling(), prog, secs);
            let pct = progress_percent(prog);
            let cancelling = build.is_cancelling();
            world
                .resource_mut::<SetupState>()
                .set_build_progress(cancelling, Some(pct), text);
            return;
        }
        true
    };
    if !finished {
        return;
    }
    let Some(build) = world.resource_mut::<LauncherHost>().active_build.take() else {
        return;
    };
    let (succeeded, cancelled, lines) = build.finish();
    for line in &lines {
        println!("pack builder: {line}");
    }
    if succeeded {
        let mut cfg = world.resource::<LauncherHost>().config.clone();
        cfg.open_setup = false;
        cfg.sandbox = false;
        let ignore_mods = world.resource::<LauncherHost>().session_ignore_mods;
        match evaluate_boot_attempt(&cfg, None, ignore_mods, None) {
            Ok(attempt) => {
                {
                    let mut host = world.resource_mut::<LauncherHost>();
                    host.session_pack_override = None;
                    host.session_sandbox = false;
                    host.config.sandbox = false;
                    if matches!(
                        attempt,
                        BootAttempt::Ready { .. } | BootAttempt::ModError { .. }
                    ) {
                        host.config.open_setup = false;
                    }
                }
                apply_boot_attempt(world, attempt);
            }
            Err(err) => world
                .resource_mut::<SetupState>()
                .set_status(format!("Failed to load built pack: {err}")),
        }
    } else if cancelled {
        world
            .resource_mut::<SetupState>()
            .set_status("Build cancelled.");
    } else {
        world
            .resource_mut::<SetupState>()
            .set_status(format!("The build failed:\n{}", build_failure(&lines)));
    }
}

fn handle_setup_action(world: &mut World, action: SetupAction) {
    match action {
        SetupAction::BuildDiscovered => {
            let rom = {
                let setup = world.resource::<SetupState>();
                match setup.mode() {
                    SetupScreenMode::PackSetup {
                        discovered: Some(c),
                        ..
                    } => Some(c.path.clone()),
                    _ => None,
                }
            };
            if let Some(rom) = rom {
                start_pack_build(world, rom);
            }
        }
        SetupAction::Rescan => {
            if world.resource::<LauncherHost>().active_build.is_some() {
                return;
            }
            let exe = world.resource::<LauncherHost>().config.env.exe_path.clone();
            let candidate = {
                let setup = world.resource::<SetupState>();
                if let SetupScreenMode::PackSetup { install, .. } = setup.mode() {
                    scan_first_candidate(install, exe.as_deref())
                } else {
                    None
                }
            };
            world
                .resource_mut::<SetupState>()
                .set_discovered(candidate, true);
        }
        SetupAction::PlaySandbox => {
            if world.resource::<LauncherHost>().active_build.is_some() {
                return;
            }
            let install = {
                let setup = world.resource::<SetupState>();
                let SetupScreenMode::PackSetup { install, .. } = setup.mode() else {
                    return;
                };
                install.clone()
            };
            match prepare_sandbox_pack(&install) {
                Ok(sandbox_path) => {
                    println!(
                        "pack setup: launching MIT sandbox pack at {}",
                        sandbox_path.display()
                    );
                    let mut cfg = world.resource::<LauncherHost>().config.clone();
                    cfg.open_setup = false;
                    cfg.sandbox = false;
                    let ignore_mods = world.resource::<LauncherHost>().session_ignore_mods;
                    match evaluate_boot_attempt(&cfg, Some(&sandbox_path), ignore_mods, None) {
                        Ok(attempt) => {
                            if matches!(
                                attempt,
                                BootAttempt::Ready { .. } | BootAttempt::ModError { .. }
                            ) {
                                let mut host = world.resource_mut::<LauncherHost>();
                                host.session_pack_override = Some(sandbox_path);
                                host.session_sandbox = true;
                                host.config.open_setup = false;
                            }
                            apply_boot_attempt(world, attempt);
                        }
                        Err(err) => world
                            .resource_mut::<SetupState>()
                            .set_status(format!("Could not prepare sandbox pack: {err}")),
                    }
                }
                Err(err) => world
                    .resource_mut::<SetupState>()
                    .set_status(format!("Could not prepare sandbox pack: {err}")),
            }
        }
        SetupAction::CancelBuild => {
            if let Some(build) = world.resource::<LauncherHost>().active_build.as_ref() {
                build.cancel();
                let (_, _, _, lines) = build.snapshot();
                let prog = build_progress(&lines);
                let secs = build.started().elapsed().as_secs();
                let status = format_build_status(build.rom(), true, prog, secs);
                world.resource_mut::<SetupState>().set_build_progress(
                    true,
                    prog.map(|_| progress_percent(prog)),
                    status,
                );
            }
        }
        SetupAction::ApplySuggestedOrder | SetupAction::DisableModAndRetry => {
            let candidate_entries: Option<ModSettings> = {
                let setup = world.resource::<SetupState>();
                let SetupScreenMode::ModError { view, .. } = setup.mode() else {
                    return;
                };
                match action {
                    SetupAction::ApplySuggestedOrder => view.suggestion.clone(),
                    SetupAction::DisableModAndRetry => {
                        view.disable.as_ref().map(|(_, entries)| entries.clone())
                    }
                    _ => None,
                }
            };
            let Some(entries) = candidate_entries else {
                return;
            };
            if let Err(err) = world.resource_mut::<SettingsState>().replace_mods(entries) {
                world.resource_mut::<SetupState>().set_status(err);
                return;
            }
            world.resource_mut::<LauncherHost>().session_ignore_mods = false;
            retry_boot_from_host(world);
        }
        SetupAction::RetryMods => {
            world.resource_mut::<LauncherHost>().session_ignore_mods = false;
            retry_boot_from_host(world);
        }
        SetupAction::LaunchUnmodified => {
            world.resource_mut::<LauncherHost>().session_ignore_mods = true;
            retry_boot_from_host(world);
        }
    }
}

fn retry_boot_from_host(world: &mut World) {
    let (cfg, override_pack, ignore_mods) = {
        let host = world.resource::<LauncherHost>();
        (
            host.config.clone(),
            host.session_pack_override.clone(),
            host.session_ignore_mods,
        )
    };
    match evaluate_boot_attempt(&cfg, override_pack.as_deref(), ignore_mods, None) {
        Ok(attempt) => apply_boot_attempt(world, attempt),
        Err(err) => world.resource_mut::<SetupState>().set_status(err),
    }
}

pub(super) fn install_ready_session(world: &mut World, mut ready: ReadyDesktopSession) {
    let outcome_arc = Arc::clone(&world.resource::<LauncherHost>().outcome);
    ready.live_planes.mark_for_reload();
    if let Some(mut audio) = world.get_resource_mut::<crate::audio::Output>() {
        audio.reload(ready.sound_bank, &ready.sound_files, &mut ready.session);
    }
    let source = ready.source.clone();
    let title_state = ModTitleState::from_store(
        ready.source,
        &ready.paths.pack_paths.read,
        ready.session.pack(),
        world.resource::<SettingsState>().store(),
    )
    .with_saves(Some(ready.save_dir.clone()), ready.save_notice.clone());
    let instant = world
        .resource::<SettingsState>()
        .settings()
        .graphics
        .reduce_flashes;
    world
        .resource_mut::<ModsState>()
        .apply_reloaded_state(title_state, instant);
    world.resource_mut::<SetupState>().hide();
    world.resource_mut::<ShellState>().close_all_for_reload();
    super::hot_reload::sync_dev_watch_roots(world, &source);
    if let Ok(mut guard) = outcome_arc.lock() {
        guard.mode = Some(LauncherMode::Playing);
        guard.active_pack = Some(ready.paths.pack_paths.read.clone());
        guard.active_mods = ready.active_mods;
        guard.save_dir = Some(ready.save_dir);
        guard.data_root = ready.paths.data_root.clone();
    }
    let sandbox = {
        let mut host = world.resource_mut::<LauncherHost>();
        host.mode = LauncherMode::Playing;
        host.session_pack_override = ready.session_pack_override;
        host.config.open_setup = false;
        host.session_sandbox
    };
    world.insert_resource(ready.live_planes);
    let pack_for_pres = ready.session.pack().clone();
    world.insert_resource(ready.session);
    crate::windowed::mod_presentation::apply_pack_presentation(world, &pack_for_pres);
    update_primary_window_title(world, launcher_title(LauncherMode::Playing, sandbox));
}

fn apply_boot_attempt(world: &mut World, attempt: BootAttempt) {
    let (sandbox, outcome_arc) = {
        let host = world.resource::<LauncherHost>();
        (host.session_sandbox, Arc::clone(&host.outcome))
    };
    match attempt {
        BootAttempt::Ready {
            settings_state,
            session,
        } => {
            *world.resource_mut::<SettingsState>() = settings_state;
            install_ready_session(world, *session);
        }
        BootAttempt::PackSetup {
            settings_state,
            paths,
            problem,
        } => {
            let paths = *paths;
            *world.resource_mut::<SettingsState>() = settings_state;
            let exe = world.resource::<LauncherHost>().config.env.exe_path.clone();
            let candidate = scan_first_candidate(&paths.install, exe.as_deref());
            world.resource_mut::<SetupState>().show_pack_setup(
                paths.install,
                paths.pack_paths.rebuild.clone(),
                paths.pack_overridden,
                problem,
                candidate,
            );
            world.resource_mut::<ShellState>().open_setup();
            world.resource_mut::<LauncherHost>().mode = LauncherMode::PackSetup;
            if let Ok(mut guard) = outcome_arc.lock() {
                guard.mode = Some(LauncherMode::PackSetup);
                guard.active_pack = Some(paths.pack_paths.rebuild);
                guard.data_root = paths.data_root;
            }
            update_primary_window_title(world, launcher_title(LauncherMode::PackSetup, sandbox));
        }
        BootAttempt::ModError {
            settings_state,
            paths,
            view,
            ..
        } => {
            let paths = *paths;
            *world.resource_mut::<SettingsState>() = settings_state;
            world.resource_mut::<SetupState>().show_mod_error(*view);
            world.resource_mut::<ShellState>().open_setup();
            {
                let mut host = world.resource_mut::<LauncherHost>();
                host.mode = LauncherMode::ModError;
                host.config.open_setup = false;
            }
            if let Ok(mut guard) = outcome_arc.lock() {
                guard.mode = Some(LauncherMode::ModError);
                guard.active_pack = Some(paths.pack_paths.read);
                guard.data_root = paths.data_root;
            }
            update_primary_window_title(world, launcher_title(LauncherMode::ModError, sandbox));
        }
    }
}

fn update_primary_window_title(world: &mut World, next_title: &str) {
    let mut q = world.query_filtered::<&mut Window, With<bevy::window::PrimaryWindow>>();
    if let Ok(mut win) = q.single_mut(world) {
        win.title = next_title.to_owned();
    }
}

pub(super) fn execute_playing_mod_reload(
    world: &mut World,
    request: ModsRequest,
) -> Result<(), String> {
    let candidate_mods = match request {
        ModsRequest::Save(entries) => {
            if !world.resource::<SettingsState>().can_save() {
                return Err("settings are read-only this session".to_owned());
            }
            Some(entries)
        }
        ModsRequest::Reload => None,
    };
    let current_settings = world.resource::<SettingsState>().settings().clone();
    let (cfg, override_pack) = {
        let host = world.resource::<LauncherHost>();
        (host.config.clone(), host.session_pack_override.clone())
    };
    match evaluate_boot_attempt(
        &cfg,
        override_pack.as_deref(),
        false,
        candidate_mods.as_ref(),
    ) {
        Ok(BootAttempt::Ready { mut session, .. }) => {
            if let Some(next_mods) = candidate_mods {
                world
                    .resource_mut::<SettingsState>()
                    .replace_mods(next_mods)?;
            }
            let active_count = session.active_mods.len();
            apply_window_settings_to_session(&mut session.session, &current_settings);
            world.resource_mut::<LauncherHost>().session_ignore_mods = false;
            install_ready_session(world, *session);
            if let Some(mut toast) = world.get_resource_mut::<ToastState>() {
                toast.push(
                    ToastTone::Success,
                    "Mods Reloaded",
                    &format!("{active_count} active mod(s)"),
                );
            }
            Ok(())
        }
        Ok(BootAttempt::ModError { failure, .. }) => Err(failure.error.to_string()),
        Ok(BootAttempt::PackSetup { problem, .. }) => {
            Err(problem.unwrap_or_else(|| "base pack unavailable after reload".to_owned()))
        }
        Err(err) => Err(err),
    }
}

pub(crate) fn check_launcher_adapter_receipt(world: &mut World, receipt: AdapterReceipt) {
    let (policy, outcome_arc) = {
        let mut host = world.resource_mut::<LauncherHost>();
        if host.adapter_checked {
            return;
        }
        host.adapter_checked = true;
        if let Ok(mut guard) = host.outcome.lock() {
            guard.adapter = Some(receipt.clone());
        }
        (host.adapter_policy, Arc::clone(&host.outcome))
    };
    if let Err(err) = receipt.verify(policy) {
        let msg = err.to_string();
        if let Ok(mut guard) = outcome_arc.lock() {
            guard.exit_reason = Some(WindowedExitReason::Error);
            if guard.fatal_error.is_none() {
                guard.fatal_error = Some(msg.clone());
            }
        }
        if world.contains_resource::<PsivSessionResource>()
            && world.contains_resource::<LivePlanesResource>()
        {
            clear_live_planes_on_error(world, msg);
        }
    }
}

fn verify_launcher_adapter_system(world: &mut World) {
    if world.resource::<LauncherHost>().adapter_checked {
        return;
    }
    let Some(adapter_info) = world.get_resource::<RenderAdapterInfo>() else {
        return;
    };
    let receipt = AdapterReceipt::from_adapter_info(adapter_info);
    check_launcher_adapter_receipt(world, receipt);
}

fn finish_launcher_exit(world: &mut World, reason: WindowedExitReason, sim_steps: u64) {
    if let Some(mut settings) = world.get_resource_mut::<SettingsState>() {
        flush_settings_on_exit("psiv-bevy", &mut settings);
    }
    let screenshot_count = world
        .get_resource::<ScreenshotState>()
        .map_or(0, ScreenshotState::saved_count);
    let mut host = world.resource_mut::<LauncherHost>();
    if let Ok(mut guard) = host.outcome.lock() {
        guard.exit_reason = Some(reason);
        guard.presented_frames = host.presented_frames;
        guard.sim_steps = sim_steps;
        guard.screenshot_count = screenshot_count;
    }
    host.exit_sent = true;
    world.write_message(AppExit::Success);
}

fn launcher_lifecycle_system(world: &mut World) {
    if world.resource::<LauncherHost>().exit_sent {
        return;
    }
    let sim_steps = world
        .get_resource::<PsivSessionResource>()
        .map_or(0, |s| s.clock().steps);

    let session_err = world
        .get_resource::<PsivSessionResource>()
        .and_then(|s| {
            s.latched_step_error()
                .or_else(|| s.last_render_error())
                .map(str::to_owned)
        })
        .or_else(|| {
            world
                .get_resource::<LivePlanesResource>()
                .and_then(|l| l.last_error().map(str::to_owned))
        });

    let fatal_err = session_err.or_else(|| {
        world
            .resource::<LauncherHost>()
            .outcome
            .lock()
            .ok()
            .and_then(|g| g.fatal_error.clone())
    });

    if let Some(err) = fatal_err {
        let mut host = world.resource_mut::<LauncherHost>();
        if let Ok(mut guard) = host.outcome.lock() {
            guard.exit_reason = Some(WindowedExitReason::Error);
            guard.sim_steps = sim_steps;
            if guard.fatal_error.is_none() {
                guard.fatal_error = Some(err);
            }
        }
        host.exit_sent = true;
        world.write_message(AppExit::error());
        return;
    }

    let setup_mode = world
        .get_resource::<SetupState>()
        .map(|s| (s.is_pack_setup(), s.is_mod_error()))
        .unwrap_or((false, false));

    let screenshot_count = world
        .get_resource::<ScreenshotState>()
        .map_or(0, ScreenshotState::saved_count);

    let (max_frames, max_steps, presented_frames) = {
        let mut host = world.resource_mut::<LauncherHost>();
        host.presented_frames = host.presented_frames.saturating_add(1);
        let frames = host.presented_frames;
        if let Ok(mut guard) = host.outcome.lock() {
            guard.presented_frames = frames;
            guard.sim_steps = sim_steps;
            guard.screenshot_count = screenshot_count;
            if setup_mode.0 {
                guard.setup_frames = guard.setup_frames.saturating_add(1);
            } else if setup_mode.1 {
                guard.mod_error_frames = guard.mod_error_frames.saturating_add(1);
            }
        }
        (host.max_frames, host.max_steps, frames)
    };

    let shell_quit = world
        .get_resource_mut::<ShellState>()
        .is_some_and(|mut s| s.take_pending_quit());
    if shell_quit {
        finish_launcher_exit(world, WindowedExitReason::ShellQuit, sim_steps);
        return;
    }

    let shortcut_quit = quit_shortcut_pressed(world.resource::<ButtonInput<KeyCode>>());
    if shortcut_quit {
        finish_launcher_exit(world, WindowedExitReason::QuitShortcut, sim_steps);
        return;
    }

    if max_frames.is_some_and(|limit| presented_frames >= limit.get()) {
        finish_launcher_exit(world, WindowedExitReason::MaxFramesReached, sim_steps);
        return;
    }

    if max_steps.is_some_and(|limit| sim_steps >= limit.get()) {
        finish_launcher_exit(world, WindowedExitReason::MaxStepsReached, sim_steps);
    }
}
