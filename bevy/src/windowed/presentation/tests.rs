use super::*;

use std::num::NonZeroU32;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bevy::camera::RenderTarget;
use bevy::input::InputPlugin;
use bevy::time::{TimePlugin, TimeUpdateStrategy};
use bevy::window::WindowResolution;
use kit_bevy_host::{
    AdapterBackend, AdapterDeviceType, AdapterPolicy, AdapterReceipt, HeadlessConfig,
    OffscreenDriver, gpu_image_ready,
};
use psiv_data::{AspectMode, PillarboxStyle, ScalingMode, ShaderPreset};
use psiv_runtime::Pad;
use psiv_shell::mod_ui::ModTitleState;

use crate::bevy_host::configure_headless_app;
use crate::controls::default_sandbox_pack;
use crate::isolation::IsolatedPaths;
use crate::live_planes::{
    LivePlaneEntities, clear_live_planes_on_error, live_plane_textures_ready,
    prepare_live_planes_driver, sync_live_planes_in_world,
};
use crate::session_host::{
    BootConfig, DisplayPath, PsivSessionResource, build_display_app, install_session_schedules,
    read_sim_clock,
};
use crate::shell::{
    SHELL_UI_CAMERA_ORDER, SHELL_UI_RENDER_LAYER, ShellInitialOverlay, ShellState, ShellUiCamera,
    install_shell, pause_drawer_scale, ui_scale_factor,
};
use crate::windowed::settings::SettingsState;
use crate::windowed::{
    WindowedExitReason, WindowedOutcome, WindowedRuntimeState, install_window_policies,
    install_windowed_present_systems, preview_default_settings,
};

fn unique_temp(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "psiv-bevy-presentation-{label}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock")
            .as_nanos()
    ))
}

fn presentation_textures_ready(app: &App) -> Result<bool, String> {
    if !live_plane_textures_ready(app)? {
        return Ok(false);
    }
    let scene = app.world().resource::<SceneRenderTarget>();
    let starfield = app.world().resource::<AlgoStarfieldTexture>();
    Ok(gpu_image_ready(app, &scene.image) && gpu_image_ready(app, &starfield.image))
}

