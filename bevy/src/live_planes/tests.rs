use super::*;
use std::fs;
use std::path::Path;

use bevy::camera::RenderTarget;
use bevy::image::{ImageFilterMode, ImageSampler};
use bevy::input::InputPlugin;
use bevy::render::render_resource::TextureFormat;
use bevy::time::{TimePlugin, TimeUpdateStrategy};
use kit_bevy_host::{AdapterPolicy, KeyboardEdgeFeeder, OffscreenDriver};
use psiv_core::{PresentationOp, SceneOp};
use psiv_data::GameData;
use psiv_frame::battle::stage::BattleEntered;
use psiv_frame::software::Unsupported;
use psiv_runtime::{
    Button, CampPage, Frame as RuntimeFrame, FrameMode, Pad, RuntimeEvent, Session, TitlePhase,
    TitleWindow,
};
use serde_json::json;

use crate::bevy_host::{collect_telemetry, verify_rgb24_exact};
use crate::isolation::IsolatedPaths;
use crate::keymap;
use crate::session_host::{
    BootConfig, DisplayPath, FULL_RECT, PsivSessionResource, display_app, read_sim_clock,
    step_session_system,
};

fn unique_scratch(label: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!(
        "psiv-bevy-live-planes-{label}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock")
            .as_nanos()
    ))
}

fn build_non_gpu_live_app(config: &BootConfig, paths: &IsolatedPaths) -> App {
    let resource = PsivSessionResource::load(config, paths).unwrap();
    let live = LivePlanesResource::load(
        resource.session().runtime().dialogue_pack(),
        resource.pack(),
    )
    .unwrap();
    let mut app = App::new();
    app.add_plugins((TimePlugin, InputPlugin))
        .insert_resource(Time::<Fixed>::from_hz(60.0))
        .insert_resource(TimeUpdateStrategy::FixedTimesteps(0))
        .init_resource::<Assets<Image>>();
    install_live_planes_display(
        &mut app,
        NonZeroU32::new(WIDTH as u32).unwrap(),
        NonZeroU32::new(HEIGHT as u32).unwrap(),
    )
    .unwrap();
    app.insert_resource(live);
    app.insert_resource(resource);
    app.add_systems(FixedUpdate, step_session_system);
    app.add_systems(Update, sync_live_planes_system);
    app
}

fn open_guide(app: &mut App, feeder: &mut KeyboardEdgeFeeder) {
    let speak = [keymap::primary_key(Button::Speak)];
    let right = [keymap::primary_key(Button::Right)];
    let up = [keymap::primary_key(Button::Up)];
    for _ in 0..32 {
        if app
            .world()
            .resource::<PsivSessionResource>()
            .session()
            .runtime()
            .state()
            .cell()
            .x
            >= 12
        {
            break;
        }
        feeder.step(app, &right).unwrap();
    }
    feeder.step(app, &[]).unwrap();
    feeder.step(app, &up).unwrap();
    feeder.step(app, &[]).unwrap();
    feeder.step(app, &speak).unwrap();
    for _ in 0..12 {
        feeder.step(app, &[]).unwrap();
    }
    assert!(
        app.world()
            .resource::<PsivSessionResource>()
            .session()
            .runtime()
            .dialogue_open()
    );
}

fn assert_rgba_matches_frame_rgb(rgba: &[u8], expected: &psiv_frame::Frame) {
    assert_eq!(rgba.len(), WIDTH * HEIGHT * 4);
    for (idx, (px, exp)) in rgba
        .as_chunks::<4>()
        .0
        .iter()
        .zip(expected.rgb().as_chunks::<3>().0)
        .enumerate()
    {
        assert_eq!(px[3], 255, "opaque plane pixel {idx} had alpha {}", px[3]);
        assert_eq!(&px[..3], exp, "pixel mismatch at index {idx}");
    }
}

#[test]
fn resources_are_send_and_sync() {
    const fn assert_send_sync<T: Send + Sync + 'static>() {}
    assert_send_sync::<PsivSessionResource>();
    assert_send_sync::<LivePlanesResource>();
    assert_send_sync::<LivePlaneTextures>();
    assert_send_sync::<LivePlaneEntities>();
}

