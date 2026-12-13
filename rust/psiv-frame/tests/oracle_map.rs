//! The map layer's oracle check (#886): the field map under certify's
//! `camp-root` pair, drawn from the native runtime's state and the pack's
//! pictures, against the hash-pinned oracle frame.
//!
//! The pair (`tools/certify.py`, `camp-root`) certifies the whole native
//! frame at tick 60 against tape 22's frame 7675, the camp's root over map
//! `$13`. This check takes the band of that frame where the oracle shows the
//! field's planes and nothing else: below the root menu window, above the
//! meseta window, under no sprite. The band is not assumed: the test decodes
//! it from the oracle's own VDP state at that frame (hash-pinned beside the
//! frame) before comparing, and fails if a window, a sprite, the window
//! plane, shadow/highlight or a scroll other than the camera's could reach it.
//!
//! Nothing here reads a Godot capture or takes pixels from the oracle as
//! input: the session is the `PSIV_DEBUG_CAMP=1` fixture, driven headless as
//! the shell drives it, and the layer is drawn by `psiv_frame::map`. The
//! ROM-derived pack and the oracle files are local inputs; without them the
//! check skips, and with files whose bytes are not the pinned ones it fails.

use psiv_compare::{first_mismatch, read_rgb, region_rmse};
use psiv_core::CameraPlane;
use psiv_data::{GameData, PackOverlay};
use psiv_frame::map::{MAP_COLOURS, MapPictures, map_layer};
use psiv_frame::software::{Renderer, Unsupported};
use psiv_frame::{HEIGHT, Rect, WIDTH};

#[path = "support/camp_root.rs"]
mod camp_root;

use camp_root::{
    BAND, CAMERA, MAP, NATIVE_MAIN_FRAME_COUNT, ORACLE_FRAME, ORACLE_SHA256, SCREEN, VDP_SHA256,
    VDP_STATE, Vdp, pinned, region, rgb, session_at_shot,
};

#[test]
fn the_band_requires_noninterlaced_h40_sprite_geometry() {
    let mut vdp = Vdp {
        registers: vec![0; 24],
        vram: vec![0; 65536],
        hscroll: [0; 2],
        vscroll: [0; 2],
    };
    vdp.registers[0x0C] = 1;
    vdp.registers[5] = 2;
    let region = Rect::new(0, 0, 8, 8);
    let check = |vdp: &Vdp| vdp.field_only(region, (0, 0), &[]);
    assert_eq!(check(&vdp), Ok(()));
    // Both coordinates are screen zero, even with the unused Y bit set.
    vdp.vram[0x400..0x402].copy_from_slice(&0x0280_u16.to_be_bytes());
    vdp.vram[0x406..0x408].copy_from_slice(&0x0080_u16.to_be_bytes());
    assert!(check(&vdp).unwrap_err().starts_with("sprite 0 "));
    vdp.vram.fill(0);
    for mode in [0, 3, 5, 7] {
        vdp.registers[0x0C] = mode;
        assert!(check(&vdp).is_err(), "register 12 = {mode}");
    }
}

/// The verifier tells the band from its neighbours: it refuses a row of
/// either camp window, a sprite the oracle draws, another scroll, and the
/// window plane switched on.
fn assert_band_is_the_field_s_only(vdp: &Vdp) {
    assert_eq!(vdp.field_only(BAND, CAMERA, &[]), Ok(()));
    let sprites = vdp.sprites().expect("the sprite links end");
    assert!(sprites.len() > 1, "the oracle draws sprites: {sprites:?}");
    // Each sprite on screen is refused: over a window by the window's cells,
    // over the field by the sprite itself, which some sprite is.
    let mut over_the_field = 0;
    for sprite in sprites {
        let (link, sprite) = (sprite.link, sprite.rect);
        let (x0, y0) = (sprite.x.max(0), sprite.y.max(0));
        let (x1, y1) = (
            (sprite.x + sprite.width).min(WIDTH as i32),
            (sprite.y + sprite.height).min(HEIGHT as i32),
        );
        if x0 >= x1 || y0 >= y1 {
            continue;
        }
        let seen = Rect::new(x0, y0, x1 - x0, y1 - y0);
        let why = vdp
            .field_only(seen, CAMERA, &[])
            .expect_err("a sprite's rect is refused");
        if why.starts_with(&format!("sprite {link} ")) {
            over_the_field += 1;
        } else {
            assert!(why.contains("is not the field's"), "sprite {link}: {why}");
        }
    }
    assert!(over_the_field > 0, "no sprite over the field is refused");
    for row in [BAND.y - 1, BAND.y + BAND.height] {
        let why = vdp
            .field_only(Rect::new(BAND.x, row, BAND.width, 1), CAMERA, &[])
            .expect_err("a window row is refused");
        assert!(why.contains("is not the field's"), "row {row}: {why}");
    }
    for camera in [(CAMERA.0 + 1, CAMERA.1), (CAMERA.0, CAMERA.1 + 1)] {
        assert!(
            vdp.field_only(BAND, camera, &[]).is_err(),
            "camera {camera:?}"
        );
    }
    let mut window = vdp.clone();
    window.registers[0x12] = 0x81;
    assert_eq!(
        window.field_only(BAND, CAMERA, &[]),
        Err("the window plane is on".to_owned())
    );
}

