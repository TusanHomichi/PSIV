use super::*;

#[test]
fn paint_between_syncs_does_not_leave_stale_cached_surface() {
    let mut words_a = [0u16; 64];
    words_a[0] = 0x0222;
    words_a[1] = 0x000E; // red
    let cram_a = live_cram(words_a, 1);

    let mut words_b = words_a;
    words_b[1] = 0x0E00; // blue (backdrop word 0 stays identical)
    let cram_b = live_cram(words_b, 2);

    let mut scratch = Surface::default();
    let mut art = MemoryArt::default();

    // ScenePanels: pixel index 2 reads layer A colour 1 (CRAM slot 1).
    art.insert(
        "p.png",
        indexed_png_with_alpha(1, 1, &[2], &[[9, 9, 9]; 3], &[0, 255, 255]),
    );
    let mut panels = ScenePanels::default();
    panels.register(1, "p.png".into(), IndexLayout::Panel { a: 0, b: 1 });
    assert!(panels.create(1));
    panels.dma();
    let PlaneStatus::Ready { surface, changed } = panels.sync(Some(&cram_a), &mut art).unwrap()
    else {
        panic!("expected initial panel sync");
    };
    assert!(changed);
    assert_eq!(pixel(surface, 0, 0), [238, 0, 0, 255]);
    assert!(panels.paint(Some(&cram_b), &mut scratch, &mut art).unwrap());
    assert_eq!(pixel(&scratch, 0, 0), [0, 0, 238, 255]);
    let PlaneStatus::Ready { surface, changed } = panels.sync(Some(&cram_b), &mut art).unwrap()
    else {
        panic!("expected repainted panel sync after paint");
    };
    assert!(changed);
    assert_eq!(pixel(surface, 0, 0), [0, 0, 238, 255]);
    let PlaneStatus::Ready { changed, .. } = panels.sync(Some(&cram_b), &mut art).unwrap() else {
        panic!("expected cached panel sync");
    };
    assert!(!changed);
    assert_eq!(art.loads("p.png"), 1);

    // ScenePictureLayer: pixel index 1 reads plane CRAM slot 1.
    let plane_png = indexed_png_with_alpha(1, 1, &[1], &[[9, 9, 9]; 2], &[]);
    art.insert("pic.png", plane_png.clone());
    art.insert("open.png", plane_png);
    let mut picture = ScenePictureLayer::default();
    picture.register(0x1000, (0x2000, 1), (0, 0), "pic.png".into());
    picture.consume(
        &SceneOp::Presentation(PresentationOp::LoadSceneAsset {
            source_rom_addr: 0x1000,
            destination_ram: 0xFFFF_0000,
        }),
        |_, _| true,
    );
    picture.consume(&SceneOp::DmaPlanes, |_, _| true);
    let PlaneStatus::Ready { surface, changed } = picture.sync(Some(&cram_a), &mut art).unwrap()
    else {
        panic!("expected initial picture sync");
    };
    assert!(changed);
    assert_eq!(pixel(surface, 0, 0), [238, 0, 0, 255]);
    assert!(
        picture
            .paint(Some(&cram_b), &mut scratch, &mut art)
            .unwrap()
    );
    assert_eq!(pixel(&scratch, 0, 0), [0, 0, 238, 255]);
    let PlaneStatus::Ready { surface, changed } = picture.sync(Some(&cram_b), &mut art).unwrap()
    else {
        panic!("expected repainted picture sync after paint");
    };
    assert!(changed);
    assert_eq!(pixel(surface, 0, 0), [0, 0, 238, 255]);
    let PlaneStatus::Ready { changed, .. } = picture.sync(Some(&cram_b), &mut art).unwrap() else {
        panic!("expected cached picture sync");
    };
    assert!(!changed);
    assert_eq!(art.loads("pic.png"), 1);

    // OpeningPlane: backdrop word 0 stays unchanged while band colour changes in `paint`.
    let mut opening = OpeningPlane::default();
    opening.set_screen_y(0);
    opening.load_background("open.png".into());
    opening.begin();
    let PlaneStatus::Ready { surface, changed } = opening.sync(Some(&cram_a), &mut art).unwrap()
    else {
        panic!("expected initial opening sync");
    };
    assert!(changed);
    assert_eq!(pixel(surface, 0, 0), [238, 0, 0, 255]);
    assert_eq!(pixel(surface, 0, 200), [32, 32, 32, 255]);
    assert!(
        opening
            .paint(Some(&cram_b), &mut scratch, &mut art)
            .unwrap()
    );
    assert_eq!(pixel(&scratch, 0, 0), [0, 0, 238, 255]);
    let PlaneStatus::Ready { surface, changed } = opening.sync(Some(&cram_b), &mut art).unwrap()
    else {
        panic!("expected repainted opening sync after paint");
    };
    assert!(changed);
    assert_eq!(pixel(surface, 0, 0), [0, 0, 238, 255]);
    let PlaneStatus::Ready { changed, .. } = opening.sync(Some(&cram_b), &mut art).unwrap() else {
        panic!("expected cached opening sync");
    };
    assert!(!changed);
    assert_eq!(art.loads("open.png"), 1);
}