#[test]
fn coordinate_and_z_order_helpers_preserve_retail_stack_inside_camera_frustum() {
    let z_layers = [
        PICTURE_PLANE_Z,
        FIELD_PLANE_Z,
        cover_plane_z(CoverPlane::Field),
        STAGE_PLANE_Z,
        cover_plane_z(CoverPlane::Scene),
        WINDOW_PLANE_Z,
        POISON_FLASH_Z,
        DISPLAY_OFF_Z,
        cover_plane_z(CoverPlane::AboveWindows),
    ];
    for pair in z_layers.windows(2) {
        assert!(
            pair[0] < pair[1],
            "z layer {} must be < {}",
            pair[0],
            pair[1]
        );
    }
    for z in z_layers {
        assert!(
            z > -CAMERA_FAR && z < -CAMERA_NEAR,
            "z {z} must stay inside orthographic clip volume"
        );
    }
    assert_eq!(
        psiv_top_left_to_world(16.0, 32.0, 5.0),
        Vec3::new(16.0, -32.0, 5.0)
    );
    assert_eq!(
        surface_camera_center((16, 32)),
        Vec3::new(176.0, -144.0, 0.0)
    );
    assert_eq!(surface_camera_center((0, 0)), Vec3::new(160.0, -112.0, 0.0));
}

#[test]
fn live_planes_display_uses_nearest_srgb_sprites_and_honors_output_target() {
    let width = NonZeroU32::new(WIDTH as u32).unwrap();
    let height = NonZeroU32::new(HEIGHT as u32).unwrap();

    for offscreen in [false, true] {
        let mut app = App::new();
        app.init_resource::<Assets<Image>>();
        if offscreen {
            DisplayOutputTarget::insert_into(app.world_mut(), width, height).unwrap();
        }
        install_live_planes_display(&mut app, width, height).unwrap();
        app.update();

        let world = app.world();
        let entities = *world.resource::<LivePlaneEntities>();
        let textures = world.resource::<LivePlaneTextures>();
        let images = world.resource::<Assets<Image>>();

        let target = world.entity(entities.camera).get::<RenderTarget>().unwrap();
        if offscreen {
            let output = world.resource::<DisplayOutputTarget>().image();
            assert_eq!(target.as_image(), Some(output));
        } else {
            assert!(matches!(
                target,
                RenderTarget::Window(bevy::window::WindowRef::Primary)
            ));
        }

        let proj = world.entity(entities.camera).get::<Projection>().unwrap();
        assert!(matches!(
            proj,
            Projection::Orthographic(ortho)
                if ortho.near == CAMERA_NEAR && ortho.far == CAMERA_FAR
        ));

        for handle in textures.handles() {
            let image = images.get(handle).expect("plane image asset");
            assert_eq!(
                image.texture_descriptor.format,
                TextureFormat::Rgba8UnormSrgb
            );
            assert!(matches!(
                &image.sampler,
                ImageSampler::Descriptor(desc)
                    if desc.mag_filter == ImageFilterMode::Nearest
                        && desc.min_filter == ImageFilterMode::Nearest
            ));
        }

        for (entity, expected_z) in [
            (entities.picture, PICTURE_PLANE_Z),
            (entities.field, FIELD_PLANE_Z),
            (entities.stage, STAGE_PLANE_Z),
            (entities.window, WINDOW_PLANE_Z),
        ] {
            let e = world.entity(entity);
            assert_eq!(e.get::<Anchor>(), Some(&Anchor::TOP_LEFT));
            assert_eq!(e.get::<Visibility>(), Some(&Visibility::Hidden));
            assert_eq!(
                e.get::<Sprite>().unwrap().alpha_mode,
                SpriteAlphaMode::Blend
            );
            assert_eq!(e.get::<Transform>().unwrap().translation.z, expected_z);
        }
    }
}

