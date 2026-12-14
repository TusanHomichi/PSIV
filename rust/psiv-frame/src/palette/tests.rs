//! The shared CRAM's generation: what keys every recolour across runtimes.

use psiv_data::color::IndexLayout;

use super::{CramState, IndexedPixels};

fn image(layout: IndexLayout, indices: Vec<u8>, alpha: Vec<u8>) -> IndexedPixels {
    assert_eq!(indices.len(), alpha.len());
    IndexedPixels::new(layout, indices.into_iter().zip(alpha).map(|(i, a)| [i, a]))
}

impl IndexedPixels {
    fn recolor(&mut self, cram: &CramState) -> Option<Vec<u8>> {
        let mut out = vec![0; self.byte_len()];
        self.recolor_into(cram, &mut out).unwrap().then_some(out)
    }
}

fn words(fill: u16) -> [u16; 64] {
    [fill; 64]
}

/// Every change is a new generation; taking the same palette again is not.
#[test]
fn the_generation_rises_with_every_change_and_only_then() {
    let mut cram = CramState::default();
    assert_eq!(cram.generation(), 0);
    assert!(
        !cram.update(false, &words(0), 0),
        "the default is no change"
    );
    assert!(cram.update(true, &words(0x0222), 1));
    assert_eq!(cram.generation(), 1);
    assert!(!cram.update(true, &words(0x0222), 1));
    assert_eq!(cram.generation(), 1);
    // Each of the three inputs alone is a change.
    assert!(cram.update(true, &words(0x0222), 2));
    assert!(cram.update(true, &words(0x0444), 2));
    assert!(cram.update(false, &words(0x0444), 2));
    assert_eq!(cram.generation(), 4);
    assert!(!cram.live());
    assert_eq!(cram.revision(), 2);
    assert_eq!(cram.words(), &words(0x0444));
}

/// A new runtime (START, CONTINUE, a defeat's title) starts its revision
/// over. Art last drawn at revision 1 of the old runtime must redraw when
/// the new one reaches revision 1 with other words: keyed by the runtime's
/// revision it kept the old colours.
#[test]
fn art_redraws_when_a_new_runtime_repeats_a_revision() {
    let mut pixels = image(IndexLayout::Line(0), vec![1], vec![255]);
    let mut cram = CramState::default();
    let mut old = words(0);
    old[1] = 0x000E;
    cram.update(true, &old, 1);
    let first = pixels.recolor(&cram).expect("the first draw");
    assert_eq!(first, vec![238, 0, 0, 255]);
    assert_eq!(pixels.recolor(&cram), None, "an unchanged palette");

    // The session's next runtime: revision 1 again, line 0 word 1 blue.
    let mut new = words(0);
    new[1] = 0x0E00;
    assert!(cram.update(true, &new, 1));
    assert_eq!(pixels.recolor(&cram), Some(vec![0, 0, 238, 255]));
}

/// Modifying CRAM line 0 (e.g. a water/lava cycle) bumps only line 0's
/// generation, so sprites on lines 2 and 3 perform zero recolour work.
#[test]
fn line_zero_update_skips_recolor_for_other_lines() {
    let mut cram = CramState::default();
    let mut palette = words(0);
    palette[1] = 0x000E; // line 0 index 1: red
    palette[32 + 1] = 0x00E0; // line 2 index 1: green
    palette[48 + 1] = 0x0E00; // line 3 index 1: blue
    assert!(cram.update(true, &palette, 1));

    let mut line0 = image(IndexLayout::Line(0), vec![1], vec![255]);
    let mut line2 = image(IndexLayout::Line(2), vec![1], vec![255]);
    let mut line3 = image(IndexLayout::Line(3), vec![1], vec![255]);
    let mut panel_23 = image(
        IndexLayout::Panel { a: 2, b: 3 },
        vec![2, 18],
        vec![255, 255],
    );
    let mut plane = image(IndexLayout::Plane, vec![1, 33], vec![255, 255]);

    assert_eq!(line0.recolor(&cram), Some(vec![238, 0, 0, 255]));
    assert_eq!(line2.recolor(&cram), Some(vec![0, 238, 0, 255]));
    assert_eq!(line3.recolor(&cram), Some(vec![0, 0, 238, 255]));
    assert_eq!(
        panel_23.recolor(&cram),
        Some(vec![0, 238, 0, 255, 0, 0, 238, 255])
    );
    assert_eq!(
        plane.recolor(&cram),
        Some(vec![238, 0, 0, 255, 0, 238, 0, 255])
    );

    let gen2_before = cram.line_generation(2);
    let gen3_before = cram.line_generation(3);

    // Cycle CRAM line 0 only.
    palette[1] = 0x00EE;
    assert!(cram.update(true, &palette, 2));
    assert_eq!(cram.line_generation(2), gen2_before);
    assert_eq!(cram.line_generation(3), gen3_before);

    // Line 0 and Plane redraw; lines 2, 3, and Panel(2, 3) skip recolouring completely.
    assert_eq!(line0.recolor(&cram), Some(vec![238, 238, 0, 255]));
    assert_eq!(
        line2.recolor(&cram),
        None,
        "line 2 must not recolor on line 0 update"
    );
    assert_eq!(
        line3.recolor(&cram),
        None,
        "line 3 must not recolor on line 0 update"
    );
    assert_eq!(
        panel_23.recolor(&cram),
        None,
        "panel on lines 2 & 3 must not recolor on line 0 update"
    );
    assert_eq!(
        plane.recolor(&cram),
        Some(vec![238, 238, 0, 255, 0, 238, 0, 255]),
        "plane reads all lines so it redraws"
    );

    // Now modify line 3: line 3 and panel_23 redraw, line 2 still skips.
    palette[48 + 1] = 0x0EEE;
    assert!(cram.update(true, &palette, 3));
    assert_eq!(line2.recolor(&cram), None, "line 2 unchanged");
    assert_eq!(line3.recolor(&cram), Some(vec![238, 238, 238, 255]));
    assert_eq!(
        panel_23.recolor(&cram),
        Some(vec![0, 238, 0, 255, 238, 238, 238, 255])
    );
}

