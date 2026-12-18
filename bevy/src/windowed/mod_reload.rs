//! Two-phase live mod reload controller for `psiv-bevy-window`, rebuilding
//! session, live planes, sound bank, isolated save profile, and HUD context
//! off to the side before mutating active host resources or `settings.json`.

use std::sync::{Arc, Mutex};

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use psiv_data::mods::{ModCatalog, SavePlacement, Selection};
use psiv_shell::install::{IgnoredModSource, ModSourceMode};
use psiv_shell::mod_boot::boot;
use psiv_shell::mod_ui::ModTitleState;
use psiv_shell::mod_ui::manager_state::ModsRequest;

use super::mods::active_mod_ids_from_overlay;
use super::{SettingsState, WindowStart, WindowedOutcome, apply_window_settings_to_session};
use crate::audio::Output as AudioOutput;
use crate::isolation::IsolatedPaths;
use crate::live_planes::LivePlanesResource;
use crate::session_host::PsivSessionResource;
use crate::shell::{ModsState, ShellState};

/// Explicit host context retained for two-phase live mod reloads in `psiv-bevy-window`.
#[derive(Resource)]
pub(crate) struct WindowedModReloadContext {
    start: WindowStart,
    paths: IsolatedPaths,
    source: ModSourceMode,
    outcome: Arc<Mutex<WindowedOutcome>>,
}

impl WindowedModReloadContext {
    pub(crate) fn new(
        start: WindowStart,
        paths: IsolatedPaths,
        source: ModSourceMode,
        outcome: Arc<Mutex<WindowedOutcome>>,
    ) -> Self {
        Self {
            start,
            paths,
            source,
            outcome,
        }
    }
}

#[derive(SystemParam)]
pub(crate) struct ReloadTargets<'w> {
    session: Option<ResMut<'w, PsivSessionResource>>,
    settings_state: Option<ResMut<'w, SettingsState>>,
    shell: Option<ResMut<'w, ShellState>>,
    mods: Option<ResMut<'w, ModsState>>,
    ctx: Option<ResMut<'w, WindowedModReloadContext>>,
    live_planes: Option<ResMut<'w, LivePlanesResource>>,
    audio: Option<ResMut<'w, AudioOutput>>,
}

fn lifted_source(source: &ModSourceMode) -> ModSourceMode {
    match source {
        ModSourceMode::IgnoredForSession {
            underlying: IgnoredModSource::Directory { mods_dir },
        } => ModSourceMode::Directory {
            mods_dir: mods_dir.clone(),
        },
        ModSourceMode::IgnoredForSession {
            underlying: IgnoredModSource::ExplicitPaths { paths },
        } => ModSourceMode::ExplicitPaths {
            paths: paths.clone(),
        },
        other => other.clone(),
    }
}