#[test]
fn camera_stack_targets_and_render_layers_are_disjoint() {
    let pack = default_sandbox_pack();
    for offscreen in [false, true] {
        let scratch = unique_temp(if offscreen { "cam-off" } else { "cam-win" });
        let paths = IsolatedPaths::create(&pack, &scratch).unwrap();
        let cfg = BootConfig {
            pack_dir: pack.clone(),
            scratch_dir: scratch.clone(),
            start_at_title: false,
            enable_battles: false,
            mount_battle_stage: false,
            attach_save_store: false,
            seed_slot_0: None,
            display_path: DisplayPath::LivePlanes,
        };
        let resource = PsivSessionResource::load(&cfg, &paths).unwrap();
        let settings = preview_default_settings();
        let mut app = build_display_app(resource, DisplayPath::LivePlanes, |app, w, h| {
            app.add_plugins((TimePlugin, InputPlugin))
                .insert_resource(Time::<Fixed>::from_hz(60.0))
                .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::ZERO))
                .init_resource::<Assets<Image>>();
            if offscreen {
                DisplayOutputTarget::insert_into(
                    app.world_mut(),
                    NonZeroU32::new(1280).unwrap(),
                    NonZeroU32::new(720).unwrap(),
                )
                .map_err(|e| e.to_string())?;
            } else {
                app.world_mut().spawn((
                    Window {
                        resolution: WindowResolution::new(w.get() * 3, h.get() * 3),
                        ..default()
                    },
                    PrimaryWindow,
                ));
            }
            Ok(())
        })
        .unwrap();

        install_session_schedules(&mut app, DisplayPath::LivePlanes);
        install_window_policies(&mut app, SettingsState::neutral(settings.clone()), None);
        install_windowed_presentation(&mut app, &settings.graphics, false).unwrap();
        install_shell(
            &mut app,
            settings.clone(),
            ShellInitialOverlay::None,
            None::<ModTitleState>,
        );
        app.update();

        let world = app.world_mut();
        let live_ent = world.resource::<LivePlaneEntities>().camera;
        let scene_img = &world.resource::<SceneRenderTarget>().image;

        let live_cam = world.entity(live_ent).get::<Camera>().unwrap();
        let live_target = world.entity(live_ent).get::<RenderTarget>().unwrap();
        let live_layer = world.entity(live_ent).get::<RenderLayers>().unwrap();
        assert_eq!(live_cam.order, 0);
        assert!(live_cam.viewport.is_none());
        assert_eq!(live_target.as_image(), Some(scene_img));
        assert_eq!(live_layer, &RenderLayers::layer(0));

        let (pres_order, pres_img, pres_is_primary) = {
            let mut pres_q = world.query_filtered::<(
                &Camera,
                &RenderTarget,
                &RenderLayers,
                &CompositingSpace,
            ), With<DisplayPresentationCamera>>();
            let (pres_cam, pres_target, pres_layer, pres_space) = pres_q.single(world).unwrap();
            assert_eq!(pres_cam.order, PRESENTATION_CAMERA_ORDER);
            assert_eq!(pres_layer, &RenderLayers::layer(PRESENTATION_RENDER_LAYER));
            assert_eq!(*pres_space, CompositingSpace::Srgb);
            (
                pres_cam.order,
                pres_target.as_image().cloned(),
                matches!(
                    pres_target,
                    RenderTarget::Window(bevy::window::WindowRef::Primary)
                ),
            )
        };

        let (ui_order, ui_img, ui_is_primary) = {
            let mut ui_q = world.query_filtered::<(
                &Camera,
                &RenderTarget,
                &RenderLayers,
                &CompositingSpace,
            ), With<ShellUiCamera>>();
            let (ui_cam, ui_target, ui_layer, ui_space) = ui_q.single(world).unwrap();
            assert_eq!(ui_cam.order, SHELL_UI_CAMERA_ORDER);
            assert_eq!(ui_layer, &RenderLayers::layer(SHELL_UI_RENDER_LAYER));
            assert_eq!(*ui_space, CompositingSpace::Srgb);
            assert!(matches!(ui_cam.clear_color, ClearColorConfig::None));
            (
                ui_cam.order,
                ui_target.as_image().cloned(),
                matches!(
                    ui_target,
                    RenderTarget::Window(bevy::window::WindowRef::Primary)
                ),
            )
        };
        assert!(pres_order < ui_order);

        if offscreen {
            let output = world.resource::<DisplayOutputTarget>().image();
            assert_eq!(pres_img.as_ref(), Some(output));
            assert_eq!(ui_img.as_ref(), Some(output));
        } else {
            assert!(pres_is_primary);
            assert!(ui_is_primary);
        }

        std::fs::remove_dir_all(&scratch).unwrap();
    }
}

