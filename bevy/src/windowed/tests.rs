use super::*;

use std::fs;
use std::time::Duration;

use bevy::input::InputPlugin;
use bevy::time::{TimePlugin, TimeUpdateStrategy};
use bevy::window::WindowResolution;
use kit_bevy_host::{AdapterBackend, AdapterDeviceType, DEFAULT_FIXED_HZ, KeyboardEdgeFeeder};
use psiv_frame::display::PresentationStyle;
use psiv_runtime::{Button, Pad, TitlePhase};
use serde_json::json;

use crate::controls::default_sandbox_pack;
use crate::keymap::primary_key;
use crate::live_planes::{LivePlanesCamera, live_plane_textures_are_clear, snapshot_live_planes};

fn unique_temp(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "psiv-bevy-windowed-{label}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock")
            .as_nanos()
    ))
}

pub(super) fn build_non_gpu_windowed_app_with_settings(
    scratch: &Path,
    start_at_title: bool,
    adapter_policy: AdapterPolicy,
    max_frames: Option<NonZeroU64>,
    max_steps: Option<NonZeroU64>,
    settings: PlayerSettings,
) -> (App, IsolatedPaths, Arc<Mutex<WindowedOutcome>>) {
    let pack = default_sandbox_pack();
    validate_sandbox_pack(&pack).expect("committed sandbox pack must validate");
    let paths = IsolatedPaths::create(&pack, scratch).expect("isolated scratch");
    let start = WindowStart::Sandbox {
        pack_dir: pack,
        field: !start_at_title,
    };
    let mut resource = start.load(&paths, None).expect("load sandbox session");
    assert_eq!(resource.session().title().is_some(), start_at_title);
    apply_window_settings_to_session(&mut resource, &settings);

    let (win_w, win_h) = window_pixel_size(settings.graphics.window_scale);
    let mut app = build_display_app(resource, DisplayPath::LivePlanes, |app, _, _| {
        app.add_plugins((TimePlugin, InputPlugin))
            .insert_resource(ClearColor(Color::BLACK))
            .insert_resource(Time::<Fixed>::from_hz(DEFAULT_FIXED_HZ))
            .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::ZERO))
            .init_resource::<Assets<Image>>();

        app.world_mut().spawn((
            Window {
                resolution: WindowResolution::new(win_w, win_h),
                ..default()
            },
            PrimaryWindow,
        ));
        Ok(())
    })
    .expect("install live planes display");
    install_session_schedules(&mut app, DisplayPath::LivePlanes);
    install_window_policies(&mut app, SettingsState::neutral(settings), max_steps);

    let outcome = Arc::new(Mutex::new(WindowedOutcome::default()));
    let runtime =
        WindowedRuntimeState::new(adapter_policy, max_frames, max_steps, Arc::clone(&outcome));
    install_windowed_present_systems(&mut app, runtime);

    (app, paths, outcome)
}

fn build_non_gpu_windowed_app(
    scratch: &Path,
    start_at_title: bool,
    adapter_policy: AdapterPolicy,
    max_frames: Option<NonZeroU64>,
    max_steps: Option<NonZeroU64>,
) -> (App, IsolatedPaths, Arc<Mutex<WindowedOutcome>>) {
    build_non_gpu_windowed_app_with_settings(
        scratch,
        start_at_title,
        adapter_policy,
        max_frames,
        max_steps,
        preview_default_settings(),
    )
}

#[test]
fn bounded_windowed_runs_disable_audio_plugin_and_skip_device_install() {
    let config =
        |max_frames: Option<u64>, max_steps: Option<u64>, scale: Option<u8>| WindowedConfig {
            start: WindowStart::Sandbox {
                pack_dir: default_sandbox_pack(),
                field: false,
            },
            scratch_dir: PathBuf::from("unused"),
            seed_slot_0: None,
            window_scale: scale,
            settings_file: None,
            mods: WindowMods::None,
            adapter: AdapterPolicy::Auto,
            max_frames: max_frames.and_then(NonZeroU64::new),
            max_steps: max_steps.and_then(NonZeroU64::new),
            initial_overlay: crate::shell::ShellInitialOverlay::None,
        };

    // Unbounded interactive runs enable both AudioPlugin and GilrsPlugin.
    let interactive = config(None, None, None);
    assert!(interactive.is_interactive());
    assert!(interactive.installs_audio());
    assert!(interactive.validate().is_ok());
    assert!(config(None, None, Some(1)).validate().is_ok());
    assert!(config(None, None, Some(8)).validate().is_ok());
    assert!(config(None, None, Some(0)).validate().is_err());
    assert!(config(None, None, Some(9)).validate().is_err());

    // Either finite bound disables AudioPlugin/GilrsPlugin and skips audio::install.
    for bounded in [
        config(Some(1), None, None),
        config(None, Some(1), None),
        config(Some(1), Some(1), None),
    ] {
        assert!(!bounded.is_interactive());
        assert!(!bounded.installs_audio());
    }
}

