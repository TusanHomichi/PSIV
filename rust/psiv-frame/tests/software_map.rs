//! The map layer's own contract against the committed MIT sandbox pack, so
//! it runs wherever the workspace builds (no ROM, no oracle frame):
//!
//! - the layer is the map's picture at the camera, in its baked colours while
//!   the palette is not live, and through the pack's index image and the
//!   runtime's CRAM once it is;
//! - drawing reads the session and changes nothing;
//! - the camp keeps the field's planes under its windows, so the layer draws
//!   there while the frame refuses the screen; a screen that replaces the
//!   field is refused;
//! - a comparison names the first pixel that differs.

use psiv_compare::{Mismatch, Region, Rgb, first_mismatch, region_rmse};
use psiv_core::CameraEdges;
use psiv_data::color::cram_rgb;
use psiv_data::{GameData, PackOverlay};
use psiv_frame::map::{MapPictures, map_layer, map_views};
use psiv_frame::software::{Renderer, Unsupported};
use psiv_frame::{Coverage, HEIGHT, Layer, Rect, WIDTH};
use psiv_pack::png;
use psiv_runtime::{Button, Pad, Session};

#[path = "support/png.rs"]
mod png_support;
#[path = "support/sandbox.rs"]
mod sandbox;

use sandbox::{
    TOWN_INDICES, field, lit_field, lit_sandbox, town_picture, words, world_session,
    wrapping_sandbox,
};

const SCREEN: Rect = Rect::new(0, 0, WIDTH as i32, HEIGHT as i32);

fn rgb(layer: &Layer) -> Rgb {
    Rgb {
        width: WIDTH,
        height: HEIGHT,
        pixels: layer.rgb().to_vec(),
    }
}

fn whole() -> Region {
    Region {
        x: 0,
        y: 0,
        width: WIDTH,
        height: HEIGHT,
    }
}

#[test]
fn an_unlit_map_draws_its_picture_s_own_colours_at_the_camera() {
    let pack = psiv_testkit::sandbox_pack();
    let session = field(&pack);
    let runtime = session.runtime();
    assert!(!runtime.cram().live, "the sandbox map has no live palette");
    assert_eq!(
        runtime.camera().position(),
        (0, 0),
        "the town is one screen"
    );
    let layer = map_layer(&session, &PackOverlay::base(&pack)).expect("the map draws");
    layer.covered(SCREEN).expect("the town fills the screen");
    let (width, indices, palette) = town_picture(&pack);
    for y in 0..HEIGHT {
        for x in 0..WIDTH {
            let index = usize::from(indices[y * width + x]);
            assert_eq!(layer.pixel(x, y), Some(palette[index]), "({x}, {y})");
        }
    }
}

/// What a draw could disturb: the clock, the RNG, the palette, the camera
/// and the leader.
fn observed(session: &Session) -> impl PartialEq + std::fmt::Debug + use<> {
    let runtime = session.runtime();
    (
        session.main_frame_count(),
        runtime.rng_seed(),
        runtime.cram().clone(),
        runtime.camera().position(),
        runtime.state().cell(),
    )
}

#[test]
fn drawing_the_map_changes_neither_the_layer_nor_the_session() {
    let pack = psiv_testkit::sandbox_pack();
    let overlay = PackOverlay::base(&pack);
    let mut drawn = field(&pack);
    let mut undrawn = field(&pack);
    for step in 0..40 {
        let before = observed(&drawn);
        let first = map_layer(&drawn, &overlay).expect("the map draws");
        let second = map_layer(&drawn, &overlay).expect("the map draws");
        assert_eq!(first, second, "the same session, the same layer");
        assert_eq!(observed(&drawn), before, "a draw leaves the session alone");
        let pad = if step % 8 < 4 {
            Pad::NEUTRAL.with(Button::Right)
        } else {
            Pad::NEUTRAL
        };
        drawn.frame(pad);
        undrawn.frame(pad);
        assert_eq!(observed(&drawn), observed(&undrawn));
    }
}