#[test]
fn live_planes_menu_transitions_visibility_coordinates_and_stationary_skip() {
    let pack = crate::controls::default_sandbox_pack();
    let scratch = unique_scratch("menu-flow");
    let paths = IsolatedPaths::create(&pack, &scratch).unwrap();
    let cfg = BootConfig {
        pack_dir: pack,
        scratch_dir: scratch.clone(),
        start_at_title: true,
        enable_battles: true,
        mount_battle_stage: true,
        attach_save_store: true,
        seed_slot_0: None,
        display_path: DisplayPath::LivePlanes,
    };
    let mut app = build_non_gpu_live_app(&cfg, &paths);
    let mut feeder = KeyboardEdgeFeeder::new();
    let base_entities = app.world().entities().count_spawned();
    let base_images = app.world().resource::<Assets<Image>>().len();

    // 1. Title Sega boot & peak blue backdrop (`clear_color_rgb`).
    app.update();
    for _ in 0..50 {
        feeder.step(&mut app, &[]).unwrap();
    }
    let sega_snap = snapshot_live_planes(app.world());
    assert!(sega_snap.stage_visible);
    assert!(sega_snap.title_art_loaded);
    assert!(!sega_snap.field_visible);
    assert!(!sega_snap.window_visible);
    assert!(!sega_snap.picture_visible);
    assert_eq!(
        sega_snap.stage_translation,
        Vec3::new(0.0, 0.0, STAGE_PLANE_Z)
    );
    assert_eq!(sega_snap.camera_translation, Vec3::new(160.0, -112.0, 0.0));
    assert!(
        sega_snap.clear_color_rgb[2] > 160,
        "expected Sega peak blue backdrop, got {:?}",
        sega_snap.clear_color_rgb
    );
    {
        let state = app.world().resource::<PsivSessionResource>();
        let expected = state.compose_expected_frame().unwrap();
        expected.covered(FULL_RECT).unwrap();
        let live = app.world().resource::<LivePlanesResource>();
        assert_rgba_matches_frame_rgb(live.stage_plane().rgba(), &expected);
    }

    // Repeated stationary re-sync skips uploading StagePlane without advancing clocks.
    let clock_sega = app.world().resource::<PsivSessionResource>().clock();
    let stage_uploads_before = sega_snap.counters.stage_uploads;
    let skips_before = sega_snap.counters.skipped_uploads;
    app.world_mut()
        .resource_mut::<PsivSessionResource>()
        .mark_frame_dirty();
    app.update();
    let sega_repeat = snapshot_live_planes(app.world());
    assert_eq!(
        app.world().resource::<PsivSessionResource>().clock(),
        clock_sega
    );
    assert_eq!(sega_repeat.counters.stage_uploads, stage_uploads_before);
    assert!(sega_repeat.counters.skipped_uploads > skips_before);

    // 2. Ordinary keyboard input: Sega -> Reveal -> PressStart -> Menu -> START -> GameStart wipe.
    let speak = [keymap::primary_key(Button::Speak)];
    for keys in [&speak[..], &[], &speak[..], &[], &speak[..], &[]] {
        feeder.step(&mut app, keys).unwrap();
    }
    assert_eq!(
        app.world()
            .resource::<PsivSessionResource>()
            .session()
            .title()
            .map(|t| (t.phase, t.window)),
        Some((TitlePhase::Menu, TitleWindow::NoSave))
    );
    feeder.step(&mut app, &speak).unwrap();
    // GameStart age 0: full-screen black cover at CoverPlane::Scene (z = 600), TitleArt dropped!
    let wipe0 = snapshot_live_planes(app.world());
    assert!(!wipe0.title_art_loaded, "TitleArt must drop on TitleEntry");
    assert!(!wipe0.stage_visible);
    assert!(wipe0.field_visible);
    assert_eq!(wipe0.active_transition_rects, 1);
    assert_eq!(wipe0.transition_z, Some(SCENE_COVER_Z));
    assert_eq!(wipe0.clear_color_rgb, [0, 0, 0]);

    // GameStart age 4: 4 wipe cover rects framing opening field at z = 600.
    for _ in 0..4 {
        feeder.step(&mut app, &[]).unwrap();
    }
    let wipe4 = snapshot_live_planes(app.world());
    assert_eq!(wipe4.active_transition_rects, 4);
    assert_eq!(wipe4.transition_z, Some(SCENE_COVER_Z));

    // Settle GameStart transition.
    for _ in 0..20 {
        feeder.step(&mut app, &[]).unwrap();
    }
    let field_idle = snapshot_live_planes(app.world());
    assert!(field_idle.field_visible);
    assert!(!field_idle.stage_visible);
    assert!(!field_idle.window_visible);
    assert_eq!(field_idle.active_transition_rects, 0);
    assert_eq!(field_idle.field_translation.z, FIELD_PLANE_Z);

    // 3. Walk right 2 cells to (12, 7) and open Guide NPC #1 dialogue -> WindowPlane z = 1000.
    open_guide(&mut app, &mut feeder);
    let dlg_snap = snapshot_live_planes(app.world());
    assert!(dlg_snap.field_visible);
    assert!(dlg_snap.window_visible);
    assert!(!dlg_snap.stage_visible);
    assert_eq!(dlg_snap.field_translation.z, FIELD_PLANE_Z);
    assert_eq!(dlg_snap.window_translation.z, WINDOW_PLANE_Z);
    let (cam_x, cam_y) = app
        .world()
        .resource::<PsivSessionResource>()
        .session()
        .runtime()
        .camera()
        .position();
    assert_eq!(
        dlg_snap.camera_translation,
        surface_camera_center((cam_x, cam_y))
    );
    assert_eq!(
        dlg_snap.window_translation,
        psiv_top_left_to_world(cam_x as f32, cam_y as f32, WINDOW_PLANE_Z)
    );
    assert_eq!(
        dlg_snap.field_translation,
        psiv_top_left_to_world(cam_x as f32, cam_y as f32, FIELD_PLANE_Z)
    );

    // Close dialogue -> WindowPlane hides cleanly.
    let mut pace = psiv_runtime::RetailPace::default();
    for _ in 0..600 {
        let runtime = app
            .world()
            .resource::<PsivSessionResource>()
            .session()
            .runtime();
        if !runtime.dialogue_open() {
            break;
        }
        let held: &[KeyCode] = if pace.press(runtime) { &speak } else { &[] };
        feeder.step(&mut app, held).unwrap();
    }
    feeder.step(&mut app, &[]).unwrap();
    assert!(
        !app.world()
            .resource::<PsivSessionResource>()
            .session()
            .runtime()
            .dialogue_open()
    );
    let post_dlg = snapshot_live_planes(app.world());
    assert!(!post_dlg.window_visible);
    assert!(post_dlg.field_visible);

    // 4. Open Camp SystemRoot via Tab: WindowPlane uploads while stationary FieldCanvas skips!
    let field_uploads_before_camp = post_dlg.counters.field_uploads;
    let win_uploads_before_camp = post_dlg.counters.window_uploads;
    feeder
        .step(&mut app, &[keymap::primary_key(Button::Start)])
        .unwrap();
    assert_eq!(
        app.world()
            .resource::<PsivSessionResource>()
            .session()
            .camp_view()
            .map(|v| v.page),
        Some(CampPage::SystemRoot)
    );
    let camp_snap = snapshot_live_planes(app.world());
    assert!(camp_snap.field_visible);
    assert!(camp_snap.window_visible);
    assert_eq!(
        camp_snap.counters.window_uploads,
        win_uploads_before_camp + 1
    );
    assert_eq!(
        camp_snap.counters.field_uploads, field_uploads_before_camp,
        "opening Camp over stationary field should skip FieldCanvas upload"
    );

    // Close Camp via Cancel -> WindowPlane hides again.
    feeder.step(&mut app, &[]).unwrap();
    feeder
        .step(&mut app, &[keymap::primary_key(Button::Cancel)])
        .unwrap();
    assert!(
        app.world()
            .resource::<PsivSessionResource>()
            .session()
            .camp_view()
            .is_none()
    );
    let camp_closed = snapshot_live_planes(app.world());
    assert!(!camp_closed.window_visible);
    assert!(camp_closed.field_visible);

    // Flat entity & image telemetry across entire menu flow.
    assert_eq!(app.world().entities().count_spawned(), base_entities);
    assert_eq!(app.world().resource::<Assets<Image>>().len(), base_images);
    std::fs::remove_dir_all(&scratch).unwrap();
}

