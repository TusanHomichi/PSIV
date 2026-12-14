use super::*;

#[test]
fn panels_respect_order_tiled_clipping_alpha_and_dma_boundaries() {
    let mut panels = ScenePanels::default();
    let mut art = MemoryArt::default();
    // Panel 1: 4x2 RGBA tile with clear, opaque and half-alpha pixels.
    art.insert(
        "p1.png",
        rgba_png(
            4,
            2,
            &[
                0, 0, 0, 0, 10, 20, 30, 255, 40, 50, 60, 255, 10, 20, 30, 128, // row 0
                40, 50, 60, 255, 0, 0, 0, 0, 10, 20, 30, 255, 40, 50, 60, 255, // row 1
            ],
        ),
    );
    let p1_record = PanelRecord {
        id: 1,
        png: "p1.png".into(),
        art_tile_a: 0x0100, // line 0
        palette_a: None,
        art_tile_b: 0x2100, // line 1
        palette_b: None,
    };
    panels.register_record(&p1_record);

    // Panel 2: 3x2 baked mod tile with opaque, clear and translucent pixels.
    art.insert(
        "p2.png",
        rgba_png(
            3,
            2,
            &[
                0, 0, 0, 0, 200, 0, 0, 128, 0, 200, 0, 255, // row 0
                0, 0, 200, 255, 0, 0, 0, 0, 0, 0, 0, 0, // row 1
            ],
        ),
    );
    panels.register(2, "p2.png".into(), IndexLayout::Panel { a: 2, b: 3 });

    // Compact metadata registration loads and retains zero pixels.
    assert_eq!(panels.residency(), PlaneResidency::default());
    assert_eq!(art.total_loads(), 0);

    // Missing panel is rejected without mutating the stack.
    assert!(!panels.contains(99));
    assert!(!panels.create(99));
    assert!(panels.staged().is_empty());
    assert_eq!(panels.destroy_last(), None);

    // Stage both panels: nothing is visible or loaded before DMA.
    assert!(panels.create(1));
    assert!(panels.create(2));
    assert_eq!(panels.staged(), [1, 2]);
    assert!(panels.visible().is_empty());
    assert_eq!(panels.sync(None, &mut art).unwrap(), PlaneStatus::Hidden);
    assert_eq!(art.total_loads(), 0);
    assert_eq!(panels.residency(), PlaneResidency::default());

    let mut scratch = Surface::default();
    assert!(!panels.paint(None, &mut scratch, &mut art).unwrap());
    assert!(scratch.rgba().iter().all(|&b| b == 0));
    assert_eq!(art.total_loads(), 0);

    // Commit DMA: panel 2 draws above panel 1, both tiled and clipped to 320x224.
    panels.dma();
    assert_eq!(panels.visible(), [1, 2]);
    let status = panels.sync(None, &mut art).unwrap();
    let PlaneStatus::Ready { surface, changed } = status else {
        panic!("expected visible panel plane");
    };
    assert!(changed);
    assert_eq!(art.loads("p1.png"), 1);
    assert_eq!(art.loads("p2.png"), 1);
    // (0,0): p1 clear, p2 clear -> transparent and uncovered.
    assert_eq!(pixel(surface, 0, 0), [0, 0, 0, 0]);
    assert_eq!(
        surface.layer().covered(Rect::new(0, 0, 1, 1)),
        Err(Coverage::Uncovered { x: 0, y: 0 })
    );
    // (1,0): p1 opaque [10,20,30,255] under p2 translucent [200,0,0,128].
    // Straight alpha over: top = 128*255, bottom = 255*127, sum = 255*255.
    assert_eq!(pixel(surface, 1, 0), [105, 10, 15, 255]);
    // (2,0): p2 opaque green overwrites p1.
    assert_eq!(pixel(surface, 2, 0), [0, 200, 0, 255]);
    // (3,0): p1 half-alpha [10,20,30,128], p2 wraps to x=0 (clear) -> stays half-alpha.
    assert_eq!(pixel(surface, 3, 0), [10, 20, 30, 128]);
    assert_eq!(
        surface.layer().covered(Rect::new(3, 0, 1, 1)),
        Err(Coverage::Uncovered { x: 3, y: 0 }),
        "translucent pixel does not count as opaque layer coverage"
    );
    // Far clipped edge (319, 223): p1 at (319%4=3, 223%2=1) -> [40,50,60,255],
    // p2 at (319%3=1, 223%2=1) -> clear.
    assert_eq!(pixel(surface, 319, 223), [40, 50, 60, 255]);

    // Stateless paint produces byte-identical output with zero extra loads.
    let synced_bytes = surface.rgba().to_vec();
    assert!(panels.paint(None, &mut scratch, &mut art).unwrap());
    assert_eq!(scratch.rgba(), synced_bytes.as_slice());
    assert_eq!(art.total_loads(), 2);

    // Staged pops and buffer clears do not change visible output or evict until DMA.
    assert_eq!(panels.destroy_last(), Some(2));
    assert_eq!(panels.staged(), [1]);
    assert_eq!(panels.residency().images, 2);
    let PlaneStatus::Ready { changed, .. } = panels.sync(None, &mut art).unwrap() else {
        panic!("still visible");
    };
    assert!(!changed, "pop before DMA must not trigger repaint");
    panels.stage_clear();
    assert!(panels.staged().is_empty());
    let PlaneStatus::Ready { changed, .. } = panels.sync(None, &mut art).unwrap() else {
        panic!("still visible");
    };
    assert!(!changed, "ClearPlanes before DMA must not trigger repaint");
    assert_eq!(art.total_loads(), 2);

    // DMA commits the staged clear -> hidden and immediately drops all residency.
    panels.dma();
    assert_eq!(panels.residency(), PlaneResidency::default());
    assert_eq!(panels.sync(None, &mut art).unwrap(), PlaneStatus::Hidden);

    // Duplicate panel IDs on the stack load once and composite twice.
    assert!(panels.create(1));
    assert!(panels.create(1));
    panels.dma();
    let PlaneStatus::Ready { surface, changed } = panels.sync(None, &mut art).unwrap() else {
        panic!("duplicate panels visible");
    };
    assert!(changed);
    assert_eq!(art.loads("p1.png"), 2);
    // Pixel (3,0) has alpha 128 over alpha 128 -> alpha = round((128*255 + 128*127)/255) = 192.
    assert_eq!(pixel(surface, 3, 0), [10, 20, 30, 192]);
    assert_eq!(panels.residency().images, 1);

    // destroy_all immediately clears both staged and visible copies and residency.
    panels.destroy_all();
    assert!(panels.staged().is_empty() && panels.visible().is_empty());
    assert_eq!(panels.residency(), PlaneResidency::default());
    assert_eq!(panels.sync(None, &mut art).unwrap(), PlaneStatus::Hidden);
    panels.dma();
    assert_eq!(panels.sync(None, &mut art).unwrap(), PlaneStatus::Hidden);
}