#[test]
fn validate_sandbox_pack_accepts_committed_sandbox_and_rejects_retail_like_manifests() {
    let committed = default_sandbox_pack();
    validate_sandbox_pack(&committed).expect("committed zero-ROM sandbox pack must pass");

    let root = unique_temp("pack-guard");
    fs::create_dir_all(&root).unwrap();

    // Missing manifest.json -> refused.
    let no_manifest = root.join("no-manifest");
    fs::create_dir_all(&no_manifest).unwrap();
    assert!(validate_sandbox_pack(&no_manifest).is_err());

    // Retail-like generator -> refused.
    let retail_gen = root.join("retail-gen");
    fs::create_dir_all(&retail_gen).unwrap();
    fs::write(
        retail_gen.join("manifest.json"),
        serde_json::to_vec(&json!({
            "generator": "psiv_pack.extract",
            "rom": { "size_bytes": 0, "sha256": ZERO_ROM_SHA256 }
        }))
        .unwrap(),
    )
    .unwrap();
    assert!(validate_sandbox_pack(&retail_gen).is_err());

    // Non-zero ROM size -> refused.
    let nonzero_rom = root.join("nonzero-rom");
    fs::create_dir_all(&nonzero_rom).unwrap();
    fs::write(
        nonzero_rom.join("manifest.json"),
        serde_json::to_vec(&json!({
            "generator": SANDBOX_GENERATOR,
            "rom": { "size_bytes": 3_145_728, "sha256": ZERO_ROM_SHA256 }
        }))
        .unwrap(),
    )
    .unwrap();
    assert!(validate_sandbox_pack(&nonzero_rom).is_err());

    // Non-zero ROM hash -> refused.
    let nonzero_sha = root.join("nonzero-sha");
    fs::create_dir_all(&nonzero_sha).unwrap();
    fs::write(
        nonzero_sha.join("manifest.json"),
        serde_json::to_vec(&json!({
            "generator": SANDBOX_GENERATOR,
            "rom": {
                "size_bytes": 0,
                "sha256": "1111111111111111111111111111111111111111111111111111111111111111"
            }
        }))
        .unwrap(),
    )
    .unwrap();
    assert!(validate_sandbox_pack(&nonzero_sha).is_err());

    // Empty path -> refused.
    assert!(validate_sandbox_pack(Path::new("")).is_err());

    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let link_pack = root.join("link-manifest-pack");
        fs::create_dir_all(&link_pack).unwrap();
        symlink(
            committed.join("manifest.json"),
            link_pack.join("manifest.json"),
        )
        .unwrap();
        assert!(validate_sandbox_pack(&link_pack).is_err());
    }

    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn runtime_start_accepts_the_extractor_header_and_rechecks_the_loaded_pack() {
    use psiv_pack::rom::{EXPECTED_SHA256, RETAIL_ROM_BYTES};

    let pack = default_sandbox_pack();
    let loaded = psiv_data::GameData::load(&pack).unwrap();
    let runtime = WindowStart::Runtime(pack.clone());
    let sandbox = WindowStart::Sandbox {
        pack_dir: pack,
        field: false,
    };
    assert!(runtime.at_title() && sandbox.at_title());
    let original = PackHeader::from(loaded.manifest());
    sandbox.validate_header(&original).unwrap();
    assert!(runtime.validate_header(&original).is_err());

    // Check declaration policy without any extracted files or a real window.
    let mut declared = loaded.manifest().clone();
    declared.generator = Some(psiv_pack::RETAIL_GENERATOR.to_owned());
    declared.rom = serde_json::from_value(json!({
        "size_bytes": RETAIL_ROM_BYTES,
        "sha256": EXPECTED_SHA256,
    }))
    .unwrap();
    let extracted = PackHeader::from(&declared);
    runtime.validate_header(&extracted).unwrap();

    // Simulate mounting a different pack after the first header check.
    let scratch = unique_temp("post-load");
    let paths = IsolatedPaths::create(sandbox.pack_dir(), &scratch).unwrap();
    let Err(reason) = runtime.load(&paths, None) else {
        panic!("window accepted a sandbox after runtime pack preflight");
    };
    assert!(reason.contains("generator"), "{reason}");
    paths.verify_all_untouched().unwrap();
    fs::remove_dir_all(scratch).unwrap();

    assert!(sandbox.validate_header(&extracted).is_err());
    declared.format_version += 1;
    assert!(
        runtime
            .validate_header(&PackHeader::from(&declared))
            .is_err()
    );
}

