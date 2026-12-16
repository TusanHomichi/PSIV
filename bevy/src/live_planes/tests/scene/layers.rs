use super::*;

// Synthetic Hall CRAM line 0: backdrop, panel layer A colour 1, map colour 2.
const BACKDROP_WORD: u16 = 0x0246;
const PANEL_WORD: u16 = 0x000E;
const FIELD_WORD: u16 = 0x00E0;
// Hall CRAM line 1 colour 1: the plane-A picture's solid index 17.
const PICTURE_WORD: u16 = 0x0E00;

const PANEL_X: usize = 8;
const PANEL_Y: usize = 8;
const PANEL_WIDTH: usize = 80;
const PANEL_HEIGHT: usize = 80;
const PANEL_SAMPLE: (usize, usize) = (20, 20);

const PICTURE_SOURCE: u32 = 0x0012_3400;
const PICTURE_ART: u32 = 0x0012_0000;
const PICTURE_TILE: u16 = 256;
const PICTURE_X: i32 = 200;
const PICTURE_Y: i32 = 16;
const PICTURE_WIDTH: u32 = 64;
const PICTURE_HEIGHT: u32 = 64;
const PICTURE_SAMPLE: (usize, usize) = (214, 24);

const FIELD_WIDTH: u32 = 192;
const FIELD_HEIGHT: u32 = 160;
const FIELD_SAMPLE: (usize, usize) = (160, 144);
const BACKDROP_SAMPLE: (usize, usize) = (300, 200);

fn install_layer_ramp_pack(pack: &Path) {
    let presentation = pack.join("presentation");
    fs::create_dir_all(&presentation).unwrap();
    let palette = [[0u8, 0, 0]; 64];

    let mut panel_pixels = vec![0u8; WIDTH * HEIGHT];
    for y in PANEL_Y..PANEL_Y + PANEL_HEIGHT {
        for x in PANEL_X..PANEL_X + PANEL_WIDTH {
            panel_pixels[y * WIDTH + x] = 2;
        }
    }
    let panel_png =
        psiv_pack::png::encode_indexed(WIDTH as u32, HEIGHT as u32, &panel_pixels, &palette, &[0])
            .expect("layer panel PNG encodes");
    fs::write(presentation.join("layer_panel.png"), panel_png).unwrap();

    let picture_pixels = vec![17u8; PICTURE_WIDTH as usize * PICTURE_HEIGHT as usize];
    let picture_png = psiv_pack::png::encode_indexed(
        PICTURE_WIDTH,
        PICTURE_HEIGHT,
        &picture_pixels,
        &palette,
        &[],
    )
    .expect("layer picture PNG encodes");
    fs::write(presentation.join("layer_picture.png"), picture_png).unwrap();

    let mut panel_palette = [0u16; 16];
    panel_palette[0] = BACKDROP_WORD;
    panel_palette[1] = PANEL_WORD;
    panel_palette[2] = FIELD_WORD;
    let raw_hex: String = panel_palette
        .iter()
        .map(|word| format!("{word:04X}"))
        .collect();

    let manifest = json!({
        "format_version": 5,
        "opening_background": { "screen_y": 24 },
        "palettes": [
            { "rom_addr": "0x00100000", "words": 16, "raw_hex": raw_hex }
        ],
        "panels": [
            {
                "id": 1,
                "png": "presentation/layer_panel.png",
                "art_tile_a": 0,
                "palette_a": "0x00100000",
                "art_tile_b": 65535,
                "palette_b": null
            }
        ],
        "portraits": [],
        "scene_pictures": [
            {
                "source_rom_addr": format!("{PICTURE_SOURCE:#010x}"),
                "art": format!("{PICTURE_ART:#010x}"),
                "art_tile": PICTURE_TILE,
                "screen_x": PICTURE_X,
                "screen_y": PICTURE_Y,
                "png": "presentation/layer_picture.png"
            }
        ],
        "temporary_objects": []
    });
    fs::write(
        presentation.join("panels.json"),
        serde_json::to_vec_pretty(&manifest).unwrap(),
    )
    .unwrap();

    // The sandbox normally bakes sprite colours. A live palette needs
    // an explicit line for every actor the Hall can draw.
    for name in ["npcs", "party"] {
        let path = pack.join(format!("sprites/{name}.json"));
        let mut actors: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        for sheet in actors["sheets"].as_array_mut().unwrap() {
            sheet["palette"] = json!({"cram_line": 2});
        }
        fs::write(path, serde_json::to_vec_pretty(&actors).unwrap()).unwrap();
    }
    let hall_json = pack.join("maps/011_SandboxHall.json");
    let mut hall: serde_json::Value =
        serde_json::from_slice(&fs::read(&hall_json).unwrap()).unwrap();
    let mut words = vec![0u16; 64];
    words[0] = BACKDROP_WORD;
    words[1] = PANEL_WORD;
    words[2] = FIELD_WORD;
    words[17] = PICTURE_WORD;
    words[33..48].fill(0x0eee);
    hall["map_update_palette"] = json!(words);
    fs::write(&hall_json, serde_json::to_vec_pretty(&hall).unwrap()).unwrap();

    let map_pixels = vec![2u8; FIELD_WIDTH as usize * FIELD_HEIGHT as usize];
    let map_png =
        psiv_pack::png::encode_indexed(FIELD_WIDTH, FIELD_HEIGHT, &map_pixels, &palette, &[])
            .expect("layer field map PNG encodes");
    fs::write(pack.join("maps/011_SandboxHall.png"), map_png).unwrap();
}

