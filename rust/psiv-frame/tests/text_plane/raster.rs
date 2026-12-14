use std::collections::BTreeMap;

use psiv_core::{PresentationOp, SceneOp};
use psiv_data::color::cram_rgb;
use psiv_data::{DialogueSet, PackOverlay};
use psiv_frame::palette::CramState;
use psiv_frame::scene::planes::{PlaneResidency, PlaneStatus};
use psiv_frame::software::ArtError;
use psiv_frame::surface::{Sheet, Surface};
use psiv_frame::text_plane::{
    GLYPH_WORD, TextFont, TextFontSource, TextPlane, TextPlaneRenderer, caption_colour,
    crawl_colour,
};
use psiv_frame::{HEIGHT, WIDTH};
use psiv_runtime::TEXT_COLOUR_SLOT;

use super::png_support::RawPng;

fn pixel(surface: &Surface, x: usize, y: usize) -> [u8; 4] {
    surface.rgba().as_chunks::<4>().0[y * WIDTH + x]
}

fn live_cram(words: [u16; 64], revision: u64) -> CramState {
    let mut cram = CramState::default();
    cram.update(true, &words, revision);
    cram
}

fn live_word(word: u16) -> CramState {
    let mut words = [0u16; 64];
    words[TEXT_COLOUR_SLOT] = word;
    live_cram(words, 1)
}

/// Builds a synthetic 8-bit indexed font PNG sized for the sandbox
/// `DialogueSet`'s glyphs: glyph `'A'` has top half filled with index 15
/// except `(0, 0)` transparent (index 0) and bottom half with index 15 at
/// `(1, 1)` only; glyph `'B'` has top half filled with index 15 at `(0, 0)`
/// and `(2, 2)`, bottom half at `(3, 3)`. Palette index 15 is baked in
/// `GLYPH_WORD` (`$0EEE` -> `[238, 238, 238]`).
fn synthetic_indexed_font(set: &DialogueSet) -> Vec<u8> {
    let mut width = 0usize;
    let mut height = 16usize;
    for glyph in &set.font.glyphs {
        width = width.max(usize::try_from(glyph.x + 8).unwrap_or(0));
        height = height.max(usize::try_from(glyph.y + 16).unwrap_or(0));
    }
    let mut pixels = vec![0u8; width * height];
    let put = |pixels: &mut [u8], gx: i32, gy: i32, dx: usize, dy: usize, idx: u8| {
        pixels[(gy as usize + dy) * width + (gx as usize + dx)] = idx;
    };
    if let Some(a) = set.glyph('A') {
        for dy in 0..8 {
            for dx in 0..8 {
                if !(dx == 0 && dy == 0) {
                    put(&mut pixels, a.x, a.y, dx, dy, 15);
                }
            }
        }
        put(&mut pixels, a.x, a.y + 8, 1, 1, 15);
    }
    if let Some(b) = set.glyph('B') {
        put(&mut pixels, b.x, b.y, 0, 0, 15);
        put(&mut pixels, b.x, b.y, 2, 2, 15);
        put(&mut pixels, b.x, b.y + 8, 3, 3, 15);
    }
    let mut palette = [[0u8; 3]; 16];
    palette[15] = cram_rgb(GLYPH_WORD);
    RawPng {
        width: width as u32,
        height: height as u32,
        depth: 8,
        colour: 3,
        plte: Some(palette.as_flattened()),
        trns: Some(&[0]),
        pixels: &pixels,
    }
    .encode()
}

/// Builds a non-indexed RGBA8 font PNG with the same dimensions as the
/// sandbox font sheet, filling `'A'`'s `(1, 1)` pixel with `[100, 150, 200, 255]`.
fn synthetic_rgba_font(set: &DialogueSet) -> Vec<u8> {
    let mut width = 0usize;
    let mut height = 16usize;
    for glyph in &set.font.glyphs {
        width = width.max(usize::try_from(glyph.x + 8).unwrap_or(0));
        height = height.max(usize::try_from(glyph.y + 16).unwrap_or(0));
    }
    let mut rgba = vec![0u8; width * height * 4];
    if let Some(a) = set.glyph('A') {
        let off = ((a.y as usize + 1) * width + (a.x as usize + 1)) * 4;
        rgba[off..off + 4].copy_from_slice(&[100, 150, 200, 255]);
    }
    RawPng {
        width: width as u32,
        height: height as u32,
        depth: 8,
        colour: 6,
        plte: None,
        trns: None,
        pixels: &rgba,
    }
    .encode()
}

