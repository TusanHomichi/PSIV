use super::*;

use std::fs;
use std::num::NonZeroU32;
use std::time::{Duration, Instant};

use bevy::input::InputPlugin;
use bevy::time::{TimePlugin, TimeUpdateStrategy};
use bevy::window::PrimaryWindow;
use kit_bevy_host::{HeadlessConfig, OffscreenDriver, gpu_image_ready};
use psiv_data::mods::init_mod_dir;
use psiv_shell::mod_ui::manager_state::ModsRequest;
use serde_json::json;

use crate::bevy_host::configure_headless_app;
use crate::live_planes::live_plane_textures_ready;
use crate::shell::{
    ModsState, SetupAction, SetupOverlayRoot, SetupScreenMode, SetupState, ShellState,
};
use crate::windowed::presentation::{AlgoStarfieldTexture, SceneRenderTarget};

pub(super) fn unique_temp(label: &str) -> PathBuf {
    fs::canonicalize(std::env::temp_dir())
        .unwrap_or_else(|_| std::env::temp_dir())
        .join(format!(
            "psiv-bevy-launcher-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("system clock")
                .as_nanos()
        ))
}

pub(super) fn isolated_env(data_dir: &Path, exe_path: Option<PathBuf>) -> LauncherEnv {
    LauncherEnv {
        exe_path,
        fallback_user_data_root: None,
        host_os: HostOs::Linux,
        xdg_data_home: Some(data_dir.join("xdg").into_os_string()),
        home: Some(data_dir.join("home").into_os_string()),
        appdata: Some(data_dir.join("appdata").into_os_string()),
        userprofile: Some(data_dir.join("profile").into_os_string()),
        data_dir_env: Some(data_dir.as_os_str().to_os_string()),
        runtime_pack_env: None,
        mods_env: None,
        save_dir_env: None,
        settings_env: None,
        screenshot_dir_env: None,
        dev_env: None,
        argv: Vec::new(),
    }
}

pub(super) fn base_config(env: LauncherEnv) -> LauncherConfig {
    LauncherConfig {
        cli_rom: None,
        pack_override: None,
        sandbox: false,
        data_dir_override: None,
        save_dir_override: None,
        settings_override: None,
        window_scale: None,
        adapter: AdapterPolicy::Auto,
        max_frames: None,
        max_steps: None,
        open_setup: false,
        dev: false,
        env,
    }
}

pub(super) fn build_non_gpu_launcher_app(
    config: &LauncherConfig,
) -> (App, Arc<Mutex<LauncherOutcome>>) {
    build_launcher_app_with(config, false, |app, title, settings, _| {
        app.add_plugins((TimePlugin, InputPlugin, AssetPlugin::default()))
            .insert_resource(ClearColor(Color::BLACK))
            .insert_resource(Time::<Fixed>::from_hz(DEFAULT_FIXED_HZ))
            .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs_f64(
                1.0 / 60.0,
            )))
            .init_resource::<Assets<Image>>();
        app.world_mut().spawn((
            primary_window_from_settings(title.to_owned(), &settings.graphics, config.window_scale),
            PrimaryWindow,
        ));
        Ok(())
    })
    .expect("headless launcher app builds")
}

pub(super) fn write_overlay_mod(
    mods_dir: &Path,
    id: &str,
    extra: serde_json::Value,
    files: &[(&str, &[u8])],
) {
    let dir = mods_dir.join(id);
    let mut manifest = json!({
        "schema_version": 1,
        "id": id,
        "name": id,
        "version": "1.0.0",
        "kind": "overlay",
    });
    if let (Some(dst), Some(src)) = (manifest.as_object_mut(), extra.as_object()) {
        dst.extend(src.clone());
    }
    init_mod_dir(&dir, &manifest).unwrap();
    for (rel, bytes) in files {
        let p = dir.join(rel);
        if let Some(parent) = p.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(p, bytes).unwrap();
    }
}

pub(super) fn launcher_textures_ready(app: &App) -> Result<bool, String> {
    if !live_plane_textures_ready(app)? {
        return Ok(false);
    }
    let scene = app.world().resource::<SceneRenderTarget>();
    let starfield = app.world().resource::<AlgoStarfieldTexture>();
    Ok(gpu_image_ready(app, &scene.image) && gpu_image_ready(app, &starfield.image))
}