#[test]
fn the_camp_keeps_the_map_under_its_windows() {
    let pack = psiv_testkit::sandbox_pack();
    let overlay = PackOverlay::base(&pack);
    let data = GameData::load(&pack).expect("the pack loads");
    let renderer = Renderer::load(&data, &overlay).expect("the window art loads");
    let mut session = field(&pack);
    let before = map_layer(&session, &overlay).expect("the map draws");
    assert!(session.open_camp_menu(), "the camp opens on the field");
    assert_eq!(
        renderer.render(&session),
        Err(Unsupported::Mode("camp")),
        "the camp's windows are not drawn, so the frame is refused"
    );
    let under = map_layer(&session, &overlay).expect("the map draws under the camp");
    assert_eq!(under, before);
}

#[test]
fn a_screen_that_replaces_the_field_is_refused() {
    let pack = psiv_testkit::sandbox_pack();
    let title = Session::start(GameData::load(&pack).expect("the pack loads"))
        .power_on()
        .expect("the sandbox powers on");
    assert!(title.title().is_some(), "the title owns the screen");
    assert_eq!(
        map_layer(&title, &PackOverlay::base(&pack)),
        Err(Unsupported::Mode("title"))
    );
}

#[test]
fn a_perturbed_pixel_is_the_first_mismatch() {
    let pack = psiv_testkit::sandbox_pack();
    let session = field(&pack);
    let layer = map_layer(&session, &PackOverlay::base(&pack)).expect("the map draws");
    let reference = rgb(&layer);
    assert_eq!(
        first_mismatch(&reference, &reference, whole()).unwrap(),
        None
    );
    let (x, y) = (200, 100);
    let original = layer.pixel(x, y).expect("inside");
    let changed = [original[0], original[1] ^ 0x80, original[2]];
    let mut perturbed = layer.clone();
    perturbed.put(x as i32, y as i32, changed);
    assert_eq!(
        first_mismatch(&rgb(&perturbed), &reference, whole()).unwrap(),
        Some(Mismatch {
            x,
            y,
            left: changed,
            right: original,
        })
    );
    assert!(region_rmse(&rgb(&perturbed), &reference, whole()).unwrap() > 0.0);
}

#[test]
fn a_redirect_uses_the_red_channel_like_the_map_shader() {
    let scratch = lit_sandbox("frame-map-red", true);
    let session = lit_field(scratch.path());
    let pack = PackOverlay::base(scratch.path());
    let write = |red| {
        // The palette entry number is zero. Its colour encodes the shader slot.
        let file = png::encode_indexed(1, 1, &[0], &[[red, 0, 0]], &[]).unwrap();
        std::fs::write(scratch.join(TOWN_INDICES), file).unwrap();
    };
    write(19);
    let layer = map_layer(&session, &pack).expect("the index is on line 1");
    assert_eq!(layer.pixel(0, 0), Some(cram_rgb(words()[19])));
    write(32);
    assert!(matches!(
        map_layer(&session, &pack),
        Err(Unsupported::Art(_))
    ));
}

#[test]
fn a_lit_map_draws_its_indices_through_the_runtime_s_cram() {
    for redirect in [false, true] {
        let scratch = lit_sandbox("frame-lit-map", redirect);
        let session = lit_field(scratch.path());
        assert!(session.runtime().cram().live);
        let layer = map_layer(&session, &PackOverlay::base(scratch.path())).expect("the map draws");
        layer.covered(SCREEN).expect("the town fills the screen");
        let shadow = words();
        let (width, indices, _) = town_picture(scratch.path());
        for y in 0..HEIGHT {
            for x in 0..WIDTH {
                let own = indices[y * width + x];
                let index = if redirect { 31 - own } else { own };
                assert_eq!(
                    layer.pixel(x, y),
                    Some(cram_rgb(shadow[usize::from(index)])),
                    "({x}, {y}), redirect {redirect}"
                );
            }
        }
    }
}

