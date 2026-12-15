use super::*;

#[test]
fn z_order_stack_and_perturbations_hold_across_backdrop_picture_panels_window_flash_text_and_covers()
 {
    let scratch = build_synthetic_pack(false);
    let (overlay, assets, mut session, renderer, mut caches, mut state) =
        load_host(scratch.path(), false, BTreeMap::new());
    let _ = state.enter_field(&session);

    // Advance past the GameStart wipe so the field settles cleanly.
    for _ in 0..20 {
        let _ = state.step(&mut session, Pad::NEUTRAL, &assets);
    }
    let settled_field = renderer
        .compose_frame(
            &state,
            &mut caches,
            &session,
            &overlay,
            RenderOptions::default(),
        )
        .expect("settled field composes");

    // 1. Pre-DMA staged panel MUST NOT draw or perturb the field frame.
    send_scene_ops(&mut state, &session, &assets, vec![SceneOp::PanelCreate(1)]);
    let pre_dma = renderer
        .compose_frame(
            &state,
            &mut caches,
            &session,
            &overlay,
            RenderOptions::default(),
        )
        .expect("pre-DMA field composes");
    assert_eq!(pre_dma, settled_field, "staged panel must not draw pre-DMA");
    assert_eq!(caches.residency().panels.images, 0);

    // 2. DMA panel 1, then panel 2: panel 2 overwrites overlap (40..90, 20..50)
    //    while panel 1 remains visible at (15, 15) and field remains outside.
    send_scene_ops(
        &mut state,
        &session,
        &assets,
        vec![SceneOp::PanelCreate(2), SceneOp::DmaPlanes],
    );
    let stacked = renderer
        .compose_frame(
            &state,
            &mut caches,
            &session,
            &overlay,
            RenderOptions::default(),
        )
        .expect("stacked panels compose");
    assert_eq!(stacked.pixel(15, 15), Some([200, 40, 40]));
    assert_eq!(stacked.pixel(50, 30), Some([40, 200, 40]));
    assert_eq!(stacked.pixel(100, 30), Some([40, 200, 40]));
    assert_eq!(caches.residency().panels.images, 2);

    // Perturbation: reverse stack order (panel 2 under panel 1) flips the
    // overlap pixel (50, 30) from green to red.
    send_scene_ops(
        &mut state,
        &session,
        &assets,
        vec![
            SceneOp::PanelDestroyAll,
            SceneOp::PanelCreate(2),
            SceneOp::PanelCreate(1),
            SceneOp::DmaPlanes,
        ],
    );
    let reversed = renderer
        .compose_frame(
            &state,
            &mut caches,
            &session,
            &overlay,
            RenderOptions::default(),
        )
        .expect("reversed panels compose");
    assert_eq!(reversed.pixel(50, 30), Some([200, 40, 40]));
    assert_ne!(reversed, stacked);

    // 3. InitVramAndCram blanks VRAM/map and clears panels, exposing VDP
    //    backdrop (black when unlit) across all 320x224 pixels; residency drops.
    send_scene_ops(
        &mut state,
        &session,
        &assets,
        vec![SceneOp::InitVramAndCram],
    );
    let blanked = renderer
        .compose_frame(
            &state,
            &mut caches,
            &session,
            &overlay,
            RenderOptions::default(),
        )
        .expect("blanked stage composes");
    blanked.covered(FULL).expect("backdrop covers 320x224");
    assert_eq!(blanked.pixel(50, 30), Some([0, 0, 0]));
    assert_eq!(caches.residency().panels.images, 0);

    // 4. Plane-A picture (z = 1) draws at (16, 16) over backdrop (z = 0),
    //    and sits UNDER ScenePanels (z = 550).
    send_scene_ops(
        &mut state,
        &session,
        &assets,
        vec![
            SceneOp::LoadArt {
                rom_addr: 0x0012_0000,
                tile: 256,
            },
            SceneOp::Presentation(PresentationOp::LoadSceneAsset {
                source_rom_addr: 0x0012_3400,
                destination_ram: 0xFFFF_8000,
            }),
            SceneOp::DmaPlanes,
        ],
    );
    let pic_only = renderer
        .compose_frame(
            &state,
            &mut caches,
            &session,
            &overlay,
            RenderOptions::default(),
        )
        .expect("picture composes");
    pic_only.covered(FULL).unwrap();
    assert_eq!(pic_only.pixel(20, 20), Some([30, 80, 220]));
    assert_eq!(pic_only.pixel(5, 5), Some([0, 0, 0]));

    // Panel 1 (z = 550) covers picture pixel (20, 20) while leaving picture
    // pixel (20, 60) visible underneath.
    send_scene_ops(
        &mut state,
        &session,
        &assets,
        vec![SceneOp::PanelCreate(1), SceneOp::DmaPlanes],
    );
    let pic_and_panel = renderer
        .compose_frame(
            &state,
            &mut caches,
            &session,
            &overlay,
            RenderOptions::default(),
        )
        .expect("picture + panel compose");
    assert_eq!(pic_and_panel.pixel(20, 20), Some([200, 40, 40]));
    assert_eq!(pic_and_panel.pixel(20, 60), Some([30, 80, 220]));

    // 5. SceneWindow (z = 550, above panels) draws its portrait above panel 1,
    //    and RedFlash (z = 550, above SceneWindow) tints both with exact RGBA.
    send_scene_ops(
        &mut state,
        &session,
        &assets,
        vec![
            SceneOp::Presentation(PresentationOp::WindowCreate { render_mode: 1 }),
            SceneOp::Presentation(PresentationOp::DrawPortrait {
                x: 2,
                y: 2,
                width: 2,
                height: 2,
                mapping_rom_addr: 0,
            }),
        ],
    );
    let with_window = renderer
        .compose_frame(
            &state,
            &mut caches,
            &session,
            &overlay,
            RenderOptions::default(),
        )
        .expect("scene window composes");
    assert_eq!(
        with_window.pixel(20, 20),
        Some([220, 30, 200]),
        "SceneWindow portrait sits above ScenePanels"
    );

    // Fire ZioEyesRed (RedFlash at z = 550) and verify Retail vs ReduceFlashes
    // render-time style without mutating PresentationState.
    observe_synthetic_frame(
        &mut state,
        &session,
        &assets,
        RuntimeFrame {
            mode: FrameMode::Field,
            signals: vec![DialogueSignal::Action(DialogueAction::ZioEyesRed)],
            ..RuntimeFrame::default()
        },
    );
    let tick_before = state.tick();
    let retail_flash = renderer
        .compose_frame(
            &state,
            &mut caches,
            &session,
            &overlay,
            RenderOptions::default(),
        )
        .expect("retail red flash composes");
    let reduced_flash = renderer
        .compose_frame(
            &state,
            &mut caches,
            &session,
            &overlay,
            RenderOptions {
                style: PresentationStyle::ReduceFlashes,
                debug_camp_receipt: None,
            },
        )
        .expect("reduced red flash composes");
    let retail_again = renderer
        .compose_frame(
            &state,
            &mut caches,
            &session,
            &overlay,
            RenderOptions::default(),
        )
        .expect("repeat retail red flash composes");
    assert_eq!(state.tick(), tick_before, "draws never advance clocks");
    assert_eq!(retail_flash, retail_again);
    assert_ne!(retail_flash, reduced_flash);
    assert_eq!(
        retail_flash.pixel(20, 20),
        Some(blend_u8(
            [220, 30, 200],
            f32_rgba_to_u8(red_flash_color(PresentationStyle::Retail))
        ))
    );
    assert_eq!(
        reduced_flash.pixel(20, 20),
        Some(blend_u8(
            [220, 30, 200],
            f32_rgba_to_u8(red_flash_color(PresentationStyle::ReduceFlashes))
        ))
    );

    // 6. OpeningPlane (z = 550) + TextPlane (z = 560) + SceneFadeOut (z = 600):
    //    Text sits ABOVE OpeningPlane and RedFlash, and BELOW SceneFadeOut.
    let tree_addr = session
        .runtime()
        .dialogue_pack()
        .trees
        .trees
        .iter()
        .find_map(|tree| tree.rom_address())
        .expect("sandbox has a dialogue tree with ROM address");
    send_scene_ops(
        &mut state,
        &session,
        &assets,
        vec![
            SceneOp::Presentation(PresentationOp::WindowDestroy { render_mode: 1 }),
            SceneOp::PanelDestroyAll,
            SceneOp::LoadTitleImage {
                art: 0,
                mapping: 0,
                width: 40,
                height: 16,
                vram: 0,
            },
            SceneOp::SetDialogueTree(tree_addr),
            SceneOp::SetTextColour { colour: 0x0EEE },
            SceneOp::DrawTextToPlane {
                entry: 0,
                plane: 0xFFFF_8000 + 8 * 128 + 8,
                vram: 0x0040,
            },
            SceneOp::DmaPlanes,
        ],
    );
    let opening_and_text = renderer
        .compose_frame(
            &state,
            &mut caches,
            &session,
            &overlay,
            RenderOptions::default(),
        )
        .expect("opening + text compose");
    opening_and_text.covered(FULL).unwrap();
    // Opening band row 48 (outside text at row 64) shows olive tinted by red flash
    // (still active on ZioEyesRed).
    let expected_band = blend_u8(
        [90, 120, 50],
        f32_rgba_to_u8(red_flash_color(PresentationStyle::Retail)),
    );
    assert_eq!(opening_and_text.pixel(0, 48), Some(expected_band));
    // Text row (y = 64..80, x = 32..288) has bright white pixels ABOVE red flash!
    let opening_ref = &opening_and_text;
    let text_white_pixels = (64..80)
        .flat_map(|y| (32..288).map(move |x| opening_ref.pixel(x, y).unwrap()))
        .filter(|&rgb| rgb == [244, 248, 255])
        .count();
    assert!(
        text_white_pixels > 0,
        "TextPlane (z=560) must draw sandbox font ink above RedFlash (z=550) and OpeningPlane (z=550)"
    );

    // 7. SceneFadeOut (z = 600) darkens TextPlane (z = 560).
    send_scene_ops(&mut state, &session, &assets, vec![SceneOp::FadeOut]);
    // Step one tick so SceneFadeOut reaches level 1 (non-zero darken).
    observe_synthetic_frame(&mut state, &session, &assets, RuntimeFrame::default());
    let faded_text = renderer
        .compose_frame(
            &state,
            &mut caches,
            &session,
            &overlay,
            RenderOptions::default(),
        )
        .expect("faded text composes");
    let faded_ref = &faded_text;
    let faded_white_pixels = (64..80)
        .flat_map(|y| (32..288).map(move |x| faded_ref.pixel(x, y).unwrap()))
        .filter(|&rgb| rgb == [244, 248, 255])
        .count();
    assert_eq!(
        faded_white_pixels, 0,
        "CoverPlane::Scene (z=600) must darken TextPlane (z=560)"
    );
    assert_ne!(faded_text, opening_and_text);
}