#[test]
fn uniform_presets_neutral_override_and_live_settings_propagation() {
    let playfield = Viewport {
        physical_position: UVec2::new(160, 0),
        physical_size: UVec2::new(960, 720),
        depth: 0.0..1.0,
    };

    for (idx, preset) in ShaderPreset::ALL.iter().copied().enumerate() {
        let g = GraphicsSettings {
            shader: preset,
            pillarbox_style: PillarboxStyle::AmbientGlow,
            scanline_strength_pct: 55,
            curvature_pct: 24,
            vignette_pct: 18,
            ..GraphicsSettings::default()
        };
        let u = build_presentation_uniform(
            UVec2::new(1280, 720),
            &playfield,
            DisplayPresentationSettings::from_graphics(&g, false),
        );
        assert_eq!(u.dims, Vec4::new(1280.0, 720.0, 320.0, 224.0));
        assert_eq!(u.playfield_rect, Vec4::new(160.0, 0.0, 960.0, 720.0));
        assert_eq!(u.modes.x, idx as f32);
        assert_eq!(u.modes.y, 2.0);
        assert_eq!(u.modes.z, 0.0);
        assert!(u.modes.w >= 0.04);
        assert!((u.crt_tuning.x - 0.55).abs() < 1e-5);
        assert!((u.crt_tuning.y - 0.24).abs() < 1e-5);
        assert!((u.crt_tuning.z - 0.18).abs() < 1e-5);

        let neutral = build_presentation_uniform(
            UVec2::new(1280, 720),
            &playfield,
            DisplayPresentationSettings::from_graphics(&g, true),
        );
        assert_eq!(neutral.modes.x, 0.0);
        assert_eq!(neutral.modes.y, 0.0);
        assert_eq!(neutral.modes.z, 1.0);
    }

    let clamped = build_presentation_uniform(
        UVec2::new(1280, 720),
        &playfield,
        DisplayPresentationSettings {
            shader: ShaderPreset::CrtClassic,
            pillarbox_style: PillarboxStyle::Black,
            scanline_strength_pct: 250,
            curvature_pct: 250,
            vignette_pct: 250,
            neutral: false,
        },
    );
    assert_eq!(clamped.crt_tuning, Vec4::new(1.0, 1.0, 1.0, 0.0));

    // Live SettingsState edit propagates to DisplayPresentationMaterial + ShellState UI scale,
    // and live_planes.last_error forces neutral = 1.0.
    let pack = default_sandbox_pack();
    let scratch = unique_temp("live-settings");
    let paths = IsolatedPaths::create(&pack, &scratch).unwrap();
    let cfg = BootConfig {
        pack_dir: pack,
        scratch_dir: scratch.clone(),
        start_at_title: false,
        enable_battles: false,
        mount_battle_stage: false,
        attach_save_store: false,
        seed_slot_0: None,
        display_path: DisplayPath::LivePlanes,
    };
    let resource = PsivSessionResource::load(&cfg, &paths).unwrap();
    let settings = preview_default_settings();
    let mut app = build_display_app(resource, DisplayPath::LivePlanes, |app, _, _| {
        app.add_plugins((TimePlugin, InputPlugin))
            .insert_resource(Time::<Fixed>::from_hz(60.0))
            .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::ZERO))
            .init_resource::<Assets<Image>>();
        app.world_mut().spawn((
            Window {
                resolution: WindowResolution::new(1280, 720),
                ..default()
            },
            PrimaryWindow,
        ));
        Ok(())
    })
    .unwrap();
    install_session_schedules(&mut app, DisplayPath::LivePlanes);
    install_window_policies(&mut app, SettingsState::neutral(settings.clone()), None);
    install_windowed_presentation(&mut app, &settings.graphics, false).unwrap();
    install_shell(
        &mut app,
        settings.clone(),
        ShellInitialOverlay::None,
        None::<ModTitleState>,
    );
    app.update();
    let initial_state_tick = app
        .world()
        .resource_ref::<DisplayPresentationState>()
        .last_changed();

    let mut updated = settings;
    updated.graphics.aspect_mode = AspectMode::Retail4x3;
    updated.graphics.scaling_mode = ScalingMode::Fit;
    updated.graphics.shader = ShaderPreset::CrtClassic;
    updated.graphics.pillarbox_style = PillarboxStyle::AlgoStarfield;
    updated.graphics.scanline_strength_pct = 42;
    updated.graphics.curvature_pct = 19;
    updated.graphics.vignette_pct = 27;
    updated.graphics.ui_scale_pct = 150;
    app.world_mut()
        .resource_mut::<SettingsState>()
        .edit_game(updated.clone());
    app.update();

    let state = app.world().resource::<DisplayPresentationState>();
    let mat = app
        .world()
        .resource::<Assets<DisplayPresentationMaterial>>()
        .get(&state.material)
        .unwrap();
    assert_eq!(mat.uniform.modes.x, 3.0);
    assert_eq!(mat.uniform.modes.y, 1.0);
    assert_eq!(mat.uniform.modes.z, 0.0);
    assert_eq!(
        mat.uniform.playfield_rect,
        Vec4::new(160.0, 0.0, 960.0, 720.0)
    );
    assert!((mat.uniform.crt_tuning.x - 0.42).abs() < 1e-5);
    assert!((mat.uniform.crt_tuning.y - 0.19).abs() < 1e-5);
    assert!((mat.uniform.crt_tuning.z - 0.27).abs() < 1e-5);
    assert_eq!(
        app.world()
            .resource::<ShellState>()
            .settings()
            .graphics
            .ui_scale_pct,
        150
    );
    let scale_100 = pause_drawer_scale(Vec2::new(1920.0, 1080.0), 100);
    let scale_125 = pause_drawer_scale(Vec2::new(1920.0, 1080.0), 125);
    let scale_150 = pause_drawer_scale(Vec2::new(1920.0, 1080.0), 150);
    assert!(scale_100 < scale_125 && scale_125 < scale_150);
    assert!(
        ui_scale_factor(720.0, 100) < ui_scale_factor(720.0, 125)
            && ui_scale_factor(720.0, 125) < ui_scale_factor(720.0, 150)
    );

    let dirty_state_tick = app
        .world()
        .resource_ref::<DisplayPresentationState>()
        .last_changed();
    assert_ne!(dirty_state_tick, initial_state_tick);

    // Idle frame must not mark DisplayPresentationState changed.
    app.update();
    assert_eq!(
        app.world()
            .resource_ref::<DisplayPresentationState>()
            .last_changed(),
        dirty_state_tick
    );

    // Live AspectMode::Stretch update expands playfield to full 1280x720.
    updated.graphics.aspect_mode = AspectMode::Stretch;
    app.world_mut()
        .resource_mut::<SettingsState>()
        .edit_game(updated.clone());
    app.update();
    let stretch_rect = app
        .world()
        .resource::<Assets<DisplayPresentationMaterial>>()
        .get(&app.world().resource::<DisplayPresentationState>().material)
        .unwrap()
        .uniform
        .playfield_rect;
    assert_eq!(stretch_rect, Vec4::new(0.0, 0.0, 1280.0, 720.0));

    // Live AspectMode::SquarePixels + ScalingMode::Integer switch centers 3x (960x672).
    updated.graphics.aspect_mode = AspectMode::SquarePixels;
    updated.graphics.scaling_mode = ScalingMode::Integer;
    app.world_mut()
        .resource_mut::<SettingsState>()
        .edit_game(updated.clone());
    app.update();
    let integer_rect = app
        .world()
        .resource::<Assets<DisplayPresentationMaterial>>()
        .get(&app.world().resource::<DisplayPresentationState>().material)
        .unwrap()
        .uniform
        .playfield_rect;
    assert_eq!(integer_rect, Vec4::new(160.0, 24.0, 960.0, 672.0));

    // Live window resize to 1920x1080 updates dims and 4x integer playfield (1280x896).
    {
        let mut win_q = app
            .world_mut()
            .query_filtered::<&mut Window, With<PrimaryWindow>>();
        win_q
            .single_mut(app.world_mut())
            .unwrap()
            .resolution
            .set_physical_resolution(1920, 1080);
    }
    app.update();
    let resized_uniform = app
        .world()
        .resource::<Assets<DisplayPresentationMaterial>>()
        .get(&app.world().resource::<DisplayPresentationState>().material)
        .unwrap()
        .uniform;
    assert_eq!(
        resized_uniform.dims,
        Vec4::new(1920.0, 1080.0, 320.0, 224.0)
    );
    assert_eq!(
        resized_uniform.playfield_rect,
        Vec4::new(320.0, 92.0, 1280.0, 896.0)
    );

    // Minimized 0x0 tick retains previous valid uniform and playfield without zeroing.
    {
        let mut win_q = app
            .world_mut()
            .query_filtered::<&mut Window, With<PrimaryWindow>>();
        win_q
            .single_mut(app.world_mut())
            .unwrap()
            .resolution
            .set_physical_resolution(0, 0);
    }
    app.update();
    let minimized_state = app.world().resource::<DisplayPresentationState>();
    let minimized_mat = app
        .world()
        .resource::<Assets<DisplayPresentationMaterial>>()
        .get(&minimized_state.material)
        .unwrap();
    assert_eq!(minimized_mat.uniform, resized_uniform);
    let last_pf = minimized_state
        .last_playfield
        .as_ref()
        .expect("retained playfield");
    assert_eq!(last_pf.physical_size, UVec2::new(1280, 896));

    // Restore from 0x0 to 1280x720 before verifying fatal-error neutral override.
    {
        let mut win_q = app
            .world_mut()
            .query_filtered::<&mut Window, With<PrimaryWindow>>();
        win_q
            .single_mut(app.world_mut())
            .unwrap()
            .resolution
            .set_physical_resolution(1280, 720);
    }
    app.update();
    let restored_uniform = app
        .world()
        .resource::<Assets<DisplayPresentationMaterial>>()
        .get(&app.world().resource::<DisplayPresentationState>().material)
        .unwrap()
        .uniform;
    assert_eq!(
        restored_uniform.dims,
        Vec4::new(1280.0, 720.0, 320.0, 224.0)
    );
    assert_eq!(
        restored_uniform.playfield_rect,
        Vec4::new(160.0, 24.0, 960.0, 672.0)
    );

    // Latched LivePlanes error forces neutral presentation immediately.
    clear_live_planes_on_error(app.world_mut(), "simulated error".to_owned());
    app.update();
    let neutral_mat = app
        .world()
        .resource::<Assets<DisplayPresentationMaterial>>()
        .get(&app.world().resource::<DisplayPresentationState>().material)
        .unwrap();
    assert_eq!(neutral_mat.uniform.modes.x, 0.0);
    assert_eq!(neutral_mat.uniform.modes.y, 0.0);
    assert_eq!(neutral_mat.uniform.modes.z, 1.0);

    std::fs::remove_dir_all(&scratch).unwrap();
}