#[test]
fn panels_select_live_cram_fallback_to_baked_mods_and_reuse_unchanged_lines() {
    let mut panels = ScenePanels::default();
    let mut art = MemoryArt::default();
    // Panel 1: indexed 2x1 PNG with partial alpha on index 18 (layer B colour 1).
    let p1_png = indexed_png_with_alpha(
        2,
        1,
        &[2, 18],
        &[[1, 2, 3]; 33],
        &[
            0, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255,
            160,
        ],
    );
    art.insert("p1.png", p1_png);
    panels.register(1, "p1.png".into(), IndexLayout::Panel { a: 0, b: 1 });

    // Panel 2: valid baked RGBA mod PNG (not indexed), tiled over only pixel (1,0).
    let p2_rgba_png = rgba_png(2, 1, &[0, 0, 0, 0, 77, 88, 99, 255]);
    assert!(
        matches!(
            SceneArt::decode_png(&p2_rgba_png, IndexLayout::Panel { a: 2, b: 3 }, true).unwrap(),
            SceneArt::Baked(_)
        ),
        "valid baked mod PNG falls back quietly without error"
    );
    art.insert("p2_mod.png", p2_rgba_png);
    panels.register(2, "p2_mod.png".into(), IndexLayout::Panel { a: 2, b: 3 });

    assert!(panels.create(1));
    assert!(panels.create(2));
    panels.dma();

    // Unlit palette decodes baked colours once and never loads live indexed sheets.
    let unlit = CramState::default();
    let PlaneStatus::Ready { surface, changed } = panels.sync(Some(&unlit), &mut art).unwrap()
    else {
        panic!("expected baked draw");
    };
    assert!(changed);
    assert_eq!(art.loads("p1.png"), 1);
    assert_eq!(art.loads("p2_mod.png"), 1);
    assert_eq!(pixel(surface, 0, 0), [1, 2, 3, 255]);
    assert_eq!(pixel(surface, 1, 0), [77, 88, 99, 255]);

    // Live palette upgrades panel 1 to live CRAM and confirms panel 2 is baked mod art.
    let mut words = [0u16; 64];
    words[1] = 0x000E; // line 0 colour 1 -> red
    words[17] = 0x00E0; // line 1 colour 1 -> green
    let mut cram = live_cram(words, 1);
    let PlaneStatus::Ready { surface, changed } = panels.sync(Some(&cram), &mut art).unwrap()
    else {
        panic!("expected live draw");
    };
    assert!(changed);
    assert_eq!(art.loads("p1.png"), 2);
    assert_eq!(art.loads("p2_mod.png"), 2);
    assert_eq!(pixel(surface, 0, 0), [238, 0, 0, 255]);
    assert_eq!(pixel(surface, 1, 0), [77, 88, 99, 255]);

    // Unchanged CRAM skips repainting and never reloads.
    let PlaneStatus::Ready { changed, .. } = panels.sync(Some(&cram), &mut art).unwrap() else {
        panic!("expected cached draw");
    };
    assert!(!changed);
    assert_eq!(art.loads("p1.png"), 2);
    assert_eq!(art.loads("p2_mod.png"), 2);

    // Changing only CRAM line 3 (unused by panel 1; panel 2 is baked) skips repainting.
    words[49] = 0x0EEE;
    cram.update(true, &words, 2);
    let PlaneStatus::Ready { changed, .. } = panels.sync(Some(&cram), &mut art).unwrap() else {
        panic!("expected cached draw");
    };
    assert!(!changed);

    // Changing CRAM line 0 triggers repaint and updates panel 1's layer A pixel.
    words[1] = 0x0E00; // blue
    cram.update(true, &words, 3);
    let PlaneStatus::Ready { surface, changed } = panels.sync(Some(&cram), &mut art).unwrap()
    else {
        panic!("expected repainted draw");
    };
    assert!(changed);
    assert_eq!(pixel(surface, 0, 0), [0, 0, 238, 255]);
    assert_eq!(art.loads("p1.png"), 2);
    assert_eq!(art.loads("p2_mod.png"), 2);

    // Switching live -> unlit -> live repaints panel 1 on both transitions while
    // keeping panel 2's already-confirmed baked mod sheet resident without reloads.
    let PlaneStatus::Ready { surface, changed } = panels.sync(Some(&unlit), &mut art).unwrap()
    else {
        panic!("expected baked fallback");
    };
    assert!(changed);
    assert_eq!(pixel(surface, 0, 0), [1, 2, 3, 255]);
    assert_eq!(art.loads("p2_mod.png"), 2);
    let PlaneStatus::Ready { surface, changed } = panels.sync(Some(&cram), &mut art).unwrap()
    else {
        panic!("expected live restore");
    };
    assert!(changed);
    assert_eq!(pixel(surface, 0, 0), [0, 0, 238, 255]);
    assert_eq!(art.loads("p2_mod.png"), 2);

    // Independent CramState with the same generation but different words still repaints.
    let mut other_words = words;
    other_words[1] = 0x00EE; // yellow
    let other_cram = live_cram(other_words, 1);
    let PlaneStatus::Ready { surface, changed } = panels.sync(Some(&other_cram), &mut art).unwrap()
    else {
        panic!("expected word-keyed repaint");
    };
    assert!(changed);
    assert_eq!(pixel(surface, 0, 0), [238, 238, 0, 255]);

    // Remove panel 2 to observe panel 1's preserved partial index alpha (160) on index 18,
    // and verify panel 2 is immediately dropped at DMA while panel 1 stays resident.
    let p1_loads_before = art.loads("p1.png");
    assert_eq!(panels.destroy_last(), Some(2));
    panels.dma();
    assert_eq!(panels.residency().images, 1);
    let PlaneStatus::Ready { surface, changed } = panels.sync(Some(&other_cram), &mut art).unwrap()
    else {
        panic!("expected panel 1 alone");
    };
    assert!(changed);
    assert_eq!(art.loads("p1.png"), p1_loads_before);
    assert_eq!(pixel(surface, 1, 0), [0, 238, 0, 160]);
}