/// A variant with its own cycle, an unrelated cycle on the original
/// picture, two layout writes at the same spot and a conveyor on top.
/// The complete layout, atlas and palette are synthetic.
fn updated_town(edit: impl FnOnce(&mut serde_json::Value)) -> psiv_testkit::TempDir {
    use serde_json::json;
    use std::fs;
    let tmp = lit_sandbox("map-updates", false);
    let path = tmp.join(sandbox::TOWN_JSON);
    let mut r: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let variant = "maps/variant.png";
    let next = "maps/next.png";
    let priority = "maps/over.png";
    let atlas = "maps/patches.png";
    let above = "maps/priority.png";
    let index = "maps/indices.png";
    r["layout_variants"] = json!([{
        "png": variant, "png_over": priority,
        "planes": [{"plane":"fg", "source":"0x1234"}],
        "collision": r["collision"]
    }]);
    let tile = |id| {
        json!({"kind":"layout_write","patch_tile":id,
        "cell_x":4,"cell_y":2,"collision_authoritative":false,
        "cells":[{"x":4,"y":2,"collision":0},{"x":5,"y":2,"collision":0},
                 {"x":4,"y":3,"collision":0},{"x":5,"y":3,"collision":0}]})
    };
    r["map_effects"] = json!([{"entry":1,"decoded":true,"paths":[{
        "unconditional":true,"writes":[
            {"kind":"layout_replace","source":"0x1234"},tile(0),tile(1)]
    }]}]);
    r["patch_tiles"] = json!({
        "png":atlas,"png_over":above,"tile_pixels":32,"count":3,
        "tiles":[{"index":0,"x":64,"chunk_id":4},{"index":1,"x":0,"chunk_id":5},
                 {"index":2,"x":32,"chunk_id":6}]
    });
    let cycle = [4, 4, 6, 6, 4, 4, 6, 6];
    r["map_updates"] = json!([
        {"index":1,"routine":"cycle","address":"0x100","program":{
            "kind":"tile_dma_cycle","frame_count":3,"frame_mask":1,"gates":[]}},
        {"index":2,"routine":"belts","address":"0x200","program":{
            "kind":"conveyor_belts","groups":[{"temp_flag":null,
            "frames_clear":cycle,"frames_set":cycle,"chunks":[[2,1]]}]}}
    ]);
    r["art_cycle_images"] = json!({
        (variant):[variant,next,variant],
        (sandbox::TOWN_PNG):[sandbox::TOWN_PNG,"maps/absent.png","maps/absent.png"]
    });
    r["map_update_images"] = json!({(next):index});
    edit(&mut r);
    fs::write(&path, serde_json::to_vec(&r).unwrap()).unwrap();
    let picture =
        |name: &str, width: usize, height: usize, ink: &dyn Fn(usize, usize) -> u8, redirect| {
            let pixels: Vec<_> = (0..width * height)
                .map(|p| ink(p % width, p / width))
                .collect();
            let colours: Vec<_> = (0..32_u8)
                .map(|i| {
                    if name == atlas {
                        [i, 42, 84]
                    } else {
                        [if redirect { 31 - i } else { i }, 0, 0]
                    }
                })
                .collect();
            fs::write(
                tmp.join(name),
                png::encode_indexed(width as u32, height as u32, &pixels, &colours, &[0]).unwrap(),
            )
            .unwrap();
        };
    picture(variant, 320, 224, &|_, _| 1, false);
    // The animation's alternate frame must honour the index redirect.
    picture(next, 320, 224, &|_, _| 2, false);
    picture(index, 320, 224, &|_, _| 3, true);
    picture(
        priority,
        320,
        224,
        &|x, y| {
            if (64..96).contains(&x) && (32..64).contains(&y) {
                4
            } else {
                0
            }
        },
        false,
    );
    // Tile 1 replaces the old floor and clears its priority. Both belt
    // phases leave the first column transparent. Only the last pixel of
    // tile 1's priority is opaque.
    picture(
        atlas,
        96,
        32,
        &|x, _| {
            if x < 32 {
                5
            } else if x % 32 == 0 {
                0
            } else if x < 64 {
                6
            } else {
                7
            }
        },
        false,
    );
    picture(
        above,
        96,
        32,
        &|x, y| if x == 31 && y == 31 { 8 } else { 0 },
        false,
    );
    tmp
}