#[derive(Default)]
struct MemoryFont {
    files: BTreeMap<String, Vec<u8>>,
    loads: usize,
    strict_missing: bool,
}

impl MemoryFont {
    fn with_png(path: &str, bytes: Vec<u8>) -> Self {
        let mut files = BTreeMap::new();
        files.insert(path.to_owned(), bytes);
        Self {
            files,
            loads: 0,
            strict_missing: false,
        }
    }
}

impl TextFontSource for MemoryFont {
    fn load_text_font(&mut self, path: &str) -> Result<Option<TextFont>, ArtError> {
        self.loads += 1;
        let Some(bytes) = self.files.get(path) else {
            return if self.strict_missing {
                Err(ArtError(format!("{path}: missing")))
            } else {
                Ok(None)
            };
        };
        TextFont::decode_png(bytes).map(Some)
    }
}

#[test]
fn caption_colour_matches_every_live_cram_word_and_falls_back_when_unlit() {
    let crawl = crawl_colour(GLYPH_WORD);
    let baked = cram_rgb(GLYPH_WORD);
    let apply = |factor: [f32; 3]| {
        [0, 1, 2].map(|i| (f32::from(baked[i]) * factor[i]).round().clamp(0.0, 255.0) as u8)
    };
    for word in 0..=0x0EEEu16 {
        if word & !0x0EEE != 0 {
            continue;
        }
        let factor = caption_colour(Some(&live_word(word)), crawl);
        assert_eq!(apply(factor), cram_rgb(word), "word {word:#06x}");
    }
    // Negative control: unlit CRAM or None keeps the crawl colour regardless of words.
    let mut unlit = live_word(0x0000);
    let words = *unlit.words();
    unlit.update(false, &words, unlit.revision());
    assert_eq!(caption_colour(Some(&unlit), crawl), crawl);
    assert_eq!(caption_colour(None, crawl), crawl);
    assert_ne!(apply(crawl), cram_rgb(0x0000));
}

