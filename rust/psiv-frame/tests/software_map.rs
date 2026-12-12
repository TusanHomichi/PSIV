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

use std::path::Path;

use psiv_compare::{Mismatch, Region, Rgb, first_mismatch, region_rmse};
use psiv_data::color::cram_rgb;
use psiv_data::{GameData, PackOverlay};
use psiv_frame::map::map_layer;
use psiv_frame::software::{Renderer, Unsupported};
use psiv_frame::{HEIGHT, Layer, Rect, WIDTH};
use psiv_pack::png;
use psiv_runtime::{Button, Pad, Session};
use serde_json::{Value, json};

const TOWN_JSON: &str = "maps/010_SandboxTown.json";
const TOWN_PNG: &str = "maps/010_SandboxTown.png";
const TOWN_INDICES: &str = "maps/010_SandboxTown_indices.png";
const SCREEN: Rect = Rect::new(0, 0, WIDTH as i32, HEIGHT as i32);

fn field(pack: &Path) -> Session {
    Session::start(GameData::load(pack).expect("the pack loads"))
        .field()
        .expect("the sandbox field boots")
}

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

/// The town's picture: its indices, row-major, and its own palette.
fn town_picture(pack: &Path) -> (usize, Vec<u8>, Vec<[u8; 3]>) {
    let bytes = std::fs::read(pack.join(TOWN_PNG)).expect("the town's picture");
    let image = png::decode(&bytes).expect("it decodes");
    assert_eq!(image.colour, 3, "it is indexed");
    let palette = image.plte.as_chunks::<3>().0.to_vec();
    (image.width, image.pixels, palette)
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

/// 64 distinct CRAM words for the copied town's shadow.
fn words() -> Vec<u16> {
    (0..64u16)
        .map(|slot| ((slot & 7) << 1) | (((slot >> 3) & 7) << 5))
        .collect()
}

/// The sandbox with the town's record given a 64-word CRAM shadow, and,
/// with `redirect`, an index image for its picture whose indices are not
/// the picture's own: index `i` becomes `31 - i`.
fn lit_sandbox(label: &str, redirect: bool) -> psiv_testkit::TempDir {
    let scratch = psiv_testkit::scratch_dir(label);
    psiv_testkit::editable_copy(&psiv_testkit::sandbox_pack(), scratch.path());
    let record_path = scratch.join(TOWN_JSON);
    let mut record: Value = serde_json::from_slice(&std::fs::read(&record_path).unwrap()).unwrap();
    record["map_update_palette"] = json!(words());
    if redirect {
        record["map_update_images"] = json!({ TOWN_PNG: TOWN_INDICES });
        let (width, indices, _) = town_picture(scratch.path());
        let flipped: Vec<u8> = indices.iter().map(|&index| 31 - index).collect();
        let palette: Vec<[u8; 3]> = (0..32u8).map(|index| [index, 0, 0]).collect();
        let height = indices.len() / width;
        let file = png::encode_indexed(width as u32, height as u32, &flipped, &palette, &[])
            .expect("the index image encodes");
        std::fs::write(scratch.join(TOWN_INDICES), file).unwrap();
    }
    std::fs::write(&record_path, serde_json::to_vec_pretty(&record).unwrap()).unwrap();
    scratch
}

/// A lit field whose CRAM holds the shadow: past any fade the field's
/// entry runs.
fn lit_field(pack: &Path) -> Session {
    let mut session = field(pack);
    let shadow = words();
    for _ in 0..120 {
        if session.runtime().cram().words[..] == shadow[..] {
            return session;
        }
        session.frame(Pad::NEUTRAL);
    }
    panic!("the field never showed its shadow");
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