#[test]
fn the_current_variant_cycles_below_patches_and_a_belt_on_both_even_and_odd_ticks() {
    let tmp = updated_town(|_| {});
    let mut session = lit_field(tmp.path());
    let pack = PackOverlay::base(tmp.path());
    let mut seen = std::collections::BTreeSet::new();
    for _ in 0..16 {
        session.frame(Pad::NEUTRAL);
        let rt = session.runtime();
        assert_eq!(rt.map_effects().variant, Some(0));
        assert_eq!(rt.map_effects().patch_blits, [(2, 1, 0), (2, 1, 1)]);
        assert_eq!(rt.camera().position(), (0, 0));
        let phase = rt.tile_art_frame();
        let view = rt.map_updates();
        if view.belt_blits.is_empty() {
            assert_eq!(view.belt_revision, 0);
            continue;
        }
        let belt = match view.belt_blits.as_slice() {
            [(2, 1, 0)] => 7,
            [(2, 1, 2)] => 6,
            _ => panic!("unexpected conveyor"),
        };
        seen.insert((phase, belt, view.last_frame.unwrap() & 1));
        let layer = map_layer(&session, &pack).unwrap();
        let ink = |i: usize| Some(cram_rgb(rt.cram().words[i]));
        layer.covered(SCREEN).unwrap();
        assert_eq!(layer.pixel(0, 0), ink(if phase == 1 { 28 } else { 1 }));
        assert_eq!(layer.pixel(64, 32), ink(5));
        assert_eq!(layer.pixel(65, 32), ink(belt));
        assert_eq!(layer.pixel(95, 63), ink(8));
        assert_eq!(layer.pixel(96, 63), ink(if phase == 1 { 28 } else { 1 }));
        assert_eq!(map_layer(&session, &pack).unwrap(), layer);
    }
    for phase in 0..=2 {
        assert!(seen.iter().any(|&(p, _, _)| p == phase), "{seen:?}");
    }
    for belt in [6, 7] {
        for parity in 0..=1 {
            assert!(
                seen.iter().any(|&(_, b, t)| b == belt && t == parity),
                "{seen:?}"
            );
        }
    }
}

#[test]
fn missing_or_out_of_range_patch_tiles_cannot_certify_a_layer() {
    use serde_json::json;
    for (field_name, invalid, expected) in [
        ("index", 99, "missing from atlas"),
        ("x", 94, "outside its picture"),
        ("x", u32::MAX, "invalid geometry"),
    ] {
        let tmp = updated_town(|r| r["patch_tiles"]["tiles"][1][field_name] = json!(invalid));
        let result = map_layer(&lit_field(tmp.path()), &PackOverlay::base(tmp.path()));
        let Unsupported::Art(reason) = result.unwrap_err() else {
            panic!("expected an art error");
        };
        assert!(reason.contains(expected), "{reason}");
    }
}

#[test]
fn baked_maps_keep_the_patch_palettes_distinct_and_ignore_slot_redirects() {
    // Per-frame programs require a live palette. A baked map may still
    // have a replacement layout and apply load-time patches on both planes.
    let tmp = updated_town(|r| {
        r["map_update_palette"] = serde_json::Value::Null;
        r["map_updates"] = serde_json::Value::Null;
        r["map_update_images"] = serde_json::json!({"maps/variant.png":"maps/indices.png"});
    });
    let session = field(tmp.path());
    assert!(!session.runtime().cram().live);
    let layer = map_layer(&session, &PackOverlay::base(tmp.path())).unwrap();
    assert_eq!(layer.pixel(0, 0), Some([1, 0, 0]));
    assert_eq!(layer.pixel(64, 32), Some([5, 42, 84]));
    assert_eq!(layer.pixel(95, 63), Some([8, 0, 0]));
}

