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
use psiv_data::color::cram_rgb;
use psiv_data::{GameData, PackOverlay};
use psiv_frame::map::map_layer;
use psiv_frame::software::{Renderer, Unsupported};
use psiv_frame::{HEIGHT, Layer, Rect, WIDTH};
use psiv_pack::png;
use psiv_runtime::{Button, Pad, Session};

#[path = "support/sandbox.rs"]
mod sandbox;

use sandbox::{TOWN_INDICES, field, lit_field, lit_sandbox, town_picture, words};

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