fn check_white_screen_options(world: &mut World) {
    use psiv_frame::display::{PresentationStyle, cram_transition_color};

    let clock = read_sim_clock(world);
    let mut options = world.resource::<PsivSessionResource>().render_options();
    assert_eq!(options.style, PresentationStyle::Retail);
    // Redraw the same white hold without advancing battle entry. Restore
    // retail in place so a stale accessibility colour fails in both directions.
    for style in [
        PresentationStyle::Retail,
        PresentationStyle::ReduceFlashes,
        PresentationStyle::Retail,
    ] {
        options.style = style;
        world
            .resource_mut::<PsivSessionResource>()
            .set_render_options(options);
        sync_live_planes_in_world(world).unwrap();
        let snap = snapshot_live_planes(world);
        assert_eq!(snap.active_transition_rects, 1);
        assert_eq!(snap.transition_z, Some(ABOVE_WINDOWS_COVER_Z));
        let camera = world.resource::<LivePlaneEntities>().camera;
        let screen = world.entity(camera).get::<ScreenLayers>().unwrap();
        assert_eq!(screen.bounds, UVec4::new(0, 0, WIDTH as u32, HEIGHT as u32));
        let [r, g, b, a] = cram_transition_color(psiv_data::color::cram_rgb(0x0eee), style);
        assert_eq!(a < 1.0, style == PresentationStyle::ReduceFlashes);
        assert_eq!(
            screen.cover,
            UVec4::from_array([r, g, b, a].map(|c| (c * 255.).round() as u32))
        );
        assert_eq!(read_sim_clock(world), clock);
    }
}