fn execute_mod_reload(targets: &mut ReloadTargets<'_>, request: ModsRequest) -> Result<(), String> {
    let settings_state = targets
        .settings_state
        .as_deref_mut()
        .ok_or_else(|| "missing settings state".to_owned())?;
    let ctx = targets
        .ctx
        .as_deref_mut()
        .ok_or_else(|| "missing reload context".to_owned())?;
    let session = targets
        .session
        .as_deref_mut()
        .ok_or_else(|| "missing session resource".to_owned())?;
    let shell = targets
        .shell
        .as_deref_mut()
        .ok_or_else(|| "missing shell state".to_owned())?;
    let mods = targets
        .mods
        .as_deref_mut()
        .ok_or_else(|| "missing mods state".to_owned())?;

    let candidate_entries = match &request {
        ModsRequest::Save(entries) => {
            if !settings_state.can_save() {
                return Err("settings are read-only this session".to_owned());
            }
            entries.clone()
        }
        ModsRequest::Reload => settings_state.mods().clone(),
    };
    if candidate_entries.root.is_some() {
        return Err(
            "settings file sets mods.root, which psiv-bevy-window does not support yet (enable total conversions via mods.entries)"
                .to_owned(),
        );
    }

    let effective_source = lifted_source(&ctx.source);
    let base_pack = ctx.paths.pack_dir().to_path_buf();
    let folder_scan = match &effective_source {
        ModSourceMode::Directory { mods_dir } => {
            ModCatalog::scan(&base_pack, &Selection::Folder(mods_dir.clone()))
        }
        _ => ModCatalog::scan(&base_pack, &Selection::Paths(Vec::new())),
    };
    let mut mod_boot = boot(
        effective_source.clone(),
        folder_scan,
        &base_pack,
        &candidate_entries,
    )
    .map_err(|failure| failure.error.to_string())?;

    let placement = SavePlacement::of(&mod_boot.overlay, ctx.paths.base_save_root());
    let paths_for_overlay = ctx.paths.with_save_dir(placement.dir);
    let boot_cfg = ctx.start.boot_config(&paths_for_overlay, None);
    let mut new_session = PsivSessionResource::load_overlay(
        &boot_cfg,
        &paths_for_overlay,
        mod_boot.overlay.clone(),
        mod_boot.validated.take(),
    )?;
    ctx.start
        .validate_loaded_pack_header(&new_session, &ctx.paths)?;
    let current_settings = settings_state.settings().clone();
    apply_window_settings_to_session(&mut new_session, &current_settings);

    let new_live_planes = if targets.live_planes.is_some() {
        let mut live = LivePlanesResource::load(
            new_session.session().runtime().dialogue_pack(),
            new_session.pack(),
        )?;
        live.mark_for_reload();
        Some(live)
    } else {
        None
    };

    let new_bank = crate::audio::build_sound_bank(new_session.session().runtime().data().sound())?;

    if let ModsRequest::Save(entries) = request {
        settings_state.replace_mods(entries)?;
    }
    let (save_dir, save_notice) = ctx.paths.prepare_save_dir_for_overlay(new_session.pack())?;

    // Commit validated state only after all pre-flight builds and persistence succeed.
    *session = new_session;
    if let (Some(live), Some(next_live)) = (targets.live_planes.as_deref_mut(), new_live_planes) {
        *live = next_live;
    }
    if let Some(audio) = targets.audio.as_deref_mut() {
        let files = session.session().runtime().data().sound().clone();
        audio.reload(new_bank, &files, session);
    }

    ctx.source = effective_source.clone();
    ctx.paths = ctx.paths.with_save_dir(save_dir.clone());
    let active_mods = active_mod_ids_from_overlay(session.pack());
    if let Ok(mut guard) = ctx.outcome.lock() {
        guard.active_mods = active_mods;
        guard.save_dir = Some(save_dir.clone());
    }

    let new_title_state = ModTitleState::from_store(
        effective_source,
        ctx.paths.pack_dir(),
        session.pack(),
        settings_state.store(),
    )
    .with_saves(Some(save_dir), save_notice);
    let instant = settings_state.settings().graphics.reduce_flashes;
    mods.apply_reloaded_state(new_title_state, instant);
    shell.close_all_for_reload(instant);
    Ok(())
}