/// `recolor_into` reuses the caller's staging buffer and produces bit-exact
/// RGBA8 output identical to `psiv_data::color::recolor` across all layouts.
#[test]
fn recolor_into_matches_reference_for_all_layouts_and_indices() {
    let mut palette = [0u16; 64];
    for (i, slot) in palette.iter_mut().enumerate() {
        let r = ((i & 7) as u16) << 1;
        let g = (((i >> 3) & 7) as u16) << 5;
        let b = (((i * 3) & 7) as u16) << 9;
        *slot = r | g | b;
    }
    let mut cram = CramState::default();
    cram.update(true, &palette, 1);

    let indices: Vec<u8> = (0u8..=255).collect();
    let alpha: Vec<u8> = (0u8..=255)
        .map(|i| match i % 3 {
            0 => 0,
            1 => 128,
            _ => 255,
        })
        .collect();

    for layout in [
        IndexLayout::Line(0),
        IndexLayout::Line(1),
        IndexLayout::Line(2),
        IndexLayout::Line(3),
        IndexLayout::Panel { a: 0, b: 1 },
        IndexLayout::Panel { a: 2, b: 3 },
        IndexLayout::Plane,
    ] {
        let expected =
            psiv_data::color::recolor(&indices, &alpha, |index| layout.slot(index), &palette);
        let mut pixels = image(layout, indices.clone(), alpha.clone());
        let mut staging = vec![0xAA; indices.len() * 4];
        assert!(pixels.recolor_into(&cram, &mut staging).unwrap());
        assert_eq!(staging, expected, "{layout:?}");
        // Second call with no CRAM change skips work and leaves staging intact.
        assert!(!pixels.recolor_into(&cram, &mut staging).unwrap());
    }
}

#[test]
fn palette_identity_includes_the_words_even_at_the_same_generation() {
    let mut red = CramState::default();
    let mut blue = CramState::default();
    red.update(true, &words(0x000e), 1);
    blue.update(true, &words(0x0e00), 1);
    for layout in [
        IndexLayout::Line(2),
        IndexLayout::Panel { a: 2, b: 3 },
        IndexLayout::Plane,
    ] {
        let mut pixels = image(layout, vec![1], vec![255]);
        assert_eq!(pixels.recolor(&red).unwrap(), [238, 0, 0, 255]);
        assert_eq!(pixels.recolor(&blue).unwrap(), [0, 0, 238, 255]);
        assert_eq!(pixels.recolor(&red).unwrap(), [238, 0, 0, 255]);
    }
}

#[test]
fn palette_size_errors_leave_the_previous_draw_intact() {
    let mut state = CramState::default();
    state.update(true, &words(0xe), 1);
    let mut pixels = image(IndexLayout::Line(2), vec![1, 0], vec![255, 0]);
    let mut short = [11; 7];
    assert!(pixels.recolor_into(&state, &mut short).is_err());
    let mut long = [11; 9];
    assert!(pixels.recolor_into(&state, &mut long).is_err());
    assert_eq!(long, [11; 9]);
    assert_eq!(short, [11; 7]);
    assert_eq!(
        pixels.recolor(&state).unwrap(),
        [238, 0, 0, 255, 0, 0, 0, 0]
    );
}

#[test]
fn independent_drawings_can_share_the_same_indices() {
    let mut state = CramState::default();
    let mut palette = words(0);
    palette[1] = 0x000e;
    palette[17] = 0x00e0;
    state.update(true, &palette, 1);
    let mut a = IndexedPixels::new(IndexLayout::Line(0), [[1, 128]]);
    assert_eq!(a.recolor(&state).unwrap(), [238, 0, 0, 128]);
    let mut b = a.with_layout(IndexLayout::Line(1));
    let mut copy = a.with_layout(IndexLayout::Line(0));
    assert!(std::sync::Arc::ptr_eq(&a.pixels, &b.pixels));
    assert_eq!(copy.recolor(&state).unwrap(), [238, 0, 0, 128]);
    assert_eq!(b.recolor(&state).unwrap(), [0, 238, 0, 128]);
    assert_eq!(a.recolor(&state), None);
}