#[test]
fn crawl_rasterization_steps_fades_and_suppresses_unchanged_or_unrelated_redraws() {
    let set = DialogueSet::load(&psiv_testkit::sandbox_pack()).unwrap();
    let mut source = MemoryFont::with_png(&set.font.png, synthetic_indexed_font(&set));
    let mut renderer = TextPlaneRenderer::default();
    renderer.configure(set);
    assert_eq!(renderer.residency(), PlaneResidency::default());

    let mut plane = TextPlane::default();
    plane.set_colour(0x0666); // level 3/7 -> 102
    let rev_after_colour = plane.revision();
    plane.draw(0xFFFF_840A, 0x4200, "A").unwrap();
    // Negative control: staged text before DMA does not bump revision, draw, or load font.
    assert_eq!(plane.revision(), rev_after_colour);
    assert!(!renderer.needs_redraw(&plane, None, None));
    assert_eq!(
        renderer.sync(&plane, None, None, &mut source).unwrap(),
        PlaneStatus::Hidden
    );
    assert_eq!(source.loads, 0);
    assert_eq!(renderer.residency(), PlaneResidency::default());

    plane.consume(&SceneOp::DmaPlanes);
    assert!(plane.revision() > rev_after_colour);
    assert!(renderer.needs_redraw(&plane, None, None));
    let PlaneStatus::Ready { surface, changed } =
        renderer.sync(&plane, None, None, &mut source).unwrap()
    else {
        panic!("expected crawl surface after DMA");
    };
    assert!(changed);
    assert_eq!(source.loads, 1);
    // Column 5 row 8 -> pixel (40, 64); (0,0) in 'A' is transparent, (1,0) is opaque.
    assert_eq!(pixel(surface, 40, 64), [0, 0, 0, 0]);
    assert_eq!(pixel(surface, 41, 64), [102, 102, 102, 255]);
    assert_eq!(pixel(surface, 41, 73), [102, 102, 102, 255]);

    // Repeat draw and unrelated live CRAM changes skip repainting and I/O.
    let mut words = [0u16; 64];
    words[0] = 0x000E;
    words[TEXT_COLOUR_SLOT] = 0x0E00;
    let cram = live_cram(words, 1);
    assert!(!renderer.needs_redraw(&plane, None, Some(&cram)));
    let PlaneStatus::Ready { changed, .. } = renderer
        .sync(&plane, None, Some(&cram), &mut source)
        .unwrap()
    else {
        panic!("expected cached crawl surface");
    };
    assert!(!changed);
    assert_eq!(source.loads, 1);

    // Fade up: ticks 1..=3 do not step; tick 4 steps to 5/7 (170); tick 8 hits 7/7 (238);
    // ticks 12, 16, 20 stay clamped at 1.0 and must not force repaints.
    plane.set_fade(1);
    for tick in 1..=20 {
        let rev_before = plane.revision();
        plane.tick();
        if tick == 4 || tick == 8 {
            assert!(plane.revision() > rev_before, "tick {tick}");
            assert!(renderer.needs_redraw(&plane, None, Some(&cram)));
            let PlaneStatus::Ready { surface, changed } = renderer
                .sync(&plane, None, Some(&cram), &mut source)
                .unwrap()
            else {
                panic!("expected repainted crawl at tick {tick}");
            };
            assert!(changed);
            let level = if tick == 4 { 170 } else { 238 };
            assert_eq!(pixel(surface, 41, 64), [level, level, level, 255]);
        } else {
            assert_eq!(plane.revision(), rev_before, "tick {tick}");
            assert!(!renderer.needs_redraw(&plane, None, Some(&cram)));
            let PlaneStatus::Ready { changed, .. } = renderer
                .sync(&plane, None, Some(&cram), &mut source)
                .unwrap()
            else {
                panic!("expected unchanged crawl at tick {tick}");
            };
            assert!(!changed);
        }
    }

    // Fade down to 0.0: opaque glyph pixels become opaque black, transparent stays alpha 0.
    plane.set_fade(-1);
    for _ in 0..20 {
        plane.tick();
    }
    let PlaneStatus::Ready { surface, changed } = renderer
        .sync(&plane, None, Some(&cram), &mut source)
        .unwrap()
    else {
        panic!("expected black crawl surface");
    };
    assert!(changed);
    assert_eq!(pixel(surface, 41, 64), [0, 0, 0, 255]);
    assert_eq!(pixel(surface, 40, 64), [0, 0, 0, 0]);
    assert_eq!(source.loads, 1);
}

