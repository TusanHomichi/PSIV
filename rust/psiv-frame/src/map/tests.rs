//! The map layer's rules on synthetic pictures, CRAM and camera state: no
//! pack, no session.

use std::borrow::Cow;
use std::collections::BTreeMap;

use psiv_core::palette::PALETTE_WORDS;
use psiv_core::{Camera, CameraBounds, CameraEdges, CameraGates, CameraPlane};
use psiv_data::color::cram_rgb;
use psiv_data::{MapUpdate, ScrollMode, UpdateProgram};
use psiv_runtime::{EffectOutcome, MapUpdateView, UnsupportedMapUpdate};

use super::{
    BeltLayer, MAP_COLOURS, MapImageSource, MapPicture, MapPictures, MapView, TileBlit,
    active_camera_geometry_refusal, camera_refusal, effect_refusal, index_past_field_lines,
    map_image_source, map_palette, map_views,
};
use crate::frame::{Coverage, HEIGHT, Rect, WIDTH};
use crate::indexed::Indexed;
use crate::surface::Sheet;

use crate::png_support::RawPng;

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
    MapPictures::from_pictures(base, Some(over), indexed)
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
    let small = MapPictures::from_pictures(picture(100, 50, |_, _| 4, &[]), None, true);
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
    let holed = MapPictures::from_pictures(
        picture(WIDTH, HEIGHT, |x, y| u8::from(x == 5 && y == 6), &[1]),
        None,
        true,
    );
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

    // Scroll writes only describe one call. Belt writes are retained.
    let program =
        |program: UpdateProgram| effect_refusal(&effects, &updates, &[update_entry(program)]);
    assert_eq!(
        program(UpdateProgram::ConveyorBelts { groups: Vec::new() }).as_deref(),
        None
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
    assert_eq!(update(|u| u.tile_art_frame = 1).as_deref(), None);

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
    assert_eq!(refusal(|e| e.patch_blits.push((1, 2, 3))).as_deref(), None);
    assert_eq!(refusal(|e| e.variant = Some(0)).as_deref(), None);
    // Object effects leave the pictures alone.
    assert_eq!(refusal(|e| e.despawns.push(1)), None);
}

#[test]
fn camera_refusal_enforces_aligned_planes_and_valid_wrapping_extents() {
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
    let mut wrapped = Camera::new_planes(wrapping, wrapping, CameraGates::field_default());
    wrapped.set_position(100, 50);
    assert_eq!(camera_refusal(&wrapped), None);

    wrapped.set_position_on(CameraPlane::Background, 200, 50);
    assert_eq!(
        camera_refusal(&wrapped).as_deref(),
        Some("the planes scrolled apart (foreground (100, 50), background (200, 50))")
    );

    let mixed = Camera::new_planes(wrapping, clamped, CameraGates::field_default());
    assert_eq!(
        camera_refusal(&mixed).as_deref(),
        Some("planes with different edge rules (foreground Wrapping, background Clamped)")
    );

    let smaller = CameraBounds::from_cells(32, 32, CameraEdges::Wrapping);
    let mismatched = Camera::new_planes(wrapping, smaller, CameraGates::field_default());
    assert_eq!(
        camera_refusal(&mismatched).as_deref(),
        Some("wrapping planes with different extents (foreground 1024x512, background 512x512)")
    );

    for empty in [
        CameraBounds {
            width: 0,
            height: 512,
            edges: CameraEdges::Wrapping,
        },
        CameraBounds {
            width: 512,
            height: 0,
            edges: CameraEdges::Wrapping,
        },
    ] {
        let degenerate = Camera::new_planes(empty, empty, CameraGates::field_default());
        assert_eq!(
            camera_refusal(&degenerate).as_deref(),
            Some("a wrapping map with empty extent")
        );
    }
}

