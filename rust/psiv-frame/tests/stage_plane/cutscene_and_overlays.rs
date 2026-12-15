use std::path::Path;

use psiv_core::{CharId, GameState, PresentationOp, RetailLocation, RetailSave, SceneOp};
use psiv_data::color::cram_rgb;
use psiv_data::{BattleFiles, GameData, PackOverlay};
use psiv_frame::display::{PresentationStyle, red_flash_color};
use psiv_frame::presenter::PresentationState;
use psiv_frame::scene::planes::{PlaneResidency, PlaneStatus, stage_colour};
use psiv_frame::software::{RenderCaches, RenderOptions, RenderResidency, Renderer, Unsupported};
use psiv_frame::stage_plane::StagePlane;
use psiv_frame::surface::Sheet;
use psiv_frame::{HEIGHT, Rect, WIDTH};
use psiv_runtime::{
    Button, DialogueAction, DialogueSignal, Frame as RuntimeFrame, Pad, RuntimeEvent, Session,
};
use serde_json::{Value, json};

use crate::{
    SYNTH_PIC_ART, SYNTH_PIC_SOURCE, SYNTH_PIC_TILE, SYNTH_TREE_ADDR, SandboxPictures, blend_u8,
    build_cutscene_pack, f32_rgba_to_u8, observe_synthetic_frame, pixel, rect_indexed_png,
    sandbox_copy, send_scene_ops,
};

const SYNTH_CAPTION: &str = "  SANDBOX WORLD";

fn add_ship_menu_with_captions(pack: &Path) {
    let manifest_path = pack.join("manifest.json");
    let mut manifest: Value =
        serde_json::from_slice(&std::fs::read(&manifest_path).expect("manifest")).expect("parse");
    let backgrounds: Vec<Value> = (0..8usize)
        .map(|covers| json!({"covers": covers, "file": format!("ship_{covers}.idx")}))
        .collect();
    let palette: Vec<Value> = (0..32u16)
        .map(|slot| {
            let word = (((slot & 7) << 1) | (((slot >> 3) & 3) << 5) | 0x0200).min(0x0EEE);
            json!({"rgb": cram_rgb(word)})
        })
        .collect();
    let windows = vec![
        json!({"id": 5, "x": 1, "y": 1, "width": 16, "height": 6}),
        json!({"id": 6, "x": 20, "y": 6, "width": 10, "height": 3}),
        json!({"id": 7, "x": 20, "y": 6, "width": 10, "height": 5}),
        json!({"id": 8, "x": 20, "y": 6, "width": 10, "height": 7}),
        json!({"id": 9, "x": 20, "y": 6, "width": 10, "height": 9}),
    ];
    let place_windows: Vec<Value> = (0..9)
        .map(|id| json!({"id": id, "x": 3, "y": 12, "width": 6 + id, "height": 3}))
        .collect();
    let captions: Vec<Value> = (0..6u8)
        .map(|world| {
            json!({
                "world": world,
                "text": SYNTH_CAPTION,
                "glyph_count": SYNTH_CAPTION.chars().count(),
                "instant": true
            })
        })
        .collect();
    let record = json!({
        "kind": "ship_menu",
        "format_version": 1,
        "rom_sha256": manifest["rom"]["sha256"],
        "palette": palette,
        "colors": {"dark": [0, 0, 0], "highlight": [252, 252, 252]},
        "windows": windows,
        "place_windows": place_windows,
        "prompt": "WHERE TO?",
        "confirm_suffix": [" WILL BE", "THE TARGET."],
        "names": ["MOTAVIA", "DEZOLIS", "RYKROS", "ZELAN", "KURAN", "CASTLE"],
        "backgrounds": backgrounds,
        "flight_captions": captions
    });
    let bytes = serde_json::to_vec(&record).expect("ship_menu json");
    manifest["ship_menu"] = json!({
        "path": "ship_menu.json",
        "sha256": kit_oracle::sha256(&bytes)
    });
    std::fs::write(pack.join("ship_menu.json"), bytes).expect("write ship_menu");
    std::fs::write(
        &manifest_path,
        serde_json::to_vec_pretty(&manifest).expect("manifest encode"),
    )
    .expect("write manifest");
    for covers in 0..8u8 {
        std::fs::write(
            pack.join(format!("ship_{covers}.idx")),
            vec![1 + covers; WIDTH * HEIGHT],
        )
        .expect("write ship idx");
    }
}

