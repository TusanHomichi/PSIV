//! The field layer's composition on synthetic pictures, strips and CRAM: no
//! pack, no session.

use std::collections::BTreeMap;

use psiv_core::palette::PALETTE_WORDS;
use psiv_data::color::cram_rgb;

use super::{FieldObject, FieldSprite, SpriteStrips, Strip, compose};
use crate::frame::{Coverage, HEIGHT, Layer, Rect, WIDTH};
use crate::indexed::Indexed;
use crate::map::MapPictures;
use crate::software::Unsupported;

fn words() -> [u16; PALETTE_WORDS] {
    std::array::from_fn(|slot| ((slot as u16 & 7) << 1) | (((slot as u16 >> 3) & 7) << 5))
}

fn picture(width: usize, height: usize, index: impl Fn(usize, usize) -> u8) -> Indexed {
    let mut pixels = Vec::with_capacity(width * height);
    for y in 0..height {
        for x in 0..width {
            pixels.push(index(x, y));
        }
    }
    Indexed {
        width,
        height,
        opaque: pixels.iter().map(|&index| index != 0).collect(),
        index: pixels,
        palette: (0..64u8).map(|index| [index, 1, 2]).collect(),
    }
}

/// A base of slot 1 everywhere, a priority overlay of slot 17 on rows
/// 40..48 only, both lit, the picture `width` wide.
fn pictures(width: usize) -> MapPictures {
    MapPictures::from_pictures(
        picture(width, HEIGHT, |_, _| 1),
        Some(picture(width, HEIGHT, |_, y| {
            if (40..48).contains(&y) { 17 } else { 0 }
        })),
        true,
    )
}

/// One 8x16 sheet `id` of two frames on CRAM `line`: frame 0 opaque index
/// 5 in its left half, frame 1 index 6 everywhere; index 0 elsewhere.
fn strips(sheets: &[(&str, Option<u8>)]) -> SpriteStrips {
    let strip = |line| Strip {
        picture: picture(16, 16, |x, _| match x {
            0..4 => 5,
            8.. => 6,
            _ => 0,
        }),
        line,
        frame_count: 2,
        frame: (8, 16),
    };
    SpriteStrips {
        strips: sheets
            .iter()
            .map(|&(id, line)| (id.to_owned(), strip(line)))
            .collect::<BTreeMap<_, _>>(),
    }
}

fn sprite(object: FieldObject, sheet: &str, frame: Option<i32>, at: (i32, i32)) -> FieldSprite {
    FieldSprite {
        object,
        sheet: sheet.to_owned(),
        frame,
        rect: Rect::new(at.0, at.1, 8, 16),
    }
}

fn layer(sprites: &[FieldSprite]) -> Layer {
    compose(
        &pictures(WIDTH),
        (0, 0),
        &words(),
        true,
        sprites,
        &strips(&[("a", Some(2)), ("b", Some(3))]),
    )
    .expect("the sprites draw")
}

fn colour(slot: usize) -> [u8; 3] {
    cram_rgb(words()[slot])
}

/// The base draws first, a sprite over it, the priority overlay over the
/// sprite; every pixel is covered.
#[test]
fn a_sprite_draws_between_the_base_and_the_priority_overlay() {
    let leader = sprite(FieldObject::Leader, "a", Some(0), (100, 36));
    let layer = layer(std::slice::from_ref(&leader));
    layer
        .covered(Rect::new(0, 0, WIDTH as i32, HEIGHT as i32))
        .expect("all of it");
    // Its opaque columns, on its own line (2: slot 32 + 5), above row 40.
    assert_eq!(layer.pixel(100, 36), Some(colour(37)));
    assert_eq!(layer.pixel(103, 39), Some(colour(37)));
    // Under the overlay's rows the overlay shows.
    assert_eq!(layer.pixel(100, 40), Some(colour(17)));
    assert_eq!(layer.pixel(103, 47), Some(colour(17)));
    // Below the overlay, the sprite again.
    assert_eq!(layer.pixel(100, 48), Some(colour(37)));
    // Its transparent columns, and the screen around it, are the base.
    assert_eq!(layer.pixel(104, 36), Some(colour(1)));
    assert_eq!(layer.pixel(99, 36), Some(colour(1)));
    // Negative control: drawn over the overlay, the sprite hides it.
    let mut above = layer.clone();
    strips(&[("a", Some(2))])
        .draw(&mut above, &leader, &words(), true)
        .unwrap();
    assert_eq!(above.pixel(100, 40), Some(colour(37)));
    assert_ne!(above, layer);
}