#[test]
fn live_line_ink_guards_unlit_and_non_indexed_fonts_and_tracks_only_used_lines() {
    let set = DialogueSet::load(&psiv_testkit::sandbox_pack()).unwrap();
    let indexed_png = synthetic_indexed_font(&set);
    let rgba_png = synthetic_rgba_font(&set);

    let mut plane = TextPlane::default();
    // Ending staff origin (col 3, row 8 -> (24, 64)), line 2 (0xC100).
    plane.draw(0xFFFF_8406, 0xC100, "A").unwrap();
    plane.consume(&SceneOp::DmaPlanes);

    let mut source = MemoryFont::with_png(&set.font.png, indexed_png);
    let mut renderer = TextPlaneRenderer::default();
    renderer.configure(set.clone());

    // Negative control 1: unlit CRAM draws nothing for Ink::Line and does not load font.
    let mut unlit = live_word(0x0EEE);
    let words = *unlit.words();
    unlit.update(false, &words, 2);
    assert_eq!(
        renderer
            .sync(&plane, None, Some(&unlit), &mut source)
            .unwrap(),
        PlaneStatus::Hidden
    );
    assert_eq!(source.loads, 0);
    assert!(!renderer.needs_redraw(&plane, None, Some(&unlit)));
    let mut scratch = Surface::default();
    assert!(
        !renderer
            .paint(&plane, None, Some(&unlit), &mut scratch, &mut source)
            .unwrap()
    );
    assert!(scratch.rgba().iter().all(|&b| b == 0));

    // Live CRAM: staff roll fades through 0xEEE -> 0x888 -> 0x222 -> 0xAAA -> 0xEEE.
    let mut cram_words = [0u16; 64];
    let mut cram = CramState::default();
    for (rev, word) in [0x0EEEu16, 0x0888, 0x0222, 0x0AAA, 0x0EEE]
        .into_iter()
        .enumerate()
    {
        cram_words[TEXT_COLOUR_SLOT] = word;
        cram.update(true, &cram_words, rev as u64 + 1);
        assert!(renderer.needs_redraw(&plane, None, Some(&cram)));
        let PlaneStatus::Ready { surface, changed } = renderer
            .sync(&plane, None, Some(&cram), &mut source)
            .unwrap()
        else {
            panic!("expected live line-2 staff surface");
        };
        assert!(changed);
        let [r, g, b] = cram_rgb(word);
        assert_eq!(pixel(surface, 25, 64), [r, g, b, 255], "word {word:#06x}");
        assert_eq!(pixel(surface, 24, 64), [0, 0, 0, 0], "transparent index 0");
    }
    assert_eq!(source.loads, 1);

    // Negative control 2: changing unrelated CRAM line 0 (water cycle) triggers zero redraw.
    cram_words[0] = 0x000E;
    cram_words[15] = 0x0E00;
    cram.update(true, &cram_words, 100);
    assert!(!renderer.needs_redraw(&plane, None, Some(&cram)));
    let PlaneStatus::Ready { changed, .. } = renderer
        .sync(&plane, None, Some(&cram), &mut source)
        .unwrap()
    else {
        panic!("expected cached staff surface on line-0 change");
    };
    assert!(!changed);

    // Negative control 3: non-indexed RGBA mod font draws nothing for Ink::Line even when live,
    // while Ink::Caption still draws baked RGBA pixels modulated by TEXT_COLOUR_SLOT.
    let mut mod_source = MemoryFont::with_png(&set.font.png, rgba_png);
    let mut mod_renderer = TextPlaneRenderer::default();
    mod_renderer.configure(set);
    assert_eq!(
        mod_renderer
            .sync(&plane, None, Some(&cram), &mut mod_source)
            .unwrap(),
        PlaneStatus::Hidden
    );
    assert_eq!(mod_source.loads, 1);
    assert!(!mod_renderer.needs_redraw(&plane, None, Some(&cram)));

    // Adding a caption now draws using the already-loaded baked RGBA mod font without reloading.
    assert!(mod_renderer.needs_redraw(&plane, Some("A"), Some(&cram)));
    let PlaneStatus::Ready { surface, changed } = mod_renderer
        .sync(&plane, Some("A"), Some(&cram), &mut mod_source)
        .unwrap()
    else {
        panic!("expected baked mod caption surface");
    };
    assert!(changed);
    assert_eq!(mod_source.loads, 1);
    assert_eq!(pixel(surface, 33, 185), [100, 150, 200, 255]);
    // Staff cell at (25, 64) remained skipped under the live-indexed guard.
    assert_eq!(pixel(surface, 25, 64), [0, 0, 0, 0]);
}