#[test]
fn live_planes_battle_transition_and_escape_via_ordinary_input() {
    let pack = crate::controls::default_sandbox_pack();
    let scratch = unique_scratch("battle-flow");
    let paths = IsolatedPaths::create(&pack, &scratch).unwrap();
    let cfg = BootConfig {
        pack_dir: pack,
        scratch_dir: scratch.clone(),
        start_at_title: false,
        enable_battles: true,
        mount_battle_stage: true,
        attach_save_store: false,
        seed_slot_0: None,
        display_path: DisplayPath::LivePlanes,
    };
    let mut app = build_non_gpu_live_app(&cfg, &paths);
    let mut feeder = KeyboardEdgeFeeder::new();

    // Fast-step (skip rendering) from SandboxTown into SandboxHall (0x011).
    app.world_mut()
        .resource_mut::<PsivSessionResource>()
        .set_defer_upload_for_test(true);
    for _ in 0..22 {
        feeder.step(&mut app, &[]).unwrap();
    }
    let up = [keymap::primary_key(Button::Up)];
    for _ in 0..300 {
        if app
            .world()
            .resource::<PsivSessionResource>()
            .session()
            .runtime()
            .map_id()
            .0
            == 0x011
        {
            break;
        }
        feeder.step(&mut app, &up).unwrap();
    }
    assert_eq!(
        app.world()
            .resource::<PsivSessionResource>()
            .session()
            .runtime()
            .map_id()
            .0,
        0x011
    );
    for _ in 0..100 {
        if app
            .world()
            .resource::<PsivSessionResource>()
            .presenter()
            .display()
            .transition()
            .is_none()
        {
            break;
        }
        feeder.step(&mut app, &[]).unwrap();
    }
    assert_eq!(
        snapshot_live_planes(app.world()).counters.total_uploads(),
        0,
        "deferred-upload fast steps must perform zero live plane uploads"
    );

    // Re-enable live uploads and pace in SandboxHall until random battle starts.
    app.world_mut()
        .resource_mut::<PsivSessionResource>()
        .set_defer_upload_for_test(false);
    let mut saw_white_hold = false;
    let mut saw_loading = false;
    let mut saw_active_battle = false;
    for leg in 0..160 {
        let target_x = if leg % 2 == 0 { 4 } else { 6 };
        let key = if app
            .world()
            .resource::<PsivSessionResource>()
            .session()
            .runtime()
            .state()
            .cell()
            .x
            < target_x
        {
            keymap::primary_key(Button::Right)
        } else {
            keymap::primary_key(Button::Left)
        };
        for _ in 0..16 {
            let held: &[KeyCode] = {
                let state = app.world().resource::<PsivSessionResource>();
                if state.presenter().stage().loading() || state.session().battle_active() {
                    &[]
                } else {
                    std::slice::from_ref(&key)
                }
            };
            feeder.step(&mut app, held).unwrap();
            let state = app.world().resource::<PsivSessionResource>();
            if !saw_white_hold && state.session().runtime().battle_entry_screen() == Some(0x0eee) {
                check_white_screen_options(app.world_mut());
                saw_white_hold = true;
            }
            let state = app.world().resource::<PsivSessionResource>();
            if state.presenter().stage().loading() && !saw_loading {
                assert_eq!(
                    state.last_effects().and_then(|e| e.battle.entered),
                    Some(BattleEntered::Loading)
                );
                let snap = snapshot_live_planes(app.world());
                assert!(snap.stage_visible);
                assert!(!snap.field_visible);
                assert!(!snap.window_visible);
                assert_eq!(snap.camera_translation, surface_camera_center((0, 0)));
                let expected = state.compose_expected_frame().unwrap();
                expected.covered(FULL_RECT).unwrap();
                let live = app.world().resource::<LivePlanesResource>();
                assert_rgba_matches_frame_rgb(live.stage_plane().rgba(), &expected);
                saw_loading = true;
            } else if state.session().battle_active() && state.presenter().battle_active() {
                let snap = snapshot_live_planes(app.world());
                assert!(snap.stage_visible);
                assert!(!snap.field_visible);
                assert!(!snap.window_visible);
                assert_eq!(snap.stage_translation, Vec3::new(0.0, 0.0, STAGE_PLANE_Z));
                assert_eq!(snap.camera_translation, surface_camera_center((0, 0)));
                let expected = state.compose_expected_frame().unwrap();
                expected.covered(FULL_RECT).unwrap();
                let live = app.world().resource::<LivePlanesResource>();
                assert_rgba_matches_frame_rgb(live.stage_plane().rgba(), &expected);
                saw_active_battle = true;
                break;
            }
        }
        if saw_active_battle {
            break;
        }
    }
    assert!(
        saw_white_hold,
        "expected bright CRAM screen before the loading sweep"
    );
    assert!(saw_loading, "expected battle entry loading sweep");
    assert!(saw_active_battle, "expected active battle on StagePlane");

    // Escape via RUN (top menu cursor 2) using ordinary keyboard input.
    let up_key = [keymap::primary_key(Button::Up)];
    let speak_key = [keymap::primary_key(Button::Speak)];
    let mut escaped = false;
    let mut press_toggle = false;
    for _ in 0..600 {
        let keys: &[KeyCode] = {
            let state = app.world().resource::<PsivSessionResource>();
            if let Some(view) = state.presenter().stage().view() {
                press_toggle = !press_toggle;
                if !press_toggle {
                    &[]
                } else if view.ready && view.cursor != 2 {
                    &up_key
                } else {
                    &speak_key
                }
            } else {
                &[]
            }
        };
        feeder.step(&mut app, keys).unwrap();
        let state = app.world().resource::<PsivSessionResource>();
        if state.last_effects().is_some_and(|e| e.battle.closed) {
            escaped = true;
            break;
        }
    }
    assert!(escaped, "expected RUN escape to close battle cleanly");
    feeder.step(&mut app, &[]).unwrap();
    let returned = snapshot_live_planes(app.world());
    assert!(!returned.stage_visible);
    assert!(returned.field_visible);
    assert!(!returned.window_visible);
    let state = app.world().resource::<PsivSessionResource>();
    assert_eq!(state.last_frame_mode(), Some(FrameMode::Field));
    assert_eq!(
        returned.camera_translation,
        surface_camera_center(state.session().runtime().camera().position())
    );

    std::fs::remove_dir_all(&scratch).unwrap();
}

