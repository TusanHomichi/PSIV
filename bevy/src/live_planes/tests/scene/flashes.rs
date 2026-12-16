use super::layers::{capture_live_exact, observe_field_frame_in_world};
use super::*;

use psiv_data::color::cram_rgb;
use psiv_frame::display::{PresentationStyle, cram_transition_color, poison_flash_color};
use psiv_frame::transitions::TransitionKind;

fn assert_overlay_color(actual: UVec4, expected: [f32; 4], label: &str) {
    assert_eq!(
        actual,
        UVec4::from_array(expected.map(|c| (c * 255.).round() as u32)),
        "{label}: overlay colour"
    );
}

// The normal Hall covers 192×160. A translucent white cover needs a known
// colour behind every pixel, so use the sandbox Town's full-size surface
// and collision grid with the Hall's entrance and encounter configuration.
fn full_size_hall(pack: &Path) {
    use crate::isolation::sha256_hex;
    use serde_json::{Value, json};

    copy_dir_all(&crate::controls::default_sandbox_pack(), pack);
    let read = |path| -> Value { serde_json::from_slice(&fs::read(path).unwrap()).unwrap() };
    let path = pack.join("manifest.json");
    let mut manifest = read(path.clone());
    let maps = manifest["maps"].as_array_mut().unwrap();
    let town = maps.iter().find(|map| map["id"] == 16).unwrap().clone();
    let hall = maps.iter_mut().find(|map| map["id"] == 17).unwrap();
    let input = read(pack.join(town["json"].as_str().unwrap()));
    let output_path = pack.join(hall["json"].as_str().unwrap());
    let mut output = read(output_path.clone());
    for name in ["dimensions", "collision"] {
        output[name] = input[name].clone();
    }
    let bytes = serde_json::to_vec_pretty(&output).unwrap();
    fs::write(output_path, &bytes).unwrap();
    hall["json_sha256"] = json!(sha256_hex(&bytes));
    fs::copy(
        pack.join(town["png"].as_str().unwrap()),
        pack.join(hall["png"].as_str().unwrap()),
    )
    .unwrap();
    for name in [
        "width_cells",
        "height_cells",
        "width_pixels",
        "height_pixels",
        "png_sha256",
    ] {
        hall[name] = town[name].clone();
    }
    fs::write(path, serde_json::to_vec_pretty(&manifest).unwrap()).unwrap();
}

