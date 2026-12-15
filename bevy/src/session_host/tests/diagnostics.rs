use super::*;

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

fn build_non_gpu_live_app(resource: PsivSessionResource) -> App {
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

fn new_frame_texture(images: &mut Assets<Image>) -> FrameTexture {
    let w = NonZeroU32::new(WIDTH as u32).unwrap();
    let h = NonZeroU32::new(HEIGHT as u32).unwrap();
    let image = create_rgb_upload_image(images, w, h).unwrap();
    FrameTexture {
        image,
        width: w,
        height: h,
    }
}

#[test]
fn battle_sheet_failure_latches_and_fails_closed_while_sandbox_battle_renders() {
    // 1. Positive control: normal sandbox battle renders cleanly despite
    // non-fatal sandbox bounds/CRAM diagnostics (no sheet read errors).
    let ok_pack = crate::controls::default_sandbox_pack();
    let ok_scratch = unique_scratch("battle-sheet-ok");
    let ok_paths = IsolatedPaths::create(&ok_pack, &ok_scratch).unwrap();
    let ok_cfg = BootConfig {
        pack_dir: ok_pack,
        scratch_dir: ok_scratch.clone(),
        start_at_title: false,
        enable_battles: true,
        mount_battle_stage: true,
        attach_save_store: false,
        seed_slot_0: None,
        display_path: DisplayPath::LivePlanes,
    };
    let mut ok_res = PsivSessionResource::load(&ok_cfg, &ok_paths).unwrap();
    ok_res.start_mounted_debug_battle_for_test(0);
    assert_eq!(ok_res.latched_step_error(), None);
    assert!(ok_res.session().battle_active());
    assert!(ok_res.presenter().battle_active());
    assert!(
        !ok_res.battle_art_diagnostics().is_empty(),
        "sandbox battle should retain non-fatal bounds/palette diagnostics"
    );
    let mut ok_app = build_non_gpu_live_app(ok_res);
    sync_live_planes_in_world(ok_app.world_mut()).expect("healthy sandbox battle syncs cleanly");
    assert!(snapshot_live_planes(ok_app.world()).stage_visible);
    fs::remove_dir_all(&ok_scratch).unwrap();

    // 2. Negative control: missing battle enemy sheet PNG latches error,
    // aborts the unmountable battle, survives subsequent ticks and dirty
    // resets, and fails closed on both strict and live-planes paths.
    let bad_root = unique_scratch("battle-sheet-missing");
    let bad_pack = bad_root.join("pack");
    copy_dir_all(&crate::controls::default_sandbox_pack(), &bad_pack);
    fs::remove_file(bad_pack.join("battle/art/enemies/slime.png")).unwrap();
    let bad_scratch = bad_root.join("scratch");
    let bad_paths = IsolatedPaths::create(&bad_pack, &bad_scratch).unwrap();
    let bad_cfg = BootConfig {
        pack_dir: bad_pack,
        scratch_dir: bad_scratch,
        start_at_title: false,
        enable_battles: true,
        mount_battle_stage: true,
        attach_save_store: false,
        seed_slot_0: None,
        display_path: DisplayPath::LivePlanes,
    };
    let mut bad_res = PsivSessionResource::load(&bad_cfg, &bad_paths).unwrap();
    bad_res.start_mounted_debug_battle_for_test(0);
    let latched = bad_res
        .latched_step_error()
        .expect("missing battle sheet must latch step error")
        .to_owned();
    assert!(
        latched.contains("slime.png"),
        "expected missing slime.png in latched error, got: {latched}"
    );
    assert!(
        !bad_res.session().battle_active(),
        "unmountable battle must abort instead of leaving a broken battle active"
    );

    // Subsequent clean ticks, mark_frame_dirty, and invalidate_caches must not clear the latch.
    bad_res.step_with_pad(Pad::NEUTRAL);
    bad_res.mark_frame_dirty();
    bad_res.invalidate_caches();
    assert_eq!(bad_res.latched_step_error(), Some(latched.as_str()));
    assert!(bad_res.needs_sync());

    // Strict sync fails closed and clears stale pixels.
    let mut images = Assets::<Image>::default();
    let frame_tex = new_frame_texture(&mut images);
    clear_rgba8_image(
        &mut images,
        &frame_tex.image,
        frame_tex.width,
        frame_tex.height,
        [44, 55, 66, 255],
    )
    .unwrap();
    let strict_err = sync_frame_into_assets(&mut bad_res, &frame_tex, &mut images)
        .expect_err("latched battle sheet error must fail strict sync");
    assert_eq!(strict_err, latched);
    assert_eq!(
        images.get(&frame_tex.image).unwrap().data.as_deref(),
        Some([0u8, 0, 0, 255].repeat(WIDTH * HEIGHT).as_slice())
    );

    // Live-planes sync also fails closed and clears all four planes.
    let mut bad_app = build_non_gpu_live_app(bad_res);
    let live_err = sync_live_planes_in_world(bad_app.world_mut())
        .expect_err("latched battle sheet error must fail live-planes sync");
    assert_eq!(live_err, latched);
    assert!(live_plane_textures_are_clear(bad_app.world()));

    fs::remove_dir_all(&bad_root).unwrap();
}

#[test]
fn runtime_battle_fault_and_title_failure_latch_across_subsequent_ticks_and_dirty_resets() {
    let pack = crate::controls::default_sandbox_pack();

    let assert_latched = |mut state: PsivSessionResource, needle: &str| {
        let err = state
            .latched_step_error()
            .expect("synthetic failure must latch")
            .to_owned();
        assert!(
            err.contains(needle),
            "expected {needle:?} in latched error, got: {err}"
        );

        state.step_with_pad(Pad::NEUTRAL);
        state.mark_frame_dirty();
        assert_eq!(state.latched_step_error(), Some(err.as_str()));
        assert!(state.needs_sync());

        let mut images = Assets::<Image>::default();
        let frame_tex = new_frame_texture(&mut images);
        clear_rgba8_image(
            &mut images,
            &frame_tex.image,
            frame_tex.width,
            frame_tex.height,
            [12, 34, 56, 255],
        )
        .unwrap();
        let sync_err = sync_frame_into_assets(&mut state, &frame_tex, &mut images)
            .expect_err("latched step error must fail sync_frame_into_assets");
        assert_eq!(sync_err, err);
        assert_eq!(
            images.get(&frame_tex.image).unwrap().data.as_deref(),
            Some([0u8, 0, 0, 255].repeat(WIDTH * HEIGHT).as_slice())
        );

        let display_err = display_app(state, DisplayPath::StrictCompose)
            .expect_err("display_app must refuse a latched PsivSessionResource");
        assert_eq!(display_err, err);
    };

    // 1. Runtime effects.errors (SceneMissing).
    let scratch_scene = unique_scratch("latch-scene-err");
    let paths_scene = IsolatedPaths::create(&pack, &scratch_scene).unwrap();
    let mut res_scene = PsivSessionResource::load(
        &BootConfig {
            pack_dir: pack.clone(),
            scratch_dir: scratch_scene.clone(),
            start_at_title: false,
            enable_battles: false,
            mount_battle_stage: false,
            attach_save_store: false,
            seed_slot_0: None,
            display_path: DisplayPath::StrictCompose,
        },
        &paths_scene,
    )
    .unwrap();
    let mut frame = RuntimeFrame::default();
    frame.mode = FrameMode::Field;
    frame.events = vec![RuntimeEvent::SceneMissing { event: 0x00FF }];
    res_scene.observe_synthetic_frame_for_test(frame);
    assert_latched(res_scene, "0xff");
    fs::remove_dir_all(&scratch_scene).unwrap();

    // 2. Battle fault (effects.battle.fault).
    let scratch_battle = unique_scratch("latch-battle-fault");
    let paths_battle = IsolatedPaths::create(&pack, &scratch_battle).unwrap();
    let mut res_battle = PsivSessionResource::load(
        &BootConfig {
            pack_dir: pack.clone(),
            scratch_dir: scratch_battle.clone(),
            start_at_title: false,
            enable_battles: true,
            mount_battle_stage: true,
            attach_save_store: false,
            seed_slot_0: None,
            display_path: DisplayPath::StrictCompose,
        },
        &paths_battle,
    )
    .unwrap();
    let mut frame = RuntimeFrame::default();
    frame.mode = FrameMode::Field;
    frame.battle = Some(BattleFrame {
        fault: Some("synthetic battle fault".into()),
        ..BattleFrame::default()
    });
    res_battle.observe_synthetic_frame_for_test(frame);
    assert_latched(res_battle, "synthetic battle fault");
    fs::remove_dir_all(&scratch_battle).unwrap();

    // 3. Title failure (effects.title.failure).
    let scratch_title = unique_scratch("latch-title-failure");
    let paths_title = IsolatedPaths::create(&pack, &scratch_title).unwrap();
    let mut res_title = PsivSessionResource::load(
        &BootConfig {
            pack_dir: pack,
            scratch_dir: scratch_title.clone(),
            start_at_title: true,
            enable_battles: false,
            mount_battle_stage: false,
            attach_save_store: false,
            seed_slot_0: None,
            display_path: DisplayPath::StrictCompose,
        },
        &paths_title,
    )
    .unwrap();
    let mut frame = RuntimeFrame::default();
    frame.mode = FrameMode::Title;
    frame.title = Some(TitleFrame {
        view: None,
        entered: None,
        erased: None,
        failure: Some(TitleFailure::NewGame("synthetic title failure".into())),
        sound_request: None,
    });
    res_title.observe_synthetic_frame_for_test(frame);
    assert_latched(res_title, "synthetic title failure");
    fs::remove_dir_all(&scratch_title).unwrap();
}

#[test]
fn from_capture_parts_latches_boot_battle_diagnostics_and_display_app_refuses() {
    let pack_dir = crate::controls::default_sandbox_pack();
    let pack = PackOverlay::base(&pack_dir);
    let data = GameData::load(&pack_dir).unwrap();
    let session = Session::start(data).field().unwrap();
    let mut presenter = PresentationState::default();
    let boot_effects = presenter.enter_field(&session);

    let battle_assets = HostBattleAssets::new(pack.clone());
    battle_assets
        .invalid_art("synthetic boot stage art failure".into())
        .unwrap();

    let resource = PsivSessionResource::from_capture_parts(
        session,
        pack,
        battle_assets,
        presenter,
        RenderOptions::default(),
        boot_effects,
    );
    let latched = resource
        .latched_step_error()
        .expect("boot battle diagnostics must latch in from_capture_parts")
        .to_owned();
    assert!(
        latched.contains("synthetic boot stage art failure"),
        "unexpected boot latch: {latched}"
    );
    let err = display_app(resource, DisplayPath::LivePlanes)
        .expect_err("display_app must refuse boot-latched capture resource");
    assert_eq!(err, latched);
}

#[test]
fn the_next_pad_after_an_unmounted_encounter_goes_to_the_field() {
    let scratch = unique_scratch("unmounted-recovery");
    let pack = crate::controls::default_sandbox_pack();
    let paths = IsolatedPaths::create(&pack, &scratch).unwrap();
    let cfg = BootConfig {
        pack_dir: pack,
        scratch_dir: scratch.clone(),
        start_at_title: false,
        enable_battles: true,
        mount_battle_stage: false,
        attach_save_store: false,
        seed_slot_0: None,
        display_path: DisplayPath::StrictCompose,
    };
    let mut state = PsivSessionResource::load(&cfg, &paths).unwrap();
    for _ in 0..22 {
        state.step_with_pad(Pad::NEUTRAL);
    }
    for _ in 0..300 {
        if state.session().runtime().map_id().0 == crate::controls::SANDBOX_HALL_MAP {
            break;
        }
        state.step_with_pad(Pad::new(Button::Up));
    }
    assert_eq!(
        state.session().runtime().map_id().0,
        crate::controls::SANDBOX_HALL_MAP
    );
    'walk: for leg in 0..160 {
        let target_x = if leg % 2 == 0 { 4 } else { 6 };
        let direction = if state.session().runtime().state().cell().x < target_x {
            Button::Right
        } else {
            Button::Left
        };
        for _ in 0..16 {
            state.step_with_pad(Pad::new(direction));
            if state.session().battle_active() {
                break 'walk;
            }
        }
    }
    assert!(state.session().battle_active());
    assert!(state.last_effects().unwrap().battle.abort_battle);
    assert_eq!(
        state.compose_expected_frame(),
        Err(Unsupported::Mode("battle").to_string())
    );
    let tick = state.presenter().tick();
    state.step_with_pad(Pad::NEUTRAL);
    assert!(
        !state.session().battle_active(),
        "the next input advanced an invisible battle"
    );
    assert_eq!(state.presenter().tick(), tick + 1);
    assert_eq!(state.last_frame_mode(), Some(FrameMode::Field));
    assert!(state.presenter().is_synced_with(state.session()));
    // SandboxHall has twelve by ten 16-pixel cells. Check every one,
    // then compare the entire image, including the surrounding margin.
    let expected = state.compose_expected_frame().unwrap();
    expected
        .covered(crate::controls::SANDBOX_HALL_RECT)
        .unwrap();
    assert_eq!(state.compose_warm_frame().unwrap(), expected);
    fs::remove_dir_all(&scratch).unwrap();
}
