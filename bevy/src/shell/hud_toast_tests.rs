use super::screenshot::record_captured_image;
use super::tests::{build_shell_test_app_with_settings, press_key_once, unique_temp};
use super::*;

use std::fs;
use std::num::NonZeroU32;
use std::time::Duration;

use crate::bevy_host::configure_headless_app;
use crate::launcher::{LauncherConfig, LauncherEnv, build_launcher_app_with};
use crate::live_planes::live_plane_textures_ready;
use crate::session_host::PsivSessionResource;
use crate::windowed::SettingsState;
use crate::windowed::presentation::{AlgoStarfieldTexture, SceneRenderTarget};
use crate::windowed::preview_default_settings;
use bevy::prelude::*;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};
use bevy::window::PrimaryWindow;
use kit_bevy_host::{
    AdapterPolicy, HeadlessConfig, KeyboardEdgeFeeder, OffscreenDriver, gpu_image_ready,
};
use psiv_data::AudioSettings;

fn hud_gpu_textures_ready(app: &App) -> Result<bool, String> {
    if !live_plane_textures_ready(app)? {
        return Ok(false);
    }
    let scene = app.world().resource::<SceneRenderTarget>();
    let starfield = app.world().resource::<AlgoStarfieldTexture>();
    Ok(gpu_image_ready(app, &scene.image) && gpu_image_ready(app, &starfield.image))
}

fn read_hud_gpu_clock(world: &World) -> u64 {
    world
        .get_resource::<PsivSessionResource>()
        .map_or(0, |s| s.clock().steps)
}

