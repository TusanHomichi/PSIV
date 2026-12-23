//! Event-driven `--dev` hot reload (`kit-watch` / `notify`) for `psiv-bevy`.

use std::time::Instant;

use bevy::prelude::*;
use psiv_shell::hot_reload::{
    DevHotReload, HotReloadAction, format_auto_reload_toast_detail, format_reload_success_detail,
    watch_roots_for_source,
};
use psiv_shell::install::ModSourceMode;

use super::transition::{LauncherHost, install_ready_session};
use super::{BootAttempt, LauncherMode, evaluate_boot_attempt_with_state};
use crate::session_host::{HostUpdateSet, PsivSessionResource};
use crate::shell::{CornerHudState, ModsState, ShellState, ToastState, ToastTone};
use crate::windowed::settings::SettingsState;

/// Authoritative Bevy wrapper around shared [`DevHotReload`].
#[derive(Resource)]
pub struct DevHotReloadResource(pub DevHotReload);

pub(crate) fn install_dev_hot_reload(
    app: &mut App,
    enabled: bool,
    initial_source: Option<&ModSourceMode>,
) {
    let mut controller = DevHotReload::new(enabled);
    if enabled {
        let roots = initial_source
            .map(watch_roots_for_source)
            .unwrap_or_default();
        if let Err(err) = controller.sync_watch_roots(&roots) {
            eprintln!("dev hot-reload watcher setup warning: {err}");
        }
        println!(
            "dev hot-reload enabled (F5 reload, F6 auto-reload, watching {} root(s))",
            roots.len()
        );
    }
    if let Some(mut hud) = app.world_mut().get_resource_mut::<CornerHudState>() {
        hud.set_dev_mode(controller.is_enabled(), controller.is_auto_reload());
    }
    app.insert_resource(DevHotReloadResource(controller));
    app.add_systems(
        Update,
        poll_dev_hot_reload_system
            .after(HostUpdateSet::SyncSettings)
            .before(HostUpdateSet::SyncDisplay),
    );
}

pub(crate) fn sync_dev_watch_roots(world: &mut World, source: &ModSourceMode) {
    let roots = watch_roots_for_source(source);
    let warn = world
        .get_resource_mut::<DevHotReloadResource>()
        .filter(|res| res.0.is_enabled())
        .and_then(|mut res| res.0.sync_watch_roots(&roots).err());
    if let Some(err) = warn {
        eprintln!("dev hot-reload watcher setup warning: {err}");
    }
}

fn push_toast(world: &mut World, tone: ToastTone, title: &str, detail: &str) {
    if let Some(mut toast) = world.get_resource_mut::<ToastState>() {
        toast.push(tone, title, detail);
    }
}

fn poll_dev_hot_reload_system(world: &mut World) {
    let enabled = world
        .get_resource::<DevHotReloadResource>()
        .is_some_and(|res| res.0.is_enabled());
    if !enabled
        || world
            .get_resource::<LauncherHost>()
            .is_none_or(|host| host.mode() != LauncherMode::Playing)
    {
        return;
    }

    let overlay_blocking = world
        .get_resource::<ShellState>()
        .is_some_and(|shell| shell.nav().top().is_some())
        || world
            .get_resource::<ModsState>()
            .is_some_and(ModsState::is_open);
    let (f5_down, f6_down) = world
        .get_resource::<ButtonInput<KeyCode>>()
        .map_or((false, false), |keys| {
            (keys.pressed(KeyCode::F5), keys.pressed(KeyCode::F6))
        });

    let (action, errors, is_enabled, is_auto) = {
        let mut dev = world.resource_mut::<DevHotReloadResource>();
        let action = dev
            .0
            .poll_step(Instant::now(), overlay_blocking, f5_down, f6_down);
        let errors = dev.0.take_watch_errors();
        (action, errors, dev.0.is_enabled(), dev.0.is_auto_reload())
    };
    for err in errors {
        eprintln!("{err}");
    }
    if let Some(mut hud) = world.get_resource_mut::<CornerHudState>() {
        hud.set_dev_mode(is_enabled, is_auto);
    }

    match action {
        HotReloadAction::None => {}
        HotReloadAction::ToggleAutoReload { enabled } => {
            let state = if enabled { "ON" } else { "OFF" };
            println!("dev hot-reload: auto-reload {state}");
            push_toast(
                world,
                ToastTone::Info,
                "Dev Auto-Reload",
                &format_auto_reload_toast_detail(enabled),
            );
        }
        HotReloadAction::Reload { reason } => {
            execute_dev_hot_reload(world, reason);
        }
    }
}

/// Public within `launcher` so unit/integration tests can trigger and verify
/// battle skip, failure isolation, and state-preserving swaps deterministically.
pub(crate) fn execute_dev_hot_reload(world: &mut World, reason: &str) {
    if world
        .get_resource::<PsivSessionResource>()
        .is_some_and(PsivSessionResource::battle_presentation_active)
    {
        eprintln!("dev hot-reload skipped during active battle");
        push_toast(
            world,
            ToastTone::Warning,
            "Hot Reload Skipped",
            "Finish battle and press F5 on the field to reload safely.",
        );
        return;
    }

    match try_dev_hot_reload_swap(world) {
        Ok((active_count, on_title)) => {
            let count = {
                let mut dev = world.resource_mut::<DevHotReloadResource>();
                dev.0.record_reload_success()
            };
            world
                .resource_mut::<LauncherHost>()
                .record_hot_reload(count);
            let detail = format_reload_success_detail(reason, count, active_count, on_title);
            println!("dev hot-reload succeeded: {detail}");
            push_toast(world, ToastTone::Success, "Hot Reloaded", &detail);
        }
        Err(err) => {
            eprintln!("dev hot-reload failed (active game kept intact): {err}");
            push_toast(world, ToastTone::Warning, "Hot Reload Failed", &err);
        }
    }
}

fn try_dev_hot_reload_swap(world: &mut World) -> Result<(usize, bool), String> {
    let (on_title, live_snapshot) = {
        let session = world
            .get_resource::<PsivSessionResource>()
            .ok_or_else(|| "no active session to reload".to_owned())?;
        let on_title = session.session().title().is_some();
        let snapshot = if on_title {
            None
        } else {
            Some(session.session().snapshot_live_state()?)
        };
        (on_title, snapshot)
    };

    let (cfg, override_pack, ignore_mods) = {
        let host = world.resource::<LauncherHost>();
        (
            host.config().clone(),
            host.session_pack_override().map(ToOwned::to_owned),
            host.session_ignore_mods(),
        )
    };
    let current_settings = world.resource::<SettingsState>().settings().clone();
    let current_mods = world.resource::<SettingsState>().mods().clone();

    // Phase 1: Validate pack, mods, sound bank, battles, and session state off to the side
    // without touching user settings or saves on failure.
    match evaluate_boot_attempt_with_state(
        &cfg,
        override_pack.as_deref(),
        ignore_mods,
        Some(&current_mods),
        Some(&current_settings),
        live_snapshot.as_ref(),
    ) {
        Ok(BootAttempt::Ready { mut session, .. }) => {
            let active_count = session.active_mods.len();
            session.session.mark_frame_dirty();
            install_ready_session(world, *session);
            Ok((active_count, on_title))
        }
        Ok(BootAttempt::ModError { failure, .. }) => Err(failure.error.to_string()),
        Ok(BootAttempt::PackSetup { problem, .. }) => {
            Err(problem.unwrap_or_else(|| "base pack unavailable after reload".to_owned()))
        }
        Err(err) => Err(err),
    }
}