#[test]
fn the_layer_refuses_incomplete_active_cycles_and_missing_atlases() {
    use serde_json::json;
    let check = |edit: fn(&mut serde_json::Value), expected: &str| {
        let tmp = updated_town(edit);
        let mut session = lit_field(tmp.path());
        let pack = PackOverlay::base(tmp.path());
        for _ in 0..16 {
            session.frame(Pad::NEUTRAL);
            if session.runtime().tile_art_frame() != 2 {
                continue;
            }
            let Err(Unsupported::Art(reason)) = map_layer(&session, &pack) else {
                panic!("unavailable art should prevent coverage");
            };
            assert!(reason.contains(expected), "{reason}");
            return;
        }
        panic!("no second DMA frame");
    };
    check(
        |r| r["art_cycle_images"] = json!({}),
        "no pictures for art frame",
    );
    check(
        |r| {
            r["art_cycle_images"]["maps/variant.png"]
                .as_array_mut()
                .unwrap()
                .pop();
        },
        "missing art frame",
    );
    check(|r| r["patch_tiles"] = json!(null), "no patch atlas");
    check(
        |r| {
            r["map_effects"][0]["paths"][0]["writes"]
                .as_array_mut()
                .unwrap()
                .truncate(1);
            r["patch_tiles"] = json!(null);
        },
        "no belt atlas",
    );
}

fn expected_world_pixel(w: usize, h: usize, camera: (i32, i32), x: usize, y: usize) -> [u8; 3] {
    let px = (i64::from(camera.0) + x as i64).rem_euclid(w as i64) as usize;
    let py = (i64::from(camera.1) + y as i64).rem_euclid(h as i64) as usize;
    let index = if py < 8 {
        29
    } else {
        ((px / 16 + 5 * (py / 16)) % 28 + 1) as u8
    };
    [index, 0, 0]
}

#[test]
fn wrapping_sandbox_draws_interior_edge_corner_and_repeating_views_and_refuses_size_mismatch() {
    let scratch = wrapping_sandbox("frame-wrap-map", 12, 10, serde_json::json!([]));
    let overlay = PackOverlay::base(scratch.path());
    let (w, h) = (384_usize, 320_usize);

    // Interior (1 view), horizontal edge (2), vertical edge (2), and corner (4).
    for (cell_x, cell_y, expected_cam, expected_views) in [
        (10, 8, (8, 24), 1),
        (2, 8, (264, 24), 2),
        (10, 2, (8, 248), 2),
        (2, 2, (264, 248), 4),
    ] {
        let session = world_session(scratch.path(), cell_x, cell_y);
        assert_eq!(
            session.runtime().camera().bounds().edges,
            CameraEdges::Wrapping
        );
        assert_eq!(session.runtime().camera().position(), expected_cam);
        assert_eq!(
            map_views((w, h), expected_cam, CameraEdges::Wrapping).len(),
            expected_views
        );
        let layer = map_layer(&session, &overlay).expect("wrapping map draws");
        layer
            .covered(SCREEN)
            .expect("wrapping covers the whole screen");
        for y in 0..HEIGHT {
            for x in 0..WIDTH {
                assert_eq!(
                    layer.pixel(x, y),
                    Some(expected_world_pixel(w, h, expected_cam, x, y)),
                    "cell ({cell_x},{cell_y}) pixel ({x},{y})"
                );
            }
        }
    }

    // Walking left across cell x = 0 wraps the camera and preserves exact sampling.
    let mut walking = world_session(scratch.path(), 2, 2);
    for _ in 0..24 {
        walking.frame(Pad::new(Button::Left));
    }
    let moved_cam = walking.runtime().camera().position();
    assert_eq!(
        walking.runtime().state().cell(),
        psiv_core::Cell::new(23, 2)
    );
    assert_ne!(moved_cam, (264, 248));
    let moved = map_layer(&walking, &overlay).expect("walked wrapping map draws");
    moved.covered(SCREEN).expect("still covers the screen");
    for (x, y) in [(0, 0), (119, 71), (120, 72), (319, 223)] {
        assert_eq!(
            moved.pixel(x, y),
            Some(expected_world_pixel(w, h, moved_cam, x, y))
        );
    }

    // A wrapping map smaller than the screen still tiles across all 320x224 pixels.
    let small = wrapping_sandbox("frame-wrap-map-small", 8, 6, serde_json::json!([]));
    let small_session = world_session(small.path(), 2, 2);
    let small_cam = small_session.runtime().camera().position();
    assert_eq!(small_cam, (136, 120));
    let tiled = map_layer(&small_session, &PackOverlay::base(small.path()))
        .expect("small wrapping map tiles");
    tiled.covered(SCREEN).expect("tiled map covers the screen");
    for y in [0, 71, 72, 191, 223] {
        for x in [0, 119, 120, 255, 319] {
            assert_eq!(
                tiled.pixel(x, y),
                Some(expected_world_pixel(256, 192, small_cam, x, y)),
                "small ({x},{y})"
            );
        }
    }

    // Negative control: a wrapping picture whose dimensions disagree with the
    // camera's wrapping extent is refused rather than tiled at the wrong period.
    let palette: Vec<[u8; 3]> = (0..32u8).map(|i| [i, 0, 0]).collect();
    std::fs::write(
        scratch.join("maps/000_SandboxWorld.png"),
        png::encode_indexed(320, 224, &[1u8; 320 * 224], &palette, &[0]).unwrap(),
    )
    .unwrap();
    let Err(Unsupported::Art(reason)) = map_layer(&walking, &overlay) else {
        panic!("mismatched wrapping picture size must be refused");
    };
    assert!(reason.contains("does not match camera extent"), "{reason}");
}