#[test]
fn window_pixel_size_and_integer_viewport_match_kit_viewport_contract() {
    assert_eq!(window_pixel_size(0), (320, 224));
    assert_eq!(window_pixel_size(1), (320, 224));
    assert_eq!(window_pixel_size(3), (960, 672));
    assert_eq!(window_pixel_size(4), (1280, 896));
    assert_eq!(window_pixel_size(8), (2560, 1792));
    assert_eq!(window_pixel_size(99), (2560, 1792));

    // Exact integer multiples fill the window with zero bars.
    let exact_3x = compute_integer_viewport(UVec2::new(960, 672)).unwrap();
    assert_eq!(exact_3x.physical_position, UVec2::new(0, 0));
    assert_eq!(exact_3x.physical_size, UVec2::new(960, 672));

    // Non-multiple window sizes center the largest integer multiple.
    let w1280x800 = compute_integer_viewport(UVec2::new(1280, 800)).unwrap();
    assert_eq!(w1280x800.physical_size, UVec2::new(960, 672));
    assert_eq!(w1280x800.physical_position, UVec2::new(160, 64));

    let w1920x1080 = compute_integer_viewport(UVec2::new(1920, 1080)).unwrap();
    assert_eq!(w1920x1080.physical_size, UVec2::new(1280, 896));
    assert_eq!(w1920x1080.physical_position, UVec2::new(320, 92));

    let w639x448 = compute_integer_viewport(UVec2::new(639, 448)).unwrap();
    assert_eq!(w639x448.physical_size, UVec2::new(320, 224));
    assert_eq!(w639x448.physical_position, UVec2::new(159, 112));

    // Sub-native window clamps safely inside physical bounds without exceeding wgpu limits.
    let tiny = compute_integer_viewport(UVec2::new(160, 112)).unwrap();
    assert_eq!(tiny.physical_size, UVec2::new(160, 112));
    assert_eq!(tiny.physical_position, UVec2::new(0, 0));

    let narrow = compute_integer_viewport(UVec2::new(200, 100)).unwrap();
    assert!(narrow.physical_position.x + narrow.physical_size.x <= 200);
    assert!(narrow.physical_position.y + narrow.physical_size.y <= 100);
    assert!(narrow.physical_size.x >= 1 && narrow.physical_size.y >= 1);

    // Zero extent (minimized window) -> None.
    assert!(compute_integer_viewport(UVec2::new(0, 0)).is_none());
    assert!(compute_integer_viewport(UVec2::new(960, 0)).is_none());
    assert!(compute_integer_viewport(UVec2::new(0, 672)).is_none());
}

#[test]
fn fixed_60hz_step_is_independent_of_render_rate_and_presents_last_good_observed_step() {
    let scratch = unique_temp("fixed-60hz");
    let (mut app, paths, _outcome) =
        build_non_gpu_windowed_app(&scratch, true, AdapterPolicy::Auto, None, None);

    // Frame 0: establishes Time<Real> origin (0 fixed ticks), syncs initial observed Title tick 0,
    // and sets the default 3x centered integer viewport.
    app.update();
    assert_eq!(
        app.world().resource::<PsivSessionResource>().clock().steps,
        0
    );
    let boot_snap = snapshot_live_planes(app.world());
    assert!(boot_snap.stage_visible);
    assert_eq!(boot_snap.counters.sync_passes, 1);
    let boot_uploads = boot_snap.counters.total_uploads();
    assert!(boot_uploads >= 1);
    {
        let world = app.world_mut();
        let mut q = world.query_filtered::<&Camera, With<LivePlanesCamera>>();
        let cam = q.single(world).unwrap();
        let vp = cam.viewport.as_ref().expect("initial integer viewport");
        assert_eq!(vp.physical_position, UVec2::new(0, 0));
        assert_eq!(vp.physical_size, UVec2::new(960, 672));
    }

    // Fast render frames (4 ms each -> 12 ms total < 16.67 ms): 0 fixed steps,
    // last good observed step stays presented with zero redundant uploads.
    app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(4)));
    for _ in 0..3 {
        app.update();
    }
    assert_eq!(
        app.world().resource::<PsivSessionResource>().clock().steps,
        0
    );
    let after_fast_render = snapshot_live_planes(app.world());
    assert_eq!(after_fast_render.counters.sync_passes, 1);
    assert_eq!(after_fast_render.counters.total_uploads(), boot_uploads);

    // Slow render frame (50 ms + 12 ms accumulated = 62 ms -> 3 fixed 60 Hz ticks, 1 sync pass).
    app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
        50,
    )));
    app.update();
    assert_eq!(
        app.world().resource::<PsivSessionResource>().clock().steps,
        3
    );
    let after_catchup = snapshot_live_planes(app.world());
    assert_eq!(after_catchup.counters.sync_passes, 2);

    // Resizing window to 1280x800 updates viewport to 3x (960x672) centered at (160, 64)
    // without advancing simulation clocks.
    {
        let world = app.world_mut();
        let mut q = world.query_filtered::<&mut Window, With<PrimaryWindow>>();
        q.single_mut(world)
            .unwrap()
            .resolution
            .set_physical_resolution(1280, 800);
    }
    app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::ZERO));
    app.update();
    assert_eq!(
        app.world().resource::<PsivSessionResource>().clock().steps,
        3
    );
    {
        let world = app.world_mut();
        let mut q = world.query_filtered::<&Camera, With<LivePlanesCamera>>();
        let vp = q.single(world).unwrap().viewport.as_ref().unwrap();
        assert_eq!(vp.physical_size, UVec2::new(960, 672));
        assert_eq!(vp.physical_position, UVec2::new(160, 64));
    }

    // Real keyboard input via shared keymap/step_session_system advances Title Sega -> Reveal.
    let mut feeder = KeyboardEdgeFeeder::new();
    feeder
        .step(&mut app, &[primary_key(Button::Speak)])
        .expect("deliver Speak key");
    assert_eq!(
        app.world()
            .resource::<PsivSessionResource>()
            .session()
            .title()
            .map(|t| t.phase),
        Some(TitlePhase::Reveal)
    );
    assert!(app.should_exit().is_none());

    paths.verify_all_untouched().unwrap();
    fs::remove_dir_all(&scratch).unwrap();
}