#[test]
#[ignore = "requires software Vulkan (lavapipe) ICD on warm host"]
fn lavapipe_white_cram_hold_matches_retail_and_reduce_flashes_and_recovers() {
    let root = unique_scratch("lavapipe-white-hold");
    let pack = root.join("pack");
    full_size_hall(&pack);
    let scratch = root.join("run");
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
    let mut resource = PsivSessionResource::load(&cfg, &paths).unwrap();
    resource.set_defer_upload_for_test(true);

    let mut app = display_app(resource, DisplayPath::LivePlanes).unwrap();
    let mut driver = OffscreenDriver::finish_app(&mut app).expect("finish headless app");
    driver
        .adapter_receipt()
        .verify(AdapterPolicy::SoftwareVulkan)
        .expect("software Vulkan adapter");
    prepare_live_planes_driver(&mut app, &mut driver).expect("prepare live-planes driver");

    for _ in 0..24 {
        app.world_mut()
            .resource_mut::<PsivSessionResource>()
            .step_with_pad(Pad::NEUTRAL);
    }
    assert!(
        app.world()
            .resource::<PsivSessionResource>()
            .presenter()
            .display()
            .transition()
            .is_none(),
        "GameStart wipe must settle before walking to SandboxHall"
    );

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
        app.world_mut()
            .resource_mut::<PsivSessionResource>()
            .step_with_pad(Pad::new(Button::Up));
    }
    assert_eq!(
        app.world()
            .resource::<PsivSessionResource>()
            .session()
            .runtime()
            .map_id()
            .0,
        0x011,
        "walking Up through the SandboxTown doorway reaches SandboxHall"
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
        app.world_mut()
            .resource_mut::<PsivSessionResource>()
            .step_with_pad(Pad::NEUTRAL);
    }
    assert!(
        app.world()
            .resource::<PsivSessionResource>()
            .presenter()
            .display()
            .transition()
            .is_none(),
        "SandboxHall doorway fade must settle before pacing for a battle"
    );

    let mut saw_white_hold = false;
    'battle: for leg in 0..160 {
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
            Button::Right
        } else {
            Button::Left
        };
        for _ in 0..16 {
            let neutral = {
                let state = app.world().resource::<PsivSessionResource>();
                state.presenter().stage().loading() || state.session().battle_active()
            };
            let pad = if neutral { Pad::NEUTRAL } else { Pad::new(key) };
            app.world_mut()
                .resource_mut::<PsivSessionResource>()
                .step_with_pad(pad);
            let state = app.world().resource::<PsivSessionResource>();
            if state.session().runtime().battle_entry_screen() == Some(0x0eee)
                && !state.presenter().battle_active()
            {
                let cover = state
                    .presenter()
                    .display()
                    .transition()
                    .expect("white hold must install an AboveWindows cover");
                assert_eq!(cover.kind(), TransitionKind::Screen(0x0eee));
                saw_white_hold = true;
                break 'battle;
            }
        }
    }
    assert!(
        saw_white_hold,
        "expected bright CRAM battle entry hold in SandboxHall"
    );

    let clock = read_sim_clock(app.world());
    let mut options = app
        .world()
        .resource::<PsivSessionResource>()
        .render_options();
    assert_eq!(options.style, PresentationStyle::Retail);
    let white_rgb = cram_rgb(0x0eee);
    let white_frame = white_rgb.repeat(WIDTH * HEIGHT);
    let mut retail = None;
    let mut reduced = None;
    for style in [
        PresentationStyle::Retail,
        PresentationStyle::ReduceFlashes,
        PresentationStyle::Retail,
    ] {
        options.style = style;
        app.world_mut()
            .resource_mut::<PsivSessionResource>()
            .set_render_options(options);
        let label = format!("white CRAM hold {style:?}");
        let rgb = capture_live_exact(&mut app, &mut driver, &label);
        let snap = snapshot_live_planes(app.world());
        assert_eq!(snap.active_transition_rects, 1, "{label}");
        assert_eq!(snap.transition_z, Some(ABOVE_WINDOWS_COVER_Z), "{label}");
        assert!(
            snap.field_visible,
            "{label}: field stays visible beneath cover"
        );
        assert_eq!(
            read_sim_clock(app.world()),
            clock,
            "{label}: clock advanced"
        );
        let camera = app.world().resource::<LivePlaneEntities>().camera;
        let screen = app.world().entity(camera).get::<ScreenLayers>().unwrap();
        assert_eq!(
            screen.bounds,
            UVec4::new(0, 0, WIDTH as u32, HEIGHT as u32),
            "{label}"
        );
        assert_overlay_color(
            screen.cover,
            cram_transition_color(white_rgb, style),
            &label,
        );
        if style == PresentationStyle::Retail {
            assert_eq!(rgb, white_frame, "{label}: opaque retail white hold");
            match retail.as_ref() {
                Some(first) => assert_eq!(&rgb, first, "{label}: redraw recovery"),
                None => retail = Some(rgb),
            }
        } else {
            assert_ne!(rgb, white_frame, "{label}: ReduceFlashes must attenuate");
            reduced = Some(rgb);
        }
    }
    assert_ne!(retail.unwrap(), reduced.unwrap());

    fs::remove_dir_all(&root).unwrap();
}