#[test]
fn active_camera_geometry_refusal_only_blocks_empty_active_wrapping_extent() {
    let clamped = CameraBounds::from_cells(64, 32, CameraEdges::Clamped);
    let wrapping = CameraBounds::from_cells(64, 32, CameraEdges::Wrapping);
    let smaller = CameraBounds::from_cells(32, 32, CameraEdges::Wrapping);
    let empty_w = CameraBounds {
        width: 0,
        height: 512,
        edges: CameraEdges::Wrapping,
    };
    let empty_h = CameraBounds {
        width: 512,
        height: 0,
        edges: CameraEdges::Wrapping,
    };

    // Split FG/BG positions, mixed edge rules and mismatched wrapping extents
    // remain refused by strict `camera_refusal`, while live presentation can
    // still sample a valid active camera plane.
    let mut split = Camera::new_planes(wrapping, wrapping, CameraGates::field_default());
    split.set_position_on(CameraPlane::Foreground, 100, 50);
    split.set_position_on(CameraPlane::Background, 200, 50);
    assert!(camera_refusal(&split).is_some());
    assert_eq!(active_camera_geometry_refusal(&split), None);

    let mixed = Camera::new_planes(wrapping, clamped, CameraGates::field_default());
    assert!(camera_refusal(&mixed).is_some());
    assert_eq!(active_camera_geometry_refusal(&mixed), None);

    let mismatched = Camera::new_planes(wrapping, smaller, CameraGates::field_default());
    assert!(camera_refusal(&mismatched).is_some());
    assert_eq!(active_camera_geometry_refusal(&mismatched), None);

    let empty_inactive = Camera::new_planes(empty_w, wrapping, CameraGates::field_default());
    assert!(camera_refusal(&empty_inactive).is_some());
    assert_eq!(active_camera_geometry_refusal(&empty_inactive), None);

    // An empty wrapping extent on the active plane is still refused even for
    // live presentation (both when BG is active and when FG is active).
    let fg_active = CameraGates {
        ec24: 0,
        ec25: 1,
        ec26: 1,
    };
    for camera in [
        Camera::new_planes(wrapping, empty_w, CameraGates::field_default()),
        Camera::new_planes(wrapping, empty_h, CameraGates::field_default()),
        Camera::new_planes(empty_w, wrapping, fg_active),
        Camera::new_planes(empty_h, wrapping, fg_active),
    ] {
        assert_eq!(
            active_camera_geometry_refusal(&camera).as_deref(),
            Some("a wrapping map with empty extent")
        );
    }
}

#[test]
fn map_views_splits_clamped_origins_and_wrapped_edge_corner_and_repeating_views() {
    let view = |sx, sy, w, h, dx, dy| MapView {
        source: Rect::new(sx, sy, w, h),
        dest: (dx, dy),
    };
    assert_eq!(
        map_views((400, 300), (10, 20), CameraEdges::Clamped),
        vec![view(10, 20, WIDTH as i32, HEIGHT as i32, 0, 0)]
    );
    // Clamped negative camera clips at the picture's (0, 0) origin.
    assert_eq!(
        map_views((100, 50), (-3, -2), CameraEdges::Clamped),
        vec![view(0, 0, 100, 50, 3, 2)]
    );
    assert_eq!(
        map_views((200, 100), (150, 80), CameraEdges::Clamped),
        vec![view(150, 80, 50, 20, 0, 0)]
    );
    for empty in [
        map_views((0, 50), (0, 0), CameraEdges::Clamped),
        map_views((50, 0), (0, 0), CameraEdges::Clamped),
        map_views((100, 50), (100, 0), CameraEdges::Clamped),
        map_views((100, 50), (i32::MAX, 0), CameraEdges::Clamped),
        map_views((100, 50), (i32::MIN, 0), CameraEdges::Clamped),
        map_views((0, 64), (0, 0), CameraEdges::Wrapping),
        map_views((64, 0), (0, 0), CameraEdges::Wrapping),
    ] {
        assert!(empty.is_empty(), "{empty:?}");
    }

    // Wrapping interior: single slice.
    assert_eq!(
        map_views((512, 384), (40, 20), CameraEdges::Wrapping),
        vec![view(40, 20, 320, 224, 0, 0)]
    );
    // Wrapping horizontal edge: two side-by-side slices.
    assert_eq!(
        map_views((512, 384), (400, 20), CameraEdges::Wrapping),
        vec![view(400, 20, 112, 224, 0, 0), view(0, 20, 208, 224, 112, 0)]
    );
    // Wrapping vertical edge: two stacked slices.
    assert_eq!(
        map_views((512, 384), (40, 300), CameraEdges::Wrapping),
        vec![view(40, 300, 320, 84, 0, 0), view(40, 0, 320, 140, 0, 84)]
    );
    // Wrapping corner: four quadrant slices.
    assert_eq!(
        map_views((512, 384), (400, 300), CameraEdges::Wrapping),
        vec![
            view(400, 300, 112, 84, 0, 0),
            view(0, 300, 208, 84, 112, 0),
            view(400, 0, 112, 140, 0, 84),
            view(0, 0, 208, 140, 112, 84),
        ]
    );
    // Wrapping negative origin wraps into the far edges and lands (0, 0) at (20, 12).
    assert_eq!(
        map_views((512, 384), (-20, -12), CameraEdges::Wrapping),
        vec![
            view(492, 372, 20, 12, 0, 0),
            view(0, 372, 300, 12, 20, 0),
            view(492, 0, 20, 212, 0, 12),
            view(0, 0, 300, 212, 20, 12),
        ]
    );
    // A picture smaller than the screen repeats across multiple periods.
    let tiled = map_views((128, 96), (100, 80), CameraEdges::Wrapping);
    assert_eq!(tiled.len(), 16);
    assert_eq!(tiled[0], view(100, 80, 28, 16, 0, 0));
    assert_eq!(tiled[15], view(0, 0, 36, 16, 284, 208));
    for extreme in [(i32::MAX, i32::MIN), (i32::MIN, i32::MAX)] {
        let views = map_views((512, 384), extreme, CameraEdges::Wrapping);
        let area: i32 = views
            .iter()
            .map(|slice| slice.source.width * slice.source.height)
            .sum();
        assert_eq!(area, (WIDTH * HEIGHT) as i32);
    }
}