#[test]
fn mixed_live_and_baked_panels_with_distinct_lines_and_reload_invalidation() {
    let mut panels = ScenePanels::default();
    let mut art = MemoryArt::default();
    let p1_v1 = indexed_png_with_alpha(3, 1, &[2, 0, 0], &[[1, 1, 1]; 19], &[0, 255, 255]);
    let p1_v2 = indexed_png_with_alpha(3, 1, &[18, 0, 0], &[[1, 1, 1]; 19], &[0, 255, 255]);
    let p2_rgba = rgba_png(3, 1, &[0, 0, 0, 0, 77, 88, 99, 255, 0, 0, 0, 0]);
    let p3_png = indexed_png_with_alpha(3, 1, &[0, 0, 2], &[[2, 2, 2]; 3], &[0, 255, 255]);

    art.insert("p1.png", p1_v1);
    art.insert("p2_mod.png", p2_rgba);
    art.insert("p3.png", p3_png);

    panels.register(1, "p1.png".into(), IndexLayout::Panel { a: 0, b: 1 });
    panels.register(2, "p2_mod.png".into(), IndexLayout::Panel { a: 2, b: 3 });
    panels.register(3, "p3.png".into(), IndexLayout::Panel { a: 2, b: 2 });
    assert!(panels.create(1));
    assert!(panels.create(2));
    assert!(panels.create(3));
    panels.dma();

    let mut words = [0u16; 64];
    words[1] = 0x000E; // line 0 colour 1: red
    words[17] = 0x00EE; // line 1 colour 1: yellow
    words[33] = 0x00E0; // line 2 colour 1: green
    let mut cram = live_cram(words, 1);

    let PlaneStatus::Ready { surface, changed } = panels.sync(Some(&cram), &mut art).unwrap()
    else {
        panic!("expected mixed panel plane");
    };
    assert!(changed);
    assert_eq!(art.loads("p1.png"), 1);
    assert_eq!(pixel(surface, 0, 0), [238, 0, 0, 255]);
    assert_eq!(pixel(surface, 1, 0), [77, 88, 99, 255]);
    assert_eq!(pixel(surface, 2, 0), [0, 238, 0, 255]);

    // Mutating only unused line 3 skips repaint across all three panels.
    words[49] = 0x0EEE;
    cram.update(true, &words, 2);
    let PlaneStatus::Ready { changed, .. } = panels.sync(Some(&cram), &mut art).unwrap() else {
        panic!("expected cached mixed plane");
    };
    assert!(!changed);

    // Mutating only line 2 repaints panel 3 while preserving panel 1 (line 0) and baked panel 2.
    words[33] = 0x0E00; // blue
    cram.update(true, &words, 3);
    let PlaneStatus::Ready { surface, changed } = panels.sync(Some(&cram), &mut art).unwrap()
    else {
        panic!("expected line-2 repaint");
    };
    assert!(changed);
    assert_eq!(pixel(surface, 0, 0), [238, 0, 0, 255]);
    assert_eq!(pixel(surface, 1, 0), [77, 88, 99, 255]);
    assert_eq!(pixel(surface, 2, 0), [0, 0, 238, 255]);

    // Reload invalidation drops all resident art and surface so updated pack art loads on sync.
    art.insert("p1.png", p1_v2);
    panels.invalidate();
    assert_eq!(panels.residency(), PlaneResidency::default());
    let PlaneStatus::Ready { surface, changed } = panels.sync(Some(&cram), &mut art).unwrap()
    else {
        panic!("expected reloaded panel plane");
    };
    assert!(changed);
    assert_eq!(art.loads("p1.png"), 2);
    assert_eq!(pixel(surface, 0, 0), [238, 238, 0, 255]);
    assert_eq!(pixel(surface, 1, 0), [77, 88, 99, 255]);
    assert_eq!(pixel(surface, 2, 0), [0, 0, 238, 255]);

    // ScenePictureLayer and OpeningPlane also drop residency on `invalidate` and reload cleanly.
    let pic_v1 = indexed_png_with_alpha(1, 1, &[1], &[[1, 1, 1]; 3], &[]);
    let pic_v2 = indexed_png_with_alpha(1, 1, &[17], &[[1, 1, 1]; 18], &[]);
    art.insert("pic.png", pic_v1.clone());
    art.insert("open.png", pic_v1);

    let mut picture = ScenePictureLayer::default();
    picture.register(0x1000, (0x2000, 1), (0, 0), "pic.png".into());
    picture.consume(
        &SceneOp::Presentation(PresentationOp::LoadSceneAsset {
            source_rom_addr: 0x1000,
            destination_ram: 0xFFFF_0000,
        }),
        |_, _| true,
    );
    picture.consume(&SceneOp::DmaPlanes, |_, _| true);
    let PlaneStatus::Ready { surface, changed } = picture.sync(Some(&cram), &mut art).unwrap()
    else {
        panic!("expected picture v1");
    };
    assert!(changed);
    assert_eq!(pixel(surface, 0, 0), [238, 0, 0, 255]);

    let mut opening = OpeningPlane::default();
    opening.set_screen_y(0);
    opening.load_background("open.png".into());
    opening.begin();
    let PlaneStatus::Ready { surface, changed } = opening.sync(Some(&cram), &mut art).unwrap()
    else {
        panic!("expected opening v1");
    };
    assert!(changed);
    assert_eq!(pixel(surface, 0, 0), [238, 0, 0, 255]);

    art.insert("pic.png", pic_v2.clone());
    art.insert("open.png", pic_v2);
    picture.invalidate();
    opening.invalidate();
    assert_eq!(picture.residency(), PlaneResidency::default());
    assert_eq!(opening.residency(), PlaneResidency::default());
    let PlaneStatus::Ready { surface, changed } = picture.sync(Some(&cram), &mut art).unwrap()
    else {
        panic!("expected picture v2");
    };
    assert!(changed);
    assert_eq!(pixel(surface, 0, 0), [238, 238, 0, 255]);
    let PlaneStatus::Ready { surface, changed } = opening.sync(Some(&cram), &mut art).unwrap()
    else {
        panic!("expected opening v2");
    };
    assert!(changed);
    assert_eq!(pixel(surface, 0, 0), [238, 238, 0, 255]);
    assert_eq!(art.loads("pic.png"), 2);
    assert_eq!(art.loads("open.png"), 2);
}