#[test]
fn a_missing_opening_image_keeps_the_opaque_backdrop_but_cannot_certify_it() {
    let (dir, overlay) = build_cutscene_pack("stage-missing-opening", true);
    std::fs::remove_file(dir.path().join("presentation/opening_background.png")).unwrap();
    let session = Session::start(GameData::load_overlay(&overlay).unwrap())
        .field()
        .unwrap();
    let mut state = PresentationState::default();
    state.configure_manifest(&overlay);
    state.enter_field(&session);
    let assets = SandboxPictures::new(overlay.clone());
    send_scene_ops(
        &mut state,
        &session,
        &assets,
        vec![SceneOp::LoadTitleImage {
            art: 0,
            mapping: 0,
            width: 40,
            height: 16,
            vram: 0,
        }],
    );
    assert!(state.opening_visible());
    let mut plane = StagePlane::new();
    plane
        .configure(session.runtime().dialogue_pack(), &overlay)
        .unwrap();
    let data = session.runtime().data();
    let verdict = Renderer::load(data, &overlay).unwrap().compose_frame(
        &state,
        &mut RenderCaches::load(data, &overlay).unwrap(),
        &session,
        &overlay,
        RenderOptions::default(),
    );
    assert!(
        matches!(verdict,Err(Unsupported::Art(ref reason)) if reason.contains("opening")),
        "{:?}",
        verdict.err()
    );
    let out = plane.sync_stage(
        &state,
        &session,
        PresentationStyle::Retail,
        &overlay,
        &mut &overlay,
    );
    assert!(!out.diagnostics.errors.is_empty());
    let PlaneStatus::Ready {
        surface,
        changed: true,
    } = out.status
    else {
        panic!("missing art exposed the field")
    };
    let [r, g, b] = stage_colour(Some(state.cram()));
    assert!(
        surface
            .rgba()
            .as_chunks::<4>()
            .0
            .iter()
            .all(|p| *p == [r, g, b, 255])
    );
}

#[test]
fn malformed_panel_manifest_does_not_hide_the_independent_opening_image() {
    let (dir, overlay) = build_cutscene_pack("stage-opening-manifest", false);
    let session = Session::start(GameData::load_overlay(&overlay).unwrap())
        .field()
        .unwrap();
    let mut state = PresentationState::default();
    state.enter_field(&session);
    let assets = SandboxPictures::new(overlay.clone());
    send_scene_ops(
        &mut state,
        &session,
        &assets,
        vec![SceneOp::LoadTitleImage {
            art: 0,
            mapping: 0,
            width: 40,
            height: 16,
            vram: 0,
        }],
    );
    std::fs::write(dir.path().join("presentation/panels.json"), b"{").unwrap();
    let mut plane = StagePlane::new();
    assert!(
        plane
            .configure(session.runtime().dialogue_pack(), &overlay)
            .is_err()
    );
    let out = plane.sync_stage(
        &state,
        &session,
        PresentationStyle::Retail,
        &overlay,
        &mut &overlay,
    );
    let PlaneStatus::Ready { surface, .. } = out.status else {
        panic!("lost opening on manifest error")
    };
    assert_eq!(pixel(surface.rgba(), 4, 45), [30, 60, 90, 255]);
}