#[test]
fn wrapping_pictures_draw_base_and_overlay_across_edges_corners_and_negative_origins() {
    let words = words();
    let check = |w: usize, h: usize, camera: (i32, i32), indexed: bool| {
        let pics = MapPictures::from_pictures(
            picture(w, h, |x, y| ((x + 3 * y) % 30) as u8, &[]),
            Some(picture(
                w,
                h,
                |x, y| {
                    if x.is_multiple_of(5) && y.is_multiple_of(7) {
                        31
                    } else {
                        0
                    }
                },
                &[0],
            )),
            indexed,
        )
        .with_edges(CameraEdges::Wrapping);
        let layer = pics.draw(camera, &words);
        layer
            .covered(Rect::new(0, 0, WIDTH as i32, HEIGHT as i32))
            .expect("wrapping covers every screen pixel");
        for y in 0..HEIGHT {
            for x in 0..WIDTH {
                let px = (i64::from(camera.0) + x as i64).rem_euclid(w as i64) as usize;
                let py = (i64::from(camera.1) + y as i64).rem_euclid(h as i64) as usize;
                let index = if px.is_multiple_of(5) && py.is_multiple_of(7) {
                    31
                } else {
                    (px + 3 * py) % 30
                };
                let expected = if indexed {
                    cram_rgb(words[index])
                } else {
                    [index as u8; 3]
                };
                assert_eq!(
                    layer.pixel(x, y),
                    Some(expected),
                    "{w}x{h} at ({x}, {y}), camera {camera:?}, indexed {indexed}"
                );
            }
        }
    };
    for indexed in [true, false] {
        for camera in [(20, 10), (350, 10), (20, 250), (350, 250), (-17, -9)] {
            check(400, 300, camera, indexed);
        }
    }
    // Repeating small picture and extreme camera coordinates.
    check(128, 96, (100, 80), true);
    check(400, 300, (i32::MAX, i32::MIN), true);

    // Negative control: clamped sampling leaves the seam overflow uncovered.
    let clamped_pics = MapPictures::from_pictures(picture(400, 300, |_, _| 4, &[]), None, true);
    let clamped = clamped_pics.draw_with_edges((350, 250), CameraEdges::Clamped, &words);
    assert_eq!(
        clamped.covered(Rect::new(0, 0, WIDTH as i32, HEIGHT as i32)),
        Err(Coverage::Uncovered { x: 50, y: 0 })
    );
    assert_eq!(
        clamped.covered(Rect::new(0, 0, 50, HEIGHT as i32)),
        Err(Coverage::Uncovered { x: 0, y: 50 })
    );
}