/// Processes any queued Apply & Reload request from [`ModsState`] in
/// [`HostUpdateSet::SyncSettings`](crate::session_host::HostUpdateSet::SyncSettings).
pub(crate) fn apply_mod_reload_system(mut targets: ReloadTargets<'_>) {
    let request = targets
        .mods
        .as_deref_mut()
        .and_then(ModsState::take_pending_request);
    let Some(request) = request else {
        return;
    };
    if let Err(err) = execute_mod_reload(&mut targets, request)
        && let Some(mods) = targets.mods.as_deref_mut()
    {
        mods.report_reload_error(err);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::fs;
    use std::path::Path;
    use std::time::Duration;

    use bevy::input::InputPlugin;
    use bevy::time::{TimePlugin, TimeUpdateStrategy};
    use bevy::window::WindowResolution;
    use kit_bevy_host::{AdapterPolicy, DEFAULT_FIXED_HZ, KeyboardEdgeFeeder};
    use psiv_data::mods::ModProfile;
    use psiv_shell::save_dir::SaveProfileNotice;
    use serde_json::json;

    use crate::controls::default_sandbox_pack;
    use crate::session_host::{DisplayPath, build_display_app, install_session_schedules};
    use crate::shell::{ModsStatusText, ShellInitialOverlay};
    use crate::windowed::mods::PreparedWindowMods;
    use crate::windowed::settings::{SettingsModPolicy, SettingsState};
    use crate::windowed::{WindowMods, install_window_policies, preview_default_settings};

    fn unique_temp(label: &str) -> std::path::PathBuf {
        fs::canonicalize(std::env::temp_dir())
            .unwrap()
            .join(format!(
                "psiv-bevy-mod-reload-{label}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .expect("system clock")
                    .as_nanos()
            ))
    }

    fn write_overlay(dir: &Path, id: &str, extra: &serde_json::Value) {
        let mut manifest = json!({
            "schema_version": 1,
            "id": id,
            "name": id,
            "version": "1.0.0",
            "kind": "overlay"
        });
        if let (Some(out), Some(more)) = (manifest.as_object_mut(), extra.as_object()) {
            out.extend(more.clone());
        }
        fs::create_dir_all(dir).unwrap();
        fs::write(
            dir.join("mod.json"),
            serde_json::to_vec_pretty(&manifest).unwrap(),
        )
        .unwrap();
    }

    #[test]
    fn live_mod_reload_persists_settings_swaps_session_updates_profile_notice_and_rolls_back_on_error()
     {
        let root = unique_temp("live");
        fs::create_dir_all(&root).unwrap();
        let pack = default_sandbox_pack();
        let mods_dir = root.join("mods");

        let alpha = mods_dir.join("alpha");
        write_overlay(&alpha, "alpha", &json!({}));
        fs::create_dir_all(alpha.join("patches/battle")).unwrap();
        fs::write(
            alpha.join("patches/battle/enemies.json"),
            serde_json::to_vec(&json!({"enemies": {"10": {"hp": 111}}})).unwrap(),
        )
        .unwrap();

        let beta = mods_dir.join("beta");
        write_overlay(&beta, "beta", &json!({}));
        fs::create_dir_all(beta.join("patches")).unwrap();
        fs::write(
            beta.join("patches/game_start.json"),
            serde_json::to_vec(&json!({"new_game_init": {"money": 888}})).unwrap(),
        )
        .unwrap();

        let broken = mods_dir.join("broken");
        write_overlay(&broken, "broken", &json!({}));
        fs::create_dir_all(broken.join("scenes")).unwrap();
        fs::write(
            broken.join("scenes/bad.script"),
            b"scene 0x0001\nname \"bad\"\ntarget_map 0x010\nset_npc_dialogue 99 0\nend\n",
        )
        .unwrap();

        let settings_path = root.join("settings.json");
        fs::write(
            &settings_path,
            serde_json::to_vec_pretty(&json!({
                "format_version": 3,
                "mods": {
                    "root": null,
                    "entries": [
                        { "id": "alpha", "enabled": true },
                        { "id": "beta", "enabled": false },
                        { "id": "broken", "enabled": false }
                    ]
                },
                "game": {}
            }))
            .unwrap(),
        )
        .unwrap();

        let scratch = root.join("scratch");
        let prepared =
            PreparedWindowMods::prepare(&pack, &WindowMods::Folder(mods_dir.clone()), &scratch)
                .unwrap();
        let settings_state = SettingsState::open_for_window(
            Some(&settings_path),
            prepared.migration_scan(),
            SettingsModPolicy::AllowEntries,
        )
        .unwrap();
        let effective = settings_state.settings().clone();
        let resolved = prepared.resolve(&pack, settings_state.mods()).unwrap();
        let paths =
            IsolatedPaths::create_seeded_for_overlay(&pack, &scratch, None, &resolved.overlay)
                .unwrap();
        let start = WindowStart::Sandbox {
            pack_dir: pack.clone(),
            field: false,
        };
        let mut resource = PsivSessionResource::load_overlay(
            &start.boot_config(&paths, None),
            &paths,
            resolved.overlay,
            resolved.validated,
        )
        .unwrap();
        apply_window_settings_to_session(&mut resource, &effective);

        let mut app = build_display_app(resource, DisplayPath::LivePlanes, |app, _, _| {
            app.add_plugins((TimePlugin, InputPlugin, AssetPlugin::default()))
                .insert_resource(Time::<Fixed>::from_hz(DEFAULT_FIXED_HZ))
                .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
                    17,
                )))
                .init_resource::<Assets<Image>>();
            app.world_mut().spawn((
                Window {
                    resolution: WindowResolution::new(960, 672),
                    focused: true,
                    ..default()
                },
                bevy::window::PrimaryWindow,
            ));
            Ok(())
        })
        .unwrap();
        install_session_schedules(&mut app, DisplayPath::LivePlanes);
        let title_state = ModTitleState::from_store(
            resolved.source.clone(),
            paths.pack_dir(),
            app.world().resource::<PsivSessionResource>().pack(),
            settings_state.store(),
        )
        .with_saves(Some(paths.save_dir().to_path_buf()), None);
        install_window_policies(&mut app, settings_state, None);
        crate::audio::install_headless(&mut app, preview_default_settings().audio).unwrap();
        crate::shell::install_shell(
            &mut app,
            effective,
            ShellInitialOverlay::Mods,
            Some(title_state),
        );
        let outcome = Arc::new(Mutex::new(WindowedOutcome {
            active_mods: resolved.active_mod_ids,
            save_dir: Some(paths.save_dir().to_path_buf()),
            ..WindowedOutcome::default()
        }));
        app.insert_resource(WindowedModReloadContext::new(
            start,
            paths,
            resolved.source,
            Arc::clone(&outcome),
        ));
        app.add_systems(
            Update,
            apply_mod_reload_system
                .after(crate::windowed::settings::sync_live_settings_system)
                .in_set(crate::session_host::HostUpdateSet::SyncSettings),
        );
        crate::windowed::install_windowed_present_systems(
            &mut app,
            crate::windowed::WindowedRuntimeState::new(
                AdapterPolicy::Auto,
                None,
                None,
                Arc::clone(&outcome),
            ),
        );

        let mut feeder = KeyboardEdgeFeeder::new();
        app.update();

        // Confirm initial loaded mod `alpha` active.
        assert_eq!(
            app.world()
                .resource::<PsivSessionResource>()
                .pack()
                .active_packs()
                .iter()
                .map(|p| p.id.as_str())
                .collect::<Vec<_>>(),
            vec!["alpha"]
        );

        // 1. Toggle `beta` ON and Apply & Reload via keyboard (Down -> Enter -> R).
        let beta_row = app
            .world()
            .resource::<ModsState>()
            .cached_view()
            .unwrap()
            .rows
            .iter()
            .position(|r| r.id == "beta")
            .unwrap();
        while app.world().resource::<ModsState>().selected_index() != Some(beta_row) {
            feeder.step(&mut app, &[KeyCode::ArrowDown]).unwrap();
            feeder.step(&mut app, &[]).unwrap();
        }
        feeder.step(&mut app, &[KeyCode::Enter]).unwrap();
        feeder.step(&mut app, &[]).unwrap();
        feeder.step(&mut app, &[KeyCode::KeyR]).unwrap();
        feeder.step(&mut app, &[]).unwrap();

        let mods_status = app
            .world()
            .resource::<ModsState>()
            .status_notice()
            .map(str::to_owned);
        let mods_view_info = app
            .world()
            .resource::<ModsState>()
            .cached_view()
            .map(|v| (v.can_reload, v.problem.clone(), v.read_only_note.clone()));
        let res = app.world().resource::<PsivSessionResource>();
        assert_eq!(
            res.pack()
                .active_packs()
                .iter()
                .map(|p| p.id.as_str())
                .collect::<Vec<_>>(),
            vec!["alpha", "beta"],
            "mods_status={mods_status:?}, view_info={mods_view_info:?}"
        );
        assert_eq!(
            res.session().runtime().data().new_game().unwrap().money,
            888
        );
        let mods_res = app.world().resource::<ModsState>();
        assert_eq!(mods_res.reload_count(), 1);
        assert!(!mods_res.is_open());
        assert!(matches!(
            mods_res.title_state().save_notice,
            Some(SaveProfileNotice::Diff(ref diff)) if diff.added == vec!["beta".to_owned()]
        ));
        assert_eq!(
            outcome.lock().unwrap().active_mods,
            vec!["alpha".to_owned(), "beta".to_owned()]
        );
        let new_save_dir = outcome.lock().unwrap().save_dir.clone().unwrap();
        let written_profile = ModProfile::read_from_dir(&new_save_dir).unwrap().unwrap();
        assert_eq!(
            written_profile
                .mods
                .iter()
                .map(|m| m.id.as_str())
                .collect::<Vec<_>>(),
            vec!["sandbox", "alpha", "beta"]
        );
        assert!(!app.world().resource::<ShellState>().nav().any_open());

        // Verify reloaded settings.json on disk persisted `[alpha=true, beta=true]`.
        let before_settings_bytes = fs::read(&settings_path).unwrap();
        let reopened = SettingsState::open_for_window(
            Some(&settings_path),
            &psiv_data::mods::MigrationScan::default(),
            SettingsModPolicy::AllowEntries,
        )
        .unwrap();
        assert_eq!(
            reopened
                .mods()
                .entries
                .iter()
                .map(|e| (e.id.as_str(), e.enabled))
                .collect::<Vec<_>>(),
            vec![("alpha", true), ("beta", true), ("broken", false)]
        );
        assert!(
            app.world()
                .resource::<LivePlanesResource>()
                .counters()
                .sync_passes
                >= 1
        );

        // Advance rebuilt title to PressStart so KeyM reopens Mods, then test broken scene + rollback.
        while app
            .world()
            .resource::<PsivSessionResource>()
            .session()
            .title()
            .is_some_and(|t| t.phase != psiv_runtime::TitlePhase::PressStart)
        {
            app.world_mut()
                .resource_mut::<PsivSessionResource>()
                .step_with_pad(psiv_runtime::Pad::NEUTRAL);
        }
        feeder.step(&mut app, &[]).unwrap();
        feeder.step(&mut app, &[]).unwrap();
        feeder.step(&mut app, &[]).unwrap();
        feeder.step(&mut app, &[KeyCode::KeyM]).unwrap();
        feeder.step(&mut app, &[]).unwrap();
        assert!(app.world().resource::<ModsState>().is_open());

        // Toggle `broken` via UI and press KeyR: prevalidate catches the bad scene before mutation, keeping settings intact.
        let broken_idx = app
            .world()
            .resource::<ModsState>()
            .cached_view()
            .unwrap()
            .rows
            .iter()
            .position(|r| r.id == "broken")
            .unwrap();
        while app.world().resource::<ModsState>().selected_index() != Some(broken_idx) {
            feeder.step(&mut app, &[KeyCode::ArrowDown]).unwrap();
            feeder.step(&mut app, &[]).unwrap();
        }
        feeder.step(&mut app, &[KeyCode::Enter]).unwrap();
        feeder.step(&mut app, &[]).unwrap();
        feeder.step(&mut app, &[KeyCode::KeyR]).unwrap();
        feeder.step(&mut app, &[]).unwrap();
        assert!(app.world().resource::<ModsState>().is_open());
        assert_eq!(app.world().resource::<ModsState>().reload_count(), 1);
        assert!(
            app.world()
                .resource::<ModsState>()
                .status_notice()
                .is_some_and(|s| s.contains("broken"))
        );
        let status_txt = app
            .world_mut()
            .query_filtered::<&Text, With<ModsStatusText>>()
            .single(app.world())
            .unwrap()
            .0
            .clone();
        assert!(status_txt.contains("broken"), "{status_txt}");
        assert_eq!(fs::read(&settings_path).unwrap(), before_settings_bytes);

        // Now queue an unvalidated Save directly as if settings became locked mid-session, confirming execute_mod_reload rollback too.
        fs::write(&settings_path, r#"{"format_version": 999}"#).unwrap();
        let mut bad_store = SettingsState::open_for_window(
            Some(&settings_path),
            &psiv_data::mods::MigrationScan::default(),
            SettingsModPolicy::AllowEntries,
        )
        .unwrap();
        assert!(!bad_store.can_save());
        app.world_mut().insert_resource(std::mem::replace(
            &mut bad_store,
            SettingsState::neutral(preview_default_settings()),
        ));
        {
            let mut mods_mut = app.world_mut().resource_mut::<ModsState>();
            mods_mut.toggle_row(broken_idx, false);
            mods_mut.request_apply_and_reload();
        }
        feeder.step(&mut app, &[]).unwrap();
        assert!(
            app.world()
                .resource::<ModsState>()
                .status_notice()
                .is_some_and(|s| s.contains("read-only"))
        );
        assert_eq!(
            app.world().resource::<ModsState>().reload_count(),
            1,
            "failed reload must leave session and reload_count untouched"
        );

        fs::remove_dir_all(&root).unwrap();
    }
}