/// Fail-before control: registering dozens of panels, scene pictures and an
/// opening background and playing many scenes in sequence must keep residency
/// strictly bounded by the currently visible state (never retaining baked or
/// live surfaces across scenes, and returning to zero bytes on title/field).
#[test]
fn bounded_residency_across_many_scenes_transitions_and_teardowns() {
    const PANEL_COUNT: u16 = 48;
    const PICTURE_COUNT: u32 = 16;
    const TILE_W: u32 = 32;
    const TILE_H: u32 = 32;
    const LIVE_BYTES: usize = (TILE_W * TILE_H) as usize * 6;
    const BAKED_BYTES: usize = (TILE_W * TILE_H) as usize * 4;
    const SURFACE_BYTES: usize = WIDTH * HEIGHT * 4;

    let scratch = psiv_testkit::scratch_dir("scene-planes-bounded-residency");
    fs::create_dir_all(scratch.join("presentation")).unwrap();

    let indexed_tile = indexed_png_with_alpha(
        TILE_W,
        TILE_H,
        &vec![2u8; (TILE_W * TILE_H) as usize],
        &[[10, 20, 30]; 4],
        &[0, 255, 255, 255],
    );
    let baked_tile =
        png::encode_rgb(TILE_W, TILE_H, &vec![77u8; (TILE_W * TILE_H * 3) as usize]).unwrap();
    let plane_indexed_tile = indexed_png_with_alpha(
        TILE_W,
        TILE_H,
        &vec![1u8; (TILE_W * TILE_H) as usize],
        &[[12, 34, 56]; 4],
        &[],
    );

    let mut panels = ScenePanels::default();
    for id in 0..PANEL_COUNT {
        let rel = format!("presentation/panel_{id:03}.png");
        let bytes = if id % 4 == 0 {
            &baked_tile
        } else {
            &indexed_tile
        };
        fs::write(scratch.join(&rel), bytes).unwrap();
        panels.register(id, rel, IndexLayout::Panel { a: 0, b: 1 });
    }

    let mut pictures = ScenePictureLayer::default();
    for index in 0..PICTURE_COUNT {
        let source = 0x10_0000 + index * 0x100;
        let rel = format!("presentation/pic_{index:02}.png");
        let bytes = if index % 3 == 0 {
            &baked_tile
        } else {
            &plane_indexed_tile
        };
        fs::write(scratch.join(&rel), bytes).unwrap();
        pictures.register(source, (source + 1, 0x10), (0, 0), rel);
    }

    fs::write(scratch.join(OPENING_BACKGROUND_PATH), &plane_indexed_tile).unwrap();
    let mut opening = OpeningPlane::default();
    opening.load_background(OPENING_BACKGROUND_PATH.to_owned());

    let pack = PackOverlay::base(&scratch);
    let mut source = CountingPack::new(&pack);

    // Inactive / title state after registering all 48 panels + 16 pictures + opening:
    // zero bytes resident and zero file reads/decodes.
    assert_eq!(panels.residency(), PlaneResidency::default());
    assert_eq!(pictures.residency(), PlaneResidency::default());
    assert_eq!(opening.residency(), PlaneResidency::default());
    assert_eq!(panels.sync(None, &mut source).unwrap(), PlaneStatus::Hidden);
    assert_eq!(
        pictures.sync(None, &mut source).unwrap(),
        PlaneStatus::Hidden
    );
    assert_eq!(
        opening.sync(None, &mut source).unwrap(),
        PlaneStatus::Hidden
    );
    assert_eq!(source.total_loads(), 0);

    let mut words = [0u16; 64];
    words[0] = 0x0222;
    words[1] = 0x000E;
    let cram = live_cram(words, 1);

    // Opening stage: resident only between begin() and end(), drops to zero on title return.
    for _ in 0..2 {
        opening.begin();
        assert!(matches!(
            opening.sync(Some(&cram), &mut source).unwrap(),
            PlaneStatus::Ready { changed: true, .. }
        ));
        assert_eq!(
            opening.residency(),
            PlaneResidency {
                images: 1,
                image_bytes: LIVE_BYTES,
                surface_bytes: SURFACE_BYTES,
            }
        );
        opening.end();
        assert_eq!(opening.residency(), PlaneResidency::default());
    }

    // Play 24 consecutive scenes visiting all 48 panels in stacks up to 4 deep
    // (alternating live CRAM and unlit CRAM). Residency stays strictly bounded
    // by the current visible stack and never holds both live and baked copies.
    let mut peak_images = 0usize;
    let mut peak_image_bytes = 0usize;
    for scene in 0..24u16 {
        let base = (scene * 2) % PANEL_COUNT;
        let ids = [
            base,
            (base + 1) % PANEL_COUNT,
            (base + 2) % PANEL_COUNT,
            (base + 3) % PANEL_COUNT,
        ];
        for &id in &ids {
            assert!(panels.create(id));
        }
        panels.dma();
        let active_cram = (scene % 3 != 0).then_some(&cram);
        assert!(matches!(
            panels.sync(active_cram, &mut source).unwrap(),
            PlaneStatus::Ready { changed: true, .. }
        ));
        let res = panels.residency();
        peak_images = peak_images.max(res.images);
        peak_image_bytes = peak_image_bytes.max(res.image_bytes);
        assert_eq!(res.images, 4);
        assert_eq!(res.surface_bytes, SURFACE_BYTES);
        let expected_bytes: usize = ids
            .iter()
            .map(|&id| {
                if active_cram.is_some() && id % 4 != 0 {
                    LIVE_BYTES
                } else {
                    BAKED_BYTES
                }
            })
            .sum();
        assert_eq!(res.image_bytes, expected_bytes);

        // Alternate teardown paths: staged clear + DMA vs immediate destroy_all.
        if scene % 2 == 0 {
            panels.stage_clear();
            assert_eq!(panels.residency().images, 4);
            panels.dma();
        } else {
            panels.destroy_all();
        }
        assert_eq!(panels.residency(), PlaneResidency::default());
    }
    assert_eq!(peak_images, 4);
    assert!(peak_image_bytes <= 4 * LIVE_BYTES);

    // Cycle through all 16 scene pictures: at most 1 picture resident, evicted
    // immediately on every transition and teardown.
    for index in 0..PICTURE_COUNT {
        let src = 0x10_0000 + index * 0x100;
        let op = SceneOp::Presentation(PresentationOp::LoadSceneAsset {
            source_rom_addr: src,
            destination_ram: 0xFFFF_0000,
        });
        assert_eq!(
            pictures.consume(&op, |_, _| true),
            PictureChange::Staged(src)
        );
        assert_eq!(
            pictures.consume(&SceneOp::DmaPlanes, |_, _| true),
            PictureChange::Dma
        );
        // Previous picture was dropped immediately at DMA before this picture even drew.
        assert_eq!(pictures.residency().images, 0);
        assert!(matches!(
            pictures.sync(Some(&cram), &mut source).unwrap(),
            PlaneStatus::Ready { changed: true, .. }
        ));
        let expected_bytes = if index % 3 == 0 {
            BAKED_BYTES
        } else {
            LIVE_BYTES
        };
        assert_eq!(
            pictures.residency(),
            PlaneResidency {
                images: 1,
                image_bytes: expected_bytes,
                surface_bytes: SURFACE_BYTES,
            }
        );
    }
    // Check all four picture teardown paths leave zero bytes resident.
    pictures.consume(
        &SceneOp::Presentation(PresentationOp::ClearPlanes),
        |_, _| true,
    );
    assert_eq!(pictures.residency().images, 1);
    pictures.consume(&SceneOp::DmaPlanes, |_, _| true);
    assert_eq!(pictures.residency(), PlaneResidency::default());

    let src0 = 0x10_0000;
    let stage0 = SceneOp::Presentation(PresentationOp::LoadSceneAsset {
        source_rom_addr: src0,
        destination_ram: 0xFFFF_0000,
    });
    for teardown in [
        Some(SceneOp::InitVramAndCram),
        Some(SceneOp::Presentation(PresentationOp::ReloadMapChunks)),
        None,
    ] {
        pictures.consume(&stage0, |_, _| true);
        pictures.consume(&SceneOp::DmaPlanes, |_, _| true);
        assert!(matches!(
            pictures.sync(Some(&cram), &mut source).unwrap(),
            PlaneStatus::Ready { .. }
        ));
        assert_eq!(pictures.residency().images, 1);
        match teardown {
            Some(op) => {
                pictures.consume(&op, |_, _| true);
            }
            None => pictures.clear(),
        }
        assert_eq!(pictures.residency(), PlaneResidency::default());
    }
}