fn raw_png(
    (width, height): (u32, u32),
    depth: u8,
    colour: u8,
    plte: Option<&[u8]>,
    trns: Option<&[u8]>,
    pixels: &[u8],
) -> Vec<u8> {
    RawPng {
        width,
        height,
        depth,
        colour,
        plte,
        trns,
        pixels,
    }
    .encode()
}

#[test]
fn rewrite_falls_back_to_baked_for_non_indexed_pngs_and_keeps_indexed_live() {
    // Indexed (colour type 3) stays live CRAM under Rewrite, baked under Baked.
    let indexed_png = raw_png(
        (2, 1),
        8,
        3,
        Some(&[10, 20, 30, 40, 50, 60]),
        Some(&[0, 255]),
        &[0, 1],
    );
    let live = MapPicture::decode(MapImageSource::Rewrite, "map.png", &indexed_png).unwrap();
    assert!(live.is_indexed());
    let live_rgba = live.to_rgba(&words());
    assert!(matches!(live_rgba, Cow::Owned(_)));
    assert_eq!(live_rgba.rgba(), &[0, 0, 0, 0, 32, 0, 0, 255]);
    let baked = MapPicture::decode(MapImageSource::Baked, "map.png", &indexed_png).unwrap();
    assert!(!baked.is_indexed());
    let baked_rgba = baked.to_rgba(&words());
    assert!(matches!(baked_rgba, Cow::Borrowed(_)));
    assert_eq!(baked_rgba.rgba(), &[10, 20, 30, 0, 40, 50, 60, 255]);

    // Non-indexed colour types 0, 2, 4, 6 all fall back to baked RGBA under Rewrite.
    let grey = raw_png((1, 1), 8, 0, None, None, &[77]);
    let rgb = raw_png((1, 1), 8, 2, None, None, &[11, 22, 33]);
    let grey_alpha = raw_png((1, 1), 8, 4, None, None, &[99, 128]);
    let rgba = raw_png((1, 1), 8, 6, None, None, &[12, 34, 56, 200]);
    for (name, bytes, expected) in [
        ("grey.png", grey, [77, 77, 77, 255]),
        ("rgb.png", rgb, [11, 22, 33, 255]),
        ("ga.png", grey_alpha, [99, 99, 99, 128]),
        ("rgba.png", rgba, [12, 34, 56, 200]),
    ] {
        let pic = MapPicture::decode(MapImageSource::Rewrite, name, &bytes).unwrap();
        assert!(!pic.is_indexed(), "{name} should fall back to baked");
        assert_eq!(pic.to_rgba(&words()).rgba(), &expected, "{name}");
    }
}

#[test]
fn pack_index_reads_red_channel_and_never_falls_back_to_baked() {
    // Indexed _indices.png reads decoded red channel (palette[idx][0]).
    let indexed_redirect = raw_png(
        (2, 1),
        8,
        3,
        Some(&[5, 0, 0, 25, 99, 88]),
        Some(&[0, 255]),
        &[0, 1],
    );
    let pic = MapPicture::decode(
        MapImageSource::PackIndex("m_indices.png"),
        "m_indices.png",
        &indexed_redirect,
    )
    .unwrap();
    let MapPicture::Indexed(ref map) = pic else {
        panic!("expected indexed");
    };
    assert_eq!(map.indices(), &[5, 25]);
    assert_eq!(map.opaque(), &[false, true]);
    assert_eq!(map.to_index_sheet().rgba(), &[5, 0, 0, 0, 25, 0, 0, 255]);

    // Mod-authored RGBA _indices.png also decodes as live CRAM from red + binary alpha.
    let rgba_redirect = raw_png((2, 1), 8, 6, None, None, &[200, 10, 20, 0, 19, 77, 88, 255]);
    let pic = MapPicture::decode(
        MapImageSource::PackIndex("m_indices.png"),
        "m_indices.png",
        &rgba_redirect,
    )
    .unwrap();
    let MapPicture::Indexed(ref map) = pic else {
        panic!("expected indexed");
    };
    assert_eq!(map.indices(), &[200, 19]);
    assert_eq!(map.opaque(), &[false, true]);

    // Negative: opaque red >= 32 in PackIndex is refused rather than falling back to baked.
    let baked_looking = raw_png((1, 1), 8, 6, None, None, &[100, 50, 25, 255]);
    let err = MapPicture::decode(
        MapImageSource::PackIndex("m_indices.png"),
        "m_indices.png",
        &baked_looking,
    )
    .unwrap_err();
    assert!(err.0.contains("index 100"), "{}", err.0);

    // Negative: partial alpha in PackIndex is refused.
    let partial_redirect = raw_png((1, 1), 8, 6, None, None, &[5, 0, 0, 128]);
    let err = MapPicture::decode(
        MapImageSource::PackIndex("m_indices.png"),
        "m_indices.png",
        &partial_redirect,
    )
    .unwrap_err();
    assert!(err.0.contains("partial alpha"), "{}", err.0);
}