fn encode_truecolour_png(
    width: u32,
    height: u32,
    colour: u8,
    trns: Option<&[u8]>,
    pixels: &[u8],
) -> Vec<u8> {
    assert!(matches!(colour, 2 | 6), "unexpected colour type {colour}");
    png_support::RawPng {
        width,
        height,
        depth: 8,
        colour,
        plte: None,
        trns,
        pixels,
    }
    .encode()
}

#[test]
fn baked_rgba_base_keeps_live_overlay_and_belts_and_follows_baked_patches_and_cycles() {
    let tmp = updated_town(|_| {});
    // Replace the active layout variant with a 320x224 baked RGBA PNG carrying >256 colours.
    let base_rgba: Vec<u8> = (0..WIDTH * HEIGHT)
        .flat_map(|i| [(i % WIDTH) as u8, (i / WIDTH) as u8, 77, 255])
        .collect();
    std::fs::write(
        tmp.join("maps/variant.png"),
        encode_truecolour_png(WIDTH as u32, HEIGHT as u32, 6, None, &base_rgba),
    )
    .unwrap();

    let mut session = lit_field(tmp.path());
    let pack = PackOverlay::base(tmp.path());
    let mut saw_phases = std::collections::BTreeSet::new();
    for _ in 0..16 {
        session.frame(Pad::NEUTRAL);
        let rt = session.runtime();
        let view = rt.map_updates();
        if view.belt_blits.is_empty() {
            continue;
        }
        let belt = match view.belt_blits.as_slice() {
            [(2, 1, 0)] => 7usize,
            [(2, 1, 2)] => 6usize,
            _ => panic!("unexpected conveyor"),
        };
        let phase = rt.tile_art_frame();
        saw_phases.insert(phase);

        let pics = MapPictures::load(rt, &pack).unwrap();
        assert!(!pics.base().is_indexed(), "baked RGBA base");
        assert!(pics.over().unwrap().is_indexed(), "untouched live overlay");
        assert!(
            pics.belts().unwrap().atlas().is_indexed(),
            "untouched live belt atlas"
        );

        let layer = map_layer(&session, &pack).unwrap();
        layer.covered(SCREEN).unwrap();
        let ink = |i: usize| Some(cram_rgb(rt.cram().words[i]));
        // Phase 0/2 draws the baked RGBA base (>256 colours); phase 1 follows
        // the baked plane mode and ignores `next`'s `map_update_images` redirect.
        assert_eq!(
            layer.pixel(12, 34),
            Some(if phase == 1 { [2, 0, 0] } else { [12, 34, 77] })
        );
        // Layout patch on the baked base uses baked patch colours (ignoring CRAM).
        assert_eq!(layer.pixel(64, 32), Some([5, 42, 84]));
        // Belt tiles draw through live CRAM on top of the baked base.
        assert_eq!(layer.pixel(65, 32), ink(belt));
        // Untouched priority overlay still draws through live CRAM.
        assert_eq!(layer.pixel(95, 63), ink(8));
    }
    assert_eq!(saw_phases, [0, 1, 2].into());
}