#[test]
fn cutscene_z_order_reduce_flashes_live_toggle_and_residency_drop() {
    let (_dir, overlay) = build_cutscene_pack("stage-plane-cutscene", false);
    let data = GameData::load_overlay(&overlay).expect("data loads");
    let assets = SandboxPictures::new(overlay.clone());
    let mut session = Session::start(data).field().expect("field boots");
    let mut state = PresentationState::default();
    assert!(state.configure_manifest(&overlay).is_empty());
    let _ = state.enter_field(&session);

    let mut plane = StagePlane::new();
    plane
        .configure(session.runtime().dialogue_pack(), &overlay)
        .expect("stage plane configures");
    assert_eq!(plane.residency(), RenderResidency::default());

    // Activate Opening + Panels [1, 2] + SceneWindow + Portrait + RunText2 + RedFlash + Picture.
    let ops = vec![
        SceneOp::LoadArt {
            rom_addr: SYNTH_PIC_ART,
            tile: SYNTH_PIC_TILE,
        },
        SceneOp::Presentation(PresentationOp::LoadSceneAsset {
            source_rom_addr: SYNTH_PIC_SOURCE,
            destination_ram: 0xFFFF_8000,
        }),
        SceneOp::LoadTitleImage {
            art: 0,
            mapping: 0,
            width: 40,
            height: 16,
            vram: 0,
        },
        SceneOp::PanelCreate(1),
        SceneOp::PanelCreate(2),
        SceneOp::Presentation(PresentationOp::WindowCreate { render_mode: 1 }),
        SceneOp::Presentation(PresentationOp::DrawPortrait {
            x: 2,
            y: 2,
            width: 2,
            height: 2,
            mapping_rom_addr: 0,
        }),
        SceneOp::SetDialogueTree(SYNTH_TREE_ADDR),
        SceneOp::SetTextColour { colour: 0x0EEE },
        SceneOp::DrawTextToPlane {
            entry: 0,
            plane: 0xFFFF_8000 + 8 * 128 + 8,
            vram: 0x0040,
        },
        SceneOp::DmaPlanes,
    ];
    let mut frame = RuntimeFrame::default();
    frame.events = ops
        .into_iter()
        .map(|op| RuntimeEvent::ScenePresentation {
            op,
            panel_dialogue_mode: false,
        })
        .collect();
    frame.signals = vec![DialogueSignal::Action(DialogueAction::ZioEyesRed)];
    observe_synthetic_frame(&mut state, &session, &assets, frame);
    let mut source = &overlay;

    // Plane-A picture (`z = 1`) syncs and caches lazily.
    let pic = plane.sync_picture(&state, &session, &mut source);
    match pic.status {
        PlaneStatus::Ready { surface, changed } => {
            assert!(changed);
            assert_eq!(pixel(surface.rgba(), 12, 20), [180, 180, 40, 255]);
        }
        PlaneStatus::Hidden => panic!("picture must draw"),
    }
    assert_eq!(plane.residency().picture.images, 1);
    assert!(matches!(
        plane.sync_picture(&state, &session, &mut source).status,
        PlaneStatus::Ready { changed: false, .. }
    ));

    // StagePlane composes the full 6-layer cutscene + text stack in Retail style.
    let tick_before = state.tick();
    let retail = plane.sync_stage(
        &state,
        &session,
        PresentationStyle::Retail,
        &overlay,
        &mut source,
    );
    assert!(retail.diagnostics.errors.is_empty());
    assert!(retail.text_visible);
    let retail_rgba = match retail.status {
        PlaneStatus::Ready { surface, changed } => {
            assert!(changed);
            surface.rgba().to_vec()
        }
        PlaneStatus::Hidden => panic!("cutscene stage must draw"),
    };
    assert!(plane.text_visible());

    // Exact z-order verification:
    // Opening (10, 50) < Panel 1 (25, 55) < Panel 2 (50, 58) < SceneWindow portrait (20, 20)
    // < RedFlash < TextPlane (y = 64..96, x = 32..288).
    let retail_tint = f32_rgba_to_u8(red_flash_color(PresentationStyle::Retail));
    let expected_opening = blend_u8([30, 60, 90], retail_tint);
    let expected_panel1 = blend_u8([200, 40, 40], retail_tint);
    let expected_panel2 = blend_u8([40, 200, 60], retail_tint);
    let expected_portrait = blend_u8([220, 30, 200], retail_tint);
    assert_eq!(
        pixel(&retail_rgba, 10, 50),
        [
            expected_opening[0],
            expected_opening[1],
            expected_opening[2],
            255
        ]
    );
    assert_eq!(
        pixel(&retail_rgba, 25, 55),
        [
            expected_panel1[0],
            expected_panel1[1],
            expected_panel1[2],
            255
        ]
    );
    assert_eq!(
        pixel(&retail_rgba, 50, 58),
        [
            expected_panel2[0],
            expected_panel2[1],
            expected_panel2[2],
            255
        ]
    );
    assert_eq!(
        pixel(&retail_rgba, 20, 20),
        [
            expected_portrait[0],
            expected_portrait[1],
            expected_portrait[2],
            255
        ]
    );
    let retail_slice = retail_rgba.as_slice();
    let bright_text_pixels = (64..80)
        .flat_map(|y| (32..288).map(move |x| pixel(retail_slice, x, y)))
        .filter(|&px| px == [244, 248, 255, 255])
        .count();
    assert!(
        bright_text_pixels > 0,
        "RunText2 ink must composite above RedFlash"
    );

    // Live toggle to ReduceFlashes without advancing PresentationState clock.
    let reduced = plane.sync_stage(
        &state,
        &session,
        PresentationStyle::ReduceFlashes,
        &overlay,
        &mut source,
    );
    assert_eq!(
        state.tick(),
        tick_before,
        "style toggle must not advance tick"
    );
    let reduced_rgba = match reduced.status {
        PlaneStatus::Ready { surface, changed } => {
            assert!(changed, "ReduceFlashes toggle must repaint immediately");
            surface.rgba().to_vec()
        }
        PlaneStatus::Hidden => panic!("reduced-flash stage must draw"),
    };
    let reduced_tint = f32_rgba_to_u8(red_flash_color(PresentationStyle::ReduceFlashes));
    let expected_reduced_opening = blend_u8([30, 60, 90], reduced_tint);
    assert_eq!(
        pixel(&reduced_rgba, 10, 50),
        [
            expected_reduced_opening[0],
            expected_reduced_opening[1],
            expected_reduced_opening[2],
            255
        ]
    );
    assert_ne!(pixel(&retail_rgba, 10, 50), pixel(&reduced_rgba, 10, 50));

    // Repeating with the same style skips repaint.
    assert!(matches!(
        plane
            .sync_stage(
                &state,
                &session,
                PresentationStyle::ReduceFlashes,
                &overlay,
                &mut source,
            )
            .status,
        PlaneStatus::Ready { changed: false, .. }
    ));

    // Teardown drops all scene/text/picture residency to zero.
    send_scene_ops(
        &mut state,
        &session,
        &assets,
        vec![
            SceneOp::InitVramAndCram,
            SceneOp::Presentation(PresentationOp::WindowDestroy { render_mode: 1 }),
            SceneOp::Presentation(PresentationOp::FieldReload { setup: 0, fade: 0 }),
        ],
    );
    for _ in 0..8 {
        observe_synthetic_frame(&mut state, &session, &assets, RuntimeFrame::default());
    }
    let hidden_stage = plane.sync_stage(
        &state,
        &session,
        PresentationStyle::Retail,
        &overlay,
        &mut source,
    );
    assert!(matches!(hidden_stage.status, PlaneStatus::Hidden));
    assert!(!hidden_stage.text_visible);
    let hidden_pic = plane.sync_picture(&state, &session, &mut source);
    assert!(matches!(hidden_pic.status, PlaneStatus::Hidden));
    assert_eq!(
        plane.residency(),
        RenderResidency::default(),
        "all scene/text/picture residency must drop to zero on hide"
    );
    assert!(!plane.has_stage_surface());
    assert!(plane.rgba().is_empty());
    assert_eq!(plane.residency().picture, PlaneResidency::default());

    // Strict `compose_frame` still refuses stale/unobserved sessions.
    let renderer = Renderer::load(session.runtime().data(), &overlay).expect("renderer");
    let mut strict_caches = RenderCaches::load(session.runtime().data(), &overlay).expect("caches");
    let _ = session.frame(Pad::NEUTRAL);
    assert!(
        matches!(
            renderer.compose_frame(
                &state,
                &mut strict_caches,
                &session,
                &overlay,
                RenderOptions::default()
            ),
            Err(Unsupported::Stage(_))
        ),
        "strict compose_frame must continue refusing stale unobserved sessions"
    );
}