#[test]
fn indexed_errors_and_corrupt_files_never_fall_back_to_baked() {
    // Indexed PNG with partial alpha in tRNS stays on the indexed path under Rewrite and fails,
    // while Baked preserves the partial alpha verbatim.
    let indexed_partial = raw_png((1, 1), 8, 3, Some(&[10, 20, 30]), Some(&[128]), &[0]);
    let err = MapPicture::decode(MapImageSource::Rewrite, "map.png", &indexed_partial).unwrap_err();
    assert!(err.0.contains("partial alpha"), "{}", err.0);
    let baked = MapPicture::decode(MapImageSource::Baked, "map.png", &indexed_partial).unwrap();
    assert_eq!(baked.to_rgba(&words()).rgba(), &[10, 20, 30, 128]);

    // Indexed PNG with slot >= 32 fails under Rewrite (never falls back to baked).
    let palette: Vec<u8> = (0..33u8).flat_map(|i| [i, i, i]).collect();
    let over_slot = raw_png((1, 1), 8, 3, Some(&palette), None, &[32]);
    let err = MapPicture::decode(MapImageSource::Rewrite, "map.png", &over_slot).unwrap_err();
    assert!(err.0.contains("index 32"), "{}", err.0);

    // Corrupt, truncated, 16-bit and zero-dimension PNGs fail under every source.
    let sixteen_bit = raw_png((1, 1), 16, 2, None, None, &[0; 6]);
    let zero_dim = raw_png((0, 1), 8, 6, None, None, &[]);
    for source in [
        MapImageSource::PackIndex("idx.png"),
        MapImageSource::Rewrite,
        MapImageSource::Baked,
    ] {
        assert!(MapPicture::decode(source, "bad.png", b"not a png").is_err());
        assert!(MapPicture::decode(source, "16.png", &sixteen_bit).is_err());
        assert!(MapPicture::decode(source, "zero.png", &zero_dim).is_err());
    }
}