#[test]
fn scene_pictures_respect_offsets_clipping_palette_errors_and_reuse() {
    let mut layer = ScenePictureLayer::default();
    let mut art = MemoryArt::default();
    // Unreadable hex record is rejected cleanly.
    let bad = ScenePictureRecord {
        source_rom_addr: "not_hex".into(),
        png: "bad.png".into(),
        art: "0x100".into(),
        art_tile: 0,
        screen_x: 0,
        screen_y: 0,
    };
    assert!(!layer.register_record(&bad));

    // Valid picture at offset (96, 24) with Enigma attribute bits masked by tile_index().
    let pic_png = png::encode_indexed(
        2,
        2,
        &[0, 1, 49, 50],
        &{
            let mut pal = [[5, 6, 7]; 64];
            pal[1] = [11, 22, 33];
            pal[49] = [44, 55, 66];
            pal[50] = [77, 88, 99];
            pal
        },
        &[],
    )
    .unwrap();
    art.insert("pd.png", pic_png);
    let pic_record = ScenePictureRecord {
        source_rom_addr: "0x1DE03A".into(),
        png: "pd.png".into(),
        art: "0x1DD566".into(),
        art_tile: 0x620E, // tile_index == 0x20E
        screen_x: 96,
        screen_y: 24,
    };
    assert!(layer.register_record(&pic_record));

    // Second picture with negative offset clipping to top-left corner, initially missing its file.
    layer.register(0x2000, (0x3000, 0x10), (-1, -1), "missing.png".into());
    assert_eq!(layer.residency(), PlaneResidency::default());
    assert_eq!(art.total_loads(), 0);

    let load_pd = SceneOp::Presentation(PresentationOp::LoadSceneAsset {
        source_rom_addr: 0x1DE03A,
        destination_ram: 0xFFFF_0000,
    });
    // Refused before LoadArt runs.
    assert_eq!(
        layer.consume(&load_pd, |_, _| false),
        PictureChange::ArtMissing {
            source: 0x1DE03A,
            art: 0x1DD566,
            tile: 0x020E,
        }
    );
    assert!(!layer.has_state());

    // Staged once matching LoadArt has run, visible only after DMA.
    assert_eq!(
        layer.consume(&load_pd, |art_addr, tile| (art_addr, tile)
            == (0x1DD566, 0x020E)),
        PictureChange::Staged(0x1DE03A)
    );
    assert!(layer.has_state());
    assert_eq!(layer.visible(), None);
    assert_eq!(layer.sync(None, &mut art).unwrap(), PlaneStatus::Hidden);
    assert_eq!(art.total_loads(), 0);

    assert_eq!(
        layer.consume(&SceneOp::DmaPlanes, |_, _| true),
        PictureChange::Dma
    );
    assert_eq!(layer.visible(), Some(0x1DE03A));

    let mut words = [0u16; 64];
    words[0] = 0x0222; // index 0 opaque backdrop
    words[1] = 0x000E;
    words[49] = 0x00E0;
    words[50] = 0x0E00;
    let cram = live_cram(words, 1);

    let PlaneStatus::Ready { surface, changed } = layer.sync(Some(&cram), &mut art).unwrap() else {
        panic!("expected picture plane");
    };
    assert!(changed);
    assert_eq!(art.loads("pd.png"), 1);
    // Placed at (96, 24) and NOT tiled across the rest of the screen.
    assert_eq!(pixel(surface, 95, 24), [0, 0, 0, 0]);
    assert_eq!(pixel(surface, 96, 24), [32, 32, 32, 255]);
    assert_eq!(pixel(surface, 97, 24), [238, 0, 0, 255]);
    assert_eq!(pixel(surface, 96, 25), [0, 238, 0, 255]);
    assert_eq!(pixel(surface, 97, 25), [0, 0, 238, 255]);
    assert_eq!(pixel(surface, 98, 24), [0, 0, 0, 0]);
    assert_eq!(layer.residency().images, 1);
    // Unchanged repeat reuses the surface without reloading or repainting.
    let PlaneStatus::Ready { changed, .. } = layer.sync(Some(&cram), &mut art).unwrap() else {
        panic!("expected reused picture plane");
    };
    assert!(!changed);
    assert_eq!(art.loads("pd.png"), 1);

    // Picture whose file is absent still stages & hides map, drops the prior
    // picture on DMA, and draws Hidden without steady I/O.
    let load_missing = SceneOp::Presentation(PresentationOp::LoadSceneAsset {
        source_rom_addr: 0x2000,
        destination_ram: 0xFFFF_0000,
    });
    assert_eq!(
        layer.consume(&load_missing, |_, _| true),
        PictureChange::Staged(0x2000)
    );
    layer.consume(&SceneOp::DmaPlanes, |_, _| true);
    assert_eq!(layer.visible(), Some(0x2000));
    assert_eq!(layer.residency().images, 0);
    assert_eq!(
        layer.sync(Some(&cram), &mut art).unwrap(),
        PlaneStatus::Hidden
    );
    assert_eq!(layer.residency(), PlaneResidency::default());
    assert_eq!(
        layer.sync(Some(&cram), &mut art).unwrap(),
        PlaneStatus::Hidden
    );
    assert_eq!(art.loads("missing.png"), 1);

    // Reconfiguring 0x2000 to an existing RGBA sheet at (-1, -1) clips offscreen pixels cleanly.
    art.insert(
        "clipped.png",
        rgba_png(
            2,
            2,
            &[
                1, 1, 1, 255, 2, 2, 2, 255, // row 0 (clipped off top)
                3, 3, 3, 255, 99, 88, 77, 255, // row 1 (col 0 clipped off left)
            ],
        ),
    );
    layer.register(0x2000, (0x3000, 0x10), (-1, -1), "clipped.png".into());
    let PlaneStatus::Ready { surface, changed } = layer.sync(None, &mut art).unwrap() else {
        panic!("expected clipped picture");
    };
    assert!(changed);
    assert_eq!(pixel(surface, 0, 0), [99, 88, 77, 255]);
    assert_eq!(pixel(surface, 1, 0), [0, 0, 0, 0]);
    assert_eq!(pixel(surface, 0, 1), [0, 0, 0, 0]);

    // ReloadMapChunks clears both staged and visible state and drops all residency.
    assert_eq!(
        layer.consume(
            &SceneOp::Presentation(PresentationOp::ReloadMapChunks),
            |_, _| true
        ),
        PictureChange::Cleared
    );
    assert!(!layer.has_state());
    assert_eq!(layer.residency(), PlaneResidency::default());
    assert_eq!(layer.sync(None, &mut art).unwrap(), PlaneStatus::Hidden);
}