#[test]
fn live_cram_and_pack_overlay_swap_invalidate_cached_cutscene_pixels() {
    let (dir, overlay) = build_cutscene_pack("stage-plane-cram-overlay", true);
    let data = GameData::load_overlay(&overlay).expect("data loads");
    let assets = SandboxPictures::new(overlay.clone());
    let mut session = Session::start(data).field().expect("field boots");
    let mut state = PresentationState::default();
    assert!(state.configure_manifest(&overlay).is_empty());
    let _ = state.enter_field(&session);

    for _ in 0..24 {
        let _ = state.step(&mut session, Pad::NEUTRAL, &assets);
    }
    assert!(state.cram().live());

    send_scene_ops(
        &mut state,
        &session,
        &assets,
        vec![SceneOp::PanelCreate(1), SceneOp::DmaPlanes],
    );

    let mut plane = StagePlane::new();
    plane
        .configure(session.runtime().dialogue_pack(), &overlay)
        .expect("configure");
    let mut source = &overlay;

    let lit = plane.sync_stage(
        &state,
        &session,
        PresentationStyle::Retail,
        &overlay,
        &mut source,
    );
    assert_eq!(lit.backdrop_rgb, cram_rgb(0x0246));
    assert_eq!(lit.backdrop_rgb, stage_colour(Some(state.cram())));
    let lit_px = match lit.status {
        PlaneStatus::Ready { surface, changed } => {
            assert!(changed);
            pixel(surface.rgba(), 30, 60)
        }
        PlaneStatus::Hidden => panic!("live panel must draw"),
    };
    let expected_live = cram_rgb(0x000E);
    assert_eq!(
        lit_px,
        [expected_live[0], expected_live[1], expected_live[2], 255]
    );

    // Swap in a modded PackOverlay replacing panel_a.png and reconfigure:
    // config_revision bump drops residency and paints the overlaid pixels.
    let mod_dir = psiv_testkit::scratch_dir("stage-plane-mod-overlay");
    psiv_testkit::editable_copy(dir.path(), mod_dir.path());
    std::fs::write(
        mod_dir.join("presentation/panel_a.png"),
        rect_indexed_png(
            WIDTH as u32,
            HEIGHT as u32,
            Rect::new(20, 48, 80, 60),
            3,
            [20, 220, 230],
            255,
        ),
    )
    .expect("mod panel_a");
    let mod_overlay = PackOverlay::base(mod_dir.path());
    let mut mod_source = &mod_overlay;

    // Unlit pack overlay check: use an unlit state so baked mod colors show directly.
    let unlit_dir = build_cutscene_pack("stage-plane-unlit-overlay", false);
    let unlit_data = GameData::load_overlay(&unlit_dir.1).expect("unlit data");
    let unlit_session = Session::start(unlit_data).field().expect("unlit field");
    let unlit_assets = SandboxPictures::new(unlit_dir.1.clone());
    let mut unlit_state = PresentationState::default();
    assert!(unlit_state.configure_manifest(&unlit_dir.1).is_empty());
    let _ = unlit_state.enter_field(&unlit_session);
    send_scene_ops(
        &mut unlit_state,
        &unlit_session,
        &unlit_assets,
        vec![SceneOp::PanelCreate(1), SceneOp::DmaPlanes],
    );

    plane
        .configure(unlit_session.runtime().dialogue_pack(), &unlit_dir.1)
        .expect("reconfigure base");
    let mut base_src = &unlit_dir.1;
    let base_px = match plane
        .sync_stage(
            &unlit_state,
            &unlit_session,
            PresentationStyle::Retail,
            &unlit_dir.1,
            &mut base_src,
        )
        .status
    {
        PlaneStatus::Ready { surface, changed } => {
            assert!(changed);
            pixel(surface.rgba(), 30, 60)
        }
        PlaneStatus::Hidden => panic!("base unlit panel must draw"),
    };
    assert_eq!(base_px, [200, 40, 40, 255]);

    plane
        .configure(unlit_session.runtime().dialogue_pack(), &mod_overlay)
        .expect("reconfigure mod");
    assert_eq!(plane.residency(), RenderResidency::default());
    let mod_px = match plane
        .sync_stage(
            &unlit_state,
            &unlit_session,
            PresentationStyle::Retail,
            &mod_overlay,
            &mut mod_source,
        )
        .status
    {
        PlaneStatus::Ready { surface, changed } => {
            assert!(changed);
            pixel(surface.rgba(), 30, 60)
        }
        PlaneStatus::Hidden => panic!("mod unlit panel must draw"),
    };
    assert_eq!(mod_px, [20, 220, 230, 255]);
}

