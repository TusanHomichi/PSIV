use super::*;

use std::fs;
use std::time::Duration;

use bevy::input::InputPlugin;
use bevy::time::{TimePlugin, TimeUpdateStrategy};
use kit_bevy_host::{AdapterBackend, AdapterDeviceType, KeyboardEdgeFeeder};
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

fn build_non_gpu_windowed_app(
    scratch: &Path,
    start_at_title: bool,
    adapter_policy: AdapterPolicy,
    max_frames: Option<NonZeroU64>,
    max_steps: Option<NonZeroU64>,
) -> (App, IsolatedPaths, Arc<Mutex<WindowedOutcome>>) {
    let pack = default_sandbox_pack();
    validate_sandbox_pack(&pack).expect("committed sandbox pack must validate");
    let paths = IsolatedPaths::create(&pack, scratch).expect("isolated scratch");
    let start = WindowStart::Sandbox {
        pack_dir: pack,
        field: !start_at_title,
    };
    let resource = start.load(&paths, None).expect("load sandbox session");
    assert_eq!(resource.session().title().is_some(), start_at_title);

    let mut app = build_display_app(resource, DisplayPath::LivePlanes, |app, _, _| {
        app.add_plugins((TimePlugin, InputPlugin))
            .insert_resource(ClearColor(Color::BLACK))
            .insert_resource(Time::<Fixed>::from_hz(DEFAULT_FIXED_HZ))
            .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::ZERO))
            .init_resource::<Assets<Image>>();

        let (win_w, win_h) = window_pixel_size(DEFAULT_WINDOW_SCALE);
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

    let outcome = Arc::new(Mutex::new(WindowedOutcome::default()));
    let runtime =
        WindowedRuntimeState::new(adapter_policy, max_frames, max_steps, Arc::clone(&outcome));
    install_windowed_present_systems(&mut app, runtime);

    (app, paths, outcome)
}

#[test]
fn bounded_windowed_runs_disable_audio_plugin_and_skip_device_install() {
    let config = |max_frames: Option<u64>, max_steps: Option<u64>| WindowedConfig {
        start: WindowStart::Sandbox {
            pack_dir: default_sandbox_pack(),
            field: false,
        },
        scratch_dir: PathBuf::from("unused"),
        seed_slot_0: None,
        window_scale: DEFAULT_WINDOW_SCALE,
        adapter: AdapterPolicy::Auto,
        max_frames: max_frames.and_then(NonZeroU64::new),
        max_steps: max_steps.and_then(NonZeroU64::new),
    };

    // Unbounded interactive runs install the audio plugin and open the device.
    assert!(config(None, None).installs_audio());
    // Either finite bound disables AudioPlugin and skips audio::install.
    for bounded in [
        config(Some(1), None),
        config(None, Some(1)),
        config(Some(1), Some(1)),
    ] {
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