#[test]
fn opening_plane_stage_backdrop_placeholder_and_sandbox_clipping() {
    // Stage colour rule: live backdrop word 0, else black.
    let mut words = [0u16; 64];
    words[0] = 0x0222;
    let mut cram = live_cram(words, 1);
    assert_eq!(stage_colour(Some(&cram)), cram_rgb(0x0222));
    cram.update(false, &words, 1);
    assert_eq!(stage_colour(Some(&cram)), [0, 0, 0]);
    assert_eq!(stage_colour(None), [0, 0, 0]);

    // Missing opening background still draws the full stage backdrop and reacts to word 0 changes.
    let mut opening = OpeningPlane::default();
    let mut art = MemoryArt::default();
    assert_eq!(opening.screen_y(), OPENING_DEFAULT_SCREEN_Y);
    assert!(!opening.visible());
    assert_eq!(opening.sync(None, &mut art).unwrap(), PlaneStatus::Hidden);
    assert_eq!(opening.residency(), PlaneResidency::default());
    opening.begin();
    let PlaneStatus::Ready { surface, changed } = opening.sync(None, &mut art).unwrap() else {
        panic!("expected black stage");
    };
    assert!(changed);
    assert_eq!(pixel(surface, 0, 0), [0, 0, 0, 255]);
    assert_eq!(pixel(surface, 319, 223), [0, 0, 0, 255]);
    cram.update(true, &words, 2);
    let PlaneStatus::Ready { surface, changed } = opening.sync(Some(&cram), &mut art).unwrap()
    else {
        panic!("expected live stage");
    };
    assert!(changed);
    assert_eq!(pixel(surface, 160, 100), [32, 32, 32, 255]);

    // Baked mod image with transparent hole still updates when backdrop word 0 changes.
    art.insert("mod.png", rgba_png(2, 1, &[0, 0, 0, 0, 200, 100, 50, 255]));
    opening.load_background("mod.png".into());
    let PlaneStatus::Ready { surface, changed } = opening.sync(Some(&cram), &mut art).unwrap()
    else {
        panic!("expected baked mod opening");
    };
    assert!(changed);
    assert_eq!(pixel(surface, 0, 40), [32, 32, 32, 255]);
    assert_eq!(pixel(surface, 1, 40), [200, 100, 50, 255]);
    words[0] = 0x0444;
    cram.update(true, &words, 3);
    let PlaneStatus::Ready { surface, changed } = opening.sync(Some(&cram), &mut art).unwrap()
    else {
        panic!("expected backdrop update through baked mod hole");
    };
    assert!(changed);
    assert_eq!(pixel(surface, 0, 40), [65, 68, 65, 255]);
    assert_eq!(pixel(surface, 1, 40), [200, 100, 50, 255]);
    assert_eq!(art.loads("mod.png"), 1);

    // Shipped sandbox pack: real manifest + 320x160 opening_background.png at screen_y=24,
    // clipped to OPENING_BAND_HEIGHT (128 rows: y=24..152), read directly via PackOverlay.
    let pack = PackOverlay::base(psiv_testkit::sandbox_pack());
    let manifest: PanelManifest =
        serde_json::from_str(&pack.read_text("presentation/panels.json").unwrap()).unwrap();
    let sandbox_y = manifest
        .opening_background
        .as_ref()
        .expect("sandbox opening_background")
        .screen_y;
    assert_eq!(sandbox_y, 24);
    assert!(manifest.panels.is_empty());
    assert!(manifest.scene_pictures.is_empty());

    let baked = Sheet::read_rgba(&pack, OPENING_BACKGROUND_PATH).unwrap();
    assert_eq!(baked.bounds(), Rect::new(0, 0, 320, 160));
    let mut sandbox_opening = OpeningPlane::default();
    sandbox_opening.set_screen_y(sandbox_y);
    sandbox_opening.load_background(OPENING_BACKGROUND_PATH.to_owned());
    assert_eq!(sandbox_opening.residency(), PlaneResidency::default());
    sandbox_opening.begin();

    let PlaneStatus::Ready { surface, changed } = sandbox_opening.sync(None, &pack).unwrap() else {
        panic!("expected sandbox opening");
    };
    assert!(changed);
    surface
        .layer()
        .covered(Rect::new(0, 0, WIDTH as i32, HEIGHT as i32))
        .unwrap();
    // Above and below the 128-row band: black stage.
    assert_eq!(pixel(surface, 0, 23), [0, 0, 0, 255]);
    assert_eq!(
        pixel(surface, 0, (sandbox_y + OPENING_BAND_HEIGHT) as usize),
        [0, 0, 0, 255]
    );
    // Inside the band: matches rows 0..128 of the 320x160 sandbox image (rows 128..160 clipped).
    let baked_pixels = baked.rgba().as_chunks::<4>().0;
    for y in 0..OPENING_BAND_HEIGHT as usize {
        let sy = sandbox_y as usize + y;
        assert_eq!(
            pixel(surface, 17, sy),
            baked_pixels[y * WIDTH + 17],
            "baked row {y}"
        );
    }

    // Live CRAM recolours both the backdrop and the sandbox opening indices.
    let mut pal = [0u16; 64];
    pal[0] = 0x000E;
    pal[1] = 0x00E0;
    pal[2] = 0x0E00;
    pal[3] = 0x0EEE;
    let live = live_cram(pal, 1);
    let mut counting = CountingPack::new(&pack);
    let PlaneStatus::Ready { surface, changed } =
        sandbox_opening.sync(Some(&live), &mut counting).unwrap()
    else {
        panic!("expected live sandbox opening");
    };
    assert!(changed);
    assert_eq!(counting.loads(OPENING_BACKGROUND_PATH), 1);
    // Top/bottom bars take CRAM word 0 (red); band rows take live words 0..3.
    assert_eq!(pixel(surface, 0, 0), [238, 0, 0, 255]);
    assert_eq!(pixel(surface, 0, 223), [238, 0, 0, 255]);
    // Row 64 of the sandbox image uses band index 1 (green) except star pixels (index 3, white).
    assert_eq!(pixel(surface, 1, sandbox_y as usize + 64), [0, 238, 0, 255]);
    // Repeat sync skips repaint and reload.
    let PlaneStatus::Ready { changed, .. } =
        sandbox_opening.sync(Some(&live), &mut counting).unwrap()
    else {
        panic!("expected cached sandbox opening");
    };
    assert!(!changed);
    assert_eq!(counting.loads(OPENING_BACKGROUND_PATH), 1);
    sandbox_opening.end();
    assert_eq!(sandbox_opening.residency(), PlaneResidency::default());
    assert_eq!(
        sandbox_opening.sync(Some(&live), &mut counting).unwrap(),
        PlaneStatus::Hidden
    );
    assert_eq!(counting.loads(OPENING_BACKGROUND_PATH), 1);
}