pub(super) fn read_launcher_sim_clock(world: &World) -> u64 {
    world
        .get_resource::<PsivSessionResource>()
        .map_or(0, |s| s.clock().steps)
}

#[test]
fn portable_and_env_precedence_matches_godot_across_linux_macos_and_windows() {
    let root = unique_temp("precedence");
    let exe_dir = root.join("bin");
    fs::create_dir_all(&exe_dir).unwrap();
    let exe_path = exe_dir.join("psiv-bevy");

    // 1. OS per-user dirs when neither PSIV_DATA_DIR nor portable.txt is active.
    for (os, xdg, home, appdata, profile, expected) in [
        (
            HostOs::Linux,
            Some("/xdg-custom"),
            Some("/home/u"),
            None,
            None,
            "/xdg-custom/PSIV",
        ),
        (
            HostOs::Linux,
            None,
            Some("/home/u"),
            None,
            None,
            "/home/u/.local/share/PSIV",
        ),
        (
            HostOs::MacOs,
            Some("/ignored"),
            Some("/Users/u"),
            None,
            None,
            "/Users/u/Library/Application Support/PSIV",
        ),
        (
            HostOs::Windows,
            None,
            None,
            Some("C:/Users/u/AppData/Roaming"),
            Some("C:/Users/ignored"),
            "C:/Users/u/AppData/Roaming/PSIV",
        ),
        (
            HostOs::Windows,
            None,
            None,
            None,
            Some("C:/Users/u"),
            "C:/Users/u/AppData/Roaming/PSIV",
        ),
    ] {
        let mut cfg = base_config(LauncherEnv {
            exe_path: Some(exe_path.clone()),
            fallback_user_data_root: None,
            host_os: os,
            xdg_data_home: xdg.map(OsString::from),
            home: home.map(OsString::from),
            appdata: appdata.map(OsString::from),
            userprofile: profile.map(OsString::from),
            data_dir_env: None,
            runtime_pack_env: None,
            mods_env: None,
            save_dir_env: None,
            settings_env: None,
            screenshot_dir_env: None,
            dev_env: None,
            argv: Vec::new(),
        });
        let paths = resolve_launcher_paths(&cfg, None, false);
        assert_eq!(paths.data_root, PathBuf::from(expected));
        assert_eq!(
            paths.pack_paths.rebuild,
            PathBuf::from(expected).join("runtime-pack")
        );
        assert!(!paths.pack_overridden);
        cfg.runtime_pack_only_check();
    }

    // 2. portable.txt beside executable overrides OS per-user dir.
    fs::write(exe_dir.join(psiv_shell::install::PORTABLE_SENTINEL), b"").unwrap();
    let mut cfg = base_config(LauncherEnv {
        exe_path: Some(exe_path),
        fallback_user_data_root: None,
        host_os: HostOs::Linux,
        xdg_data_home: Some(OsString::from("/xdg-ignored")),
        home: Some(OsString::from("/home/ignored")),
        appdata: None,
        userprofile: None,
        data_dir_env: None,
        runtime_pack_env: None,
        mods_env: Some(OsString::from("none")),
        save_dir_env: None,
        settings_env: Some(root.join("env-settings.json").into_os_string()),
        screenshot_dir_env: None,
        dev_env: None,
        argv: Vec::new(),
    });
    let portable_paths = resolve_launcher_paths(&cfg, None, false);
    assert_eq!(portable_paths.data_root, exe_dir);
    assert!(matches!(
        portable_paths.mod_source,
        ModSourceMode::DisabledByEnv { .. }
    ));
    assert_eq!(
        portable_paths.settings_location.path,
        Some(root.join("env-settings.json"))
    );

    // 3. PSIV_DATA_DIR overrides portable.txt, and CLI --data-dir overrides PSIV_DATA_DIR.
    let env_data = root.join("env-data");
    cfg.env.data_dir_env = Some(env_data.clone().into_os_string());
    assert_eq!(
        resolve_launcher_paths(&cfg, None, false).data_root,
        env_data
    );

    let cli_data = root.join("cli-data");
    cfg.data_dir_override = Some(cli_data.clone());
    assert_eq!(
        resolve_launcher_paths(&cfg, None, false).data_root,
        cli_data
    );

    // 4. PSIV_RUNTIME_PACK > default, CLI --pack > PSIV_RUNTIME_PACK, session > CLI --pack.
    let env_pack = root.join("env-pack");
    cfg.env.runtime_pack_env = Some(env_pack.clone().into_os_string());
    assert_eq!(
        resolve_launcher_paths(&cfg, None, false).pack_paths.rebuild,
        env_pack
    );
    let cli_pack = root.join("cli-pack");
    cfg.pack_override = Some(cli_pack.clone());
    assert_eq!(
        resolve_launcher_paths(&cfg, None, false).pack_paths.rebuild,
        cli_pack
    );
    let sess_pack = root.join("sess-pack");
    assert_eq!(
        resolve_launcher_paths(&cfg, Some(&sess_pack), false)
            .pack_paths
            .rebuild,
        sess_pack
    );

    fs::remove_dir_all(&root).unwrap();
}