fn darken_rgb(rgb: [u8; 3], level: u8) -> [u8; 3] {
    assert!(level <= 7);
    let keep = u16::from(7 - level);
    rgb.map(|channel| ((u16::from(channel) * keep + 3) / 7) as u8)
}

fn rgb24_pixel(rgb: &[u8], (x, y): (usize, usize)) -> [u8; 3] {
    let offset = (y * WIDTH + x) * 3;
    [rgb[offset], rgb[offset + 1], rgb[offset + 2]]
}

fn assert_layer_pixels(
    label: &str,
    rgb: &[u8],
    stage: [u8; 3],
    picture: [u8; 3],
    field: [u8; 3],
    backdrop: [u8; 3],
) {
    assert_eq!(
        rgb24_pixel(rgb, PANEL_SAMPLE),
        stage,
        "{label}: stage pixel"
    );
    assert_eq!(
        rgb24_pixel(rgb, PICTURE_SAMPLE),
        picture,
        "{label}: picture pixel"
    );
    assert_eq!(
        rgb24_pixel(rgb, FIELD_SAMPLE),
        field,
        "{label}: field pixel"
    );
    assert_eq!(
        rgb24_pixel(rgb, BACKDROP_SAMPLE),
        backdrop,
        "{label}: backdrop pixel"
    );
}

pub(super) fn observe_field_frame_in_world(world: &mut World, events: Vec<RuntimeEvent>) {
    let mut state = world.resource_mut::<PsivSessionResource>();
    let mut frame = RuntimeFrame::default();
    frame.mode = FrameMode::Field;
    frame.events = events;
    state.observe_synthetic_frame_for_test(frame);
}

pub(super) fn capture_live_exact(
    app: &mut App,
    driver: &mut OffscreenDriver,
    label: &str,
) -> Vec<u8> {
    sync_live_planes_in_world(app.world_mut())
        .unwrap_or_else(|error| panic!("{label}: live sync failed: {error}"));
    let expected = app
        .world()
        .resource::<PsivSessionResource>()
        .compose_expected_frame()
        .unwrap_or_else(|error| panic!("{label}: software compose failed: {error}"));
    expected
        .covered(FULL_RECT)
        .unwrap_or_else(|error| panic!("{label}: software coverage failed: {error:?}"));
    let rgb = driver
        .rerender_and_read_rgb24(app, live_plane_textures_ready, read_sim_clock)
        .unwrap_or_else(|error| panic!("{label}: GPU readback failed: {error}"));
    verify_rgb24_exact(expected.rgb(), &rgb, WIDTH, HEIGHT)
        .unwrap_or_else(|error| panic!("{label}: GPU/software RGB mismatch: {error}"));
    rgb
}