#[test]
fn the_frame_picks_the_strip_s_column_and_a_live_line_its_colours() {
    let one = layer(&[sprite(FieldObject::Object(0), "b", Some(1), (10, 100))]);
    // Frame 1 is the strip's second 8 columns: index 6 everywhere, line 3.
    for x in 10..18 {
        assert_eq!(one.pixel(x, 100), Some(colour(48 + 6)), "column {x}");
    }
    let zero = layer(&[sprite(FieldObject::Object(0), "b", Some(0), (10, 100))]);
    assert_ne!(zero, one, "another frame, another picture");
    assert_eq!(zero.pixel(10, 100), Some(colour(48 + 5)));
    // Unlit, the strip's own colours draw.
    let unlit = compose(
        &MapPictures::from_pictures(picture(WIDTH, HEIGHT, |_, _| 1), None, false),
        (0, 0),
        &words(),
        false,
        &[sprite(FieldObject::Object(0), "b", Some(1), (10, 100))],
        &strips(&[("b", None)]),
    )
    .unwrap();
    assert_eq!(unlit.pixel(10, 100), Some([6, 1, 2]));
    assert_eq!(unlit.pixel(30, 30), Some([1, 1, 2]));
}

/// A withheld sprite's whole rectangle is uncovered, under the overlay; a
/// drawn one beside it is not disturbed.
#[test]
fn a_withheld_sprite_uncovers_its_rectangle_below_the_overlay() {
    let layer = layer(&[
        sprite(FieldObject::Object(3), "a", None, (200, 36)),
        sprite(FieldObject::Leader, "a", Some(0), (100, 36)),
    ]);
    assert_eq!(
        layer.covered(Rect::new(200, 36, 8, 16)),
        Err(Coverage::Uncovered { x: 200, y: 36 })
    );
    // Its transparent columns are no surer than its opaque ones.
    assert!(layer.covered(Rect::new(206, 36, 1, 1)).is_err());
    // The overlay's rows over it still draw.
    layer
        .covered(Rect::new(200, 40, 8, 8))
        .expect("the overlay");
    assert_eq!(layer.pixel(204, 44), Some(colour(17)));
    layer
        .covered(Rect::new(100, 36, 8, 16))
        .expect("the drawn one");
    layer.covered(Rect::new(208, 36, 1, 16)).expect("beside it");
}

/// Sprite order is not modelled: where two sprites' opaque pixels meet the
/// layer is uncovered; where only one reaches, it draws.
#[test]
fn where_two_sprites_meet_the_layer_is_uncovered() {
    let layer = layer(&[
        sprite(FieldObject::Leader, "a", Some(0), (100, 100)),
        sprite(FieldObject::Follower(1), "b", Some(1), (102, 104)),
    ]);
    // The leader's opaque columns are 100..104; the follower is opaque
    // across 102..110 from row 104.
    assert_eq!(layer.pixel(101, 110), Some(colour(37)));
    assert!(layer.covered(Rect::new(102, 104, 1, 1)).is_err());
    assert!(layer.covered(Rect::new(103, 115, 1, 1)).is_err());
    assert_eq!(layer.pixel(104, 110), Some(colour(54)), "only the follower");
    assert_eq!(layer.pixel(102, 103), Some(colour(37)), "only the leader");
    // A transparent pixel of one over the other's opaque one is no meeting.
    let apart = self::layer(&[
        sprite(FieldObject::Leader, "a", Some(0), (100, 100)),
        sprite(FieldObject::Follower(1), "a", Some(0), (104, 100)),
    ]);
    apart
        .covered(Rect::new(100, 100, 12, 16))
        .expect("disjoint pixels");
}