#[test]
fn truecolour_and_greyscale_trns_and_absent_alpha_behave_per_png_spec() {
    // RGB without tRNS -> absent alpha defaults to 255 (opaque).
    let rgb_opaque = raw_png((2, 1), 8, 2, None, None, &[10, 20, 30, 40, 50, 60]);
    let pic = MapPicture::decode(MapImageSource::Rewrite, "rgb.png", &rgb_opaque).unwrap();
    assert_eq!(
        pic.to_rgba(&words()).rgba(),
        &[10, 20, 30, 255, 40, 50, 60, 255]
    );

    // RGB with 6-byte tRNS key -> exact matching colour gets alpha 0; others stay 255.
    let rgb_trns = raw_png(
        (2, 1),
        8,
        2,
        None,
        Some(&[0, 10, 0, 20, 0, 30]),
        &[10, 20, 30, 10, 20, 31],
    );
    let pic = MapPicture::decode(MapImageSource::Rewrite, "rgb_key.png", &rgb_trns).unwrap();
    assert_eq!(
        pic.to_rgba(&words()).rgba(),
        &[10, 20, 30, 0, 10, 20, 31, 255]
    );

    // Greyscale with 2-byte tRNS key.
    let grey_trns = raw_png((2, 1), 8, 0, None, Some(&[0, 42]), &[42, 43]);
    let pic = MapPicture::decode(MapImageSource::Rewrite, "grey_key.png", &grey_trns).unwrap();
    assert_eq!(
        pic.to_rgba(&words()).rgba(),
        &[42, 42, 42, 0, 43, 43, 43, 255]
    );

    // Negative: malformed tRNS lengths, forbidden tRNS on alpha types 4 & 6, bad PLTE / overlong tRNS.
    let bad_rgb_trns = raw_png((1, 1), 8, 2, None, Some(&[1, 2, 3]), &[1, 2, 3]);
    assert!(
        MapPicture::decode(MapImageSource::Baked, "bad_rgb.png", &bad_rgb_trns)
            .unwrap_err()
            .0
            .contains("RGB tRNS")
    );
    let bad_grey_trns = raw_png((1, 1), 8, 0, None, Some(&[42]), &[42]);
    assert!(
        MapPicture::decode(MapImageSource::Baked, "bad_grey.png", &bad_grey_trns)
            .unwrap_err()
            .0
            .contains("greyscale tRNS")
    );
    let forbidden_rgba_trns = raw_png((1, 1), 8, 6, None, Some(&[0]), &[1, 2, 3, 255]);
    assert!(
        MapPicture::decode(MapImageSource::Baked, "rgba_trns.png", &forbidden_rgba_trns)
            .unwrap_err()
            .0
            .contains("cannot carry tRNS")
    );
    let forbidden_ga_trns = raw_png((1, 1), 8, 4, None, Some(&[0]), &[1, 255]);
    assert!(
        MapPicture::decode(MapImageSource::Baked, "ga_trns.png", &forbidden_ga_trns)
            .unwrap_err()
            .0
            .contains("cannot carry tRNS")
    );
    let overlong_idx_trns = raw_png((1, 1), 8, 3, Some(&[1, 2, 3]), Some(&[255, 0]), &[0]);
    assert!(
        MapPicture::decode(MapImageSource::Baked, "long_trns.png", &overlong_idx_trns)
            .unwrap_err()
            .0
            .contains("tRNS")
    );
    let bad_plte = raw_png((1, 1), 8, 3, Some(&[1, 2, 3, 4]), None, &[0]);
    assert!(
        MapPicture::decode(MapImageSource::Baked, "bad_plte.png", &bad_plte)
            .unwrap_err()
            .0
            .contains("PLTE")
    );
}

#[test]
fn baked_partial_alpha_is_preserved_in_sheet_and_uncovered_in_layer() {
    // 5x1 base: [opaque, partial, transparent, opaque, partial]
    let base_sheet = Sheet::from_rgba(
        5,
        1,
        vec![
            10, 20, 30, 255, // x=0: opaque base, untouched by over
            40, 50, 60, 128, // x=1: partial base -> uncovered
            70, 80, 90, 0, // x=2: transparent base -> uncovered
            11, 22, 33, 255, // x=3: opaque base, partial over -> uncovered
            44, 55, 66, 128, // x=4: partial base, opaque over -> covered by over
        ],
    )
    .unwrap();
    let over_sheet = Sheet::from_rgba(
        5,
        1,
        vec![
            0, 0, 0, 0, // x=0: transparent over leaves base
            0, 0, 0, 0, // x=1: transparent over leaves partial base uncovered
            9, 9, 9, 128, // x=2: partial over on transparent base stays uncovered
            200, 100, 50, 128, // x=3: partial over on opaque base uncovers pixel
            99, 88, 77, 255, // x=4: opaque over covers partial base
        ],
    )
    .unwrap();
    let belt_sheet = Sheet::from_rgba(
        2,
        1,
        vec![
            1, 2, 3, 128, // partial belt pixel over opaque x=0
            5, 6, 7, 255, // opaque belt pixel over partial x=1
        ],
    )
    .unwrap();

    let pics = MapPictures {
        base: MapPicture::Baked(base_sheet.clone()),
        belts: None,
        over: Some(MapPicture::Baked(over_sheet)),
        edges: CameraEdges::Clamped,
    };
    // Sheet preserves partial alpha verbatim for client upload.
    assert_eq!(
        &pics.base().to_rgba(&words()).rgba()[4..8],
        &[40, 50, 60, 128]
    );
    let layer = pics.draw((0, 0), &words());
    assert_eq!(layer.covered(Rect::new(0, 0, 1, 1)), Ok(()));
    assert_eq!(layer.pixel(0, 0), Some([10, 20, 30]));
    for x in 1..=3 {
        assert_eq!(
            layer.covered(Rect::new(x, 0, 1, 1)),
            Err(Coverage::Uncovered {
                x: x as usize,
                y: 0
            }),
            "x={x} must stay uncovered"
        );
    }
    assert_eq!(layer.covered(Rect::new(4, 0, 1, 1)), Ok(()));
    assert_eq!(layer.pixel(4, 0), Some([99, 88, 77]));

    // Belts with partial alpha also uncover rather than leaving stale base colour,
    // while opaque belt pixels cover even a translucent base pixel.
    let belted = MapPictures {
        base: MapPicture::Baked(base_sheet),
        belts: Some(BeltLayer::new(
            MapPicture::Baked(belt_sheet),
            vec![
                TileBlit {
                    source_x: 0,
                    x: 0,
                    y: 0,
                    edge: 1,
                },
                TileBlit {
                    source_x: 1,
                    x: 1,
                    y: 0,
                    edge: 1,
                },
            ],
        )),
        over: None,
        edges: CameraEdges::Clamped,
    };
    let layer = belted.draw((0, 0), &words());
    assert_eq!(
        layer.covered(Rect::new(0, 0, 1, 1)),
        Err(Coverage::Uncovered { x: 0, y: 0 })
    );
    assert_eq!(layer.covered(Rect::new(1, 0, 1, 1)), Ok(()));
    assert_eq!(layer.pixel(1, 0), Some([5, 6, 7]));
    // Extreme camera coordinates must never overflow on belt blits.
    for outside in [(i32::MIN, 0), (i32::MAX, 0), (0, i32::MIN), (0, i32::MAX)] {
        assert_eq!(belted.draw(outside, &words()), crate::Layer::new());
    }

    // Wrapping camera wraps baked RGBA base and belts across seams and keeps partial alpha uncovered.
    let wrapped = belted.draw_with_edges((3, 0), CameraEdges::Wrapping, &words());
    assert_eq!(wrapped.pixel(0, 0), Some([11, 22, 33]));
    assert_eq!(
        wrapped.covered(Rect::new(2, 0, 1, 1)),
        Err(Coverage::Uncovered { x: 2, y: 0 }),
        "wrapped partial belt at x=0 lands on screen x=2 and stays uncovered"
    );
    assert_eq!(
        wrapped.pixel(3, 0),
        Some([5, 6, 7]),
        "wrapped opaque belt at x=1 lands on screen x=3"
    );
}

