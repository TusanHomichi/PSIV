//! The map layer's rules on synthetic pictures, CRAM and camera state: no
//! pack, no session.

use std::collections::BTreeMap;

use psiv_core::palette::PALETTE_WORDS;
use psiv_core::{Camera, CameraBounds, CameraEdges, CameraGates, CameraPlane};
use psiv_data::color::cram_rgb;
use psiv_data::{MapUpdate, ScrollMode, UpdateProgram};
use psiv_runtime::{EffectOutcome, MapUpdateView, UnsupportedMapUpdate};

use super::{
    MAP_COLOURS, MapImageSource, MapPictures, camera_refusal, effect_refusal,
    index_past_field_lines, map_image_source, map_palette,
};
use crate::frame::{Coverage, HEIGHT, Rect, WIDTH};
use crate::indexed::Indexed;

/// Indexed pictures only with a live palette, for every picture of the
/// map alike; the pack's index image wins over the load-time rewrite.
#[test]
fn map_pictures_are_indexed_only_with_a_live_palette() {
    let images: BTreeMap<String, String> =
        [("map.png".to_owned(), "map_indices.png".to_owned())].into();
    for name in ["map.png", "map_over.png", "atlas.png"] {
        assert_eq!(
            map_image_source(false, Some(&images), name),
            MapImageSource::Baked
        );
        assert_eq!(map_image_source(false, None, name), MapImageSource::Baked);
        assert_eq!(map_image_source(true, None, name), MapImageSource::Rewrite);
    }
    assert_eq!(
        map_image_source(true, Some(&images), "map.png"),
        MapImageSource::PackIndex("map_indices.png")
    );
    assert_eq!(
        map_image_source(true, Some(&images), "atlas.png"),
        MapImageSource::Rewrite
    );
}

/// Replacing `assets/maps/010_Piata.png` without `_indices.png` makes the
/// map load (`GameData::load_overlay`) drop the `map_update_images`
/// redirect for that PNG so the renderer routes through `Rewrite` (live CRAM
/// if indexed, baked if RGB/RGBA) instead of loading the base
/// `_indices.png`; patch atlases then follow the map's actual `indexed`
/// state (`false` -> `Baked`).
#[test]
fn reconciled_mod_map_png_routes_to_rewrite_and_baked_atlas_follows() {
    let mut images: BTreeMap<String, String> = [
        (
            "maps/010_Piata.png".to_owned(),
            "maps/010_Piata_indices.png".to_owned(),
        ),
        (
            "maps/010_Piata_over.png".to_owned(),
            "maps/010_Piata_over_indices.png".to_owned(),
        ),
        (
            "maps/010_Piata_patch.png".to_owned(),
            "maps/010_Piata_patch_indices.png".to_owned(),
        ),
    ]
    .into();

    // Unmodded (or mod that explicitly replaced `_indices.png`): PackIndex wins.
    assert_eq!(
        map_image_source(true, Some(&images), "maps/010_Piata.png"),
        MapImageSource::PackIndex("maps/010_Piata_indices.png")
    );

    // After the map load drops the stale redirect for a replaced `.png`:
    images.remove("maps/010_Piata.png");
    assert_eq!(
        map_image_source(true, Some(&images), "maps/010_Piata.png"),
        MapImageSource::Rewrite
    );
    // Untouched overlay keeps its live-palette index image.
    assert_eq!(
        map_image_source(true, Some(&images), "maps/010_Piata_over.png"),
        MapImageSource::PackIndex("maps/010_Piata_over_indices.png")
    );
    // If the mod's `.png` was baked RGB/RGBA (`indexed == false`), the
    // patch atlas resolves to `Baked` so `blit_rect` matches colour spaces.
    assert_eq!(
        map_image_source(false, Some(&images), "maps/010_Piata_patch.png"),
        MapImageSource::Baked
    );
}

/// 64 distinct CRAM words: red from the low three bits of the slot, green
/// from the next three.
fn words() -> [u16; PALETTE_WORDS] {
    std::array::from_fn(|slot| (((slot & 7) as u16) << 1) | ((((slot >> 3) & 7) as u16) << 5))
}