#[test]
fn error_in_session_or_adapter_clears_all_live_planes_and_exits_with_error() {
    // 1. Stale unobserved session step fails closed, clears all planes, and writes AppExit::error().
    let scratch_a = unique_temp("err-stale");
    let (mut app_a, paths_a, outcome_a) =
        build_non_gpu_windowed_app(&scratch_a, true, AdapterPolicy::Auto, None, None);
    app_a.update();
    assert!(!live_plane_textures_are_clear(app_a.world()));
    assert!(app_a.should_exit().is_none());

    app_a
        .world_mut()
        .resource_mut::<PsivSessionResource>()
        .unobserved_session_step_for_test(Pad::NEUTRAL);
    app_a.update();

    assert!(live_plane_textures_are_clear(app_a.world()));
    assert!(app_a.should_exit().is_some_and(|exit| exit.is_error()));
    {
        let out = outcome_a.lock().unwrap();
        assert_eq!(out.exit_reason, Some(WindowedExitReason::Error));
        assert!(out.fatal_error.is_some());
    }
    paths_a.verify_all_untouched().unwrap();
    fs::remove_dir_all(&scratch_a).unwrap();

    // 2. Rejected GPU adapter policy clears all live planes and writes AppExit::error().
    let scratch_b = unique_temp("err-adapter");
    let (mut app_b, paths_b, outcome_b) =
        build_non_gpu_windowed_app(&scratch_b, true, AdapterPolicy::SoftwareVulkan, None, None);
    app_b.update();
    assert!(!live_plane_textures_are_clear(app_b.world()));

    check_adapter_receipt(
        app_b.world_mut(),
        AdapterReceipt {
            name: "Discrete GPU".to_owned(),
            backend: AdapterBackend::Vulkan,
            device_type: AdapterDeviceType::DiscreteGpu,
            driver: "radv".to_owned(),
            driver_info: String::new(),
        },
    );
    app_b.update();

    assert!(live_plane_textures_are_clear(app_b.world()));
    assert!(app_b.should_exit().is_some_and(|exit| exit.is_error()));
    {
        let out = outcome_b.lock().unwrap();
        assert_eq!(out.exit_reason, Some(WindowedExitReason::Error));
        assert!(
            out.fatal_error
                .as_deref()
                .is_some_and(|msg| msg.contains("SoftwareVulkan"))
        );
    }
    paths_b.verify_all_untouched().unwrap();
    fs::remove_dir_all(&scratch_b).unwrap();
}

