//! The shared CRAM's generation: what keys every recolour across runtimes.

use psiv_data::color::IndexLayout;

use super::{CramState, IndexedPixels};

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
    let mut pixels = IndexedPixels::new(IndexLayout::Line(0), vec![1], vec![255]);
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
