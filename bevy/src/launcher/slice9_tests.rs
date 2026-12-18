use super::tests::{
    base_config, build_non_gpu_launcher_app, isolated_env, unique_temp, write_overlay_mod,
};
use super::*;

use std::fs;
use std::time::{Duration, Instant};

use bevy::input::keyboard::KeyCode;
use kit_bevy_host::KeyboardEdgeFeeder;
use psiv_runtime::Button;
use psiv_shell::hot_reload::DEBOUNCE_WINDOW;
use serde_json::json;

use crate::shell::{CornerHudState, ShellState, ToastState};

fn advance_to_sandbox_field(app: &mut App) {
    let mut step = 0_u32;
    while app
        .world()
        .resource::<PsivSessionResource>()
        .session()
        .title()
        .is_some()
        && step < 120
    {
        let pad = if step.is_multiple_of(2) {
            psiv_runtime::Pad::new(Button::Speak)
        } else {
            psiv_runtime::Pad::NEUTRAL
        };
        app.world_mut()
            .resource_mut::<PsivSessionResource>()
            .step_with_pad(pad);
        step += 1;
    }
    assert!(
        app.world()
            .resource::<PsivSessionResource>()
            .session()
            .title()
            .is_none(),
        "must transition onto active sandbox field"
    );
    app.update();
}