/// Fail-before control: steady-state repeated draws (across CRAM updates,
/// live/unlit baked mod art, retained panel IDs, skipped draws and missing art)
/// perform zero steady I/O or decoding.
#[test]
fn no_steady_io_or_decoding_across_repeated_draws_retained_ids_skipped_draws_and_missing_art() {
    let scratch = psiv_testkit::scratch_dir("scene-planes-no-steady-io");
    fs::create_dir_all(scratch.join("presentation")).unwrap();

    let p1 = indexed_png_with_alpha(2, 1, &[2, 0], &[[1, 2, 3]; 4], &[0, 255, 255, 255]);
    let p2 = indexed_png_with_alpha(2, 1, &[0, 2], &[[4, 5, 6]; 4], &[0, 255, 255, 255]);
    let p3 = rgba_png(2, 1, &[0, 0, 0, 0, 90, 80, 70, 255]);
    let pic = indexed_png_with_alpha(2, 1, &[1, 2], &[[7, 8, 9]; 4], &[]);
    fs::write(scratch.join("presentation/p1.png"), &p1).unwrap();
    fs::write(scratch.join("presentation/p2.png"), &p2).unwrap();
    fs::write(scratch.join("presentation/p3.png"), &p3).unwrap();
    fs::write(scratch.join("presentation/pic.png"), &pic).unwrap();
    fs::write(scratch.join(OPENING_BACKGROUND_PATH), &pic).unwrap();

    let pack = PackOverlay::base(&scratch);
    let mut source = CountingPack::new(&pack);
    source.missing_as_none = true;

    let mut words = [0u16; 64];
    words[0] = 0x0222;
    words[1] = 0x000E;
    words[2] = 0x00E0;
    let mut cram = live_cram(words, 1);

    // 1. Retained panel IDs + repeated draws + CRAM updates: zero steady loads.
    let mut panels = ScenePanels::default();
    panels.register(
        1,
        "presentation/p1.png".into(),
        IndexLayout::Panel { a: 0, b: 1 },
    );
    panels.register(
        2,
        "presentation/p2.png".into(),
        IndexLayout::Panel { a: 0, b: 1 },
    );
    panels.register(
        3,
        "presentation/p3.png".into(),
        IndexLayout::Panel { a: 2, b: 3 },
    );
    panels.register(
        4,
        "presentation/missing.png".into(),
        IndexLayout::Panel { a: 0, b: 1 },
    );

    assert!(panels.create(1));
    assert!(panels.create(2));
    panels.dma();
    let mut scratch_surface = Surface::default();
    for frame in 0..15u64 {
        if frame == 5 {
            words[49] = 0x0EEE; // unused line 3
            cram.update(true, &words, 2);
        } else if frame == 10 {
            words[1] = 0x0E00; // tracked line 0
            cram.update(true, &words, 3);
        }
        assert!(matches!(
            panels.sync(Some(&cram), &mut source).unwrap(),
            PlaneStatus::Ready { .. }
        ));
        assert!(
            panels
                .paint(Some(&cram), &mut scratch_surface, &mut source)
                .unwrap()
        );
    }
    assert_eq!(source.loads("presentation/p1.png"), 1);
    assert_eq!(source.loads("presentation/p2.png"), 1);

    // Stage pop of 2 and create of 3 before DMA: 2 stays resident, 3 not loaded yet.
    assert_eq!(panels.destroy_last(), Some(2));
    assert!(panels.create(3));
    assert_eq!(panels.residency().images, 2);
    assert!(matches!(
        panels.sync(Some(&cram), &mut source).unwrap(),
        PlaneStatus::Ready { changed: false, .. }
    ));
    assert_eq!(source.loads("presentation/p3.png"), 0);

    // DMA commits [1, 3]: panel 2 is evicted immediately, panel 1 stays resident
    // without reloading, and only panel 3 loads once.
    panels.dma();
    assert_eq!(panels.residency().images, 1);
    assert!(matches!(
        panels.sync(Some(&cram), &mut source).unwrap(),
        PlaneStatus::Ready { changed: true, .. }
    ));
    assert_eq!(source.loads("presentation/p1.png"), 1);
    assert_eq!(source.loads("presentation/p2.png"), 1);
    assert_eq!(source.loads("presentation/p3.png"), 1);

    // Repeated live -> unlit -> live on baked mod panel 3 performs zero extra loads.
    assert_eq!(panels.destroy_last(), Some(3));
    panels.stage_clear();
    assert!(panels.create(3));
    panels.dma();
    assert_eq!(panels.residency().images, 1);
    for _ in 0..5 {
        assert!(matches!(
            panels.sync(Some(&cram), &mut source).unwrap(),
            PlaneStatus::Ready { .. }
        ));
        assert!(matches!(
            panels.sync(None, &mut source).unwrap(),
            PlaneStatus::Ready { .. }
        ));
    }
    assert_eq!(source.loads("presentation/p3.png"), 1);

    // Duplicate panel ID [1, 1] retains panel 1 across a single pop and evicts on final pop.
    panels.destroy_all();
    assert!(panels.create(1));
    assert!(panels.create(1));
    panels.dma();
    assert!(matches!(
        panels.sync(Some(&cram), &mut source).unwrap(),
        PlaneStatus::Ready { changed: true, .. }
    ));
    assert_eq!(source.loads("presentation/p1.png"), 2);
    assert_eq!(panels.destroy_last(), Some(1));
    panels.dma();
    assert_eq!(panels.residency().images, 1);
    assert!(matches!(
        panels.sync(Some(&cram), &mut source).unwrap(),
        PlaneStatus::Ready { changed: true, .. }
    ));
    assert_eq!(source.loads("presentation/p1.png"), 2);
    assert_eq!(panels.destroy_last(), Some(1));
    panels.dma();
    assert_eq!(panels.residency(), PlaneResidency::default());

    // Missing panel loads once per visibility span (zero steady I/O) and drops tombstone on clear.
    assert!(panels.create(4));
    panels.dma();
    for _ in 0..10 {
        assert_eq!(
            panels.sync(Some(&cram), &mut source).unwrap(),
            PlaneStatus::Hidden
        );
    }
    assert_eq!(source.loads("presentation/missing.png"), 1);
    assert_eq!(panels.residency(), PlaneResidency::default());
    panels.destroy_all();

    // Skipped draws across all 3 planes perform zero I/O.
    let loads_before_skipped = source.total_loads();
    assert!(panels.create(1));
    assert!(panels.create(2));
    panels.dma();
    panels.destroy_all();

    let mut picture = ScenePictureLayer::default();
    picture.register(0x1000, (0x2000, 1), (0, 0), "presentation/pic.png".into());
    picture.consume(
        &SceneOp::Presentation(PresentationOp::LoadSceneAsset {
            source_rom_addr: 0x1000,
            destination_ram: 0xFFFF_0000,
        }),
        |_, _| true,
    );
    picture.consume(&SceneOp::DmaPlanes, |_, _| true);
    picture.clear();

    let mut opening = OpeningPlane::default();
    opening.load_background(OPENING_BACKGROUND_PATH.to_owned());
    opening.begin();
    opening.end();
    assert_eq!(source.total_loads(), loads_before_skipped);

    // Repeated draws on picture and opening (including CRAM updates) load strictly once.
    picture.consume(
        &SceneOp::Presentation(PresentationOp::LoadSceneAsset {
            source_rom_addr: 0x1000,
            destination_ram: 0xFFFF_0000,
        }),
        |_, _| true,
    );
    picture.consume(&SceneOp::DmaPlanes, |_, _| true);
    opening.begin();
    for step in 0..10u64 {
        words[0] = if step % 2 == 0 { 0x0222 } else { 0x0444 };
        cram.update(true, &words, 10 + step);
        assert!(matches!(
            picture.sync(Some(&cram), &mut source).unwrap(),
            PlaneStatus::Ready { .. }
        ));
        assert!(matches!(
            opening.sync(Some(&cram), &mut source).unwrap(),
            PlaneStatus::Ready { .. }
        ));
    }
    assert_eq!(source.loads("presentation/pic.png"), 1);
    assert_eq!(source.loads(OPENING_BACKGROUND_PATH), 1);

    // Reconfiguring an active panel/picture/opening drops old art and loads the replacement.
    assert!(panels.create(1));
    panels.dma();
    assert!(matches!(
        panels.sync(Some(&cram), &mut source).unwrap(),
        PlaneStatus::Ready { .. }
    ));
    panels.register(
        1,
        "presentation/p2.png".into(),
        IndexLayout::Panel { a: 0, b: 1 },
    );
    assert_eq!(panels.residency().images, 0);
    assert!(matches!(
        panels.sync(Some(&cram), &mut source).unwrap(),
        PlaneStatus::Ready { changed: true, .. }
    ));
    assert_eq!(source.loads("presentation/p2.png"), 2);

    picture.register(0x1000, (0x2000, 1), (0, 0), "presentation/p3.png".into());
    assert_eq!(picture.residency().images, 0);
    assert!(matches!(
        picture.sync(Some(&cram), &mut source).unwrap(),
        PlaneStatus::Ready { changed: true, .. }
    ));

    opening.load_background("presentation/missing_open.png".into());
    assert_eq!(opening.residency().images, 0);
    for _ in 0..5 {
        assert!(matches!(
            opening.sync(Some(&cram), &mut source).unwrap(),
            PlaneStatus::Ready { .. }
        ));
    }
    assert_eq!(source.loads("presentation/missing_open.png"), 1);
}