#[test]
fn explicit_clean_exit_via_quit_shortcut_max_frames_and_max_steps() {
    // 1. Bare Escape does NOT quit (reserved for Button::Cancel); Ctrl+Q exits cleanly.
    let scratch_q = unique_temp("exit-shortcut");
    let (mut app_q, paths_q, outcome_q) =
        build_non_gpu_windowed_app(&scratch_q, true, AdapterPolicy::Auto, None, None);
    let mut feeder = KeyboardEdgeFeeder::new();
    feeder.step(&mut app_q, &[KeyCode::Escape]).unwrap();
    assert!(app_q.should_exit().is_none());
    feeder.step(&mut app_q, &[]).unwrap();
    feeder
        .step(&mut app_q, &[KeyCode::ControlLeft, KeyCode::KeyQ])
        .unwrap();
    assert_eq!(app_q.should_exit(), Some(AppExit::Success));
    assert_eq!(
        outcome_q.lock().unwrap().exit_reason,
        Some(WindowedExitReason::QuitShortcut)
    );
    paths_q.verify_all_untouched().unwrap();
    fs::remove_dir_all(&scratch_q).unwrap();

    // 2. Finite --max-frames bound exits cleanly after exact frame count.
    let scratch_f = unique_temp("exit-frames");
    let (mut app_f, paths_f, outcome_f) = build_non_gpu_windowed_app(
        &scratch_f,
        true,
        AdapterPolicy::Auto,
        NonZeroU64::new(3),
        None,
    );
    app_f.update();
    assert!(app_f.should_exit().is_none());
    app_f.update();
    assert!(app_f.should_exit().is_none());
    app_f.update();
    assert_eq!(app_f.should_exit(), Some(AppExit::Success));
    {
        let out = outcome_f.lock().unwrap();
        assert_eq!(out.exit_reason, Some(WindowedExitReason::MaxFramesReached));
        assert_eq!(out.presented_frames, 3);
    }
    paths_f.verify_all_untouched().unwrap();
    fs::remove_dir_all(&scratch_f).unwrap();

    // 3. Finite --max-steps bound exits cleanly once 60 Hz sim steps reach the limit.
    let scratch_s = unique_temp("exit-steps");
    let (mut app_s, paths_s, outcome_s) = build_non_gpu_windowed_app(
        &scratch_s,
        true,
        AdapterPolicy::Auto,
        None,
        NonZeroU64::new(4),
    );
    app_s.update(); // frame 0 -> 0 steps
    assert!(app_s.should_exit().is_none());
    app_s.insert_resource(TimeUpdateStrategy::FixedTimesteps(2));
    app_s.update(); // 2 steps
    assert!(app_s.should_exit().is_none());
    app_s.update(); // 4 steps -> clean exit
    assert_eq!(app_s.should_exit(), Some(AppExit::Success));
    {
        let out = outcome_s.lock().unwrap();
        assert_eq!(out.exit_reason, Some(WindowedExitReason::MaxStepsReached));
        assert_eq!(out.sim_steps, 4);
    }
    paths_s.verify_all_untouched().unwrap();
    fs::remove_dir_all(&scratch_s).unwrap();
}

#[test]
fn explicit_player_settings_wire_flash_style_rng_text_speed_audio_and_viewport() {
    use psiv_data::AudioSourceMode;
    use psiv_data::settings::{BattleRngMode, TextSpeed};

    let mut custom = PlayerSettings::default();
    custom.graphics.aspect_mode = AspectMode::Retail4x3;
    custom.graphics.scaling_mode = ScalingMode::Fit;
    custom.graphics.window_scale = 3;
    custom.graphics.reduce_flashes = true;
    custom.audio.source_mode = AudioSourceMode::ChipOnly;
    custom.audio.master_pct = 70;
    custom.audio.muted = true;
    custom.audio.mono = true;
    custom.gameplay.battle_rng_mode = BattleRngMode::Seeded;
    custom.gameplay.battle_rng_seed = 0x1357_2468;
    custom.gameplay.text_speed = TextSpeed::Instant;

    let scratch = unique_temp("custom-settings");
    let (mut app, paths, _) = build_non_gpu_windowed_app_with_settings(
        &scratch,
        false,
        AdapterPolicy::Auto,
        None,
        None,
        custom.clone(),
    );
    app.update();
    {
        let world = app.world();
        let res = world.resource::<PsivSessionResource>();
        assert_eq!(res.render_options().style, PresentationStyle::ReduceFlashes);
        assert_eq!(
            res.session().battle_rng_mode(),
            psiv_core::BattleRngMode::Seeded(0x1357_2468)
        );
        assert_eq!(res.session().text_speed(), TextSpeed::Instant);

        let mut cams = app
            .world_mut()
            .query_filtered::<&Camera, With<LivePlanesCamera>>();
        let vp = cams.single(app.world()).unwrap().viewport.as_ref().unwrap();
        assert_eq!(vp.physical_position, UVec2::new(32, 0));
        assert_eq!(vp.physical_size, UVec2::new(896, 672));
    }

    // Without AudioPlugin's PostUpdate output device, run Update directly as in audio::tests.
    app.add_plugins(AssetPlugin::default());
    crate::audio::install(&mut app, custom.audio.clone()).expect("install audio with settings");
    app.world_mut().run_schedule(Update);
    assert_eq!(crate::audio::installed_settings(&app), Some(&custom.audio));

    paths.verify_all_untouched().unwrap();
    fs::remove_dir_all(&scratch).unwrap();
}