#[test]
fn caption_draws_last_over_plane_cells_and_tracks_text_colour_slot() {
    let set = DialogueSet::load(&psiv_testkit::sandbox_pack()).unwrap();
    let mut source = MemoryFont::with_png(&set.font.png, synthetic_indexed_font(&set));
    let mut renderer = TextPlaneRenderer::default();
    renderer.configure(set);

    // Row 23, column 4 is plane-A offset (23 * 64 + 4) * 2 = 0x0B88 -> 0xFFFF_8B88 -> (32, 184).
    // Tile 0x2100 selects CRAM line 1 (`(0x2100 >> 13) & 3 == 1`).
    let mut plane = TextPlane::default();
    plane.draw(0xFFFF_8B88, 0x2100, "B").unwrap();
    plane.consume(&SceneOp::DmaPlanes);

    let mut words = [0u16; 64];
    words[16 + 15] = 0x000E; // line 1 colour 15: red
    words[TEXT_COLOUR_SLOT] = 0x0E00; // caption slot: blue
    let mut cram = live_cram(words, 1);

    // Caption "A" overlaps plane cell "B" at (32, 184).
    // At (32, 184), 'A' is transparent while 'B' is opaque -> underlying red 'B' shows through!
    // At (34, 186) (dx=2, dy=2), both 'B' and 'A' are opaque -> caption 'A' draws LAST (blue)!
    // Missing glyph before second 'A' skips column 1, placing 'A' at column 2 (x = 48).
    let caption = "A\u{10ffff}A";
    let PlaneStatus::Ready { surface, changed } = renderer
        .sync(&plane, Some(caption), Some(&cram), &mut source)
        .unwrap()
    else {
        panic!("expected combined plane + caption surface");
    };
    assert!(changed);
    assert_eq!(pixel(surface, 32, 184), [238, 0, 0, 255]);
    assert_eq!(pixel(surface, 34, 186), [0, 0, 238, 255]);
    assert_eq!(pixel(surface, 41, 184), [0, 0, 0, 0]);
    assert_eq!(pixel(surface, 49, 184), [0, 0, 238, 255]);

    // Changing an unrelated CRAM word (line 3) does NOT redraw.
    words[48 + 5] = 0x00E0;
    cram.update(true, &words, 2);
    assert!(!renderer.needs_redraw(&plane, Some(caption), Some(&cram)));

    // Changing TEXT_COLOUR_SLOT DOES redraw caption to green while keeping line-1 'B' red.
    words[TEXT_COLOUR_SLOT] = 0x00E0;
    cram.update(true, &words, 3);
    assert!(renderer.needs_redraw(&plane, Some(caption), Some(&cram)));
    let PlaneStatus::Ready { surface, changed } = renderer
        .sync(&plane, Some(caption), Some(&cram), &mut source)
        .unwrap()
    else {
        panic!("expected updated caption surface");
    };
    assert!(changed);
    assert_eq!(pixel(surface, 32, 184), [238, 0, 0, 255]);
    assert_eq!(pixel(surface, 34, 186), [0, 238, 0, 255]);
}