#[test]
fn flight_caption_draws_live_hides_picture_and_keeps_strict_compose_refusal() {
    let (dir, overlay) = build_cutscene_pack("stage-plane-flight-caption", false);
    add_ship_menu_with_captions(dir.path());
    let data = GameData::load_overlay(&overlay).expect("data");
    let renderer = Renderer::load(&data, &overlay).expect("renderer");
    let mut caches = RenderCaches::load(&data, &overlay).expect("caches");
    let battle_files = BattleFiles::load_overlay(&overlay).expect("battle files");
    let assets = SandboxPictures::new(overlay.clone());

    let mut game = GameState::new();
    game.set_party([Some(CharId(0)), None, None, None, None]);
    let mut session = Session::start(data)
        .from_save(RetailSave {
            snapshot: game.snapshot(),
            location: RetailLocation {
                world_index: 0,
                map_index_2: 0x11,
                map_index: 0x10,
                char_x: 12 * 16,
                char_y: 8 * 16,
            },
        })
        .expect("town boot");
    session.enable_battles(&battle_files).expect("battles");

    let mut state = PresentationState::default();
    assert!(state.configure_manifest(&overlay).is_empty());
    let _ = state.enter_field(&session);

    let mut plane = StagePlane::new();
    plane
        .configure(session.runtime().dialogue_pack(), &overlay)
        .expect("configure");
    let mut source = &overlay;

    // Populate plane-A picture residency before entering in-flight mode.
    send_scene_ops(
        &mut state,
        &session,
        &assets,
        vec![
            SceneOp::LoadArt {
                rom_addr: SYNTH_PIC_ART,
                tile: SYNTH_PIC_TILE,
            },
            SceneOp::Presentation(PresentationOp::LoadSceneAsset {
                source_rom_addr: SYNTH_PIC_SOURCE,
                destination_ram: 0xFFFF_8000,
            }),
            SceneOp::DmaPlanes,
        ],
    );
    assert!(matches!(
        plane.sync_picture(&state, &session, &mut source).status,
        PlaneStatus::Ready { changed: true, .. }
    ));
    assert_eq!(plane.residency().picture.images, 1);

    // Advance `$8011` until in-flight hold exposes `flight_caption`.
    assert!(session.debug_start_event(0x8011));
    let mut reached_caption = false;
    for _ in 0..450 {
        let pad = if session.runtime().dialogue_open() {
            Pad::new(Button::Speak)
        } else {
            Pad::NEUTRAL
        };
        let _ = state.step(&mut session, pad, &assets);
        if state.flight_caption().is_some() && state.display().transition().is_none() {
            reached_caption = true;
            break;
        }
    }
    assert!(reached_caption, "sandbox must reach live flight caption");
    assert!(state.hides_field_plane(&session));
    assert!(!state.hides_window_plane(&session));

    // Even if a plane-A picture is visible in state, in-flight mode hides the
    // picture plane and drops its residency while StagePlane renders the live
    // `flight_caption` with stationary reuse.
    send_scene_ops(
        &mut state,
        &session,
        &assets,
        vec![
            SceneOp::LoadArt {
                rom_addr: SYNTH_PIC_ART,
                tile: SYNTH_PIC_TILE,
            },
            SceneOp::Presentation(PresentationOp::LoadSceneAsset {
                source_rom_addr: SYNTH_PIC_SOURCE,
                destination_ram: 0xFFFF_8000,
            }),
            SceneOp::DmaPlanes,
        ],
    );
    assert_eq!(state.picture().visible(), Some(SYNTH_PIC_SOURCE));
    assert!(matches!(
        plane.sync_picture(&state, &session, &mut source).status,
        PlaneStatus::Hidden
    ));
    assert_eq!(plane.residency().picture, PlaneResidency::default());

    let live = plane.sync_stage(
        &state,
        &session,
        PresentationStyle::Retail,
        &overlay,
        &mut source,
    );
    assert!(live.diagnostics.errors.is_empty());
    assert!(live.text_visible);
    assert!(matches!(
        live.status,
        PlaneStatus::Ready { changed: true, .. }
    ));
    assert!(matches!(
        plane
            .sync_stage(
                &state,
                &session,
                PresentationStyle::Retail,
                &overlay,
                &mut source,
            )
            .status,
        PlaneStatus::Ready { changed: false, .. }
    ));

    // Strict `compose_frame` continues refusing exposed flight captions.
    assert_eq!(
        renderer.compose_frame(
            &state,
            &mut caches,
            &session,
            &overlay,
            RenderOptions::default()
        ),
        Err(Unsupported::Mode("flight"))
    );

    plane.invalidate();
    assert_eq!(plane.residency(), RenderResidency::default());
}