#[test]
fn gamepad_and_genesis_abc_input_advance_title_and_move_with_deadzone() {
    use bevy::input::gamepad::{
        GamepadConnection, GamepadConnectionEvent, RawGamepadAxisChangedEvent,
        RawGamepadButtonChangedEvent, RawGamepadEvent,
    };
    use psiv_data::settings::ControlLayoutPreset;

    let mut genesis = preview_default_settings();
    genesis
        .input
        .apply_layout_preset(ControlLayoutPreset::GenesisAbc);
    genesis.input.deadzone_pct = 30;

    let connect_pad = |app: &mut App| -> Entity {
        let pad_entity = app.world_mut().spawn_empty().id();
        app.world_mut()
            .resource_mut::<Messages<GamepadConnectionEvent>>()
            .write(GamepadConnectionEvent::new(
                pad_entity,
                GamepadConnection::Connected {
                    name: "Test Gamepad".to_owned(),
                    vendor_id: None,
                    product_id: None,
                },
            ));
        app.update();
        pad_entity
    };

    // 1. At Title with GenesisAbc: South (JoyButton 0) is Cancel, East (JoyButton 1) is Speak.
    let scratch_title = unique_temp("gamepad-title");
    let (mut app_title, paths_title, _) = build_non_gpu_windowed_app_with_settings(
        &scratch_title,
        true,
        AdapterPolicy::Auto,
        None,
        None,
        genesis.clone(),
    );
    let pad_title = connect_pad(&mut app_title);
    app_title
        .world_mut()
        .resource_mut::<Messages<RawGamepadEvent>>()
        .write(RawGamepadEvent::Button(RawGamepadButtonChangedEvent::new(
            pad_title,
            GamepadButton::South,
            1.0,
        )));
    app_title.insert_resource(TimeUpdateStrategy::FixedTimesteps(1));
    app_title.update();
    assert_eq!(
        app_title
            .world()
            .resource::<PsivSessionResource>()
            .session()
            .title()
            .map(|t| t.phase),
        Some(TitlePhase::Sega)
    );

    app_title
        .world_mut()
        .resource_mut::<Messages<RawGamepadEvent>>()
        .write_batch([
            RawGamepadEvent::Button(RawGamepadButtonChangedEvent::new(
                pad_title,
                GamepadButton::South,
                0.0,
            )),
            RawGamepadEvent::Button(RawGamepadButtonChangedEvent::new(
                pad_title,
                GamepadButton::East,
                1.0,
            )),
        ]);
    app_title.update();
    assert_eq!(
        app_title
            .world()
            .resource::<PsivSessionResource>()
            .session()
            .title()
            .map(|t| t.phase),
        Some(TitlePhase::Reveal)
    );
    paths_title.verify_all_untouched().unwrap();
    fs::remove_dir_all(&scratch_title).unwrap();

    // 2. On Field: stick below 30% deadzone leaves party stationary; above deadzone walks Up.
    let scratch_field = unique_temp("gamepad-field");
    let (mut app_field, paths_field, _) = build_non_gpu_windowed_app_with_settings(
        &scratch_field,
        false,
        AdapterPolicy::Auto,
        None,
        None,
        genesis,
    );
    let pad_field = connect_pad(&mut app_field);
    app_field.insert_resource(TimeUpdateStrategy::FixedTimesteps(24));
    app_field.update();
    let start_cell = app_field
        .world()
        .resource::<PsivSessionResource>()
        .session()
        .runtime()
        .state()
        .cell();

    app_field
        .world_mut()
        .resource_mut::<Messages<RawGamepadEvent>>()
        .write(RawGamepadEvent::Axis(RawGamepadAxisChangedEvent::new(
            pad_field,
            GamepadAxis::LeftStickY,
            0.25,
        )));
    app_field.insert_resource(TimeUpdateStrategy::FixedTimesteps(16));
    app_field.update();
    assert_eq!(
        app_field
            .world()
            .resource::<PsivSessionResource>()
            .session()
            .runtime()
            .state()
            .cell(),
        start_cell
    );

    app_field
        .world_mut()
        .resource_mut::<Messages<RawGamepadEvent>>()
        .write(RawGamepadEvent::Axis(RawGamepadAxisChangedEvent::new(
            pad_field,
            GamepadAxis::LeftStickY,
            0.80,
        )));
    app_field.update();
    let moved_cell = app_field
        .world()
        .resource::<PsivSessionResource>()
        .session()
        .runtime()
        .state()
        .cell();
    assert!(
        moved_cell.y < start_cell.y,
        "expected Up walk from {start_cell:?}, got {moved_cell:?}"
    );
    paths_field.verify_all_untouched().unwrap();
    fs::remove_dir_all(&scratch_field).unwrap();
}