#[test]
fn display_bounds_vram_pattern_overwrite_and_error_atomicity() {
    let set = DialogueSet::load(&psiv_testkit::sandbox_pack()).unwrap();
    let mut source = MemoryFont::with_png(&set.font.png, synthetic_indexed_font(&set));
    let mut renderer = TextPlaneRenderer::default();
    renderer.configure(set.clone());

    // 1. Plane wrapping and offscreen cells (columns 40..64, rows 28..32 stay offscreen;
    //    cell (63, 31) bottom half wraps to (63, 0) offscreen, while col 0 row 0 draws).
    let mut plane = TextPlane::default();
    plane.set_colour(0x0EEE);
    // Write at col 63, row 31 (0xFFFF_8FFE): char 0 at (63,31)/(63,0), char 1 at (0,31)/(0,0)!
    plane.draw(0xFFFF_8FFE, 0x4100, "AB").unwrap();
    plane.consume(&SceneOp::DmaPlanes);
    let PlaneStatus::Ready { surface, changed } =
        renderer.sync(&plane, None, None, &mut source).unwrap()
    else {
        panic!("expected wrapped text surface");
    };
    assert!(changed);
    // Bottom half of 'B' wrapped into visible screen cell (0, 0), pixel (3, 3).
    assert_eq!(pixel(surface, 3, 3), [238, 238, 238, 255]);

    // 2. Overwriting a VRAM pattern referenced by a visible screen cell repaints before DMA.
    let rev_before = plane.revision();
    plane.draw(0xFFFF_8406, 0x4100, "BA").unwrap();
    assert!(plane.revision() > rev_before);
    assert!(renderer.needs_redraw(&plane, None, None));
    let PlaneStatus::Ready { surface, changed } =
        renderer.sync(&plane, None, None, &mut source).unwrap()
    else {
        panic!("expected VRAM-overwritten surface");
    };
    assert!(changed);
    // Now cell (0, 0) holds bottom half of 'A' (pixel (1, 1) opaque, (3, 3) transparent).
    assert_eq!(pixel(surface, 1, 1), [238, 238, 238, 255]);
    assert_eq!(pixel(surface, 3, 3), [0, 0, 0, 0]);

    // 3. Long flight caption extending past 320px clips cleanly without panicking or wrapping.
    let long_caption = "A".repeat(48);
    let PlaneStatus::Ready { surface, .. } = renderer
        .sync(&plane, Some(&long_caption), None, &mut source)
        .unwrap()
    else {
        panic!("expected clipped long caption");
    };
    // Column 35 draws at x = 32 + 35*8 = 312..320; pixel (313, 184) is in bounds.
    assert_eq!(pixel(surface, 313, 184), [238, 238, 238, 255]);
    // Must not wrap onto row 200 (y = 200).
    assert_eq!(pixel(surface, 1, 200), [0, 0, 0, 0]);

    // 4. Negative control: out-of-bounds glyph source rect fails atomically.
    let tiny_png = RawPng {
        width: 8,
        height: 8,
        depth: 8,
        colour: 6,
        plte: None,
        trns: None,
        pixels: &[255u8; 8 * 8 * 4],
    }
    .encode();
    let mut bad_source = MemoryFont::with_png(&set.font.png, tiny_png);
    let mut bad_renderer = TextPlaneRenderer::default();
    bad_renderer.configure(set);

    let mut canvas = Surface::default();
    let sentinel = Sheet::from_rgba(1, 1, vec![9, 8, 7, 255]).unwrap();
    canvas.blit_at(&sentinel, 0, 0);
    // paint_over fails atomically without disturbing pre-existing pixels.
    assert!(
        bad_renderer
            .paint_over(&plane, Some("A"), None, &mut canvas, &mut bad_source)
            .is_err()
    );
    assert_eq!(pixel(&canvas, 0, 0), [9, 8, 7, 255]);
    // paint clears surface first and leaves it cleanly cleared on error.
    assert!(
        bad_renderer
            .paint(&plane, Some("A"), None, &mut canvas, &mut bad_source)
            .is_err()
    );
    assert!(canvas.rgba().iter().all(|&b| b == 0));
    // sync drops its surface and cached draw state on error.
    assert!(
        bad_renderer
            .sync(&plane, Some("A"), None, &mut bad_source)
            .is_err()
    );
    assert_eq!(bad_renderer.residency().surface_bytes, 0);
}