#[test]
fn mounted_scene_window_replacement_and_reload_never_serve_stale_pixels() {
    let (_dir, overlay) = sandbox_copy("stage-plane-mounted-window");
    let data = GameData::load_overlay(&overlay).expect("sandbox data");
    let assets = SandboxPictures::new(overlay.clone());
    let session = Session::start(data).field().expect("field boots");

    let mut state = PresentationState::default();
    let _ = state.enter_field(&session);
    let portrait_a = Sheet::from_rgba(8, 8, [10, 200, 30, 255].repeat(64)).expect("portrait A");
    let portrait_b = Sheet::from_rgba(8, 8, [220, 30, 190, 255].repeat(64)).expect("portrait B");
    state.scene_window_mut().load_portrait(Some(portrait_a));

    send_scene_ops(
        &mut state,
        &session,
        &assets,
        vec![
            SceneOp::Presentation(PresentationOp::WindowCreate { render_mode: 1 }),
            SceneOp::Presentation(PresentationOp::DrawPortrait {
                x: 2,
                y: 2,
                width: 1,
                height: 1,
                mapping_rom_addr: 0,
            }),
        ],
    );

    let mut plane = StagePlane::new();
    plane
        .configure(session.runtime().dialogue_pack(), &overlay)
        .expect("stage plane configures");
    let mut source = &overlay;

    let first_px = match plane
        .sync_stage(
            &state,
            &session,
            PresentationStyle::Retail,
            &overlay,
            &mut source,
        )
        .status
    {
        PlaneStatus::Ready { surface, changed } => {
            assert!(changed);
            pixel(surface.rgba(), 16, 16)
        }
        PlaneStatus::Hidden => panic!("mounted scene window must draw"),
    };
    assert_eq!(first_px, [10, 200, 30, 255]);

    assert!(matches!(
        plane
            .sync_stage(
                &state,
                &session,
                PresentationStyle::Retail,
                &overlay,
                &mut source,
            )
            .status,
        PlaneStatus::Ready { changed: false, .. }
    ));

    // Replacing mounted portrait pixels in-place bumps `mounted_revision`.
    let rev_before = state.scene_window().mounted_revision();
    state.scene_window_mut().load_portrait(Some(portrait_b));
    assert_ne!(state.scene_window().mounted_revision(), rev_before);
    let replaced_px = match plane
        .sync_stage(
            &state,
            &session,
            PresentationStyle::Retail,
            &overlay,
            &mut source,
        )
        .status
    {
        PlaneStatus::Ready { surface, changed } => {
            assert!(changed, "replaced mounted portrait must repaint");
            pixel(surface.rgba(), 16, 16)
        }
        PlaneStatus::Hidden => panic!("replaced mounted scene window must draw"),
    };
    assert_eq!(replaced_px, [220, 30, 190, 255]);

    // Mounting custom window tiles and clearing portrait also bumps revision
    // and repaints without stale portrait pixels.
    let strip = Sheet::from_rgba(128, 128, [55, 77, 99, 255].repeat(128 * 128)).expect("strip");
    assert!(
        state
            .scene_window_mut()
            .load_window(&strip, session.runtime().dialogue_pack())
    );
    state.scene_window_mut().load_portrait(None);
    let cleared_portrait_px = match plane
        .sync_stage(
            &state,
            &session,
            PresentationStyle::Retail,
            &overlay,
            &mut source,
        )
        .status
    {
        PlaneStatus::Ready { surface, changed } => {
            assert!(changed, "clearing mounted portrait must repaint");
            pixel(surface.rgba(), 16, 16)
        }
        PlaneStatus::Hidden => panic!("window frame must still draw"),
    };
    assert_ne!(cleared_portrait_px, [220, 30, 190, 255]);

    // Hot-reload (`configure`) drops residency and cleanly redraws next sync.
    plane
        .configure(session.runtime().dialogue_pack(), &overlay)
        .expect("reconfigure succeeds");
    assert_eq!(plane.residency(), RenderResidency::default());
    assert!(!plane.has_stage_surface());
    let after_reload_px = match plane
        .sync_stage(
            &state,
            &session,
            PresentationStyle::Retail,
            &overlay,
            &mut source,
        )
        .status
    {
        PlaneStatus::Ready { surface, changed } => {
            assert!(changed, "post-reload sync must repaint cleanly");
            pixel(surface.rgba(), 16, 16)
        }
        PlaneStatus::Hidden => panic!("reloaded scene window must draw"),
    };
    assert_eq!(after_reload_px, cleared_portrait_px);
}
