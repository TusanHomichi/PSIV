use super::*;

mod flashes;
mod layers;

fn copy_dir_all(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).unwrap();
    for entry in fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        let ty = entry.file_type().unwrap();
        let target = dst.join(entry.file_name());
        if ty.is_dir() {
            copy_dir_all(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).unwrap();
        }
    }
}

fn send_scene_ops_in_world(world: &mut World, ops: Vec<SceneOp>, keep_latch: bool) {
    let events = ops
        .into_iter()
        .map(|op| RuntimeEvent::ScenePresentation {
            op,
            panel_dialogue_mode: false,
        })
        .collect();
    let mut state = world.resource_mut::<PsivSessionResource>();
    let mut frame = RuntimeFrame::default();
    frame.mode = FrameMode::Field;
    frame.events = events;
    state.observe_synthetic_frame_for_test(frame);
    if !keep_latch {
        state.clear_latched_step_error_for_test();
    }
}

#[test]
fn black_transfer_invalidates_only_the_planes_whose_bytes_change() {
    let path = crate::controls::default_sandbox_pack();
    let data = GameData::load(&path).unwrap();
    let session = Session::start(data).field().unwrap();
    let mut live =
        LivePlanesResource::load(session.runtime().dialogue_pack(), &PackOverlay::base(&path))
            .unwrap();

    let table = [17; 256];
    let mut one_byte = table;
    one_byte[119] += 1;
    let field = Some((CoverPlane::Field, table));
    let scene = Some((CoverPlane::Scene, table));
    let changed = Some((CoverPlane::Scene, one_byte));
    for (next, picture_field, stage) in [
        (field, false, true),
        (field, true, true),
        (scene, true, false),
        (scene, true, true),
        (changed, false, false),
        (None, false, false),
        (None, true, true),
    ] {
        live.picture_synced = true;
        live.field_synced = true;
        live.stage_synced = true;
        live.window_synced = true;
        live.set_black_ramp(next);
        assert_eq!(live.picture_synced, picture_field);
        assert_eq!(live.field_synced, picture_field);
        assert_eq!(live.stage_synced, stage);
        assert!(live.window_synced);
    }
    live.set_black_ramp(scene);
    live.invalidate_all();
    for plane in [
        ContentPlane::Backdrop,
        ContentPlane::Picture,
        ContentPlane::Field,
        ContentPlane::Stage,
        ContentPlane::Windows,
    ] {
        assert!(live.channels(plane).is_none());
    }
}