#[test]
fn scene_art_rejects_corrupt_inputs_and_invalid_dimensions() {
    let pixels = IndexedPixels::new(IndexLayout::Plane, [[1, 255], [2, 255]]);
    assert!(IndexedSheet::new(0, 1, pixels).is_none());
    let pixels = IndexedPixels::new(IndexLayout::Plane, [[1, 255], [2, 255]]);
    assert!(IndexedSheet::new(3, 1, pixels).is_none());
    for prefer_live in [false, true] {
        assert!(SceneArt::decode_png(b"not a png", IndexLayout::Plane, prefer_live).is_err());
    }

    // Truncated RGBA PNG carries a valid non-indexed IHDR, yet must be rejected as corrupt.
    let valid_rgba = rgba_png(1, 1, &[10, 20, 30, 255]);
    assert!(matches!(
        SceneArt::decode_png(&valid_rgba, IndexLayout::Plane, true).unwrap(),
        SceneArt::Baked(_)
    ));
    for prefer_live in [false, true] {
        assert!(SceneArt::decode_png(&valid_rgba[..33], IndexLayout::Plane, prefer_live).is_err());
    }

    // Overlong tRNS (more alpha entries than PLTE entries) is rejected in both modes.
    let overlong_trns = indexed_png_with_alpha(1, 1, &[0], &[[1, 2, 3]], &[255, 0]);
    for prefer_live in [false, true] {
        assert!(SceneArt::decode_png(&overlong_trns, IndexLayout::Plane, prefer_live).is_err());
    }

    // Out-of-range palette index is rejected in both modes.
    let bad_index = indexed_png_with_alpha(1, 1, &[5], &[[1, 2, 3]], &[]);
    for prefer_live in [false, true] {
        assert!(SceneArt::decode_png(&bad_index, IndexLayout::Plane, prefer_live).is_err());
    }
}