#[test]
fn error_atomicity_and_recovery_across_all_three_planes() {
    let scratch = psiv_testkit::scratch_dir("scene-planes-error-atomicity");
    fs::create_dir_all(scratch.join("presentation")).unwrap();

    let valid = rgba_png(2, 2, &[200, 100, 50, 255].repeat(4));
    let corrupt = b"\x89PNG\r\n\x1a\ncorrupt-payload";
    fs::write(scratch.join("presentation/valid.png"), &valid).unwrap();
    fs::write(scratch.join("presentation/corrupt.png"), corrupt).unwrap();

    let pack = PackOverlay::base(&scratch);
    let mut scratch_surface = Surface::default();
    let mut words = [0u16; 64];
    words[0] = 0x0444;
    let cram = live_cram(words, 1);

    // 1. ScenePanels: panel 2 corrupt -> paint leaves scratch completely clear,
    // sync drops cached surface and returns Err, popping panel 2 recovers cleanly.
    let mut panels = ScenePanels::default();
    panels.register(
        1,
        "presentation/valid.png".into(),
        IndexLayout::Panel { a: 0, b: 1 },
    );
    panels.register(
        2,
        "presentation/corrupt.png".into(),
        IndexLayout::Panel { a: 0, b: 1 },
    );
    panels.register(
        3,
        "presentation/absent.png".into(),
        IndexLayout::Panel { a: 0, b: 1 },
    );
    assert!(panels.create(1));
    panels.dma();
    assert!(matches!(
        panels.sync(Some(&cram), &pack).unwrap(),
        PlaneStatus::Ready { changed: true, .. }
    ));

    assert!(panels.create(2));
    panels.dma();
    assert!(
        panels
            .paint(Some(&cram), &mut scratch_surface, &pack)
            .is_err()
    );
    assert!(
        scratch_surface.rgba().iter().all(|&b| b == 0),
        "failed panel paint must not leave partial panel 1 pixels"
    );
    assert!(panels.sync(Some(&cram), &pack).is_err());
    assert_eq!(panels.residency().surface_bytes, 0);
    // Retrying still fails (corrupt error is never cached as Unavailable).
    assert!(panels.sync(Some(&cram), &pack).is_err());

    // Strict PackOverlay rejects missing files too.
    panels.destroy_all();
    assert!(panels.create(3));
    panels.dma();
    assert!(panels.sync(Some(&cram), &pack).is_err());

    // Popping/replacing recovers cleanly with fresh changed: true.
    panels.destroy_all();
    assert!(panels.create(1));
    panels.dma();
    let PlaneStatus::Ready { surface, changed } = panels.sync(Some(&cram), &pack).unwrap() else {
        panic!("expected recovered panel");
    };
    assert!(changed);
    assert_eq!(pixel(surface, 0, 0), [200, 100, 50, 255]);

    // 2. ScenePictureLayer: corrupt picture leaves paint clear, drops surface on sync, recovers.
    let mut picture = ScenePictureLayer::default();
    picture.register(0x1000, (0x1, 0), (0, 0), "presentation/valid.png".into());
    picture.register(0x2000, (0x2, 0), (0, 0), "presentation/corrupt.png".into());
    for src in [0x1000, 0x2000] {
        picture.consume(
            &SceneOp::Presentation(PresentationOp::LoadSceneAsset {
                source_rom_addr: src,
                destination_ram: 0xFFFF_0000,
            }),
            |_, _| true,
        );
        picture.consume(&SceneOp::DmaPlanes, |_, _| true);
        if src == 0x1000 {
            assert!(matches!(
                picture.sync(Some(&cram), &pack).unwrap(),
                PlaneStatus::Ready { changed: true, .. }
            ));
        }
    }
    assert!(
        picture
            .paint(Some(&cram), &mut scratch_surface, &pack)
            .is_err()
    );
    assert!(scratch_surface.rgba().iter().all(|&b| b == 0));
    assert!(picture.sync(Some(&cram), &pack).is_err());
    assert_eq!(picture.residency(), PlaneResidency::default());
    picture.consume(
        &SceneOp::Presentation(PresentationOp::LoadSceneAsset {
            source_rom_addr: 0x1000,
            destination_ram: 0xFFFF_0000,
        }),
        |_, _| true,
    );
    picture.consume(&SceneOp::DmaPlanes, |_, _| true);
    assert!(matches!(
        picture.sync(Some(&cram), &pack).unwrap(),
        PlaneStatus::Ready { changed: true, .. }
    ));

    // 3. OpeningPlane: corrupt opening PNG leaves paint completely clear (not half-filled
    // with backdrop), drops surface on sync, and recovers on valid background or clear_background.
    let mut opening = OpeningPlane::default();
    opening.set_screen_y(0);
    opening.load_background("presentation/valid.png".into());
    opening.begin();
    assert!(matches!(
        opening.sync(Some(&cram), &pack).unwrap(),
        PlaneStatus::Ready { changed: true, .. }
    ));
    opening.load_background("presentation/corrupt.png".into());
    assert!(
        opening
            .paint(Some(&cram), &mut scratch_surface, &pack)
            .is_err()
    );
    assert!(
        scratch_surface.rgba().iter().all(|&b| b == 0),
        "failed opening paint must not leave partial stage backdrop"
    );
    assert!(opening.sync(Some(&cram), &pack).is_err());
    assert_eq!(opening.residency(), PlaneResidency::default());

    opening.clear_background();
    let PlaneStatus::Ready { surface, changed } = opening.sync(Some(&cram), &pack).unwrap() else {
        panic!("expected recovered stage backdrop");
    };
    assert!(changed);
    let [r, g, b] = cram_rgb(0x0444);
    assert_eq!(pixel(surface, 0, 0), [r, g, b, 255]);
}