#[test]
fn toast_state_manages_fifo_cap_suppression_fade_and_scale() {
    let (mut app, root, _) = build_shell_test_app_with_settings(
        "toast-state",
        false,
        ShellInitialOverlay::None,
        SettingsState::neutral(preview_default_settings()),
        None,
    );
    app.update();

    {
        let mut toast = app.world_mut().resource_mut::<ToastState>();
        toast.push(ToastTone::Info, "One", "First detail");
        toast.push(ToastTone::Success, "Two", "Second detail");
        toast.push(ToastTone::Warning, "Three", "Third detail");
        toast.push(ToastTone::Info, "Four", "Fourth detail");
        assert_eq!(toast.entries().len(), MAX_STACKED_TOASTS);
        assert_eq!(toast.entries()[0].title, "Two");
        assert_eq!(toast.entries()[2].title, "Four");
    }

    app.update();
    let card_count = app
        .world_mut()
        .query::<&ToastCard>()
        .iter(app.world())
        .count();
    assert_eq!(card_count, 3);
    assert_eq!(
        app.world_mut()
            .query_filtered::<&Node, With<ToastOverlayRoot>>()
            .single(app.world())
            .unwrap()
            .display,
        Display::Flex
    );

    // Advance into the fade window using real Time delta steps.
    {
        let mut time = app.world_mut().resource_mut::<Time>();
        time.advance_by(Duration::from_secs_f32(TOAST_HOLD_SECS + 0.05));
    }
    app.world_mut().run_schedule(Update);
    let faded_alpha = app
        .world()
        .resource::<ToastState>()
        .entries()
        .first()
        .map(ToastEntry::alpha)
        .unwrap();
    assert!(faded_alpha > 0.0 && faded_alpha < 1.0);

    // Rescaling rebuilds when toast scale changes, and suppression clears active cards.
    app.world_mut()
        .resource_mut::<ToastState>()
        .set_ui_scale_pct(150);
    app.world_mut()
        .resource_mut::<ToastState>()
        .set_suppressed(true);
    {
        let mut toast = app.world_mut().resource_mut::<ToastState>();
        assert!(toast.is_suppressed());
        assert!(toast.entries().is_empty());
        toast.push(ToastTone::Info, "Ignored", "Should stay hidden");
        assert!(toast.entries().is_empty());
    }
    app.world_mut().run_schedule(Update);
    assert_eq!(
        app.world_mut()
            .query::<&ToastCard>()
            .iter(app.world())
            .count(),
        0
    );
    assert_eq!(
        app.world_mut()
            .query_filtered::<&Node, With<ToastOverlayRoot>>()
            .single(app.world())
            .unwrap()
            .display,
        Display::None
    );

    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn corner_hud_tracks_turbo_fps_unfocus_pause_dev_and_hides_under_overlay() {
    let mut settings = preview_default_settings();
    settings.gameplay.always_turbo = true;
    settings.gameplay.turbo_multiplier = 3;
    settings.gameplay.show_turbo_badge = true;
    settings.gameplay.show_fps_hud = true;
    settings.gameplay.pause_on_unfocus = true;

    let (mut app, root, _) = build_shell_test_app_with_settings(
        "corner-hud",
        false,
        ShellInitialOverlay::None,
        SettingsState::neutral(settings),
        None,
    );
    app.world_mut()
        .resource_mut::<CornerHudState>()
        .set_dev_mode(true, true);
    app.update();

    let snap = app.world().resource::<CornerHudState>().snapshot().clone();
    assert!(snap.show_turbo);
    assert_eq!(snap.turbo_text, "TURBO 3x");
    assert!(snap.show_fps);
    assert!(!snap.show_paused);
    assert!(snap.show_dev);
    assert_eq!(snap.dev_text, "DEV · AUTO");
    assert_eq!(
        app.world_mut()
            .query_filtered::<&Node, With<CornerHudTurboCard>>()
            .single(app.world())
            .unwrap()
            .display,
        Display::Flex
    );

    // Unfocusing the window shows PAUSED, and manual dev flips DEV badge text.
    app.world_mut()
        .query_filtered::<&mut Window, With<PrimaryWindow>>()
        .single_mut(app.world_mut())
        .unwrap()
        .focused = false;
    app.world_mut()
        .resource_mut::<CornerHudState>()
        .set_dev_mode(true, false);
    app.world_mut().run_schedule(Update);

    let unfocused = app.world().resource::<CornerHudState>().snapshot().clone();
    assert!(unfocused.show_paused);
    assert!(!unfocused.show_turbo);
    assert_eq!(unfocused.dev_text, "DEV · MANUAL");
    assert_eq!(
        app.world_mut()
            .query_filtered::<&Node, With<CornerHudPausedCard>>()
            .single(app.world())
            .unwrap()
            .display,
        Display::Flex
    );

    // Opening Pause hides all corner HUD badges cleanly.
    app.world_mut()
        .resource_mut::<ShellState>()
        .open_pause(false, true);
    app.world_mut().run_schedule(Update);
    assert!(
        !app.world()
            .resource::<CornerHudState>()
            .snapshot()
            .any_visible()
    );
    assert_eq!(
        app.world_mut()
            .query_filtered::<&Node, With<CornerHudRoot>>()
            .single(app.world())
            .unwrap()
            .display,
        Display::None
    );

    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn image_to_rgb24_handles_rgba_bgra_and_rejects_empty() {
    let rgba = Image::new(
        Extent3d {
            width: 2,
            height: 1,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        vec![10, 20, 30, 255, 40, 50, 60, 128],
        TextureFormat::Rgba8UnormSrgb,
        default(),
    );
    let (w, h, rgb) = image_to_rgb24(&rgba).unwrap();
    assert_eq!((w, h), (2, 1));
    assert_eq!(rgb, vec![10, 20, 30, 40, 50, 60]);

    let bgra = Image::new(
        Extent3d {
            width: 2,
            height: 1,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        vec![30, 20, 10, 255, 60, 50, 40, 255],
        TextureFormat::Bgra8UnormSrgb,
        default(),
    );
    let (_, _, swapped) = image_to_rgb24(&bgra).unwrap();
    assert_eq!(swapped, vec![10, 20, 30, 40, 50, 60]);

    let empty = Image::new(
        Extent3d {
            width: 0,
            height: 1,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        Vec::new(),
        TextureFormat::Rgba8UnormSrgb,
        default(),
    );
    assert!(image_to_rgb24(&empty).is_err());

    let mut truncated = Image::new(
        Extent3d {
            width: 2,
            height: 2,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        vec![0; 16],
        TextureFormat::Rgba8UnormSrgb,
        default(),
    );
    truncated.data = Some(vec![1, 2, 3, 4]);
    assert!(image_to_rgb24(&truncated).is_err());
}

#[test]
fn screenshot_capture_writes_atomic_png_and_handles_headless_fallback() {
    let (mut app, root, _) = build_shell_test_app_with_settings(
        "screenshot-unit",
        false,
        ShellInitialOverlay::None,
        SettingsState::neutral(preview_default_settings()),
        None,
    );
    let shots_dir = root.join("shots");
    install_screenshot_capture(&mut app, shots_dir.clone(), false);
    app.update();

    // Pressing F12 without RenderPlugin fails cleanly into Screenshot Failed without panicking.
    let mut feeder = KeyboardEdgeFeeder::new();
    press_key_once(&mut feeder, &mut app, KeyCode::F12);
    assert!(
        app.world()
            .resource::<ScreenshotState>()
            .last_error()
            .is_some()
    );
    assert!(
        app.world()
            .resource::<ToastState>()
            .entries()
            .iter()
            .any(|e| e.title == "Screenshot Failed")
    );
    app.world_mut().resource_mut::<ToastState>().clear();

    // Simulate GPU readback delivery with BGRA swapchain pixels + Confirm chime.
    let mut audio_app = App::new();
    audio_app.add_plugins((MinimalPlugins, AssetPlugin::default()));
    crate::audio::install_standby(&mut audio_app, AudioSettings::default(), true);
    let bgra = Image::new(
        Extent3d {
            width: 2,
            height: 2,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        vec![
            3, 2, 1, 255, 6, 5, 4, 255, //
            9, 8, 7, 255, 12, 11, 10, 255,
        ],
        TextureFormat::Bgra8UnormSrgb,
        default(),
    );
    let world = app.world_mut();
    world.resource_scope(|world, mut shot_state: Mut<ScreenshotState>| {
        let mut toast = world.resource_mut::<ToastState>();
        let mut audio = audio_app.world_mut().resource_mut::<crate::audio::Output>();
        record_captured_image(&bgra, &mut shot_state, Some(&mut toast), Some(&mut audio));
    });

    let shot_state = app.world().resource::<ScreenshotState>();
    assert_eq!(shot_state.saved_count(), 1);
    assert_eq!(shot_state.last_error(), None);
    let saved_path = shot_state.last_saved().expect("saved png path");
    assert!(saved_path.starts_with(&shots_dir));
    let png_bytes = fs::read(saved_path).unwrap();
    let decoded = psiv_pack::png::decode(&png_bytes).unwrap();
    assert_eq!((decoded.width, decoded.height), (2, 2));
    assert_eq!(decoded.pixels, vec![1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12]);
    assert!(
        app.world()
            .resource::<ToastState>()
            .entries()
            .iter()
            .any(|e| e.title == "Screenshot Saved")
    );
    audio_app.world_mut().run_schedule(Update);
    assert_eq!(
        audio_app
            .world()
            .resource::<crate::audio::Output>()
            .active_ui_voices(),
        1
    );

    fs::remove_dir_all(&root).unwrap();
}

#[test]
#[ignore = "requires software Vulkan (lavapipe) ICD on warm host"]
fn hud_toast_and_screenshot_render_and_save_png_under_lavapipe() {
    let root = unique_temp("gpu-hud-toast-shot");
    let data_dir = root.join("data");
    let shots_dir = root.join("screenshots");
    fs::create_dir_all(&data_dir).unwrap();
    let cfg = LauncherConfig {
        cli_rom: None,
        pack_override: None,
        sandbox: true,
        data_dir_override: Some(data_dir.clone()),
        save_dir_override: Some(root.join("saves")),
        settings_override: None,
        window_scale: None,
        adapter: AdapterPolicy::SoftwareVulkan,
        max_frames: None,
        max_steps: None,
        open_setup: false,
        dev: true,
        env: LauncherEnv {
            exe_path: None,
            fallback_user_data_root: Some(data_dir.clone()),
            host_os: psiv_shell::install::HostOs::Linux,
            xdg_data_home: None,
            home: None,
            appdata: None,
            userprofile: None,
            data_dir_env: Some(data_dir.as_os_str().to_os_string()),
            runtime_pack_env: None,
            mods_env: None,
            save_dir_env: None,
            settings_env: None,
            screenshot_dir_env: Some(shots_dir.as_os_str().to_os_string()),
            dev_env: None,
            argv: Vec::new(),
        },
    };

    let out_w = NonZeroU32::new(1280).unwrap();
    let out_h = NonZeroU32::new(720).unwrap();
    let (mut app, _) = build_launcher_app_with(&cfg, false, |app, _, _, _| {
        configure_headless_app(app, HeadlessConfig::software_vulkan(out_w, out_h))
            .map_err(|e| e.to_string())
    })
    .expect("lavapipe launcher builds");

    let mut driver = OffscreenDriver::finish_app(&mut app).unwrap();
    driver
        .prepare(&mut app, hud_gpu_textures_ready, read_hud_gpu_clock)
        .unwrap();

    // Enable FPS HUD and push a Slate-Indigo Glass toast notification.
    {
        let mut s = app.world().resource::<ShellState>().settings().clone();
        s.gameplay.show_fps_hud = true;
        app.world_mut().resource_mut::<ShellState>().set_settings(s);
        app.world_mut().resource_mut::<ToastState>().push(
            ToastTone::Info,
            "HUD Active",
            "Dev overlay online",
        );
    }
    let rgb = driver
        .rerender_and_read_rgb24(&mut app, hud_gpu_textures_ready, read_hud_gpu_clock)
        .unwrap();
    assert_eq!(rgb.len(), 1280 * 720 * 3);
    assert!(rgb.iter().any(|&b| b != 0));

    // Trigger Screenshot::image capture and pump until ScreenshotCaptured writes the PNG.
    app.world_mut()
        .resource_mut::<ScreenshotState>()
        .schedule(1);
    for _ in 0..12 {
        app.update();
        if app.world().resource::<ScreenshotState>().saved_count() >= 1 {
            break;
        }
    }
    let saved_path = app
        .world()
        .resource::<ScreenshotState>()
        .last_saved()
        .expect("lavapipe Screenshot::image captured PNG")
        .to_path_buf();
    assert!(saved_path.starts_with(&shots_dir));
    let png_bytes = fs::read(&saved_path).unwrap();
    let decoded = psiv_pack::png::decode(&png_bytes).unwrap();
    assert_eq!((decoded.width, decoded.height), (1280, 720));
    assert!(decoded.pixels.iter().any(|&b| b != 0));
    assert!(
        app.world()
            .resource::<ToastState>()
            .entries()
            .iter()
            .any(|e| e.title == "Screenshot Saved")
    );

    fs::remove_dir_all(&root).unwrap();
}