#[test]
fn wide_baked_rgba_pictures_keep_full_dimensions_and_independent_overlay_mode() {
    let wide = WIDTH + 100;
    let base_rgba: Vec<u8> = (0..wide * HEIGHT)
        .flat_map(|i| {
            let x = i % wide;
            [(x & 0xFF) as u8, ((x >> 8) * 90) as u8, 120, 255]
        })
        .collect();
    let over_png = raw_png(
        (wide as u32, HEIGHT as u32),
        8,
        3,
        Some(&[0, 0, 0, 1, 2, 3]),
        Some(&[0, 255]),
        &(0..wide * HEIGHT)
            .map(|i| u8::from(i % wide == WIDTH + 50))
            .collect::<Vec<_>>(),
    );
    let base = MapPicture::Baked(Sheet::from_rgba(wide as i32, HEIGHT as i32, base_rgba).unwrap());
    let over = MapPicture::decode(MapImageSource::Rewrite, "wide_over.png", &over_png).unwrap();
    assert!(!base.is_indexed());
    assert!(over.is_indexed());
    assert_eq!(base.width(), wide);
    assert_eq!(over.width(), wide);

    let pics = MapPictures {
        base,
        belts: None,
        over: Some(over),
        edges: CameraEdges::Clamped,
    };
    let mut cram = words();
    let first = pics.draw((100, 0), &cram);
    assert_eq!(first.pixel(WIDTH - 50, 0), Some(cram_rgb(cram[1])));
    assert_eq!(
        first.pixel(WIDTH - 49, 0),
        Some([((WIDTH + 51) & 0xFF) as u8, 90, 120])
    );

    // Changing CRAM recolours the live-indexed overlay while leaving the baked RGBA base fixed.
    cram[1] = 0x0E00;
    let second = pics.draw((100, 0), &cram);
    assert_eq!(second.pixel(WIDTH - 50, 0), Some(cram_rgb(0x0E00)));
    assert_eq!(second.pixel(WIDTH - 49, 0), first.pixel(WIDTH - 49, 0));
}