#[test]
fn the_map_layer_matches_the_oracle_s_field_band() {
    let Some(pack) = psiv_testkit::runtime_pack("manifest.json") else {
        return;
    };
    let (Some(frame), Some(vdp)) = (
        pinned(ORACLE_FRAME, ORACLE_SHA256),
        pinned(VDP_STATE, VDP_SHA256),
    ) else {
        return;
    };
    let oracle = read_rgb(&frame).expect("the oracle frame decodes");
    assert_band_is_the_field_s_only(&Vdp::parse(&vdp));

    let data = GameData::load(&pack).expect("the pack loads");
    let overlay = PackOverlay::base(&pack);
    let renderer = Renderer::load(&data, &overlay).expect("the window art loads");
    let session = session_at_shot(data);
    let runtime = session.runtime();
    assert_eq!(session.main_frame_count(), NATIVE_MAIN_FRAME_COUNT);
    assert_eq!(runtime.map_id().0, MAP);
    for plane in [CameraPlane::Foreground, CameraPlane::Background] {
        assert_eq!(runtime.camera().position_on(plane), CAMERA);
    }
    assert!(runtime.cram().live, "the map's palette is the cartridge's");
    assert!(session.camp_view().is_some(), "the camp is open");
    // The frame does not stand for this screen: the camp's windows and the
    // sprites are not drawn. The map layer under them is.
    assert_eq!(renderer.render(&session), Err(Unsupported::Mode("camp")));

    let layer = map_layer(&session, &overlay).expect("the map layer draws");
    layer.covered(SCREEN).expect("the map fills the screen");
    let band = region(BAND);
    let mismatch = first_mismatch(&rgb(&layer), &oracle, band).expect("comparable");
    let error = region_rmse(&rgb(&layer), &oracle, band).expect("comparable");
    assert_eq!(
        mismatch,
        None,
        "band {BAND}: rmse={error:.6}, {}",
        mismatch.map_or_else(String::new, |m| m.to_string())
    );
    assert_eq!(error, 0.0, "band {BAND}");
    let whole = region(SCREEN);
    assert!(
        first_mismatch(&rgb(&layer), &oracle, whole)
            .expect("comparable")
            .is_some(),
        "the windows and sprites over the rest are not the layer's"
    );

    // The band tells a wrong draw from the right one: the camera a pixel, a
    // cell, a tile or a chunk off along either axis, or a low red bit flipped.
    let pictures = MapPictures::load(runtime, &overlay).expect("the pictures load");
    let words = runtime.cram().words;
    assert_eq!(pictures.draw(CAMERA, &words), layer);
    let shifts = [1, 8, 16, 32]
        .into_iter()
        .flat_map(|step| [step, -step])
        .flat_map(|step| [(step, 0), (0, step)]);
    for (dx, dy) in shifts {
        let moved = pictures.draw((CAMERA.0 + dx, CAMERA.1 + dy), &words);
        assert!(
            first_mismatch(&rgb(&moved), &oracle, band)
                .expect("comparable")
                .is_some(),
            "the camera moved by ({dx}, {dy}) still matches"
        );
    }
    let mut drawn = 0;
    for slot in 0..MAP_COLOURS {
        let mut changed = words;
        changed[slot] ^= 0x0002;
        let recoloured = pictures.draw(CAMERA, &changed);
        if first_mismatch(&rgb(&recoloured), &rgb(&layer), band)
            .expect("comparable")
            .is_some()
        {
            drawn += 1;
            assert!(
                first_mismatch(&rgb(&recoloured), &oracle, band)
                    .expect("comparable")
                    .is_some(),
                "CRAM slot {slot} changed still matches"
            );
        }
    }
    assert_eq!(drawn, 8, "slots whose low red bit changes the band");

    // One perturbed pixel is the first mismatch, at that pixel.
    let (x, y) = (BAND.x + 150, BAND.y + 20);
    let colour = layer.pixel(x as usize, y as usize).expect("inside");
    let flipped = colour.map(|channel| channel ^ 0x40);
    let mut perturbed = layer.clone();
    perturbed.put(x, y, flipped);
    let mismatch = first_mismatch(&rgb(&perturbed), &oracle, band)
        .expect("comparable")
        .expect("the perturbed pixel differs");
    assert_eq!((mismatch.x, mismatch.y), (x as usize, y as usize));
    assert_eq!((mismatch.left, mismatch.right), (flipped, colour));
    assert!(region_rmse(&rgb(&perturbed), &oracle, band).expect("comparable") > 0.0);
    eprintln!("map layer matched oracle frame 7675 exactly over {BAND} ({drawn} CRAM slots)");
}