#[test]
fn the_map_draws_cram_lines_0_and_1() {
    let words = words();
    let palette = map_palette(&words);
    assert_eq!(palette.len(), MAP_COLOURS);
    for (slot, colour) in palette.iter().enumerate() {
        assert_eq!(*colour, cram_rgb(words[slot]));
    }
}

/// A `width` x `height` picture whose pixel `(x, y)` is index `index(x, y)`,
/// opaque unless `index(x, y)` is in `transparent`, with a palette of
/// `MAP_COLOURS` greys.
fn picture(
    width: usize,
    height: usize,
    index: impl Fn(usize, usize) -> u8,
    transparent: &[u8],
) -> Indexed {
    let indices: Vec<u8> = (0..height)
        .flat_map(|y| (0..width).map(move |x| (x, y)))
        .map(|(x, y)| index(x, y))
        .collect();
    Indexed {
        width,
        height,
        opaque: indices.iter().map(|i| !transparent.contains(i)).collect(),
        index: indices,
        palette: (0..MAP_COLOURS as u8).map(|i| [i, i, i]).collect(),
    }
}

/// A base picture larger than the screen, its index a function of the
/// pixel, and a priority overlay opaque only on its even columns.
fn pictures(indexed: bool) -> MapPictures {
    let base = picture(
        WIDTH + 40,
        HEIGHT + 30,
        |x, y| ((x + 3 * y) % 30) as u8,
        &[],
    );
    let over = picture(
        WIDTH + 40,
        HEIGHT + 30,
        |x, _| if x % 2 == 0 { 31 } else { 0 },
        &[0],
    );
    MapPictures {
        base,
        over: Some(over),
        indexed,
    }
}

#[test]
fn the_camera_crops_the_pictures_and_the_overlay_draws_on_top() {
    let words = words();
    let camera = (7, 5);
    for indexed in [true, false] {
        let layer = pictures(indexed).draw(camera, &words);
        layer
            .covered(Rect::new(0, 0, WIDTH as i32, HEIGHT as i32))
            .expect("the pictures cover the screen");
        for (x, y) in [(0, 0), (1, 0), (2, 9), (WIDTH - 1, HEIGHT - 1)] {
            let (px, py) = (x + camera.0 as usize, y + camera.1 as usize);
            let index = if px % 2 == 0 { 31 } else { (px + 3 * py) % 30 };
            let expected = if indexed {
                cram_rgb(words[index])
            } else {
                [index as u8; 3]
            };
            assert_eq!(
                layer.pixel(x, y),
                Some(expected),
                "({x}, {y}), indexed {indexed}"
            );
        }
    }
}

#[test]
fn the_view_past_a_picture_s_edge_stays_uncovered() {
    let words = words();
    let small = MapPictures {
        base: picture(100, 50, |_, _| 4, &[]),
        over: None,
        indexed: true,
    };
    let layer = small.draw((-3, -2), &words);
    assert_eq!(
        layer.covered(Rect::new(0, 0, 4, 4)),
        Err(Coverage::Uncovered { x: 0, y: 0 })
    );
    layer
        .covered(Rect::new(3, 2, 100, 50))
        .expect("the picture itself");
    assert_eq!(
        layer.covered(Rect::new(3, 2, 101, 50)),
        Err(Coverage::Uncovered { x: 103, y: 2 })
    );
    assert_eq!(layer.pixel(3, 2), Some(cram_rgb(words[4])));
    for outside in [(i32::MAX, 0), (0, i32::MAX)] {
        assert_eq!(small.draw(outside, &words), crate::Layer::new());
    }
}

#[test]
fn a_transparent_base_pixel_draws_nothing() {
    let holed = MapPictures {
        base: picture(WIDTH, HEIGHT, |x, y| u8::from(x == 5 && y == 6), &[1]),
        over: None,
        indexed: true,
    };
    let layer = holed.draw((0, 0), &words());
    assert_eq!(
        layer.covered(Rect::new(0, 0, WIDTH as i32, HEIGHT as i32)),
        Err(Coverage::Uncovered { x: 5, y: 6 })
    );
}