#[test]
#[ignore = "requires software Vulkan (lavapipe) ICD on warm host"]
fn lavapipe_poison_flash_over_visible_field_matches_styles_and_recovers() {
    let pack = crate::controls::default_sandbox_pack();
    let scratch = unique_scratch("lavapipe-poison-flash");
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
    let mut driver = OffscreenDriver::finish_app(&mut app).expect("finish headless app");
    driver
        .adapter_receipt()
        .verify(AdapterPolicy::SoftwareVulkan)
        .expect("software Vulkan adapter");
    prepare_live_planes_driver(&mut app, &mut driver).expect("prepare live-planes driver");

    for _ in 0..24 {
        app.world_mut()
            .resource_mut::<PsivSessionResource>()
            .step_with_pad(Pad::NEUTRAL);
    }
    let baseline = capture_live_exact(&mut app, &mut driver, "visible field baseline");
    let snap = snapshot_live_planes(app.world());
    assert!(snap.field_visible);
    assert!(!snap.poison_flash_visible);
    assert_eq!(snap.active_transition_rects, 0);
    let colors: std::collections::BTreeSet<[u8; 3]> =
        baseline.as_chunks::<3>().0.iter().copied().collect();
    assert!(
        colors.len() > 1,
        "poison flash baseline must be visible synthetic art ({} colours)",
        colors.len()
    );

    observe_field_frame_in_world(app.world_mut(), vec![RuntimeEvent::FieldPoisonFlash]);
    assert!(
        app.world()
            .resource::<PsivSessionResource>()
            .presenter()
            .display()
            .poison_flash()
    );

    let clock = read_sim_clock(app.world());
    let mut options = app
        .world()
        .resource::<PsivSessionResource>()
        .render_options();
    assert_eq!(options.style, PresentationStyle::Retail);
    let mut retail = None;
    let mut reduced = None;
    for style in [
        PresentationStyle::Retail,
        PresentationStyle::ReduceFlashes,
        PresentationStyle::Retail,
    ] {
        options.style = style;
        app.world_mut()
            .resource_mut::<PsivSessionResource>()
            .set_render_options(options);
        let label = format!("poison flash {style:?}");
        let rgb = capture_live_exact(&mut app, &mut driver, &label);
        let snap = snapshot_live_planes(app.world());
        assert!(snap.field_visible, "{label}");
        assert!(snap.poison_flash_visible, "{label}");
        assert_eq!(snap.active_transition_rects, 0, "{label}");
        assert_eq!(
            read_sim_clock(app.world()),
            clock,
            "{label}: clock advanced"
        );
        let camera = app.world().resource::<LivePlaneEntities>().camera;
        let screen = app.world().entity(camera).get::<ScreenLayers>().unwrap();
        assert_overlay_color(screen.fills[0], poison_flash_color(style), &label);
        if style == PresentationStyle::Retail {
            assert!(
                rgb.as_chunks::<3>().0.iter().all(|&px| px == [255, 0, 0]),
                "{label}: opaque retail poison flash"
            );
            match retail.as_ref() {
                Some(first) => assert_eq!(&rgb, first, "{label}: redraw recovery"),
                None => retail = Some(rgb),
            }
        } else {
            let retail_rgb = retail.as_ref().expect("retail flash captured first");
            assert_ne!(rgb, baseline, "{label}: reduced flash must blend over art");
            assert_ne!(&rgb, retail_rgb, "{label}: must differ from retail");
            reduced = Some(rgb);
        }
    }
    assert_ne!(retail.unwrap(), reduced.unwrap());

    check_screen_order_and_clipping(&mut app, &mut driver);
    fs::remove_dir_all(&scratch).unwrap();
}

// Exercise the camera pass in isolation. Real poison and battle entry do
// not coincide, so force all three fills into the same frame and put the
// retail viewport off-centre, with unused pixels on each side.
fn check_screen_order_and_clipping(app: &mut App, driver: &mut OffscreenDriver) {
    use bevy::camera::Viewport;
    let camera = app.world().resource::<LivePlaneEntities>().camera;
    let clock = read_sim_clock(app.world());
    let read = |app: &mut App, driver: &mut OffscreenDriver| {
        driver
            .rerender_and_read_rgb24(app, live_plane_textures_ready, read_sim_clock)
            .unwrap()
    };
    let viewport = Viewport {
        physical_position: UVec2::new(14, 26),
        physical_size: UVec2::new(160, 112),
        ..Default::default()
    };
    app.world_mut().get_mut::<Camera>(camera).unwrap().viewport = Some(viewport);
    *app.world_mut().get_mut::<ScreenLayers>(camera).unwrap() = ScreenLayers::default();
    let mut expected = read(app, driver);
    {
        let mut screen = app.world_mut().get_mut::<ScreenLayers>(camera).unwrap();
        screen.display(psiv_frame::display::DisplayOverlays {
            poison_flash: Some([1.0, 0.0, 0.0, 1.0]),
            display_off: Some([49, 88, 121]),
        });
        screen.cover(psiv_frame::Rect::new(0, 40, 320, 28), [151, 98, 173, 158]);
    }
    // A blacked-out display replaces the flash. Only the band covers it.
    for y in 26..138 {
        let color = if (46..60).contains(&y) {
            [112, 94, 153]
        } else {
            [49, 88, 121]
        };
        for x in 14..174 {
            let at = (y * WIDTH + x) * 3;
            expected[at..at + 3].copy_from_slice(&color);
        }
    }
    verify_rgb24_exact(&expected, &read(app, driver), WIDTH, HEIGHT)
        .expect("camera viewport, band or fill order");
    app.world_mut().get_mut::<Camera>(camera).unwrap().viewport = None;
    let restored = capture_live_exact(app, driver, "after removing viewport and manual fills");
    assert!(
        restored
            .as_chunks::<3>()
            .0
            .iter()
            .all(|&px| px == [255, 0, 0])
    );
    assert_eq!(read_sim_clock(app.world()), clock);
}