#[test]
fn turbo_and_unfocus_pause_control_simulation_steps() {
    use bevy::input::gamepad::{
        GamepadConnection, GamepadConnectionEvent, RawGamepadButtonChangedEvent, RawGamepadEvent,
    };

    // 1. Field turbo, pause_on_unfocus, and exact max_steps cap.
    let mut cfg = preview_default_settings();
    cfg.gameplay.turbo_multiplier = 3;
    cfg.gameplay.always_turbo = false;
    cfg.gameplay.pause_on_unfocus = true;

    let scratch = unique_temp("turbo-unfocus");
    let (mut app, paths, outcome) = build_non_gpu_windowed_app_with_settings(
        &scratch,
        false,
        AdapterPolicy::Auto,
        None,
        NonZeroU64::new(5),
        cfg,
    );
    let pad_entity = app.world_mut().spawn_empty().id();
    app.world_mut()
        .resource_mut::<Messages<GamepadConnectionEvent>>()
        .write(GamepadConnectionEvent::new(
            pad_entity,
            GamepadConnection::Connected {
                name: "Test Gamepad".to_owned(),
                vendor_id: None,
                product_id: None,
            },
        ));
    app.update(); // frame 0 -> 0 steps
    app.insert_resource(TimeUpdateStrategy::FixedTimesteps(1));
    app.update();
    assert_eq!(
        app.world().resource::<PsivSessionResource>().clock().steps,
        1
    );

    // Unfocused window pauses simulation steps completely.
    {
        let world = app.world_mut();
        let mut q = world.query_filtered::<&mut Window, With<PrimaryWindow>>();
        q.single_mut(world).unwrap().focused = false;
    }
    app.update();
    assert_eq!(
        app.world().resource::<PsivSessionResource>().clock().steps,
        1
    );

    // Refocusing + holding RightTrigger (psiv_turbo RB) steps 3x (`1 -> 4`), then caps cleanly at 5.
    {
        let world = app.world_mut();
        let mut q = world.query_filtered::<&mut Window, With<PrimaryWindow>>();
        q.single_mut(world).unwrap().focused = true;
    }
    app.world_mut()
        .resource_mut::<Messages<RawGamepadEvent>>()
        .write(RawGamepadEvent::Button(RawGamepadButtonChangedEvent::new(
            pad_entity,
            GamepadButton::RightTrigger,
            1.0,
        )));
    app.update();
    assert_eq!(
        app.world().resource::<PsivSessionResource>().clock().steps,
        4
    );
    assert!(app.should_exit().is_none());

    app.update();
    assert_eq!(
        app.world().resource::<PsivSessionResource>().clock().steps,
        5
    );
    assert_eq!(app.should_exit(), Some(AppExit::Success));
    {
        let out = outcome.lock().unwrap();
        assert_eq!(out.exit_reason, Some(WindowedExitReason::MaxStepsReached));
        assert_eq!(out.sim_steps, 5);
    }
    paths.verify_all_untouched().unwrap();
    fs::remove_dir_all(&scratch).unwrap();

    // 2. Title stays 1x even with always_turbo = true.
    let mut title_cfg = preview_default_settings();
    title_cfg.gameplay.always_turbo = true;
    title_cfg.gameplay.turbo_multiplier = 4;
    let scratch_title = unique_temp("turbo-title");
    let (mut app_title, paths_title, _) = build_non_gpu_windowed_app_with_settings(
        &scratch_title,
        true,
        AdapterPolicy::Auto,
        None,
        None,
        title_cfg,
    );
    app_title.update(); // frame 0 -> 0 steps
    app_title.insert_resource(TimeUpdateStrategy::FixedTimesteps(1));
    app_title.update();
    assert_eq!(
        app_title
            .world()
            .resource::<PsivSessionResource>()
            .clock()
            .steps,
        1
    );
    paths_title.verify_all_untouched().unwrap();
    fs::remove_dir_all(&scratch_title).unwrap();
}