#[test]
fn an_index_past_the_field_s_lines_is_found() {
    assert_eq!(index_past_field_lines(&picture(4, 4, |_, _| 31, &[])), None);
    assert_eq!(
        index_past_field_lines(&picture(
            4,
            4,
            |x, y| if (x, y) == (2, 3) { 40 } else { 1 },
            &[]
        )),
        Some(40)
    );
    // A transparent pixel draws no colour at all.
    assert_eq!(
        index_past_field_lines(&picture(4, 4, |_, _| 40, &[40])),
        None
    );
}

/// One update table entry running `program`.
fn update_entry(program: UpdateProgram) -> MapUpdate {
    MapUpdate {
        index: 0,
        routine: String::new(),
        address: String::new(),
        program,
    }
}

#[test]
fn every_effect_the_pictures_cannot_show_is_named() {
    let (effects, updates) = (EffectOutcome::default(), MapUpdateView::default());
    assert_eq!(effect_refusal(&effects, &updates, &[]), None);
    assert_eq!(
        effect_refusal(&effects, &updates, &[update_entry(UpdateProgram::Noop)]),
        None
    );

    // Programs whose picture changes are refused by kind, whatever their
    // latest call wrote.
    let program =
        |program: UpdateProgram| effect_refusal(&effects, &updates, &[update_entry(program)]);
    assert_eq!(
        program(UpdateProgram::ConveyorBelts { groups: Vec::new() }).as_deref(),
        Some("conveyor belts")
    );
    assert_eq!(
        program(UpdateProgram::Tunnels).as_deref(),
        Some("line scroll")
    );
    assert_eq!(
        program(UpdateProgram::Scroll {
            mode: ScrollMode::Signed,
            samples: Vec::new(),
        })
        .as_deref(),
        Some("line scroll")
    );

    let update = |edit: fn(&mut MapUpdateView)| {
        let mut updates = MapUpdateView::default();
        edit(&mut updates);
        effect_refusal(&effects, &updates, &[])
    };
    assert_eq!(
        update(|u| u.unsupported.push(UnsupportedMapUpdate {
            index: 3,
            missing: "a buffer".to_owned(),
        }))
        .as_deref(),
        Some("map update 0x03, which needs a buffer")
    );
    assert_eq!(
        update(|u| u.tile_art_frame = 1).as_deref(),
        Some("an art-cycle frame")
    );

    let refusal = |edit: fn(&mut EffectOutcome)| {
        let mut effects = EffectOutcome::default();
        edit(&mut effects);
        effect_refusal(&effects, &updates, &[])
    };
    assert_eq!(
        refusal(|e| e.unresolved_layout_writes = 1).as_deref(),
        Some("layout writes the pack has not resolved")
    );
    assert_eq!(
        refusal(|e| e.undecoded_entries = 1).as_deref(),
        Some("map effect entries the pack has not decoded")
    );
    assert_eq!(
        refusal(|e| e.patch_blits.push((1, 2, 3))).as_deref(),
        Some("patch tiles")
    );
    assert_eq!(
        refusal(|e| e.variant = Some(0)).as_deref(),
        Some("a layout variant")
    );
    // Object effects leave the pictures alone.
    assert_eq!(refusal(|e| e.despawns.push(1)), None);
}

#[test]
fn the_planes_must_scroll_together_on_a_clamped_map() {
    let clamped = CameraBounds::from_cells(64, 32, CameraEdges::Clamped);
    let mut camera = Camera::new_planes(clamped, clamped, CameraGates::field_default());
    camera.set_position_on(CameraPlane::Foreground, 600, 232);
    camera.set_position_on(CameraPlane::Background, 600, 232);
    assert_eq!(camera_refusal(&camera), None);

    camera.set_position_on(CameraPlane::Background, 300, 232);
    assert_eq!(
        camera_refusal(&camera).as_deref(),
        Some("the planes scrolled apart (foreground (600, 232), background (300, 232))")
    );

    let wrapping = CameraBounds::from_cells(64, 32, CameraEdges::Wrapping);
    let camera = Camera::new_planes(wrapping, wrapping, CameraGates::field_default());
    assert_eq!(camera_refusal(&camera).as_deref(), Some("a wrapping map"));
}