#[test]
fn live_planes_stale_mid_tick_and_unmounted_battle_fail_closed_and_clear() {
    let pack = crate::controls::default_sandbox_pack();
    let scratch = unique_scratch("fail-closed");
    let paths = IsolatedPaths::create(&pack, &scratch).unwrap();
    let cfg = BootConfig {
        pack_dir: pack,
        scratch_dir: scratch.clone(),
        start_at_title: false,
        enable_battles: true,
        mount_battle_stage: false,
        attach_save_store: false,
        seed_slot_0: None,
        display_path: DisplayPath::LivePlanes,
    };
    let mut app = build_non_gpu_live_app(&cfg, &paths);
    let mut feeder = KeyboardEdgeFeeder::new();
    for _ in 0..24 {
        feeder.step(&mut app, &[]).unwrap();
    }
    assert!(snapshot_live_planes(app.world()).field_visible);
    assert!(!live_plane_textures_are_clear(app.world()));

    // 1. Mid-tick draw fails closed, clears all four plane textures, hides all sprites,
    // and recovers cleanly once observation completes.
    let token = {
        let mut res = app.world_mut().resource_mut::<PsivSessionResource>();
        res.begin_mid_tick_for_test()
    };
    let mid_clock = app.world().resource::<PsivSessionResource>().clock();
    let expected_stale =
        Unsupported::Stage("presentation state is not observed for this session frame".into())
            .to_string();
    let err = sync_live_planes_in_world(app.world_mut())
        .expect_err("mid-tick live plane sync must fail closed");
    assert_eq!(err, expected_stale);
    assert_eq!(
        app.world().resource::<PsivSessionResource>().clock(),
        mid_clock
    );
    assert!(live_plane_textures_are_clear(app.world()));
    assert!(!app.world().resource::<PsivSessionResource>().caches_warm());

    {
        let mut res = app.world_mut().resource_mut::<PsivSessionResource>();
        res.finish_mid_tick_for_test(token, Pad::NEUTRAL);
    }
    sync_live_planes_in_world(app.world_mut()).expect("post-mid-tick live sync recovers");
    assert!(snapshot_live_planes(app.world()).field_visible);
    assert!(!live_plane_textures_are_clear(app.world()));

    // 2. Unobserved session advance fails closed and clears all textures.
    app.world_mut()
        .resource_mut::<PsivSessionResource>()
        .unobserved_session_step_for_test(Pad::NEUTRAL);
    let stale_err = sync_live_planes_in_world(app.world_mut())
        .expect_err("unobserved session advance must fail closed");
    assert_eq!(stale_err, expected_stale);
    assert!(live_plane_textures_are_clear(app.world()));

    // Start from a fully observed host with real pixels to invalidate.
    let mut app = build_non_gpu_live_app(&cfg, &paths);
    let mut feeder = KeyboardEdgeFeeder::new();
    for _ in 0..24 {
        feeder.step(&mut app, &[]).unwrap();
    }
    assert!(snapshot_live_planes(app.world()).field_visible);
    assert!(!live_plane_textures_are_clear(app.world()));

    // 3. Unmounted battle refuses with exact Unsupported::Mode("battle") and clears planes.
    {
        let mut res = app.world_mut().resource_mut::<PsivSessionResource>();
        res.start_debug_battle_and_step_for_test(0);
    }
    let battle_err = sync_live_planes_in_world(app.world_mut())
        .expect_err("unmounted battle must fail closed on live planes");
    assert_eq!(battle_err, Unsupported::Mode("battle").to_string());
    assert!(live_plane_textures_are_clear(app.world()));

    std::fs::remove_dir_all(&scratch).unwrap();
}

mod overlays;
mod scene;