#[test]
fn residency_eviction_paint_sync_interleaving_and_cross_plane_isolation() {
    let pack_path = psiv_testkit::sandbox_pack();
    let overlay = PackOverlay::base(&pack_path);
    let set = DialogueSet::load(&pack_path).unwrap();

    let mut source = MemoryFont::with_png(&set.font.png, synthetic_indexed_font(&set));
    let mut renderer = TextPlaneRenderer::default();
    renderer.configure(set.clone());

    let mut plane_a = TextPlane::default();
    plane_a.set_colour(0x0EEE);
    plane_a.draw(0xFFFF_840A, 0x4200, "A").unwrap();
    plane_a.consume(&SceneOp::DmaPlanes);

    let mut plane_b = TextPlane::default();
    plane_b.set_colour(0x0EEE);
    plane_b.draw(0xFFFF_840A, 0x4200, "B").unwrap();
    plane_b.consume(&SceneOp::DmaPlanes);
    assert_eq!(
        plane_a.revision(),
        plane_b.revision(),
        "independent planes share the same revision number"
    );

    let PlaneStatus::Ready { surface, changed } =
        renderer.sync(&plane_a, None, None, &mut source).unwrap()
    else {
        panic!("expected plane_a surface");
    };
    assert!(changed);
    assert_eq!(pixel(surface, 41, 64), [238, 238, 238, 255]);
    let res = renderer.residency();
    assert_eq!(res.images, 1);
    assert!(res.image_bytes > 0);
    assert_eq!(res.surface_bytes, WIDTH * HEIGHT * 4);

    // paint() with plane_b between syncs does not corrupt cached sync surface for plane_a,
    // and switching sync() to plane_b (same revision!) still detects the change and repaints.
    let mut scratch = Surface::default();
    assert!(
        renderer
            .paint(&plane_b, None, None, &mut scratch, &mut source)
            .unwrap()
    );
    assert_eq!(pixel(&scratch, 40, 64), [238, 238, 238, 255]);
    assert_eq!(pixel(&scratch, 41, 64), [0, 0, 0, 0]);

    let PlaneStatus::Ready { surface, changed } =
        renderer.sync(&plane_a, None, None, &mut source).unwrap()
    else {
        panic!("expected cached plane_a surface after scratch paint");
    };
    assert!(!changed);
    assert_eq!(pixel(surface, 41, 64), [238, 238, 238, 255]);

    assert!(renderer.needs_redraw(&plane_b, None, None));
    let PlaneStatus::Ready { surface, changed } =
        renderer.sync(&plane_b, None, None, &mut source).unwrap()
    else {
        panic!("expected plane_b repaint despite equal revision");
    };
    assert!(changed);
    assert_eq!(pixel(surface, 40, 64), [238, 238, 238, 255]);
    assert_eq!(pixel(surface, 41, 64), [0, 0, 0, 0]);
    assert_eq!(source.loads, 1);

    // ClearPlanes + DmaPlanes hides text; reconcile immediately evicts font and surface.
    plane_b.consume(&SceneOp::Presentation(PresentationOp::ClearPlanes));
    assert_eq!(renderer.reconcile(&plane_b, None, None), (true, false));
    plane_b.consume(&SceneOp::DmaPlanes);
    assert_eq!(renderer.reconcile(&plane_b, None, None), (false, true));
    assert_eq!(renderer.residency(), PlaneResidency::default());
    assert_eq!(renderer.reconcile(&plane_b, None, None), (false, false));

    // Invalidate drops residency and forces a fresh load on next sync.
    let _ = renderer.sync(&plane_a, None, None, &mut source).unwrap();
    assert_eq!(source.loads, 2);
    renderer.invalidate();
    assert_eq!(renderer.residency(), PlaneResidency::default());
    assert!(renderer.needs_redraw(&plane_a, None, None));
    let _ = renderer.sync(&plane_a, None, None, &mut source).unwrap();
    assert_eq!(source.loads, 3);

    // Unavailable font (Ok(None)) is logged/attempted once per visibility span, not spammed.
    let mut missing = MemoryFont::default();
    let mut missing_renderer = TextPlaneRenderer::default();
    missing_renderer.configure(set.clone());
    assert_eq!(
        missing_renderer
            .sync(&plane_a, None, None, &mut missing)
            .unwrap(),
        PlaneStatus::Hidden
    );
    assert_eq!(missing.loads, 1);
    assert!(!missing_renderer.needs_redraw(&plane_a, None, None));
    assert_eq!(
        missing_renderer
            .sync(&plane_a, None, None, &mut missing)
            .unwrap(),
        PlaneStatus::Hidden
    );
    assert_eq!(missing.loads, 1);
    missing_renderer.invalidate();
    let _ = missing_renderer
        .sync(&plane_a, None, None, &mut missing)
        .unwrap();
    assert_eq!(missing.loads, 2);

    // Strict loader error clears cached residency and never returns stale pixels.
    let mut err_source = MemoryFont {
        strict_missing: true,
        ..MemoryFont::default()
    };
    renderer.invalidate();
    assert!(
        renderer
            .sync(&plane_a, None, None, &mut err_source)
            .is_err()
    );
    assert_eq!(renderer.residency(), PlaneResidency::default());
    assert!(renderer.needs_redraw(&plane_a, None, None));

    // Real committed sandbox PackOverlay loads dialogue/font.png and draws non-empty pixels.
    let mut sandbox_renderer = TextPlaneRenderer::default();
    sandbox_renderer.configure(set);
    let PlaneStatus::Ready { surface, changed } = sandbox_renderer
        .sync(&plane_a, Some("A"), None, &overlay)
        .unwrap()
    else {
        panic!("expected sandbox PackOverlay text render");
    };
    assert!(changed);
    assert!(
        surface
            .rgba()
            .as_chunks::<4>()
            .0
            .iter()
            .any(|px| px[3] == 255),
        "sandbox font must rasterize visible opaque glyph pixels"
    );
}