#[test]
fn translucent_opacity_preserves_uncovered_off_map_pixels_while_opaque_panel_covers() {
    let scratch = build_synthetic_pack(false);
    // Replace the sandbox town base picture with a 192x160 clamped map so
    // pixels at x >= 192 or y >= 160 are genuinely off-map (uncovered).
    std::fs::write(
        scratch.join("maps/010_SandboxTown.png"),
        solid_indexed_png(192, 160, 1, [40, 90, 60]),
    )
    .unwrap();
    let (overlay, assets, mut session, renderer, mut caches, mut state) =
        load_host(scratch.path(), false, BTreeMap::new());
    let _ = state.enter_field(&session);

    // Advance past GameStart wipe; camera at (0, 0) leaves (250, 180) off-map.
    for _ in 0..20 {
        let _ = state.step(&mut session, Pad::NEUTRAL, &assets);
    }
    let base = renderer
        .compose_frame(
            &state,
            &mut caches,
            &session,
            &overlay,
            RenderOptions::default(),
        )
        .expect("hall composes");
    base.covered(Rect::new(0, 0, 192, 160)).unwrap();
    assert_eq!(
        base.covered(Rect::new(250, 180, 1, 1)),
        Err(Coverage::Uncovered { x: 250, y: 180 })
    );

    // Translucent panel 3 (alpha 128) + translucent ReduceFlashes poison flash
    // must blend over covered pixels (5, 5) while leaving off-map (250, 180)
    // strictly uncovered!
    observe_synthetic_frame(
        &mut state,
        &session,
        &assets,
        RuntimeFrame {
            mode: FrameMode::Field,
            events: vec![
                RuntimeEvent::ScenePresentation {
                    op: SceneOp::PanelCreate(3),
                    panel_dialogue_mode: false,
                },
                RuntimeEvent::ScenePresentation {
                    op: SceneOp::DmaPlanes,
                    panel_dialogue_mode: false,
                },
                RuntimeEvent::FieldPoisonFlash,
            ],
            ..RuntimeFrame::default()
        },
    );
    let reduced = renderer
        .compose_frame(
            &state,
            &mut caches,
            &session,
            &overlay,
            RenderOptions {
                style: PresentationStyle::ReduceFlashes,
                debug_camp_receipt: None,
            },
        )
        .expect("translucent panel + reduced poison composes");
    reduced.covered(Rect::new(5, 5, 1, 1)).unwrap();
    assert_eq!(
        reduced.covered(Rect::new(250, 180, 1, 1)),
        Err(Coverage::Uncovered { x: 250, y: 180 }),
        "translucent overlays must never fabricate coverage on uncovered pixels"
    );
    let expected_px = blend_u8(
        blend_u8(base.pixel(5, 5).unwrap(), [0, 120, 240, 128]),
        f32_rgba_to_u8(poison_flash_color(PresentationStyle::ReduceFlashes)),
    );
    assert_eq!(reduced.pixel(5, 5), Some(expected_px));

    // Retail poison flash (opaque red) DOES cover all 320x224 pixels!
    let retail_poison = renderer
        .compose_frame(
            &state,
            &mut caches,
            &session,
            &overlay,
            RenderOptions::default(),
        )
        .expect("retail poison covers full frame");
    retail_poison.covered(FULL).unwrap();
    assert_eq!(retail_poison.pixel(250, 180), Some([255, 0, 0]));
}