#[test]
fn live_settings_edits_propagate_across_subsystems_and_persist_to_fresh_store() {
    use bevy::window::PresentMode;
    use psiv_data::settings::{BattleRngMode, ControlLayoutPreset, ControllerGlyphs, TextSpeed};

    let root = unique_temp("live-settings-sync");
    fs::create_dir_all(&root).unwrap();
    let settings_path = root.join("settings.json");
    let initial = preview_default_settings();
    let mut seed_store = settings::SettingsState::open_for_window(
        Some(&settings_path),
        &psiv_data::mods::MigrationScan::default(),
        settings::SettingsModPolicy::RefuseEnabled,
    )
    .unwrap();
    seed_store.replace_game(initial.clone()).unwrap();
    let seeded_bytes = fs::read(&settings_path).unwrap();

    let live_store = settings::SettingsState::open_for_window(
        Some(&settings_path),
        &psiv_data::mods::MigrationScan::default(),
        settings::SettingsModPolicy::RefuseEnabled,
    )
    .unwrap();
    let scratch = root.join("scratch");
    let (mut app, paths, _) = build_non_gpu_windowed_app_with_settings(
        &scratch,
        false,
        AdapterPolicy::Auto,
        None,
        None,
        initial.clone(),
    );
    crate::shell::install_shell(
        &mut app,
        initial.clone(),
        crate::shell::ShellInitialOverlay::None,
        None,
    );
    app.insert_resource(live_store);

    app.update();
    assert_eq!(fs::read(&settings_path).unwrap(), seeded_bytes);

    let mut updated = initial.clone();
    updated.graphics.aspect_mode = AspectMode::Retail4x3;
    updated.graphics.scaling_mode = ScalingMode::Fit;
    updated.graphics.window_scale = 2;
    updated.graphics.frame_pacing = psiv_data::FramePacing::Uncapped;
    updated.graphics.reduce_flashes = true;
    updated.graphics.ui_scale_pct = 125;
    updated.gameplay.battle_rng_mode = BattleRngMode::Seeded;
    updated.gameplay.battle_rng_seed = 0x2468_1357;
    updated.gameplay.text_speed = TextSpeed::Instant;
    updated.gameplay.turbo_multiplier = 4;
    updated.gameplay.always_turbo = true;
    updated.input.controller_glyphs = ControllerGlyphs::Nintendo;
    updated
        .input
        .apply_layout_preset(ControlLayoutPreset::GenesisAbc);

    app.world_mut()
        .resource_mut::<SettingsState>()
        .replace_game(updated.clone())
        .expect("save updated settings");
    app.update();

    let res = app.world().resource::<PsivSessionResource>();
    assert_eq!(res.render_options().style, PresentationStyle::ReduceFlashes);
    assert_eq!(
        res.session().battle_rng_mode(),
        psiv_core::BattleRngMode::Seeded(0x2468_1357)
    );
    assert_eq!(res.session().text_speed(), TextSpeed::Instant);

    let vp_policy = *app.world().resource::<WindowViewportPolicy>();
    assert_eq!(vp_policy.aspect, AspectMode::Retail4x3);
    assert_eq!(vp_policy.scaling, ScalingMode::Fit);

    let mut win_q = app
        .world_mut()
        .query_filtered::<&Window, With<PrimaryWindow>>();
    let win = win_q.single(app.world()).unwrap();
    assert_eq!(win.present_mode, PresentMode::AutoNoVsync);
    assert_eq!(win.resolution.physical_size(), UVec2::new(640, 448));

    let mut cam_q = app
        .world_mut()
        .query_filtered::<&Camera, With<LivePlanesCamera>>();
    let vp = cam_q
        .single(app.world())
        .unwrap()
        .viewport
        .as_ref()
        .unwrap();
    let expected_vp = compute_window_viewport(
        UVec2::new(640, 448),
        AspectMode::Retail4x3,
        ScalingMode::Fit,
    )
    .expect("viewport");
    assert_eq!(vp.physical_position, expected_vp.physical_position);
    assert_eq!(vp.physical_size, expected_vp.physical_size);

    let step_ctrl = *app.world().resource::<WindowStepControl>();
    assert_eq!(step_ctrl.turbo_multiplier, 4);
    assert!(step_ctrl.always_turbo);
    let mut keys = ButtonInput::<KeyCode>::default();
    keys.press(KeyCode::KeyC);
    assert!(
        app.world()
            .resource::<InputBindings>()
            .read_pad(&keys, None::<&Gamepad>)
            .held(Button::Speak)
    );
    // Install audio output and mutate audio settings through SettingsState; run Update
    // directly so play_queued_audio_system does not require an OS audio device.
    app.add_plugins(AssetPlugin::default());
    crate::audio::install(&mut app, initial.audio).expect("install audio");
    updated.audio.muted = true;
    updated.audio.master_pct = 45;
    app.world_mut()
        .resource_mut::<SettingsState>()
        .replace_game(updated.clone())
        .expect("save updated audio settings");
    app.world_mut().run_schedule(Update);
    assert_eq!(crate::audio::installed_settings(&app), Some(&updated.audio));

    let shell = app.world().resource::<crate::shell::ShellState>();
    assert_eq!(shell.settings(), &updated);
    assert!(!shell.blocks_gameplay());

    let reopened = settings::SettingsState::open_for_window(
        Some(&settings_path),
        &psiv_data::mods::MigrationScan::default(),
        settings::SettingsModPolicy::RefuseEnabled,
    )
    .unwrap();
    assert_eq!(*reopened.settings(), updated);

    paths.verify_all_untouched().unwrap();
    fs::remove_dir_all(&root).unwrap();
}