/// Past the picture's edge neither the planes nor a sprite there is known.
#[test]
fn a_sprite_past_the_picture_s_edge_is_not_drawn_there() {
    let narrow = compose(
        &pictures(104),
        (0, 0),
        &words(),
        true,
        &[sprite(FieldObject::Leader, "a", Some(1), (100, 60))],
        &strips(&[("a", Some(2))]),
    )
    .unwrap();
    narrow.covered(Rect::new(100, 60, 4, 16)).expect("inside");
    assert_eq!(
        narrow.covered(Rect::new(104, 60, 1, 1)),
        Err(Coverage::Uncovered { x: 104, y: 60 })
    );
    // Off the screen it clips, as the VDP clips it.
    let clipped = layer(&[sprite(FieldObject::Leader, "a", Some(1), (-4, -8))]);
    assert_eq!(clipped.pixel(0, 0), Some(colour(38)));
    assert_eq!(clipped.pixel(4, 0), Some(colour(1)));
}

#[test]
fn art_the_layer_cannot_draw_is_refused() {
    let draw = |sprite: FieldSprite, strips: SpriteStrips| {
        compose(&pictures(WIDTH), (0, 0), &words(), true, &[sprite], &strips)
    };
    let leader = |frame| sprite(FieldObject::Leader, "a", Some(frame), (10, 10));
    assert!(matches!(
        draw(leader(2), strips(&[("a", Some(2))])),
        Err(Unsupported::Art(_))
    ));
    assert!(matches!(
        draw(leader(0), strips(&[("b", Some(2))])),
        Err(Unsupported::Art(_))
    ));
    // On a live palette a sheet needs a line.
    assert!(matches!(
        draw(leader(0), strips(&[("a", None)])),
        Err(Unsupported::Art(_))
    ));
    // Index 16 is past any line.
    let mut wide = strips(&[("a", Some(2))]);
    let strip = wide.strips.get_mut("a").unwrap();
    strip.picture.index[0] = 16;
    assert!(matches!(draw(leader(0), wide), Err(Unsupported::Art(_))));
    // A rect that is not the sheet's frame.
    let mut odd = leader(0);
    odd.rect.width = 9;
    assert!(matches!(
        draw(odd, strips(&[("a", Some(2))])),
        Err(Unsupported::Art(_))
    ));
    // A withheld sprite needs no art at all.
    assert!(draw(sprite(FieldObject::Leader, "c", None, (0, 0)), strips(&[])).is_ok());
}

/// Colour 0 of a line is the VDP's transparent one, even where the strip
/// marks it opaque.
#[test]
fn colour_0_is_transparent_on_a_live_line() {
    let mut zero = strips(&[("a", Some(2))]);
    let strip = zero.strips.get_mut("a").unwrap();
    strip.picture.opaque.fill(true);
    let layer = compose(
        &pictures(WIDTH),
        (0, 0),
        &words(),
        true,
        &[sprite(FieldObject::Leader, "a", Some(0), (100, 100))],
        &zero,
    )
    .unwrap();
    assert_eq!(layer.pixel(104, 100), Some(colour(1)), "the base shows");
    assert_eq!(layer.pixel(100, 100), Some(colour(37)));
}

#[test]
fn a_counter_turn_can_leave_the_sprite_on_its_previous_talk_frame() {
    use psiv_core::Direction::{Down, Left};
    let poses = crate::sprites::sprite_sequences([
        ("idle_down".to_owned(), vec![(0, 1)]),
        ("idle_left".to_owned(), vec![(1, 1)]),
    ]);
    let frame = |live, talk| super::resting_frame(&poses, "idle_down", Some(live), talk);
    assert_eq!(frame(Down, None), Some(0));
    assert_eq!(frame(Left, Some(Left)), None);
    assert_eq!(frame(Down, Some(Left)), None);
    assert_eq!(frame(Down, Some(Down)), Some(0));
}
