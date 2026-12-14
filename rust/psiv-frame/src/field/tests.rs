//! The field layer's composition on synthetic pictures, strips and CRAM: no
//! pack, no session.

use std::collections::BTreeMap;

use psiv_core::palette::PALETTE_WORDS;
use psiv_core::{CameraBounds, CameraEdges};
use psiv_data::color::cram_rgb;

use super::{
    FieldObject, FieldSprite, SpriteStrips, Strip, StripPicture, compose,
    wrapping_sprite_aliases_on_screen,
};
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
        picture: StripPicture::Indexed(picture(16, 16, |x, _| match x {
            0..4 => 5,
            8.. => 6,
            _ => 0,
        })),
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

/// Proven feet-Y ordering resolves overlapping opaque sprites, while an
/// unprovable equal-feet-Y tie without tree history stays uncovered.
#[test]
fn overlapping_sprites_resolve_by_feet_y_and_keep_unprovable_ties_uncovered() {
    let resolved = layer(&[
        sprite(FieldObject::Leader, "a", Some(0), (100, 100)),
        sprite(FieldObject::Follower(1), "b", Some(1), (102, 104)),
    ]);
    // Follower feet_y = 120 > Leader feet_y = 116: follower draws in front on
    // overlapping columns 102..104, rows 104..116.
    resolved
        .covered(Rect::new(100, 100, 10, 20))
        .expect("feet-Y resolves the overlap");
    assert_eq!(resolved.pixel(101, 110), Some(colour(37)));
    assert_eq!(resolved.pixel(102, 104), Some(colour(54)));
    assert_eq!(resolved.pixel(103, 115), Some(colour(54)));
    assert_eq!(
        resolved.pixel(104, 110),
        Some(colour(54)),
        "only the follower"
    );
    assert_eq!(
        resolved.pixel(102, 103),
        Some(colour(37)),
        "only the leader"
    );

    // Without tree history, Leader vs Object at equal feet_y is ambiguous:
    // overlapping opaque pixels stay uncovered while disjoint pixels draw.
    let tied = layer(&[
        sprite(FieldObject::Leader, "a", Some(0), (100, 100)),
        sprite(FieldObject::Object(0), "b", Some(1), (102, 100)),
    ]);
    assert_eq!(tied.pixel(101, 110), Some(colour(37)));
    assert!(tied.covered(Rect::new(102, 100, 1, 1)).is_err());
    assert!(tied.covered(Rect::new(103, 115, 1, 1)).is_err());
    assert_eq!(tied.pixel(104, 110), Some(colour(54)));

    // A transparent pixel of one over the other's opaque one is no meeting.
    let apart = self::layer(&[
        sprite(FieldObject::Leader, "a", Some(0), (100, 100)),
        sprite(FieldObject::Object(0), "a", Some(0), (104, 100)),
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
    let StripPicture::Indexed(picture) = &mut strip.picture else {
        panic!("expected indexed strip");
    };
    picture.index[0] = 16;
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
    let StripPicture::Indexed(picture) = &mut strip.picture else {
        panic!("expected indexed strip");
    };
    picture.opaque.fill(true);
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

#[test]
fn a_vehicle_draws_on_cram_line_3_under_the_overlay_and_resolves_npc_overlap() {
    let vehicle = sprite(FieldObject::Vehicle, "b", Some(0), (100, 36));
    let alone = layer(std::slice::from_ref(&vehicle));
    alone
        .covered(Rect::new(0, 0, WIDTH as i32, HEIGHT as i32))
        .expect("all pixels covered");
    // Opaque columns draw CRAM line 3 (slot 48 + 5); transparent columns keep base.
    assert_eq!(alone.pixel(100, 36), Some(colour(53)));
    assert_eq!(alone.pixel(103, 39), Some(colour(53)));
    assert_eq!(alone.pixel(104, 36), Some(colour(1)));
    // Priority overlay rows 40..48 win over the vehicle; below it, vehicle returns.
    assert_eq!(alone.pixel(100, 40), Some(colour(17)));
    assert_eq!(alone.pixel(103, 47), Some(colour(17)));
    assert_eq!(alone.pixel(100, 48), Some(colour(53)));
    // Negative control: drawing the vehicle above the overlay hides priority tiles.
    let mut above = alone.clone();
    strips(&[("b", Some(3))])
        .draw(&mut above, &vehicle, &words(), true)
        .unwrap();
    assert_eq!(above.pixel(100, 40), Some(colour(53)));
    assert_ne!(above, alone);

    // NPC south of vehicle (feet_y 120 > 116) draws in front on overlap.
    let npc_front = layer(&[
        sprite(FieldObject::Vehicle, "b", Some(0), (100, 100)),
        sprite(FieldObject::Object(0), "a", Some(1), (102, 104)),
    ]);
    npc_front
        .covered(Rect::new(100, 100, 10, 20))
        .expect("vehicle/NPC feet-Y overlap resolves");
    assert_eq!(npc_front.pixel(101, 110), Some(colour(53)));
    assert_eq!(npc_front.pixel(102, 104), Some(colour(38)));
    assert_eq!(npc_front.pixel(103, 115), Some(colour(38)));
    assert_eq!(npc_front.pixel(104, 110), Some(colour(38)));

    // Vehicle south of NPC (feet_y 120 > 116) draws in front on overlap.
    let vehicle_front = layer(&[
        sprite(FieldObject::Vehicle, "b", Some(0), (100, 104)),
        sprite(FieldObject::Object(0), "a", Some(1), (102, 100)),
    ]);
    assert_eq!(vehicle_front.pixel(102, 104), Some(colour(53)));
    assert_eq!(vehicle_front.pixel(103, 115), Some(colour(53)));
    assert_eq!(vehicle_front.pixel(102, 103), Some(colour(38)));

    // At equal feet_y, Vehicle is always created before map NPCs in Field::ready.
    let tied = layer(&[
        sprite(FieldObject::Vehicle, "b", Some(0), (100, 100)),
        sprite(FieldObject::Object(0), "a", Some(1), (102, 100)),
    ]);
    assert_eq!(tied.pixel(102, 104), Some(colour(38)));

    // A withheld vehicle uncovers its rectangle below the overlay.
    let withheld = layer(&[sprite(FieldObject::Vehicle, "b", None, (200, 36))]);
    assert!(withheld.covered(Rect::new(200, 36, 8, 4)).is_err());
    withheld
        .covered(Rect::new(200, 40, 8, 8))
        .expect("overlay still covers above withheld vehicle");
    assert_eq!(withheld.pixel(204, 44), Some(colour(17)));
}

#[test]
fn compose_draws_a_sprite_across_a_wrapping_seam_under_its_priority_overlay() {
    let base = picture(360, 260, |_, _| 1);
    let over = picture(360, 260, |_, y| if y < 8 { 17 } else { 0 });
    let wrapping = MapPictures::from_pictures(base.clone(), Some(over.clone()), true)
        .with_edges(CameraEdges::Wrapping);
    // Camera at (350, 256): horizontal seam at screen x = 10, vertical seam at
    // screen y = 4, so map priority rows 0..8 land at screen y = 4..12.
    let camera = (350, 256);
    let across = sprite(FieldObject::Leader, "a", Some(1), (6, 0));
    let strips = strips(&[("a", Some(2))]);
    let layer = compose(
        &wrapping,
        camera,
        &words(),
        true,
        std::slice::from_ref(&across),
        &strips,
    )
    .unwrap();
    layer
        .covered(Rect::new(0, 0, WIDTH as i32, HEIGHT as i32))
        .expect("wrapped base covers the whole screen");
    // Above the vertical seam (y = 0..4), sprite draws on both sides of x = 10.
    assert_eq!(layer.pixel(6, 2), Some(colour(38)));
    assert_eq!(layer.pixel(12, 2), Some(colour(38)));
    // Wrapped priority overlay covers screen rows 4..12 over the sprite.
    assert_eq!(layer.pixel(6, 4), Some(colour(17)));
    assert_eq!(layer.pixel(12, 11), Some(colour(17)));
    // Below the overlay (y = 12..16), the sprite reappears across x = 10.
    assert_eq!(layer.pixel(6, 12), Some(colour(38)));
    assert_eq!(layer.pixel(12, 15), Some(colour(38)));
    assert_eq!(layer.pixel(14, 15), Some(colour(1)));

    // Negative control: clamped sampling leaves pixels past (10, 4) uncovered.
    let clamped = MapPictures::from_pictures(base, Some(over), true);
    let cut = compose(&clamped, camera, &words(), true, &[across], &strips).unwrap();
    assert_eq!(
        cut.covered(Rect::new(10, 0, 1, 1)),
        Err(Coverage::Uncovered { x: 10, y: 0 })
    );
    assert_eq!(
        cut.covered(Rect::new(6, 4, 1, 1)),
        Err(Coverage::Uncovered { x: 6, y: 4 })
    );
}

#[test]
fn wrapping_seam_resolves_overlapping_vehicle_and_npc_under_wrapped_overlay() {
    let base = picture(360, 260, |_, _| 1);
    let over = picture(360, 260, |_, y| if y < 6 { 17 } else { 0 });
    let wrapping =
        MapPictures::from_pictures(base, Some(over), true).with_edges(CameraEdges::Wrapping);
    let camera = (350, 256);
    let strips = strips(&[("a", Some(2)), ("b", Some(3))]);
    // Vehicle and NPC overlap across the horizontal seam (x = 10) at equal feet_y:
    // history-invariant Vehicle < Object(0) resolves the overlap, while wrapped
    // overlay rows 4..10 draw above both.
    let tied = compose(
        &wrapping,
        camera,
        &words(),
        true,
        &[
            sprite(FieldObject::Vehicle, "b", Some(1), (6, 0)),
            sprite(FieldObject::Object(0), "a", Some(1), (9, 0)),
        ],
        &strips,
    )
    .unwrap();
    tied.covered(Rect::new(0, 0, WIDTH as i32, HEIGHT as i32))
        .expect("wrapped seam overlap resolves");
    assert_eq!(tied.pixel(7, 2), Some(colour(54)), "vehicle only");
    assert_eq!(
        tied.pixel(10, 2),
        Some(colour(38)),
        "Object(0) beats Vehicle across seam"
    );
    assert_eq!(
        tied.pixel(10, 6),
        Some(colour(17)),
        "wrapped overlay wins over both"
    );
    assert_eq!(
        tied.pixel(10, 12),
        Some(colour(38)),
        "Object(0) returns below overlay"
    );

    // Ambiguous equal-feet-Y overlap across a wrapping seam (Leader vs Object(0)
    // without tree history) leaves overlapping pixels uncovered below the wrapped
    // overlay while covering disjoint pixels and wrapped overlay rows.
    let ambiguous = compose(
        &wrapping,
        camera,
        &words(),
        true,
        &[
            sprite(FieldObject::Leader, "a", Some(1), (6, 0)),
            sprite(FieldObject::Object(0), "b", Some(1), (9, 0)),
        ],
        &strips,
    )
    .unwrap();
    assert_eq!(ambiguous.pixel(7, 2), Some(colour(38)), "leader only");
    assert_eq!(
        ambiguous.covered(Rect::new(9, 2, 1, 1)),
        Err(Coverage::Uncovered { x: 9, y: 2 }),
        "ambiguous wrapped overlap stays uncovered above overlay"
    );
    assert_eq!(
        ambiguous.covered(Rect::new(10, 12, 1, 1)),
        Err(Coverage::Uncovered { x: 10, y: 12 }),
        "ambiguous wrapped overlap stays uncovered below overlay"
    );
    ambiguous
        .covered(Rect::new(9, 4, 5, 6))
        .expect("wrapped overlay covers above ambiguous overlap");
    assert_eq!(ambiguous.pixel(10, 6), Some(colour(17)));
    assert_eq!(ambiguous.pixel(15, 2), Some(colour(54)), "object only");

    // Vertical-seam overlap: a sprite wrapped south of the seam (y = 2, feet_y 18)
    // draws in front of a sprite north of the seam (y = 0, feet_y 16) in screen
    // space, while the wrapped overlay still covers rows 4..10 above both.
    let vertical = compose(
        &wrapping,
        camera,
        &words(),
        true,
        &[
            sprite(FieldObject::Leader, "a", Some(1), (6, 0)),
            sprite(FieldObject::Object(0), "b", Some(1), (9, 2)),
        ],
        &strips,
    )
    .unwrap();
    vertical
        .covered(Rect::new(0, 0, WIDTH as i32, HEIGHT as i32))
        .expect("distinct screen feet-Y resolves vertical-seam overlap");
    assert_eq!(vertical.pixel(10, 1), Some(colour(38)), "north sprite only");
    assert_eq!(
        vertical.pixel(10, 2),
        Some(colour(54)),
        "south-wrapped sprite wins"
    );
    assert_eq!(vertical.pixel(10, 6), Some(colour(17)));
    assert_eq!(
        vertical.pixel(10, 12),
        Some(colour(54)),
        "south-wrapped sprite below overlay"
    );

    // Withheld sprite overlapping a drawn sprite across a wrapping seam uncovers
    // its rectangle below the wrapped overlay.
    let withheld = compose(
        &wrapping,
        camera,
        &words(),
        true,
        &[
            sprite(FieldObject::Leader, "a", None, (6, 0)),
            sprite(FieldObject::Object(0), "b", Some(1), (9, 2)),
        ],
        &strips,
    )
    .unwrap();
    assert_eq!(
        withheld.covered(Rect::new(10, 2, 1, 1)),
        Err(Coverage::Uncovered { x: 10, y: 2 })
    );
    withheld
        .covered(Rect::new(6, 4, 8, 6))
        .expect("wrapped overlay covers above withheld sprite");
    assert_eq!(withheld.pixel(15, 2), Some(colour(54)));
}

#[test]
fn wrapping_sprite_alias_guard_catches_left_of_zero_seam_and_small_torus() {
    let bounds = CameraBounds {
        width: 512,
        height: 512,
        edges: CameraEdges::Wrapping,
    };
    let clamped = CameraBounds {
        edges: CameraEdges::Clamped,
        ..bounds
    };
    assert!(!wrapping_sprite_aliases_on_screen(
        Rect::new(500, 80, 16, 24),
        clamped
    ));
    // Normal interior and right-edge seam positions have no second on-screen copy.
    assert!(!wrapping_sprite_aliases_on_screen(
        Rect::new(100, 80, 16, 24),
        bounds
    ));
    assert!(!wrapping_sprite_aliases_on_screen(
        Rect::new(0, 80, 16, 24),
        bounds
    ));
    // Far offscreen sprite has no alias intersecting the screen.
    assert!(!wrapping_sprite_aliases_on_screen(
        Rect::new(390, 390, 16, 24),
        bounds
    ));
    // Left-of-zero horizontal, vertical, and corner seams alias onto screen [0..].
    assert!(wrapping_sprite_aliases_on_screen(
        Rect::new(500, 80, 16, 24),
        bounds
    ));
    assert!(wrapping_sprite_aliases_on_screen(
        Rect::new(80, 500, 16, 24),
        bounds
    ));
    assert!(wrapping_sprite_aliases_on_screen(
        Rect::new(500, 500, 16, 24),
        bounds
    ));
    // On a 400px torus (< 2 * WIDTH), an object left behind camera/2 aliases at +400.
    let narrow_torus = CameraBounds {
        width: 400,
        height: 400,
        edges: CameraEdges::Wrapping,
    };
    assert!(wrapping_sprite_aliases_on_screen(
        Rect::new(-82, 80, 16, 24),
        narrow_torus
    ));
    // Empty wrapping extent is always refused.
    assert!(wrapping_sprite_aliases_on_screen(
        Rect::new(0, 0, 16, 24),
        CameraBounds {
            width: 0,
            height: 512,
            edges: CameraEdges::Wrapping,
        }
    ));
}

#[test]
fn eclipse_torch_and_beam_sprites_compose_with_coverage_and_overlap_controls() {
    use std::collections::BTreeSet;

    use psiv_core::{Camera, EclipseTorchObject, EclipseTorchSequence, EclipseTorchSpawn};

    use super::actors::{
        BEAM_SEQUENCE, ECLIPSE_TORCH_ART_TILE, ECLIPSE_TORCH_OBJECT_ID, TemporarySheetSpec,
        TemporarySheets, beam_frame, place_eclipse_torch,
    };
    use super::{FieldSpriteOrder, compose_ordered};
    use crate::scene::SceneVisuals;
    use crate::sprites::sprite_sequences;

    let torch_spec = TemporarySheetSpec {
        object_id: ECLIPSE_TORCH_OBJECT_ID,
        art_tile: ECLIPSE_TORCH_ART_TILE,
        png: "torch.png".to_owned(),
        frame_width: 8,
        frame_height: 16,
        origin_x: 8,
        origin_y: 28,
        sequences: sprite_sequences([("walk_up".to_owned(), vec![(0, 12), (1, 12)])]),
        playback_sequence: None,
        playback_once: false,
        load_art: Some((0x150000, ECLIPSE_TORCH_ART_TILE)),
        cram_line: Some(3),
    };
    let torch_sheet = torch_spec.sheet_id();
    let sheets = TemporarySheets::from_specs([torch_spec]).unwrap();
    let mut visuals = SceneVisuals::default();
    visuals.load_art(0x150000, ECLIPSE_TORCH_ART_TILE);

    let mut torch = EclipseTorchObject::new(EclipseTorchSpawn {
        slot: 3,
        x: 0xBC0,
        y: 0xA0,
        sequence: EclipseTorchSequence::Medium,
    });
    for _ in 0..12 {
        torch.object_pass();
    }
    assert_eq!(torch.mapping(), Some(1));

    let mut camera = Camera::new(CameraBounds {
        width: 4096,
        height: 4096,
        edges: CameraEdges::Clamped,
    });
    camera.set_position(0xB80, 0x60);

    let vp = super::SpriteViewport::native(camera.position());
    let mut placed = place_eclipse_torch(
        [&torch],
        &visuals,
        &sheets,
        &camera,
        vp,
        &mut BTreeSet::new(),
    )
    .unwrap();
    assert_eq!(placed.len(), 1);
    assert_eq!(placed[0].object, FieldObject::EclipseTorch(3));
    assert_eq!(placed[0].frame, Some(1));
    assert_eq!(placed[0].rect, Rect::new(56, 36, 8, 16));

    let beam_seqs = sprite_sequences([(BEAM_SEQUENCE.to_owned(), vec![(0, 5), (1, 5)])]);
    let beam = sprite(
        FieldObject::Object(4),
        "beam",
        beam_frame(&beam_seqs, 0),
        (100, 36),
    );
    placed.push(beam);

    let all_strips = strips(&[(torch_sheet.as_str(), Some(3)), ("beam", Some(3))]);
    let composed = compose(
        &pictures(WIDTH),
        (0, 0),
        &words(),
        true,
        &placed,
        &all_strips,
    )
    .expect("torch and beam compose");
    composed
        .covered(Rect::new(0, 0, WIDTH as i32, HEIGHT as i32))
        .expect("disjoint torch and beam cover the full layer");
    // Torch frame 1 is opaque index 6 on CRAM line 3 across rows 36..52, under overlay rows 40..48.
    assert_eq!(composed.pixel(56, 36), Some(colour(48 + 6)));
    assert_eq!(composed.pixel(63, 48), Some(colour(48 + 6)));
    assert_eq!(composed.pixel(56, 40), Some(colour(17)));
    // Beam frame 0 is opaque index 5 on left half (100..104) on CRAM line 3, transparent on 104..108.
    assert_eq!(composed.pixel(100, 36), Some(colour(48 + 5)));
    assert_eq!(composed.pixel(104, 36), Some(colour(1)));
    assert_eq!(composed.pixel(100, 40), Some(colour(17)));

    // Negative control: an earlier runtime pass draws mapping 0 and changes pixels.
    let mut earlier = EclipseTorchObject::new(EclipseTorchSpawn {
        slot: 3,
        x: 0xBC0,
        y: 0xA0,
        sequence: EclipseTorchSequence::Medium,
    });
    earlier.object_pass();
    let earlier_sprites = place_eclipse_torch(
        [&earlier],
        &visuals,
        &sheets,
        &camera,
        vp,
        &mut BTreeSet::new(),
    )
    .unwrap();
    let earlier_layer = compose(
        &pictures(WIDTH),
        (0, 0),
        &words(),
        true,
        &earlier_sprites,
        &all_strips,
    )
    .unwrap();
    assert_eq!(earlier_layer.pixel(56, 36), Some(colour(48 + 5)));
    assert_eq!(earlier_layer.pixel(62, 36), Some(colour(1)));

    // Negative control: equal-feet-Y overlap with EclipseTorch or RewrittenObject stays
    // uncovered even under observed tree order because temporary_nodes are allocated dynamically.
    let mut order = FieldSpriteOrder::default();
    order.rebuild_npcs();
    order.sync_followers(2);
    let mut overlapping = placed.clone();
    overlapping[1].rect = Rect::new(58, 36, 8, 16);
    let overlap_layer = compose_ordered(
        &pictures(WIDTH),
        (0, 0),
        &words(),
        true,
        &overlapping,
        &all_strips,
        Some(&order),
    )
    .unwrap();
    assert_eq!(overlap_layer.pixel(57, 36), Some(colour(48 + 6)));
    assert!(overlap_layer.covered(Rect::new(58, 36, 1, 1)).is_err());
    assert!(overlap_layer.covered(Rect::new(61, 48, 1, 1)).is_err());
    assert_eq!(overlap_layer.pixel(62, 36), Some(colour(48 + 6)));
    overlap_layer
        .covered(Rect::new(58, 40, 4, 8))
        .expect("priority overlay covers overlapped rows");

    let rewritten_tied = compose_ordered(
        &pictures(WIDTH),
        (0, 0),
        &words(),
        true,
        &[
            sprite(FieldObject::RewrittenObject(0), "beam", Some(1), (100, 100)),
            sprite(FieldObject::Object(1), "beam", Some(0), (102, 100)),
        ],
        &all_strips,
        Some(&order),
    )
    .unwrap();
    assert!(rewritten_tied.covered(Rect::new(102, 100, 1, 1)).is_err());
    // Distinct feet-Y still resolves via Field y_sort_enabled.
    let rewritten_front = compose_ordered(
        &pictures(WIDTH),
        (0, 0),
        &words(),
        true,
        &[
            sprite(FieldObject::RewrittenObject(0), "beam", Some(1), (100, 104)),
            sprite(FieldObject::Object(1), "beam", Some(0), (102, 100)),
        ],
        &all_strips,
        Some(&order),
    )
    .unwrap();
    rewritten_front
        .covered(Rect::new(100, 100, 10, 20))
        .expect("distinct feet-Y resolves rewritten NPC overlap");
    assert_eq!(rewritten_front.pixel(102, 104), Some(colour(48 + 6)));

    // Negative control: missing CRAM line on live palette is refused.
    let unlined = strips(&[(torch_sheet.as_str(), None), ("beam", Some(3))]);
    assert!(matches!(
        compose(&pictures(WIDTH), (0, 0), &words(), true, &placed, &unlined),
        Err(Unsupported::Art(_))
    ));
}

#[test]
fn temporary_objects_and_moving_platforms_compose_obeying_plank_tiers_and_ties() {
    let platform = sprite(
        FieldObject::TemporaryPlatform(1),
        "platform",
        Some(1),
        (40, 36),
    );
    let actor = sprite(FieldObject::Temporary(5), "actor", Some(0), (100, 36));
    let all_strips = strips(&[("platform", Some(3)), ("actor", Some(2))]);
    let composed = compose(
        &pictures(WIDTH),
        (0, 0),
        &words(),
        true,
        &[platform.clone(), actor.clone()],
        &all_strips,
    )
    .expect("disjoint temporary actors compose");
    composed
        .covered(Rect::new(0, 0, WIDTH as i32, HEIGHT as i32))
        .expect("full coverage");
    // Platform (frame 1: index 6 everywhere on CRAM line 3) draws under overlay rows 40..48.
    assert_eq!(composed.pixel(40, 36), Some(colour(48 + 6)));
    assert_eq!(composed.pixel(47, 48), Some(colour(48 + 6)));
    assert_eq!(composed.pixel(40, 40), Some(colour(17)));
    // Ordinary temporary actor (frame 0: left half index 5 on CRAM line 2).
    assert_eq!(composed.pixel(100, 36), Some(colour(32 + 5)));
    assert_eq!(composed.pixel(104, 36), Some(colour(1)));
    assert_eq!(composed.pixel(100, 40), Some(colour(17)));

    // Plank z-tier: overlapping $124 platform (z_index = 4) draws strictly behind
    // party leader (z_index = 5), with transparent leader pixels showing the plank
    // and priority overlay covering both.
    let leader = sprite(FieldObject::Leader, "actor", Some(0), (42, 36));
    let on_plank = compose(
        &pictures(WIDTH),
        (0, 0),
        &words(),
        true,
        &[platform, leader.clone()],
        &all_strips,
    )
    .expect("plank and actor compose");
    on_plank
        .covered(Rect::new(40, 36, 10, 16))
        .expect("leader over $124 plank is provably ordered and covered");
    assert_eq!(on_plank.pixel(40, 36), Some(colour(48 + 6)));
    assert_eq!(on_plank.pixel(42, 36), Some(colour(32 + 5)));
    assert_eq!(on_plank.pixel(45, 48), Some(colour(32 + 5)));
    // Right half of leader frame 0 is transparent, so platform shows through at x=46..48.
    assert_eq!(on_plank.pixel(46, 36), Some(colour(48 + 6)));
    assert_eq!(on_plank.pixel(42, 40), Some(colour(17)));

    // Negative control: equal-feet-Y overlap between an ordinary Temporary actor
    // (z_index = 5) and party leader (z_index = 5) without reused-node history
    // stays uncovered rather than guessing sprite-over-sprite order.
    let tied_temp = sprite(FieldObject::Temporary(1), "platform", Some(1), (40, 36));
    let overlap = compose(
        &pictures(WIDTH),
        (0, 0),
        &words(),
        true,
        &[tied_temp, leader],
        &all_strips,
    )
    .expect("unproved overlap composes safely");
    assert_eq!(overlap.pixel(40, 36), Some(colour(48 + 6)));
    assert!(overlap.covered(Rect::new(42, 36, 1, 1)).is_err());
    assert!(overlap.covered(Rect::new(45, 48, 1, 1)).is_err());
    assert_eq!(overlap.pixel(46, 36), Some(colour(48 + 6)));
    overlap
        .covered(Rect::new(42, 40, 4, 8))
        .expect("priority overlay covers overlapped rows");

    // Negative control: unlined temporary sheet is refused on a live palette.
    let unlined = strips(&[("platform", None), ("actor", Some(2))]);
    assert!(compose(&pictures(WIDTH), (0, 0), &words(), true, &[actor], &unlined).is_ok());
    assert!(matches!(
        compose(
            &pictures(WIDTH),
            (0, 0),
            &words(),
            true,
            &[sprite(
                FieldObject::Temporary(1),
                "platform",
                Some(1),
                (40, 36)
            )],
            &unlined,
        ),
        Err(Unsupported::Art(_))
    ));
}

#[test]
fn baked_rgba_map_partial_alpha_composes_with_field_sprites_conservatively() {
    use crate::surface::Sheet;

    // Baked base: opaque everywhere except column 104 (partial alpha 128) and
    // column 100 (partial alpha 128). Baked overlay: partial alpha on row 40,
    // opaque RGB on row 41, transparent elsewhere.
    let mut base_bytes = vec![0u8; WIDTH * HEIGHT * 4];
    let mut over_bytes = vec![0u8; WIDTH * HEIGHT * 4];
    for y in 0..HEIGHT {
        for x in 0..WIDTH {
            let at = (y * WIDTH + x) * 4;
            let alpha = if x == 100 || x == 104 { 128 } else { 255 };
            base_bytes[at..at + 4].copy_from_slice(&[10, 20, 30, alpha]);
            if y == 40 {
                over_bytes[at..at + 4].copy_from_slice(&[200, 100, 50, 128]);
            } else if y == 41 {
                over_bytes[at..at + 4].copy_from_slice(&[90, 80, 70, 255]);
            }
        }
    }
    let baked = MapPictures::from_baked(
        Sheet::from_rgba(WIDTH as i32, HEIGHT as i32, base_bytes).unwrap(),
        Some(Sheet::from_rgba(WIDTH as i32, HEIGHT as i32, over_bytes).unwrap()),
        CameraEdges::Clamped,
    );
    // Leader frame 0: opaque on columns 100..104, transparent on 104..108, rows 36..52.
    let leader = sprite(FieldObject::Leader, "a", Some(0), (100, 36));
    let composed = compose(
        &baked,
        (0, 0),
        &words(),
        true,
        &[leader],
        &strips(&[("a", Some(2))]),
    )
    .expect("baked map composes with live-CRAM sprite");

    // Opaque sprite pixel covers partial-alpha base at (100, 36).
    assert_eq!(composed.pixel(100, 36), Some(colour(37)));
    composed.covered(Rect::new(100, 36, 4, 4)).unwrap();
    // Transparent sprite pixel preserves partial-alpha base gap at (104, 36).
    assert_eq!(
        composed.covered(Rect::new(104, 36, 1, 1)),
        Err(Coverage::Uncovered { x: 104, y: 36 })
    );
    // Partial-alpha baked overlay uncovers even opaque sprite pixels on row 40.
    assert_eq!(
        composed.covered(Rect::new(100, 40, 1, 1)),
        Err(Coverage::Uncovered { x: 100, y: 40 })
    );
    // Opaque baked overlay covers above both sprite and partial base on row 41.
    composed.covered(Rect::new(100, 41, 8, 1)).unwrap();
    assert_eq!(composed.pixel(100, 41), Some([90, 80, 70]));
    assert_eq!(composed.pixel(104, 41), Some([90, 80, 70]));
}