#[test]
fn self_check_passes_deterministically_on_sandbox_and_fails_on_unwritable_save_dir() {
    let root = unique_temp("self-check-unit");
    fs::create_dir_all(&root).unwrap();
    let mut cfg = base_config(isolated_env(&root, None));
    cfg.sandbox = true;

    let report1 = run_self_check(&cfg);
    assert_eq!(report1.exit_code(), 0, "{}", report1.format());
    assert_eq!(report1.items.len(), 5);
    assert!(report1.items.iter().all(|item| item.ok));

    let report2 = run_self_check(&cfg);
    assert_eq!(report2.exit_code(), 0);
    let sim1 = report1
        .items
        .iter()
        .find(|i| i.name == "simulation")
        .expect("simulation item");
    let sim2 = report2
        .items
        .iter()
        .find(|i| i.name == "simulation")
        .expect("simulation item");
    assert_eq!(sim1.detail, sim2.detail);

    // Pointing save_dir at an existing regular file fails cleanly without touching user data.
    let blocker = root.join("not-a-directory");
    fs::write(&blocker, b"file").unwrap();
    cfg.save_dir_override = Some(blocker);
    let fail_report = run_self_check(&cfg);
    assert_eq!(fail_report.exit_code(), 1, "{}", fail_report.format());
    let save_item = fail_report
        .items
        .iter()
        .find(|i| i.name == "save_dir")
        .unwrap();
    assert!(!save_item.ok);

    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn dev_hot_reload_preserves_field_state_isolates_failures_and_skips_battle() {
    let root = unique_temp("dev-hot-reload");
    let mods_dir = root.join("mods");
    fs::create_dir_all(&mods_dir).unwrap();
    write_overlay_mod(&mods_dir, "live-mod", json!({ "name": "Live Mod v1" }), &[]);
    let settings_path = root.join("settings.json");
    let initial_settings = serde_json::to_vec_pretty(&json!({
        "format_version": 3,
        "mods": {
            "root": null,
            "entries": [{ "id": "live-mod", "enabled": true }]
        },
        "game": {}
    }))
    .unwrap();
    fs::write(&settings_path, &initial_settings).unwrap();

    let mut cfg = base_config(isolated_env(&root, None));
    cfg.sandbox = true;
    cfg.dev = true;

    let (mut app, outcome) = build_non_gpu_launcher_app(&cfg);
    app.update();
    assert_eq!(
        app.world().resource::<LauncherHost>().mode(),
        LauncherMode::Playing
    );
    assert!(
        app.world()
            .resource::<DevHotReloadResource>()
            .0
            .is_enabled()
    );
    assert!(
        !app.world()
            .resource::<DevHotReloadResource>()
            .0
            .watched_roots()
            .is_empty()
    );

    // Move onto the active field and advance gameplay steps so field state must survive reload.
    advance_to_sandbox_field(&mut app);
    for _ in 0..8 {
        app.world_mut()
            .resource_mut::<PsivSessionResource>()
            .step_with_pad(psiv_runtime::Pad::new(Button::Right));
    }
    let pre_reload_cell = app
        .world()
        .resource::<PsivSessionResource>()
        .session()
        .runtime()
        .state()
        .cell();
    let pre_reload_map = app
        .world()
        .resource::<PsivSessionResource>()
        .session()
        .runtime()
        .map_id();

    // Update mod manifest & schedule debounced auto-reload through DevHotReload.
    let updated_manifest = json!({
        "schema_version": 1,
        "id": "live-mod",
        "name": "Live Mod v2",
        "version": "1.0.1",
        "kind": "overlay"
    });
    fs::write(
        mods_dir.join("live-mod/mod.json"),
        serde_json::to_vec_pretty(&updated_manifest).unwrap(),
    )
    .unwrap();
    let t0 = Instant::now();
    let t1 = t0 + DEBOUNCE_WINDOW + Duration::from_millis(5);
    let mut action = {
        let mut dev = app.world_mut().resource_mut::<DevHotReloadResource>();
        dev.0.record_relevant_change(t0);
        dev.0.poll_step(t1, false, false, false)
    };
    if action == psiv_shell::hot_reload::HotReloadAction::None {
        let t2 = t1 + DEBOUNCE_WINDOW + Duration::from_millis(5);
        action = app
            .world_mut()
            .resource_mut::<DevHotReloadResource>()
            .0
            .poll_step(t2, false, false, false);
    }
    assert_eq!(
        action,
        psiv_shell::hot_reload::HotReloadAction::Reload {
            reason: "Auto-reload"
        }
    );
    hot_reload::execute_dev_hot_reload(app.world_mut(), "Auto-reload");

    assert_eq!(outcome.lock().unwrap().hot_reload_count, 1);
    let post_session = app.world().resource::<PsivSessionResource>();
    assert!(post_session.session().title().is_none());
    assert_eq!(post_session.session().runtime().map_id(), pre_reload_map);
    assert_eq!(
        post_session.session().runtime().state().cell(),
        pre_reload_cell
    );
    assert!(
        app.world()
            .resource::<ToastState>()
            .entries()
            .iter()
            .any(|e| e.title == "Hot Reloaded")
    );
    assert_eq!(fs::read(&settings_path).unwrap(), initial_settings);

    // Introduce a broken scene script; hot reload must fail cleanly without touching live game/settings.
    app.world_mut().resource_mut::<ToastState>().clear();
    fs::create_dir_all(mods_dir.join("live-mod/scenes")).unwrap();
    fs::write(
        mods_dir.join("live-mod/scenes/bad.script"),
        b"broken syntax",
    )
    .unwrap();
    hot_reload::execute_dev_hot_reload(app.world_mut(), "F5");
    assert_eq!(outcome.lock().unwrap().hot_reload_count, 1);
    assert!(
        app.world()
            .resource::<ToastState>()
            .entries()
            .iter()
            .any(|e| e.title == "Hot Reload Failed")
    );
    assert_eq!(
        app.world()
            .resource::<PsivSessionResource>()
            .session()
            .runtime()
            .state()
            .cell(),
        pre_reload_cell
    );
    assert_eq!(fs::read(&settings_path).unwrap(), initial_settings);

    // Fix the broken script and enter battle; hot reload must skip safely during battle.
    fs::remove_dir_all(mods_dir.join("live-mod/scenes")).unwrap();
    app.world_mut().resource_mut::<ToastState>().clear();
    app.world_mut()
        .resource_mut::<PsivSessionResource>()
        .start_mounted_debug_battle_for_test(0);
    assert!(
        app.world()
            .resource::<PsivSessionResource>()
            .battle_presentation_active()
    );
    hot_reload::execute_dev_hot_reload(app.world_mut(), "F5");
    assert_eq!(outcome.lock().unwrap().hot_reload_count, 1);
    assert!(
        app.world()
            .resource::<ToastState>()
            .entries()
            .iter()
            .any(|e| e.title == "Hot Reload Skipped")
    );

    // F6 hotkey flips auto-reload OFF -> ON and updates CornerHudState + ToastState.
    assert!(app.world().resource::<ShellState>().nav().top().is_none());
    app.world_mut().resource_mut::<ToastState>().clear();
    let mut feeder = KeyboardEdgeFeeder::new();
    feeder.step(&mut app, &[KeyCode::F6]).unwrap();
    feeder.step(&mut app, &[]).unwrap();
    assert!(
        !app.world()
            .resource::<DevHotReloadResource>()
            .0
            .is_auto_reload()
    );
    assert_eq!(
        app.world().resource::<CornerHudState>().snapshot().dev_text,
        "DEV · MANUAL"
    );
    assert!(
        app.world()
            .resource::<ToastState>()
            .entries()
            .iter()
            .any(|e| e.title == "Dev Auto-Reload" && e.detail.contains("OFF"))
    );

    feeder.step(&mut app, &[KeyCode::F6]).unwrap();
    feeder.step(&mut app, &[]).unwrap();
    assert!(
        app.world()
            .resource::<DevHotReloadResource>()
            .0
            .is_auto_reload()
    );
    assert_eq!(
        app.world().resource::<CornerHudState>().snapshot().dev_text,
        "DEV · AUTO"
    );

    // Hot reload with malformed settings.json on disk must neither modify nor quarantine it.
    let malformed = b"{ not valid json ";
    fs::write(&settings_path, malformed).unwrap();
    hot_reload::execute_dev_hot_reload(app.world_mut(), "F5");
    assert_eq!(fs::read(&settings_path).unwrap(), malformed);
    assert!(!root.join("settings.json.damaged").exists());

    drop(app);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn script_verification_run_suppresses_dev_hot_reload_screenshots_hud_and_toasts() {
    let root = unique_temp("verification-neutral-suppress");
    let saves = root.join("saves");
    fs::create_dir_all(&saves).unwrap();

    let mut cfg = base_config(isolated_env(&root, None));
    cfg.sandbox = true;
    cfg.dev = true;
    cfg.save_dir_override = Some(saves.clone());
    cfg.env.save_dir_env = Some(saves.as_os_str().to_os_string());
    cfg.env.argv = vec![
        std::ffi::OsString::from("psiv-bevy"),
        std::ffi::OsString::from("--script"),
    ];

    let (mut app, _) = build_non_gpu_launcher_app(&cfg);
    app.update();
    assert!(
        !app.world()
            .resource::<DevHotReloadResource>()
            .0
            .is_enabled()
    );
    assert!(app.world().resource::<ToastState>().is_suppressed());
    assert!(
        app.world()
            .resource::<crate::shell::ScreenshotState>()
            .is_suppressed()
    );

    app.world_mut()
        .resource_mut::<ToastState>()
        .push(crate::shell::ToastTone::Info, "Ignored", "");
    assert!(app.world().resource::<ToastState>().entries().is_empty());
    assert!(
        !app.world()
            .resource::<CornerHudState>()
            .snapshot()
            .any_visible()
    );

    drop(app);
    let _ = fs::remove_dir_all(&root);
}