#[test]
fn scene_picture_survives_rebuild_sprites_over_small_clamped_map() {
    // Rebuilding sprites reveals the map while the lower picture stays live.
    let scratch = build_synthetic_pack(false);
    std::fs::write(
        scratch.join("maps/010_SandboxTown.png"),
        solid_indexed_png(192, 160, 1, [40, 90, 60]),
    )
    .unwrap();
    let (overlay, assets, mut session, renderer, mut caches, mut state) =
        load_host(scratch.path(), false, BTreeMap::new());
    let _ = state.enter_field(&session);
    for _ in 0..20 {
        let _ = state.step(&mut session, Pad::NEUTRAL, &assets);
    }

    // Place a plane-A picture at (200, 16), outside the 192x160 hall map.
    state.register_picture(0x0012_3401, (0x0012_0000, 256));
    caches.register_picture(
        0x0012_3401,
        (0x0012_0000, 256),
        (200, 16),
        "presentation/pic_a.png".into(),
    );
    send_scene_ops(
        &mut state,
        &session,
        &assets,
        vec![
            SceneOp::LoadArt {
                rom_addr: 0x0012_0000,
                tile: 256,
            },
            SceneOp::Presentation(PresentationOp::LoadSceneAsset {
                source_rom_addr: 0x0012_3401,
                destination_ram: 0xFFFF_8000,
            }),
            SceneOp::DmaPlanes,
            SceneOp::Presentation(PresentationOp::RebuildSprites),
        ],
    );
    assert_eq!(state.picture().visible(), Some(0x0012_3401));
    assert!(state.visuals().map_visible());

    let drawn = renderer
        .compose_frame(
            &state,
            &mut caches,
            &session,
            &overlay,
            RenderOptions::default(),
        )
        .expect("picture + small map composes");
    drawn.covered(Rect::new(200, 16, 64, 64)).unwrap();
    // The map still wins on its footprint. Elsewhere the backdrop is visible.
    assert_eq!(drawn.pixel(8, 8), Some([40, 90, 60]));
    assert_eq!(drawn.pixel(319, 223), Some([0, 0, 0]));
    drawn.covered(Rect::new(319, 223, 1, 1)).unwrap();
    assert_eq!(
        drawn.pixel(210, 24),
        Some([30, 80, 220]),
        "z = 1 picture outside small map must not be clobbered by FieldCanvas"
    );
}

#[test]
fn stale_cutscene_layer_on_title_is_not_silently_ignored() {
    // An observed title tick alone cannot dismiss a retained panel.
    let scratch = build_synthetic_pack(false);
    let (overlay, assets, mut session, renderer, mut caches, mut state) =
        load_host(scratch.path(), false, BTreeMap::new());
    let _ = state.enter_field(&session);
    for _ in 0..20 {
        let _ = state.step(&mut session, Pad::NEUTRAL, &assets);
    }
    send_scene_ops(
        &mut state,
        &session,
        &assets,
        vec![SceneOp::PanelCreate(1), SceneOp::DmaPlanes],
    );
    assert!(!state.panels().visible().is_empty());

    // Enter title without take_down_for_title and observe one title tick.
    session.start_title();
    let _ = state.step(&mut session, Pad::NEUTRAL, &assets);
    assert!(session.title().is_some());
    assert!(!state.panels().visible().is_empty());

    assert!(
        renderer
            .compose_frame(
                &state,
                &mut caches,
                &session,
                &overlay,
                RenderOptions::default(),
            )
            .is_err(),
        "stale z = 550 panels above z = 92 title must not be silently dropped"
    );
}