#[test]
fn live_planes_load_refuses_missing_manifest_panel_and_picture_pngs() {
    let root = unique_scratch("manifest-errors");
    let pack_copy = root.join("pack");
    copy_dir_all(&crate::controls::default_sandbox_pack(), &pack_copy);

    let data = GameData::load(&pack_copy).unwrap();
    let session = Session::start(data).field().unwrap();
    let dialogue = session.runtime().dialogue_pack();
    let panels_path = pack_copy.join("presentation/panels.json");
    let original_panels = fs::read(&panels_path).unwrap();

    // Missing panel PNG listed in presentation/panels.json must fail closed in load().
    fs::write(
        &panels_path,
        serde_json::to_vec_pretty(&json!({
            "format_version": 5,
            "palettes": [],
            "panels": [
                {
                    "id": 1,
                    "png": "presentation/missing_panel.png",
                    "art_tile_a": 0,
                    "palette_a": null,
                    "art_tile_b": 65535,
                    "palette_b": null
                }
            ],
            "portraits": [],
            "scene_pictures": [],
            "temporary_objects": []
        }))
        .unwrap(),
    )
    .unwrap();
    let pack = PackOverlay::base(&pack_copy);
    let panel_err = LivePlanesResource::load(dialogue, &pack)
        .err()
        .expect("missing manifest panel PNG must fail LivePlanesResource::load");
    assert!(
        panel_err.contains("StagePlane::configure failed")
            && panel_err.contains("missing_panel.png"),
        "unexpected panel load error: {panel_err}"
    );

    // Missing scene picture PNG listed in presentation/panels.json must fail closed in load().
    fs::write(
        &panels_path,
        serde_json::to_vec_pretty(&json!({
            "format_version": 5,
            "palettes": [],
            "panels": [],
            "portraits": [],
            "scene_pictures": [
                {
                    "source_rom_addr": "0x00123400",
                    "art": "0x00120000",
                    "art_tile": 0,
                    "png": "presentation/missing_picture.png"
                }
            ],
            "temporary_objects": []
        }))
        .unwrap(),
    )
    .unwrap();
    let pic_err = LivePlanesResource::load(dialogue, &pack)
        .err()
        .expect("missing manifest scene picture PNG must fail LivePlanesResource::load");
    assert!(
        pic_err.contains("StagePlane::configure failed") && pic_err.contains("missing_picture.png"),
        "unexpected picture load error: {pic_err}"
    );

    // Positive control: restoring the valid sandbox manifest loads cleanly.
    fs::write(&panels_path, &original_panels).unwrap();
    assert!(LivePlanesResource::load(dialogue, &pack).is_ok());

    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn live_planes_stage_picture_and_window_errors_fail_closed_across_repeated_syncs() {
    // 1. Missing lazy Title art PNG must fail closed on BOTH first and second syncs
    // (StagePlane::title_load_failed must not silence repeated syncs).
    let title_root = unique_scratch("title-art-err");
    let title_pack = title_root.join("pack");
    copy_dir_all(&crate::controls::default_sandbox_pack(), &title_pack);
    let title_scratch = title_root.join("scratch");
    let title_paths = IsolatedPaths::create(&title_pack, &title_scratch).unwrap();
    let title_cfg = BootConfig {
        pack_dir: title_pack.clone(),
        scratch_dir: title_scratch,
        start_at_title: true,
        enable_battles: false,
        mount_battle_stage: false,
        attach_save_store: false,
        seed_slot_0: None,
        display_path: DisplayPath::LivePlanes,
    };
    let mut title_app = build_non_gpu_live_app(&title_cfg, &title_paths);
    // Remove lazy title PNG after boot so StagePlane::sync_stage hits TitleArt::load error.
    fs::remove_file(title_pack.join("title/sega_logo.png")).unwrap();

    for attempt in 1..=2 {
        let err = sync_live_planes_in_world(title_app.world_mut()).expect_err(
            "missing title PNG must fail closed on every sync without latching silent pass",
        );
        assert!(
            err.contains("stage plane sync failed"),
            "attempt {attempt}: unexpected title error: {err}"
        );
        assert!(live_plane_textures_are_clear(title_app.world()));
        assert_eq!(
            title_app
                .world()
                .resource::<LivePlanesResource>()
                .last_error(),
            Some(err.as_str())
        );
    }
    fs::remove_dir_all(&title_root).unwrap();

    // 2. Unregistered visible panel, missing visible picture, and missing dialogue portrait
    // each fail closed directly in sync_live_planes_in_world across repeated calls.
    let field_root = unique_scratch("plane-diag-err");
    let field_pack = field_root.join("pack");
    copy_dir_all(&crate::controls::default_sandbox_pack(), &field_pack);
    let field_scratch = field_root.join("scratch");
    let field_paths = IsolatedPaths::create(&field_pack, &field_scratch).unwrap();
    let field_cfg = BootConfig {
        pack_dir: field_pack.clone(),
        scratch_dir: field_scratch,
        start_at_title: false,
        enable_battles: true,
        mount_battle_stage: true,
        attach_save_store: false,
        seed_slot_0: None,
        display_path: DisplayPath::LivePlanes,
    };
    let mut app = build_non_gpu_live_app(&field_cfg, &field_paths);
    let mut feeder = KeyboardEdgeFeeder::new();
    for _ in 0..24 {
        feeder.step(&mut app, &[]).unwrap();
    }
    assert!(snapshot_live_planes(app.world()).field_visible);

    // 2a. Missing visible panel (`missing_visible_panels()`), checked independently of step latch.
    send_scene_ops_in_world(
        app.world_mut(),
        vec![SceneOp::PanelCreate(0x0777), SceneOp::DmaPlanes],
        false,
    );
    for attempt in 1..=2 {
        let err = sync_live_planes_in_world(app.world_mut())
            .expect_err("missing visible panel must fail closed");
        assert!(
            err.contains("0x777") || err.contains("0x0777"),
            "attempt {attempt}: unexpected missing-panel error: {err}"
        );
        assert!(live_plane_textures_are_clear(app.world()));
    }
    // Clear panels and confirm field sync recovers cleanly.
    send_scene_ops_in_world(
        app.world_mut(),
        vec![SceneOp::PanelDestroyAll, SceneOp::DmaPlanes],
        false,
    );
    sync_live_planes_in_world(app.world_mut()).expect("field recovers after panels cleared");
    assert!(snapshot_live_planes(app.world()).field_visible);

    // 2b. Missing visible scene picture prerequisite (`missing_visible_picture()`).
    {
        let mut res = app.world_mut().resource_mut::<PsivSessionResource>();
        res.presenter_mut_for_test()
            .register_picture(0x0012_3400, (0x0012_0000, 0x0010));
    }
    send_scene_ops_in_world(
        app.world_mut(),
        vec![
            SceneOp::Presentation(PresentationOp::LoadSceneAsset {
                source_rom_addr: 0x0012_3400,
                destination_ram: 0xFFFF_8000,
            }),
            SceneOp::DmaPlanes,
        ],
        false,
    );
    for attempt in 1..=2 {
        let err = sync_live_planes_in_world(app.world_mut())
            .expect_err("missing visible scene picture must fail closed");
        assert!(
            err == "scene picture 0x123400 is missing prerequisite LoadArt",
            "attempt {attempt}: unexpected missing-picture error: {err}"
        );
        assert!(live_plane_textures_are_clear(app.world()));
    }
    send_scene_ops_in_world(
        app.world_mut(),
        vec![
            SceneOp::Presentation(PresentationOp::ClearPlanes),
            SceneOp::DmaPlanes,
        ],
        false,
    );
    sync_live_planes_in_world(app.world_mut()).expect("field recovers after picture cleared");

    // 2c. Missing lazy dialogue portrait PNG on WindowPlane fails closed on repeated syncs
    // (WindowPlane::last_key must not mask the error on sync #2).
    fs::remove_file(field_pack.join("dialogue/portraits/01_Guide.png")).unwrap();
    fs::remove_file(field_pack.join("dialogue/portraits/02_Scout.png")).unwrap();
    open_guide(&mut app, &mut feeder);
    // The box opens before the portrait control has necessarily been read.
    // Wait for that control and require the decoder to have seen the bad asset.
    for _ in 0..30 {
        let state = app.world().resource::<PsivSessionResource>();
        if state
            .session()
            .runtime()
            .dialogue_view()
            .unwrap()
            .portrait
            .is_some()
        {
            break;
        }
        feeder.step(&mut app, &[]).unwrap();
    }
    let runtime = app
        .world()
        .resource::<PsivSessionResource>()
        .session()
        .runtime();
    let portrait = runtime
        .dialogue_view()
        .unwrap()
        .portrait
        .expect("guide must request the deleted portrait");
    assert!(matches!(portrait, 1 | 2));
    assert_eq!(
        app.world()
            .resource::<LivePlanesResource>()
            .window_plane
            .portrait_cache()
            .0,
        0
    );
    for attempt in 1..=2 {
        let err = sync_live_planes_in_world(app.world_mut())
            .expect_err("missing dialogue portrait must fail closed on every sync");
        assert!(
            err.contains("window plane sync failed"),
            "attempt {attempt}: unexpected window error: {err}"
        );
        assert!(live_plane_textures_are_clear(app.world()));
    }

    fs::remove_dir_all(&field_root).unwrap();
}

#[test]
fn live_planes_window_plane_sync_for_state_resets_window_synced_on_battle_entry() {
    let pack = crate::controls::default_sandbox_pack();
    let scratch = unique_scratch("window-battle-hide");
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
    for _ in 0..24 {
        feeder.step(&mut app, &[]).unwrap();
    }
    feeder
        .step(&mut app, &[keymap::primary_key(Button::Start)])
        .unwrap();
    assert!(snapshot_live_planes(app.world()).window_visible);
    assert!(app.world().resource::<LivePlanesResource>().window_synced);

    // Enter mounted battle while Camp window is open: WindowPlane::sync_for_state must
    // hide the window plane, clear transient state, and reset window_synced.
    app.world_mut()
        .resource_mut::<PsivSessionResource>()
        .start_mounted_debug_battle_for_test(0);
    sync_live_planes_in_world(app.world_mut()).expect("mounted battle sync succeeds");
    let battle_snap = snapshot_live_planes(app.world());
    assert!(battle_snap.stage_visible);
    assert!(!battle_snap.field_visible);
    assert!(!battle_snap.window_visible);
    assert!(!app.world().resource::<LivePlanesResource>().window_synced);

    fs::remove_dir_all(&scratch).unwrap();
}

#[test]
fn live_planes_vram_blanked_all_hidden_frame_syncs_cleanly() {
    let pack = crate::controls::default_sandbox_pack();
    let scratch = unique_scratch("vram-blanked");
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
    let mut app = build_non_gpu_live_app(&cfg, &paths);
    let mut feeder = KeyboardEdgeFeeder::new();
    for _ in 0..24 {
        feeder.step(&mut app, &[]).unwrap();
    }
    assert!(any_live_plane_visible(app.world()));

    send_scene_ops_in_world(app.world_mut(), vec![SceneOp::InitVramAndCram], true);
    sync_live_planes_in_world(app.world_mut()).expect("all-hidden vram_blanked frame syncs");
    assert!(!any_live_plane_visible(app.world()));
    let snap = snapshot_live_planes(app.world());
    assert!(!snap.picture_visible);
    assert!(!snap.field_visible);
    assert!(!snap.stage_visible);
    assert!(!snap.window_visible);
    assert_eq!(snap.active_transition_rects, 0);
    assert!(!snap.poison_flash_visible);
    assert!(!snap.display_off_visible);

    fs::remove_dir_all(&scratch).unwrap();
}

#[derive(Resource, Default)]
struct UpdatePassCounter(u64);

fn count_update_pass(mut counter: ResMut<UpdatePassCounter>) {
    counter.0 = counter.0.saturating_add(1);
}

#[test]
#[ignore = "requires software Vulkan (lavapipe) ICD on warm host"]
fn lavapipe_all_hidden_first_capture_prepares_without_stall_and_renders_in_single_pass() {
    let pack = crate::controls::default_sandbox_pack();
    let scratch = unique_scratch("lavapipe-all-hidden");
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
    let mut resource = PsivSessionResource::load(&cfg, &paths).unwrap();
    resource.set_defer_upload_for_test(true);

    let mut app = display_app(resource, DisplayPath::LivePlanes).unwrap();
    assert!(
        !app.is_plugin_added::<bevy::audio::AudioPlugin>(),
        "offscreen renderer opened the sound device"
    );
    app.init_resource::<UpdatePassCounter>();
    app.add_systems(Update, count_update_pass);
    let mut driver = OffscreenDriver::finish_app(&mut app).expect("finish headless app");
    driver
        .adapter_receipt()
        .verify(AdapterPolicy::SoftwareVulkan)
        .expect("software Vulkan adapter");

    // 1. All sprites start hidden (matching execute_gpu_capture at tick 0).
    // prepare_live_planes_driver must warm up the real sprite pipeline without stalling,
    // without advancing clocks, and leaving all sprites hidden.
    assert!(!any_live_plane_visible(app.world()));
    let clock_before = read_sim_clock(app.world());
    prepare_live_planes_driver(&mut app, &mut driver)
        .expect("prepare_live_planes_driver settles when all sprites start hidden");
    assert_eq!(read_sim_clock(app.world()), clock_before);
    assert!(!any_live_plane_visible(app.world()));
    assert!(live_plane_textures_are_clear(app.world()));
    let base_telemetry = collect_telemetry(&app);

    // 2. First real capture is an all-hidden `vram_blanked()` frame (no overlays).
    // Must complete in a SINGLE GPU Update pass and return exact clear_color pixels.
    for _ in 0..24 {
        app.world_mut()
            .resource_mut::<PsivSessionResource>()
            .step_with_pad(Pad::NEUTRAL);
    }
    send_scene_ops_in_world(app.world_mut(), vec![SceneOp::InitVramAndCram], true);
    sync_live_planes_in_world(app.world_mut()).expect("sync all-hidden frame");
    assert!(!any_live_plane_visible(app.world()));
    let clear_rgb = snapshot_live_planes(app.world()).clear_color_rgb;

    let passes_before_hidden = app.world().resource::<UpdatePassCounter>().0;
    let hidden_rgb = driver
        .rerender_and_read_rgb24(&mut app, live_plane_textures_ready, read_sim_clock)
        .expect("all-hidden first capture succeeds without timeout");
    let passes_after_hidden = app.world().resource::<UpdatePassCounter>().0;
    assert_eq!(
        passes_after_hidden - passes_before_hidden,
        1,
        "settled all-hidden capture must execute exactly one GPU render pass"
    );
    let expected_clear = clear_rgb.repeat(WIDTH * HEIGHT);
    verify_rgb24_exact(&expected_clear, &hidden_rgb, WIDTH, HEIGHT)
        .expect("all-hidden GPU readback must match Camera clear_color");

    // 3. Subsequent visible field capture also completes in a SINGLE GPU Update pass
    // because the shared SpriteMeshMaterial pipeline was already settled at boot.
    send_scene_ops_in_world(
        app.world_mut(),
        vec![SceneOp::Presentation(PresentationOp::ReloadMapChunks)],
        true,
    );
    sync_live_planes_in_world(app.world_mut()).expect("sync visible field frame");
    assert!(snapshot_live_planes(app.world()).field_visible);

    let passes_before_field = app.world().resource::<UpdatePassCounter>().0;
    let field_rgb = driver
        .rerender_and_read_rgb24(&mut app, live_plane_textures_ready, read_sim_clock)
        .expect("visible field capture succeeds");
    let passes_after_field = app.world().resource::<UpdatePassCounter>().0;
    assert_eq!(
        passes_after_field - passes_before_field,
        1,
        "settled visible capture must execute exactly one GPU render pass"
    );
    assert_ne!(field_rgb, hidden_rgb);
    assert_eq!(collect_telemetry(&app), base_telemetry);

    // The following scene fade covers the same visible field. Exercise
    // every partial level, both held ticks, opaque black and the first
    // uncovered frame without rebuilding or substituting a software texture.
    let mut levels = std::collections::BTreeSet::new();
    for age in 0..=14 {
        let expected = {
            let mut state = app.world_mut().resource_mut::<PsivSessionResource>();
            let mut frame = RuntimeFrame::default();
            frame.mode = FrameMode::Field;
            if age == 0 {
                frame.events.push(RuntimeEvent::TeleportFadeOut);
            }
            state.observe_synthetic_frame_for_test(frame);
            if let Some(cover) = state.presenter().display().transition() {
                let visual = cover.visual().expect("active fade");
                levels.insert(visual.level);
            } else {
                assert_eq!(age, 14);
            }
            let frame = state
                .compose_expected_frame()
                .expect("covered sandbox field");
            frame.covered(FULL_RECT).unwrap();
            frame
        };
        sync_live_planes_in_world(app.world_mut()).expect("sync live fade");
        let rgb = driver
            .rerender_and_read_rgb24(&mut app, live_plane_textures_ready, read_sim_clock)
            .expect("live fade capture");
        verify_rgb24_exact(expected.rgb(), &rgb, WIDTH, HEIGHT)
            .unwrap_or_else(|error| panic!("fade at age {age}: {error}"));
    }
    assert_eq!(levels, (0..=7).collect());
    assert_eq!(collect_telemetry(&app), base_telemetry);

    fs::remove_dir_all(&scratch).unwrap();
}