#[derive(Resource)]
struct TriggerReject(bool);

fn inject_bad_adapter_once(world: &mut World) {
    if !world.resource::<TriggerReject>().0 {
        return;
    }
    world.resource_mut::<TriggerReject>().0 = false;
    crate::windowed::check_adapter_receipt(
        world,
        AdapterReceipt {
            name: "Discrete GPU".to_owned(),
            backend: AdapterBackend::Vulkan,
            device_type: AdapterDeviceType::DiscreteGpu,
            driver: "radv".to_owned(),
            driver_info: String::new(),
        },
    );
}

#[test]
fn adapter_rejection_forces_neutral_presentation_in_same_frame() {
    let pack = default_sandbox_pack();
    let scratch = unique_temp("adapter-neutral");
    let paths = IsolatedPaths::create(&pack, &scratch).unwrap();
    let cfg = BootConfig {
        pack_dir: pack,
        scratch_dir: scratch.clone(),
        start_at_title: false,
        enable_battles: false,
        mount_battle_stage: false,
        attach_save_store: false,
        seed_slot_0: None,
        display_path: DisplayPath::LivePlanes,
    };
    let resource = PsivSessionResource::load(&cfg, &paths).unwrap();
    let mut settings = preview_default_settings();
    settings.graphics.shader = ShaderPreset::CrtClassic;
    settings.graphics.pillarbox_style = PillarboxStyle::AlgoStarfield;

    let mut app = build_display_app(resource, DisplayPath::LivePlanes, |app, _, _| {
        app.add_plugins((TimePlugin, InputPlugin))
            .insert_resource(Time::<Fixed>::from_hz(60.0))
            .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::ZERO))
            .init_resource::<Assets<Image>>();
        app.world_mut().spawn((
            Window {
                resolution: WindowResolution::new(1280, 720),
                ..default()
            },
            PrimaryWindow,
        ));
        Ok(())
    })
    .unwrap();
    install_session_schedules(&mut app, DisplayPath::LivePlanes);
    install_window_policies(&mut app, SettingsState::neutral(settings.clone()), None);
    // Register presentation BEFORE present systems to prove WindowedPresentSet ordering
    // (not registration order) enforces Verify -> SyncPresentation -> Lifecycle.
    install_windowed_presentation(&mut app, &settings.graphics, false).unwrap();

    let outcome = Arc::new(Mutex::new(WindowedOutcome::default()));
    let runtime = WindowedRuntimeState::new(
        AdapterPolicy::SoftwareVulkan,
        None,
        None,
        Arc::clone(&outcome),
    );
    install_windowed_present_systems(&mut app, runtime);
    app.insert_resource(TriggerReject(false));
    app.add_systems(
        Update,
        inject_bad_adapter_once
            .after(crate::windowed::verify_windowed_adapter_system)
            .in_set(crate::windowed::WindowedPresentSet::Verify),
    );

    // Frame 1: adapter not rejected yet -> active shader/pillarbox preserved.
    app.update();
    let modes_frame1 = app
        .world()
        .resource::<Assets<DisplayPresentationMaterial>>()
        .get(&app.world().resource::<DisplayPresentationState>().material)
        .unwrap()
        .uniform
        .modes;
    assert_eq!(modes_frame1.x, 3.0);
    assert_eq!(modes_frame1.y, 1.0);
    assert_eq!(modes_frame1.z, 0.0);
    assert!(app.should_exit().is_none());

    // Frame 2: Verify rejects adapter; SyncPresentation must turn neutral on this SAME frame.
    app.world_mut().resource_mut::<TriggerReject>().0 = true;
    app.update();
    let modes_frame2 = app
        .world()
        .resource::<Assets<DisplayPresentationMaterial>>()
        .get(&app.world().resource::<DisplayPresentationState>().material)
        .unwrap()
        .uniform
        .modes;
    assert_eq!(modes_frame2.x, 0.0);
    assert_eq!(modes_frame2.y, 0.0);
    assert_eq!(modes_frame2.z, 1.0);
    assert!(app.should_exit().is_some_and(|exit| exit.is_error()));
    assert_eq!(
        outcome.lock().unwrap().exit_reason,
        Some(WindowedExitReason::Error)
    );

    std::fs::remove_dir_all(&scratch).unwrap();
}