trait ConfigExt {
    fn runtime_pack_only_check(&mut self);
}

impl ConfigExt for LauncherConfig {
    fn runtime_pack_only_check(&mut self) {
        assert!(self.validate().is_ok());
    }
}

#[test]
fn pack_setup_scan_sandbox_transition_and_live_play_in_single_app() {
    let root = unique_temp("sandbox-transition");
    fs::create_dir_all(&root).unwrap();
    let cfg = base_config(isolated_env(&root, None));
    let (mut app, outcome) = build_non_gpu_launcher_app(&cfg);
    app.update();

    assert_eq!(
        app.world().resource::<LauncherHost>().mode(),
        LauncherMode::PackSetup
    );
    assert!(app.world().resource::<SetupState>().is_pack_setup());
    assert!(app.world().resource::<ShellState>().setup_open());
    assert!(!app.world().contains_resource::<PsivSessionResource>());
    assert_eq!(outcome.lock().unwrap().mode, Some(LauncherMode::PackSetup));

    let actions = app.world().resource::<SetupState>().visible_actions();
    let sandbox_idx = actions
        .iter()
        .position(|(a, _)| *a == SetupAction::PlaySandbox)
        .expect("PlaySandbox button present");
    {
        let mut setup = app.world_mut().resource_mut::<SetupState>();
        for _ in 0..sandbox_idx {
            assert!(setup.move_selection(1));
        }
        assert_eq!(setup.activate_selected(), Some(SetupAction::PlaySandbox));
    }

    app.update();
    assert_eq!(
        app.world().resource::<LauncherHost>().mode(),
        LauncherMode::Playing
    );
    assert!(!app.world().resource::<SetupState>().is_visible());
    assert!(!app.world().resource::<ShellState>().setup_open());
    assert!(app.world().contains_resource::<PsivSessionResource>());
    assert!(app.world().contains_resource::<LivePlanesResource>());
    assert!(root.join("packs/sandbox/manifest.json").is_file());
    assert!(
        app.world()
            .resource::<PsivSessionResource>()
            .session()
            .title()
            .is_some()
    );
    assert_eq!(outcome.lock().unwrap().mode, Some(LauncherMode::Playing));

    for _ in 0..3 {
        app.update();
    }
    let mut overlay_q = app
        .world_mut()
        .query_filtered::<&Node, With<SetupOverlayRoot>>();
    assert_eq!(
        overlay_q.single(app.world()).unwrap().display,
        Display::None
    );

    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn pack_setup_cli_rom_failure_drag_drop_and_cancel_leave_no_partial_pack() {
    let root = unique_temp("rom-failure");
    fs::create_dir_all(&root).unwrap();
    let bad_rom = root.join("not-a-rom.bin");
    fs::write(&bad_rom, b"not the US genesis cartridge").unwrap();

    // 1. CLI ROM fails cleanly and never creates runtime-pack.
    let mut cfg = base_config(isolated_env(&root, None));
    cfg.cli_rom = Some(bad_rom);
    let (mut app, _) = build_non_gpu_launcher_app(&cfg);

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        app.update();
        let building = matches!(
            app.world().resource::<SetupState>().mode(),
            SetupScreenMode::PackSetup { building: true, .. }
        );
        if !building || Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }

    assert_eq!(
        app.world().resource::<LauncherHost>().mode(),
        LauncherMode::PackSetup
    );
    assert!(!root.join("runtime-pack").exists());
    let status = app
        .world()
        .resource::<SetupState>()
        .status()
        .unwrap_or("")
        .to_owned();
    assert!(
        status.contains("is not the US retail ROM") || status.contains("build failed"),
        "{status}"
    );

    // 2. Drag-and-drop nonexistent ROM triggers build and reports error safely.
    let win_entity = app
        .world_mut()
        .query_filtered::<Entity, With<PrimaryWindow>>()
        .single(app.world())
        .unwrap();
    app.world_mut().write_message(FileDragAndDrop::DroppedFile {
        window: win_entity,
        path_buf: root.join("dropped-missing.bin"),
    });
    let deadline2 = Instant::now() + Duration::from_secs(5);
    loop {
        app.update();
        let building = matches!(
            app.world().resource::<SetupState>().mode(),
            SetupScreenMode::PackSetup { building: true, .. }
        );
        if !building || Instant::now() >= deadline2 {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(!root.join("runtime-pack").exists());
    assert!(app.world().resource::<SetupState>().status().is_some());

    // 3. Cancellation state reports clean cancel without partial pack.
    let cancel_token = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let cancelled_build = psiv_shell::pack_setup::InProcessBuild::start_with_cancel(
        bad_rom_path(&root),
        root.join("runtime-pack"),
        Arc::clone(&cancel_token),
    );
    let (ok, cancelled, _) = cancelled_build.finish();
    assert!(!ok);
    assert!(cancelled);
    assert!(!root.join("runtime-pack").exists());

    fs::remove_dir_all(&root).unwrap();
}

fn bad_rom_path(root: &Path) -> PathBuf {
    root.join("missing-cancel.bin")
}

#[test]
fn mod_error_screen_recovers_via_disable_suggestion_retry_and_launch_unmodified() {
    let root = unique_temp("mod-error-recovery");
    fs::create_dir_all(&root).unwrap();
    let pack = root.join("runtime-pack");
    psiv_pack::sandbox::build_sandbox_pack(&pack).unwrap();
    let mods_dir = root.join("mods");
    fs::create_dir_all(&mods_dir).unwrap();

    // Case A: order conflict offers ApplySuggestedOrder & fixes settings.json cleanly.
    write_overlay_mod(&mods_dir, "base-mod", json!({}), &[]);
    write_overlay_mod(
        &mods_dir,
        "child-mod",
        json!({ "requires": { "base-mod": "^1" } }),
        &[],
    );
    let settings_path = root.join("settings.json");
    let bad_order_json = serde_json::to_vec_pretty(&json!({
        "format_version": 3,
        "mods": {
            "root": null,
            "entries": [
                { "id": "child-mod", "enabled": true },
                { "id": "base-mod", "enabled": true }
            ]
        },
        "game": {}
    }))
    .unwrap();
    fs::write(&settings_path, &bad_order_json).unwrap();

    let cfg = base_config(isolated_env(&root, None));
    {
        let (mut app, _) = build_non_gpu_launcher_app(&cfg);
        app.update();
        assert_eq!(
            app.world().resource::<LauncherHost>().mode(),
            LauncherMode::ModError
        );
        assert!(app.world().resource::<SetupState>().is_mod_error());
        let actions = app.world().resource::<SetupState>().visible_actions();
        assert!(
            actions
                .iter()
                .any(|(a, _)| *a == SetupAction::ApplySuggestedOrder),
            "{actions:?}"
        );
        app.world_mut()
            .resource_mut::<SetupState>()
            .queue_action(SetupAction::ApplySuggestedOrder);
        app.update();
        assert_eq!(
            app.world().resource::<LauncherHost>().mode(),
            LauncherMode::Playing
        );
        let active: Vec<String> = app
            .world()
            .resource::<PsivSessionResource>()
            .pack()
            .active_packs()
            .iter()
            .map(|p| p.id.as_str().to_owned())
            .collect();
        assert_eq!(active, vec!["base-mod", "child-mod"]);
    }

    // Case B: broken mod recovers via LaunchUnmodified without touching settings.json,
    // via DisableModAndRetry, and via manual fix + RetryMods.
    write_overlay_mod(
        &mods_dir,
        "broken-mod",
        json!({}),
        &[("scenes/bad.script", b"not valid scene syntax")],
    );
    let broken_settings_bytes = serde_json::to_vec_pretty(&json!({
        "format_version": 3,
        "mods": {
            "root": null,
            "entries": [
                { "id": "base-mod", "enabled": true },
                { "id": "child-mod", "enabled": true },
                { "id": "broken-mod", "enabled": true }
            ]
        },
        "game": {}
    }))
    .unwrap();
    fs::write(&settings_path, &broken_settings_bytes).unwrap();

    // LaunchUnmodified
    {
        let (mut app, _) = build_non_gpu_launcher_app(&cfg);
        app.update();
        assert_eq!(
            app.world().resource::<LauncherHost>().mode(),
            LauncherMode::ModError
        );
        app.world_mut()
            .resource_mut::<SetupState>()
            .queue_action(SetupAction::LaunchUnmodified);
        app.update();
        assert_eq!(
            app.world().resource::<LauncherHost>().mode(),
            LauncherMode::Playing
        );
        assert!(
            app.world()
                .resource::<PsivSessionResource>()
                .pack()
                .active_packs()
                .is_empty()
        );
        assert_eq!(fs::read(&settings_path).unwrap(), broken_settings_bytes);
    }

    // DisableModAndRetry
    {
        let (mut app, _) = build_non_gpu_launcher_app(&cfg);
        app.update();
        assert_eq!(
            app.world().resource::<LauncherHost>().mode(),
            LauncherMode::ModError
        );
        app.world_mut()
            .resource_mut::<SetupState>()
            .queue_action(SetupAction::DisableModAndRetry);
        app.update();
        assert_eq!(
            app.world().resource::<LauncherHost>().mode(),
            LauncherMode::Playing
        );
        let active: Vec<String> = app
            .world()
            .resource::<PsivSessionResource>()
            .pack()
            .active_packs()
            .iter()
            .map(|p| p.id.as_str().to_owned())
            .collect();
        assert_eq!(active, vec!["base-mod", "child-mod"]);
    }

    // Fix broken mod on disk and RetryMods
    fs::write(&settings_path, &broken_settings_bytes).unwrap();
    {
        let (mut app, _) = build_non_gpu_launcher_app(&cfg);
        app.update();
        assert_eq!(
            app.world().resource::<LauncherHost>().mode(),
            LauncherMode::ModError
        );
        fs::remove_dir_all(mods_dir.join("broken-mod")).unwrap();
        app.world_mut()
            .resource_mut::<SetupState>()
            .queue_action(SetupAction::RetryMods);
        app.update();
        assert_eq!(
            app.world().resource::<LauncherHost>().mode(),
            LauncherMode::Playing
        );
    }

    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn launcher_live_mod_reload_preserves_settings_and_rolls_back_on_error() {
    let root = unique_temp("live-reload-rollback");
    fs::create_dir_all(&root).unwrap();
    let pack = root.join("runtime-pack");
    psiv_pack::sandbox::build_sandbox_pack(&pack).unwrap();
    let mods_dir = root.join("mods");
    fs::create_dir_all(&mods_dir).unwrap();
    write_overlay_mod(&mods_dir, "good-mod", json!({}), &[]);
    write_overlay_mod(
        &mods_dir,
        "bad-mod",
        json!({}),
        &[("scenes/bad.script", b"broken scene")],
    );

    let settings_path = root.join("settings.json");
    let initial_bytes = serde_json::to_vec_pretty(&json!({
        "format_version": 3,
        "mods": {
            "root": null,
            "entries": [
                { "id": "good-mod", "enabled": false },
                { "id": "bad-mod", "enabled": false }
            ]
        },
        "game": {}
    }))
    .unwrap();
    fs::write(&settings_path, &initial_bytes).unwrap();

    let cfg = base_config(isolated_env(&root, None));
    let (mut app, _) = build_non_gpu_launcher_app(&cfg);
    app.update();
    assert_eq!(
        app.world().resource::<LauncherHost>().mode(),
        LauncherMode::Playing
    );

    // Edit an in-memory PlayerSettings flag and enable good-mod cleanly via ModsState.
    let mut updated_settings = app.world().resource::<SettingsState>().settings().clone();
    let flipped_flashes = !updated_settings.graphics.reduce_flashes;
    updated_settings.graphics.reduce_flashes = flipped_flashes;
    app.world_mut()
        .resource_mut::<SettingsState>()
        .edit_game(updated_settings);

    let (ui_scale_pct, glyphs) = {
        let s = app.world().resource::<SettingsState>().settings();
        (s.graphics.ui_scale_pct, s.input.controller_glyphs)
    };
    {
        let mut mods = app.world_mut().resource_mut::<ModsState>();
        mods.open(Vec2::new(960.0, 672.0), ui_scale_pct, glyphs, true);
        let good_idx = mods
            .cached_view()
            .and_then(|view| view.rows.iter().position(|r| r.id == "good-mod"))
            .expect("good-mod row visible");
        mods.toggle_row(good_idx, true);
        mods.request_apply_and_reload();
    }
    app.update();
    let active: Vec<String> = app
        .world()
        .resource::<PsivSessionResource>()
        .pack()
        .active_packs()
        .iter()
        .map(|p| p.id.as_str().to_owned())
        .collect();
    assert_eq!(active, vec!["good-mod"]);
    assert_eq!(
        app.world()
            .resource::<SettingsState>()
            .settings()
            .graphics
            .reduce_flashes,
        flipped_flashes
    );
    assert_eq!(app.world().resource::<ModsState>().reload_count(), 1);
    let good_bytes = fs::read(&settings_path).unwrap();

    // Toggling bad-mod via ModsState fails prevalidate before touching settings.json or the live session.
    {
        let mut mods = app.world_mut().resource_mut::<ModsState>();
        mods.open(Vec2::new(960.0, 672.0), ui_scale_pct, glyphs, true);
        let bad_idx = mods
            .cached_view()
            .and_then(|view| view.rows.iter().position(|r| r.id == "bad-mod"))
            .expect("bad-mod row visible");
        mods.toggle_row(bad_idx, true);
        mods.request_apply_and_reload();
    }
    app.update();
    assert_eq!(fs::read(&settings_path).unwrap(), good_bytes);
    assert!(
        app.world()
            .resource::<ModsState>()
            .status_notice()
            .is_some()
    );

    // Direct execute_playing_mod_reload pre-flight also rejects broken ModSettings without mutating disk or active mods.
    let mut bad_mods = app.world().resource::<SettingsState>().mods().clone();
    for entry in &mut bad_mods.entries {
        if entry.id.as_str() == "bad-mod" {
            entry.enabled = true;
        }
    }
    let reload_err =
        transition::execute_playing_mod_reload(app.world_mut(), ModsRequest::Save(bad_mods))
            .unwrap_err();
    assert!(reload_err.contains("bad"), "{reload_err}");
    assert_eq!(fs::read(&settings_path).unwrap(), good_bytes);
    let still_active: Vec<String> = app
        .world()
        .resource::<PsivSessionResource>()
        .pack()
        .active_packs()
        .iter()
        .map(|p| p.id.as_str().to_owned())
        .collect();
    assert_eq!(still_active, vec!["good-mod"]);

    fs::remove_dir_all(&root).unwrap();
}

#[test]
#[ignore = "requires software Vulkan (lavapipe) ICD on warm host"]
fn launcher_pack_setup_and_sandbox_transition_render_under_lavapipe() {
    let root = unique_temp("gpu-setup-transition");
    fs::create_dir_all(&root).unwrap();
    let mut cfg = base_config(isolated_env(&root, None));
    cfg.adapter = AdapterPolicy::SoftwareVulkan;

    let out_w = NonZeroU32::new(1280).unwrap();
    let out_h = NonZeroU32::new(720).unwrap();
    let (mut app, _) = build_launcher_app_with(&cfg, false, |app, _, _, _| {
        configure_headless_app(app, HeadlessConfig::software_vulkan(out_w, out_h))
            .map_err(|e| e.to_string())
    })
    .expect("lavapipe launcher builds");

    // Verify offscreen camera attachment when DisplayOutputTarget is used.
    let mut driver = OffscreenDriver::finish_app(&mut app).unwrap();
    driver
        .prepare(&mut app, launcher_textures_ready, read_launcher_sim_clock)
        .unwrap();
    app.update();
    let setup_rgb = driver
        .rerender_and_read_rgb24(&mut app, launcher_textures_ready, read_launcher_sim_clock)
        .unwrap();
    assert_eq!(setup_rgb.len(), 1280 * 720 * 3);
    assert!(
        setup_rgb.iter().any(|&b| b != 0),
        "PackSetup UI over AlgoStarfield must render visible non-black pixels"
    );

    // Transition in-place from PackSetup into Sandbox gameplay and verify title render.
    app.world_mut()
        .resource_mut::<SetupState>()
        .queue_action(SetupAction::PlaySandbox);
    app.update();
    assert_eq!(
        app.world().resource::<LauncherHost>().mode(),
        LauncherMode::Playing
    );
    for _ in 0..8 {
        app.update();
    }
    let title_rgb = driver
        .rerender_and_read_rgb24(&mut app, launcher_textures_ready, read_launcher_sim_clock)
        .unwrap();
    assert!(title_rgb.iter().any(|&b| b != 0));
    assert_ne!(
        title_rgb, setup_rgb,
        "transition to Sandbox Title must replace PackSetup screen output"
    );

    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn open_setup_play_sandbox_with_broken_mod_recovers_via_mod_error_without_looping() {
    let root = unique_temp("open-setup-sandbox-moderror");
    fs::create_dir_all(&root).unwrap();
    let pack = root.join("runtime-pack");
    psiv_pack::sandbox::build_sandbox_pack(&pack).unwrap();
    let mods_dir = root.join("mods");
    fs::create_dir_all(&mods_dir).unwrap();
    write_overlay_mod(
        &mods_dir,
        "broken-mod",
        json!({}),
        &[("scenes/bad.script", b"broken scene syntax")],
    );

    let mut invalid = base_config(isolated_env(&root, None));
    invalid.sandbox = true;
    invalid.open_setup = true;
    let err = invalid.validate().unwrap_err();
    assert!(err.contains("--sandbox"), "{err}");
    assert!(err.contains("--open-setup"), "{err}");
    assert!(
        matches!(
            evaluate_boot_attempt(&invalid, None, false, None).unwrap(),
            BootAttempt::PackSetup { ref paths, .. } if paths.pack_paths.rebuild == pack
        ),
        "open_setup must keep rebuild target at runtime-pack rather than packs/sandbox"
    );

    let mut cfg = base_config(isolated_env(&root, None));
    cfg.open_setup = true;
    let (mut app, outcome) = build_non_gpu_launcher_app(&cfg);
    app.update();
    assert_eq!(
        app.world().resource::<LauncherHost>().mode(),
        LauncherMode::PackSetup
    );
    assert!(matches!(
        app.world().resource::<SetupState>().mode(),
        SetupScreenMode::PackSetup { pack: target, .. } if target == &pack
    ));

    // PlaySandbox over a broken mod transitions to ModError with sandbox target intact.
    app.world_mut()
        .resource_mut::<SetupState>()
        .queue_action(SetupAction::PlaySandbox);
    app.update();
    assert_eq!(
        app.world().resource::<LauncherHost>().mode(),
        LauncherMode::ModError
    );
    let expected_sandbox = root.join("packs/sandbox");
    assert_eq!(
        outcome.lock().unwrap().active_pack.as_deref(),
        Some(expected_sandbox.as_path())
    );

    // Recovering via LaunchUnmodified proceeds to Playing without bouncing back to PackSetup.
    app.world_mut()
        .resource_mut::<SetupState>()
        .queue_action(SetupAction::LaunchUnmodified);
    app.update();
    assert_eq!(
        app.world().resource::<LauncherHost>().mode(),
        LauncherMode::Playing
    );
    assert_eq!(
        outcome.lock().unwrap().active_pack.as_deref(),
        Some(expected_sandbox.as_path())
    );
    let mut win_q = app
        .world_mut()
        .query_filtered::<&Window, With<PrimaryWindow>>();
    assert_eq!(
        win_q.single(app.world()).unwrap().title,
        "PSIV Sandbox (Bevy)"
    );

    // Subsequent live reload keeps Playing on the sandbox pack and never re-opens PackSetup.
    fs::remove_dir_all(mods_dir.join("broken-mod")).unwrap();
    transition::execute_playing_mod_reload(app.world_mut(), ModsRequest::Reload).unwrap();
    assert_eq!(
        app.world().resource::<LauncherHost>().mode(),
        LauncherMode::Playing
    );
    assert_eq!(
        outcome.lock().unwrap().active_pack.as_deref(),
        Some(expected_sandbox.as_path())
    );
    assert_eq!(
        win_q.single(app.world()).unwrap().title,
        "PSIV Sandbox (Bevy)"
    );

    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn initial_desktop_launcher_startup_applies_mounted_theme_and_shader_overlays() {
    use kit_bevy_shell::presentation::{ShaderOverrides, ThemePalette, rgba8_to_color};
    use kit_ui::{Rgba8, UiTrustZone};
    use psiv_data::mods::SLOT_POST_CRT;

    let root = unique_temp("initial-presentation-startup");
    let data = root.join("data");
    fs::create_dir_all(&data).unwrap();
    psiv_pack::sandbox::build_sandbox_pack(&data.join("runtime-pack")).unwrap();

    let pres_mod = data.join("mods/startup-pres");
    init_mod_dir(
        &pres_mod,
        &json!({
            "schema_version": 1,
            "id": "startup-pres",
            "name": "Startup Presentation",
            "version": "1.0.0",
            "kind": "overlay"
        }),
    )
    .unwrap();
    fs::create_dir_all(pres_mod.join("patches/themes")).unwrap();
    fs::write(
        pres_mod.join("patches/themes/hud.json"),
        serde_json::to_vec(&json!({
            "colors": {
                "hud.bg": "#224466ff",
                "panel.bg": "#ff00ffff"
            }
        }))
        .unwrap(),
    )
    .unwrap();
    fs::create_dir_all(pres_mod.join("assets/shaders")).unwrap();
    fs::write(
        pres_mod.join("assets/shaders/post.crt.wgsl"),
        r#"
struct ModOverlayUniform { dims: vec4<f32>, params: vec4<f32> }
@group(2) @binding(0) var<uniform> overlay: ModOverlayUniform;
@fragment
fn fs_main(@location(2) uv: vec2<f32>) -> @location(0) vec4<f32> {
    let _dims = overlay.dims;
    return vec4<f32>(uv, 0.0, 0.08);
}
"#,
    )
    .unwrap();

    let config = base_config(isolated_env(&data, None));
    let (mut app, _outcome) = build_non_gpu_launcher_app(&config);
    app.update();

    assert_eq!(
        app.world().resource::<LauncherHost>().mode(),
        LauncherMode::Playing
    );
    let palette = app.world().resource::<ThemePalette>();
    assert_eq!(
        palette.color(UiTrustZone::Moddable, "hud.bg", Color::BLACK),
        rgba8_to_color(Rgba8::new(0x22, 0x44, 0x66, 0xFF)),
        "initial desktop launcher startup must apply mounted mod theme to Moddable zone"
    );
    assert_ne!(
        palette.color(UiTrustZone::TrustedOverlay, "panel.bg", Color::BLACK),
        rgba8_to_color(Rgba8::new(0xFF, 0x00, 0xFF, 0xFF)),
        "TrustedOverlay must stay immutable on initial desktop startup"
    );
    let overrides = app.world().resource::<ShaderOverrides>();
    let resolved = overrides.resolve(SLOT_POST_CRT).unwrap();
    assert_eq!(
        resolved.owner.map(|p| p.as_str()),
        Some("startup-pres"),
        "initial desktop launcher startup must activate mounted Naga-valid shader override"
    );
    assert!(
        app.world()
            .resource::<crate::windowed::mod_presentation::ModOverlayState>()
            .post_crt_active
    );

    fs::remove_dir_all(&root).unwrap();
}