#[test]
fn rgb_trns_overlay_and_partial_alpha_patches_and_belts_match_semantics() {
    let tmp = updated_town(|_| {});
    // Replace priority overlay with RGB (colour type 2) + 6-byte tRNS key (1, 2, 3).
    // Pixels at (64..96, 32..64) and (10, 10) are opaque non-keyed RGB; everywhere else keyed transparent.
    let mut over_rgb = Vec::with_capacity(WIDTH * HEIGHT * 3);
    for y in 0..HEIGHT {
        for x in 0..WIDTH {
            if (64..96).contains(&x) && (32..64).contains(&y) {
                over_rgb.extend_from_slice(&[90, 80, 70]);
            } else if (x, y) == (10, 10) {
                over_rgb.extend_from_slice(&[200, 150, 100]);
            } else {
                over_rgb.extend_from_slice(&[1, 2, 3]);
            }
        }
    }
    std::fs::write(
        tmp.join("maps/over.png"),
        encode_truecolour_png(
            WIDTH as u32,
            HEIGHT as u32,
            2,
            Some(&[0, 1, 0, 2, 0, 3]),
            &over_rgb,
        ),
    )
    .unwrap();

    // Replace priority patch atlas with RGBA: tile 1 (x=0..32) erases most pixels
    // (alpha=0), puts partial alpha at (30, 31) and opaque RGB at (31, 31).
    let mut above_rgba = vec![0u8; 96 * 32 * 4];
    let put = |buf: &mut [u8], x: usize, y: usize, px: [u8; 4]| {
        let at = (y * 96 + x) * 4;
        buf[at..at + 4].copy_from_slice(&px);
    };
    put(&mut above_rgba, 30, 31, [210, 40, 20, 128]);
    put(&mut above_rgba, 31, 31, [120, 220, 160, 255]);
    std::fs::write(
        tmp.join("maps/priority.png"),
        encode_truecolour_png(96, 32, 6, None, &above_rgba),
    )
    .unwrap();

    let session = lit_field(tmp.path());
    let pack = PackOverlay::base(tmp.path());
    let rt = session.runtime();
    let pics = MapPictures::load(rt, &pack).unwrap();
    assert!(pics.base().is_indexed());
    assert!(!pics.over().unwrap().is_indexed());
    // Partial alpha in the patched overlay is preserved verbatim in the Sheet.
    let over_sheet = pics.over().unwrap().to_rgba(&rt.cram().words);
    let partial_at = (63 * WIDTH + 94) * 4;
    assert_eq!(
        &over_sheet.rgba()[partial_at..partial_at + 4],
        &[210, 40, 20, 128]
    );

    let layer = map_layer(&session, &pack).unwrap();
    // Keyed transparent pixel lets the live-CRAM base show through.
    assert_eq!(layer.pixel(0, 0), Some(cram_rgb(rt.cram().words[1])));
    // Non-keyed RGB pixel covers on the overlay.
    assert_eq!(layer.pixel(10, 10), Some([200, 150, 100]));
    // Transparent patch pixel at (64, 32) erased the old priority ink so base patch shows.
    assert_eq!(layer.pixel(64, 32), Some(cram_rgb(rt.cram().words[5])));
    // Partial-alpha overlay patch at (94, 63) leaves the Layer pixel uncovered.
    assert_eq!(
        layer.covered(Rect::new(94, 63, 1, 1)),
        Err(Coverage::Uncovered { x: 94, y: 63 })
    );
    // Opaque overlay patch at (95, 63) covers with its baked RGB.
    assert_eq!(layer.pixel(95, 63), Some([120, 220, 160]));
}