#[test]
#[ignore = "requires software Vulkan (lavapipe) ICD on warm host"]
fn gpu_shader_presets_pillarbox_and_crisp_raw_parity_under_lavapipe() {
    let pack = default_sandbox_pack();
    let root = unique_temp("gpu-parity");
    std::fs::create_dir_all(&root).unwrap();

    // 1. 320x224 CrispRaw + Black parity against raw LivePlanesCamera capture.
    let raw_rgb = {
        let scratch = root.join("raw-320");
        let paths = IsolatedPaths::create(&pack, &scratch).unwrap();
        let cfg = BootConfig {
            pack_dir: pack.clone(),
            scratch_dir: scratch,
            start_at_title: false,
            enable_battles: false,
            mount_battle_stage: false,
            attach_save_store: false,
            seed_slot_0: None,
            display_path: DisplayPath::LivePlanes,
        };
        let mut resource = PsivSessionResource::load(&cfg, &paths).unwrap();
        resource.set_defer_upload_for_test(true);
        let mut app = build_display_app(resource, DisplayPath::LivePlanes, |app, w, h| {
            configure_headless_app(app, HeadlessConfig::software_vulkan(w, h))
                .map_err(|e| e.to_string())
        })
        .unwrap();
        let mut driver = OffscreenDriver::finish_app(&mut app).unwrap();
        prepare_live_planes_driver(&mut app, &mut driver).unwrap();
        for _ in 0..24 {
            app.world_mut()
                .resource_mut::<PsivSessionResource>()
                .step_with_pad(Pad::NEUTRAL);
        }
        sync_live_planes_in_world(app.world_mut()).unwrap();
        driver
            .rerender_and_read_rgb24(&mut app, live_plane_textures_ready, read_sim_clock)
            .unwrap()
    };

    let crisp_320_rgb = {
        let scratch = root.join("crisp-320");
        let paths = IsolatedPaths::create(&pack, &scratch).unwrap();
        let cfg = BootConfig {
            pack_dir: pack.clone(),
            scratch_dir: scratch,
            start_at_title: false,
            enable_battles: false,
            mount_battle_stage: false,
            attach_save_store: false,
            seed_slot_0: None,
            display_path: DisplayPath::LivePlanes,
        };
        let mut resource = PsivSessionResource::load(&cfg, &paths).unwrap();
        resource.set_defer_upload_for_test(true);
        let mut settings = preview_default_settings();
        settings.graphics.shader = ShaderPreset::CrispRaw;
        settings.graphics.pillarbox_style = PillarboxStyle::Black;
        let mut app = build_display_app(resource, DisplayPath::LivePlanes, |app, w, h| {
            configure_headless_app(app, HeadlessConfig::software_vulkan(w, h))
                .map_err(|e| e.to_string())
        })
        .unwrap();
        install_session_schedules(&mut app, DisplayPath::LivePlanes);
        install_window_policies(&mut app, SettingsState::neutral(settings.clone()), None);
        install_windowed_presentation(&mut app, &settings.graphics, false).unwrap();
        let mut driver = OffscreenDriver::finish_app(&mut app).unwrap();
        prepare_live_planes_driver(&mut app, &mut driver).unwrap();
        driver
            .prepare(&mut app, presentation_textures_ready, read_sim_clock)
            .unwrap();
        for _ in 0..24 {
            app.world_mut()
                .resource_mut::<PsivSessionResource>()
                .step_with_pad(Pad::NEUTRAL);
        }
        sync_live_planes_in_world(app.world_mut()).unwrap();
        driver
            .rerender_and_read_rgb24(&mut app, presentation_textures_ready, read_sim_clock)
            .unwrap()
    };

    assert_eq!(raw_rgb.len(), WIDTH * HEIGHT * 3);
    assert_eq!(
        crisp_320_rgb, raw_rgb,
        "320x224 CrispRaw+Black must match raw LivePlanes bit-for-bit"
    );

    // 2. 1280x720 4:3 Fit playfield (160..1120) testing all 5 shaders + 3 pillarbox styles + neutral.
    let scratch_720 = root.join("pres-720");
    let paths_720 = IsolatedPaths::create(&pack, &scratch_720).unwrap();
    let cfg_720 = BootConfig {
        pack_dir: pack,
        scratch_dir: scratch_720,
        start_at_title: false,
        enable_battles: false,
        mount_battle_stage: false,
        attach_save_store: false,
        seed_slot_0: None,
        display_path: DisplayPath::LivePlanes,
    };
    let out_w = NonZeroU32::new(1280).unwrap();
    let out_h = NonZeroU32::new(720).unwrap();
    let mut resource_720 = PsivSessionResource::load(&cfg_720, &paths_720).unwrap();
    resource_720.set_defer_upload_for_test(true);
    let mut settings_720 = preview_default_settings();
    settings_720.graphics.aspect_mode = AspectMode::Retail4x3;
    settings_720.graphics.scaling_mode = ScalingMode::Fit;
    settings_720.graphics.shader = ShaderPreset::CrispRaw;
    settings_720.graphics.pillarbox_style = PillarboxStyle::Black;

    let mut app_720 = build_display_app(resource_720, DisplayPath::LivePlanes, |app, _, _| {
        configure_headless_app(app, HeadlessConfig::software_vulkan(out_w, out_h))
            .map_err(|e| e.to_string())
    })
    .unwrap();
    install_session_schedules(&mut app_720, DisplayPath::LivePlanes);
    install_window_policies(
        &mut app_720,
        SettingsState::neutral(settings_720.clone()),
        None,
    );
    install_windowed_presentation(&mut app_720, &settings_720.graphics, false).unwrap();
    let mut driver_720 = OffscreenDriver::finish_app(&mut app_720).unwrap();
    prepare_live_planes_driver(&mut app_720, &mut driver_720).unwrap();
    driver_720
        .prepare(&mut app_720, presentation_textures_ready, read_sim_clock)
        .unwrap();
    for _ in 0..24 {
        app_720
            .world_mut()
            .resource_mut::<PsivSessionResource>()
            .step_with_pad(Pad::NEUTRAL);
    }
    sync_live_planes_in_world(app_720.world_mut()).unwrap();

    let mut render_mode =
        |shader: ShaderPreset, pillarbox: PillarboxStyle, curvature_pct: u8, neutral: bool| {
            let mut pres = app_720
                .world_mut()
                .resource_mut::<DisplayPresentationSettings>();
            pres.shader = shader;
            pres.pillarbox_style = pillarbox;
            pres.scanline_strength_pct = 45;
            pres.curvature_pct = curvature_pct;
            pres.vignette_pct = 25;
            pres.neutral = neutral;
            app_720.update();
            driver_720
                .rerender_and_read_rgb24(&mut app_720, presentation_textures_ready, read_sim_clock)
                .unwrap()
        };

    let px = |buf: &[u8], x: usize, y: usize| -> [u8; 3] {
        let i = (y * 1280 + x) * 3;
        [buf[i], buf[i + 1], buf[i + 2]]
    };
    fn playfield_slice(buf: &[u8], y: usize) -> &[u8] {
        let row_start = (y * 1280 + 160) * 3;
        let row_end = (y * 1280 + 1120) * 3;
        &buf[row_start..row_end]
    }

    let crisp_black = render_mode(ShaderPreset::CrispRaw, PillarboxStyle::Black, 20, false);
    assert_eq!(px(&crisp_black, 20, 360), [0, 0, 0]);
    assert_ne!(px(&crisp_black, 640, 360), [0, 0, 0]);

    let sharp_black = render_mode(
        ShaderPreset::SharpBilinear,
        PillarboxStyle::Black,
        20,
        false,
    );
    assert_eq!(px(&sharp_black, 20, 360), [0, 0, 0]);
    assert_ne!(px(&sharp_black, 640, 360), [0, 0, 0]);
    assert_ne!(
        sharp_black, crisp_black,
        "SharpBilinear must differ from CrispRaw on non-integer 3.214x vertical scale"
    );

    let subtle_black = render_mode(ShaderPreset::CrtSubtle, PillarboxStyle::Black, 20, false);
    let classic_black = render_mode(ShaderPreset::CrtClassic, PillarboxStyle::Black, 20, false);
    let composite_black = render_mode(
        ShaderPreset::CompositeDither,
        PillarboxStyle::Black,
        20,
        false,
    );

    assert_eq!(px(&subtle_black, 20, 360), [0, 0, 0]);
    assert_eq!(px(&classic_black, 20, 360), [0, 0, 0]);
    assert_eq!(px(&composite_black, 20, 360), [0, 0, 0]);
    assert_ne!(
        playfield_slice(&subtle_black, 360),
        playfield_slice(&crisp_black, 360)
    );
    assert_ne!(
        playfield_slice(&classic_black, 360),
        playfield_slice(&crisp_black, 360)
    );
    assert_ne!(
        playfield_slice(&composite_black, 360),
        playfield_slice(&crisp_black, 360)
    );
    assert_ne!(
        playfield_slice(&classic_black, 360),
        playfield_slice(&subtle_black, 360)
    );
    let classic_curved = render_mode(ShaderPreset::CrtClassic, PillarboxStyle::Black, 100, false);
    assert_eq!(
        px(&classic_curved, 160, 0),
        [0, 0, 0],
        "CrtClassic corner warps outside bounds at 100% curvature"
    );
    assert_ne!(
        px(&classic_curved, 640, 360),
        [0, 0, 0],
        "CrtClassic center remains visible at 100% curvature"
    );

    let starfield = render_mode(
        ShaderPreset::CrispRaw,
        PillarboxStyle::AlgoStarfield,
        20,
        false,
    );
    assert_ne!(px(&starfield, 20, 360), [0, 0, 0]);
    assert_ne!(px(&starfield, 159, 360), px(&starfield, 158, 360));
    for y in [0, 180, 360, 540, 719] {
        assert_eq!(
            playfield_slice(&starfield, y),
            playfield_slice(&crisp_black, y),
            "AlgoStarfield must leave playfield row {y} identical to CrispRaw+Black"
        );
    }

    let ambient = render_mode(
        ShaderPreset::CrispRaw,
        PillarboxStyle::AmbientGlow,
        20,
        false,
    );
    assert_ne!(px(&ambient, 155, 360), [0, 0, 0]);
    assert_ne!(px(&ambient, 155, 360), px(&ambient, 5, 360));
    for y in [0, 180, 360, 540, 719] {
        assert_eq!(
            playfield_slice(&ambient, y),
            playfield_slice(&crisp_black, y),
            "AmbientGlow must leave playfield row {y} identical to CrispRaw+Black"
        );
    }

    let neutral_override = render_mode(
        ShaderPreset::CrtClassic,
        PillarboxStyle::AlgoStarfield,
        20,
        true,
    );
    assert_eq!(
        neutral_override, crisp_black,
        "neutral override must bypass shader and pillarbox bit-identically"
    );

    std::fs::remove_dir_all(&root).unwrap();
}