#[test]
#[ignore = "requires software Vulkan (lavapipe) ICD on warm host"]
fn lavapipe_scene_and_field_ramps_transfer_layers_and_recover() {
    let root = unique_scratch("lavapipe-layer-ramps");
    let pack = root.join("pack");
    copy_dir_all(&crate::controls::default_sandbox_pack(), &pack);
    install_layer_ramp_pack(&pack);
    let scratch = root.join("scratch");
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

    let doorway = app
        .world()
        .resource::<PsivSessionResource>()
        .presenter()
        .display()
        .transition()
        .expect("map change starts the doorway cover");
    assert_eq!(
        doorway.kind(),
        psiv_frame::transitions::TransitionKind::Doorway
    );
    assert!(
        doorway.visual().is_none(),
        "doorway cover is uncovered at age 0"
    );

    {
        let resource = app.world().resource::<PsivSessionResource>();
        let cram = resource.session().runtime().cram();
        assert!(cram.live, "synthetic Hall palette must be live");
        assert_eq!(cram.words[0], BACKDROP_WORD);
        assert_eq!(cram.words[1], PANEL_WORD);
        assert_eq!(cram.words[2], FIELD_WORD);
        assert_eq!(cram.words[17], PICTURE_WORD);
    }

    let stage_base = psiv_data::color::cram_rgb(PANEL_WORD);
    let picture_base = psiv_data::color::cram_rgb(PICTURE_WORD);
    let field_base = psiv_data::color::cram_rgb(FIELD_WORD);
    let backdrop_base = psiv_data::color::cram_rgb(BACKDROP_WORD);
    assert_eq!(stage_base, [238, 0, 0]);
    assert_eq!(picture_base, [0, 0, 238]);
    assert_eq!(field_base, [0, 238, 0]);
    assert_eq!(backdrop_base, [98, 68, 32]);
    assert_ne!(backdrop_base, [0, 0, 0]);

    let picture_commands = || {
        [
            SceneOp::LoadArt {
                rom_addr: PICTURE_ART,
                tile: PICTURE_TILE,
            },
            SceneOp::Presentation(PresentationOp::LoadSceneAsset {
                source_rom_addr: PICTURE_SOURCE,
                destination_ram: 0xFFFF_8000,
            }),
        ]
    };
    let mut scene = Vec::from(picture_commands());
    scene.extend([
        SceneOp::PanelCreate(1),
        SceneOp::DmaPlanes,
        SceneOp::Presentation(PresentationOp::RebuildSprites),
    ]);
    send_scene_ops_in_world(app.world_mut(), scene, false);

    // The doorway sits below the stage. The following teleport covers
    // all four layers. Capture both held ticks, opaque black, the first
    // returning doorway step and both clear frames on one set of textures.
    use psiv_frame::transitions::TransitionKind;
    let mut baseline: Option<Vec<u8>> = None;
    let mut stable_stage_uploads = None;
    for (kind, last) in [
        (TransitionKind::Doorway, 80),
        (TransitionKind::SceneFadeOut, 14),
    ] {
        let covers_stage = kind == TransitionKind::SceneFadeOut;
        for age in u8::from(!covers_stage)..=last {
            if covers_stage || age != 1 {
                let events = if age == 0 {
                    vec![RuntimeEvent::TeleportFadeOut]
                } else {
                    Vec::new()
                };
                observe_field_frame_in_world(app.world_mut(), events);
            }
            if (14..68).contains(&age) && !covers_stage {
                continue;
            }
            let label = format!("{kind:?} age {age}");
            let state = app.world().resource::<PsivSessionResource>();
            let cover = state.presenter().display().transition();
            let level = if age == last {
                assert!(cover.is_none(), "{label} must have cleared");
                0
            } else {
                let level = if age < 14 {
                    age.div_ceil(2)
                } else {
                    7 - (age - 67).div_ceil(2)
                };
                let cover = cover.expect("active cover");
                assert_eq!(cover.kind(), kind, "{label}");
                let visual = cover.visual().expect("visible transition");
                assert_eq!(visual.level, level, "{label}");
                assert_eq!(
                    visual.black_ramp().is_some(),
                    (1..7).contains(&level),
                    "{label}"
                );
                level
            };
            let rgb = capture_live_exact(&mut app, &mut driver, &label);
            let snap = snapshot_live_planes(app.world());
            assert!(
                snap.stage_visible && snap.picture_visible && snap.field_visible,
                "{label}"
            );
            if !covers_stage {
                let uploads = snap.counters.stage_uploads;
                assert_eq!(
                    uploads,
                    *stable_stage_uploads.get_or_insert(uploads),
                    "{label}: doorway must leave the stage texture untouched"
                );
            }
            // Only the opaque level has a black sprite. The six partial
            // levels transfer the original channel bytes before upload.
            let z = if covers_stage {
                SCENE_COVER_Z
            } else {
                FIELD_COVER_Z
            };
            assert_eq!(
                snap.active_transition_rects,
                usize::from(level == 7),
                "{label}"
            );
            assert_eq!(snap.transition_z, (level == 7).then_some(z), "{label}");
            let backdrop = darken_rgb(backdrop_base, level);
            let clear = if level == 7 { backdrop_base } else { backdrop };
            assert_ne!(clear, [0; 3], "{label}");
            assert_eq!(snap.clear_color_rgb, clear, "{label}");
            assert_layer_pixels(
                &label,
                &rgb,
                if covers_stage {
                    darken_rgb(stage_base, level)
                } else {
                    stage_base
                },
                darken_rgb(picture_base, level),
                darken_rgb(field_base, level),
                backdrop,
            );
            if level == 0 {
                assert_eq!(baseline.get_or_insert_with(|| rgb.clone()), &rgb, "{label}");
            }
        }
    }

    // Loading a plane-A picture after InitVramAndCram leaves the map
    // and sprites blank until the game explicitly rebuilds them.
    let mut blanked = vec![SceneOp::InitVramAndCram];
    blanked.extend(picture_commands());
    blanked.push(SceneOp::DmaPlanes);
    send_scene_ops_in_world(app.world_mut(), blanked, true);
    let rgb = capture_live_exact(&mut app, &mut driver, "picture over blanked field");
    let snap = snapshot_live_planes(app.world());
    assert!(snap.picture_visible && !snap.field_visible);
    assert_eq!(rgb24_pixel(&rgb, PICTURE_SAMPLE), picture_base);
    assert_eq!(rgb24_pixel(&rgb, FIELD_SAMPLE), backdrop_base);

    send_scene_ops_in_world(
        app.world_mut(),
        vec![SceneOp::Presentation(PresentationOp::RebuildSprites)],
        true,
    );
    let rgb = capture_live_exact(&mut app, &mut driver, "field restored under picture");
    let snap = snapshot_live_planes(app.world());
    assert!(snap.picture_visible && snap.field_visible);
    assert_eq!(rgb24_pixel(&rgb, PICTURE_SAMPLE), picture_base);
    assert_eq!(rgb24_pixel(&rgb, FIELD_SAMPLE), field_base);

    fs::remove_dir_all(&root).unwrap();
}