#[test]
fn baked_rgba_belt_atlas_draws_over_live_indexed_base_when_no_layout_writes_conflict() {
    let tmp = updated_town(|r| {
        // Keep layout_replace only (no layout_write patches on base), keep conveyor belts.
        r["map_effects"][0]["paths"][0]["writes"]
            .as_array_mut()
            .unwrap()
            .truncate(1);
        r["layout_variants"][0]["png_over"] = serde_json::Value::Null;
    });
    // Replace belt atlas with baked RGBA: tile 0 (x=64..96) and tile 2 (x=32..64)
    // have column 0 transparent, column 1 partial alpha, remaining columns opaque RGB.
    let mut belt_rgba = vec![0u8; 96 * 32 * 4];
    for y in 0..32 {
        for x in 32..96 {
            let at = (y * 96 + x) * 4;
            let px = match x % 32 {
                0 => [0, 0, 0, 0],
                1 => [100, 200, 50, 128],
                _ => [180, 90, 240, 255],
            };
            belt_rgba[at..at + 4].copy_from_slice(&px);
        }
    }
    std::fs::write(
        tmp.join("maps/patches.png"),
        encode_truecolour_png(96, 32, 6, None, &belt_rgba),
    )
    .unwrap();

    let mut session = lit_field(tmp.path());
    let pack = PackOverlay::base(tmp.path());
    for _ in 0..8 {
        session.frame(Pad::NEUTRAL);
        if !session.runtime().map_updates().belt_blits.is_empty() {
            break;
        }
    }
    let rt = session.runtime();
    assert!(!rt.map_updates().belt_blits.is_empty());
    let pics = MapPictures::load(rt, &pack).unwrap();
    assert!(pics.base().is_indexed());
    assert!(!pics.belts().unwrap().atlas().is_indexed());
    let belt_atlas = pics.belts().unwrap().atlas().to_rgba(&rt.cram().words);
    assert_eq!(&belt_atlas.rgba()[33 * 4..34 * 4], &[100, 200, 50, 128]);

    let layer = map_layer(&session, &pack).unwrap();
    // Column 0 of belt (x=64) is transparent -> live-CRAM base shows through.
    let base_slot = if rt.tile_art_frame() == 1 { 28 } else { 1 };
    assert_eq!(
        layer.pixel(64, 32),
        Some(cram_rgb(rt.cram().words[base_slot]))
    );
    // Column 1 of belt (x=65) has partial alpha -> uncovered in Layer.
    assert_eq!(
        layer.covered(Rect::new(65, 32, 1, 1)),
        Err(Coverage::Uncovered { x: 65, y: 32 })
    );
    // Column 2 of belt (x=66) is opaque baked RGBA -> covers with exact RGB.
    assert_eq!(layer.pixel(66, 32), Some([180, 90, 240]));
}

#[test]
fn live_indexed_plane_refuses_baked_rgba_patch_atlas_and_cycle_frame() {
    // 1. Live indexed base + baked RGBA patch atlas -> refused, matching field_map.rs.
    let tmp_patch = updated_town(|_| {});
    let rgba_atlas = encode_truecolour_png(96, 32, 6, None, &vec![255; 96 * 32 * 4]);
    std::fs::write(tmp_patch.join("maps/patches.png"), &rgba_atlas).unwrap();
    let Err(Unsupported::Art(reason)) = map_layer(
        &lit_field(tmp_patch.path()),
        &PackOverlay::base(tmp_patch.path()),
    ) else {
        panic!("expected colour-mode mismatch error for baked patch atlas");
    };
    assert!(
        reason.contains("does not match the map's colours"),
        "{reason}"
    );

    // 2. Live indexed base + baked RGBA art-cycle frame (no redirect) -> refused on frame 1.
    let tmp_cycle = updated_town(|r| {
        r["map_update_images"] = serde_json::json!({});
    });
    let rgba_frame = encode_truecolour_png(
        WIDTH as u32,
        HEIGHT as u32,
        6,
        None,
        &vec![255; WIDTH * HEIGHT * 4],
    );
    std::fs::write(tmp_cycle.join("maps/next.png"), &rgba_frame).unwrap();
    let mut session = lit_field(tmp_cycle.path());
    let pack = PackOverlay::base(tmp_cycle.path());
    for _ in 0..16 {
        session.frame(Pad::NEUTRAL);
        if session.runtime().tile_art_frame() == 1 {
            let Err(Unsupported::Art(reason)) = map_layer(&session, &pack) else {
                panic!("expected colour-mode mismatch error for baked art-cycle frame");
            };
            assert!(
                reason.contains("does not match the map's colours"),
                "{reason}"
            );
            return;
        }
    }
    panic!("never reached art-cycle frame 1");
}
