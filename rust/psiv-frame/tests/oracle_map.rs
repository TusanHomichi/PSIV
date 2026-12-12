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

use psiv_compare::{Region, Rgb, first_mismatch, read_rgb, region_rmse};
use psiv_core::{CameraPlane, StepFrames};
use psiv_data::{GameData, PackOverlay};
use psiv_frame::map::{MAP_COLOURS, MapPictures, map_layer};
use psiv_frame::software::{Renderer, Unsupported};
use psiv_frame::{HEIGHT, Layer, Rect, WIDTH};
use psiv_runtime::{Pad, Session, camp_fixture};
use serde_json::Value;
use sha2::{Digest, Sha256};

/// The shell opens the camp at tick 30 (`debug_hooks_tick`,
/// `psiv-godot/src/debug.rs`).
const CAMP_TICK: u32 = 30;
/// The pair's clone tick.
const SHOT_TICK: u32 = 60;
/// `main_frame_count` in certify's state dump for the pair at `SHOT_TICK`
/// (`camp-root-state.json`).
const NATIVE_MAIN_FRAME_COUNT: u16 = 59;
/// The receipt's map and settled camera (`docs/scenes/SCENE_PRESENTATION.md`,
/// "Camp root idle").
const MAP: u16 = 0x13;
const CAMERA: (i32, i32) = (0x258, 0xE8);
/// The pair's oracle frame and the oracle's VDP state at that frame.
const ORACLE_FRAME: &str = "oracle/frames/frame_7675.png";
const ORACLE_SHA256: &str = "9bf283d9f48b4c0d959eb297ca0b1a997b62f227385ec25cae921e078ceaeca0";
const VDP_STATE: &str = "oracle/states/camp_root_idle_vdp_7675.json";
const VDP_SHA256: &str = "d9bc8f071a6d9ade69b0252ca1fad8ce36edb9f9cf78d72d1d014e6817494450";
/// The field's band: the root menu window's last row is y 135, the meseta
/// window's first y 184.
const BAND: Rect = Rect::new(0, 136, 320, 48);

/// The session the native capture shows at `SHOT_TICK`: as in
/// `oracle_window.rs`, the shot at tick `t` shows the session after `t - 1`
/// frames, the camp opened before the `CAMP_TICK`th. No input reaches it.
fn session_at_shot(data: GameData) -> Session {
    let mut session = camp_fixture(data, StepFrames::default()).expect("the camp fixture builds");
    for tick in 1..SHOT_TICK {
        if tick == CAMP_TICK {
            assert!(session.open_camp_menu(), "the camp opens");
        }
        session.frame(Pad::NEUTRAL);
    }
    session
}

fn region(rect: Rect) -> Region {
    let at = |value: i32| usize::try_from(value).expect("a region inside the frame");
    Region {
        x: at(rect.x),
        y: at(rect.y),
        width: at(rect.width),
        height: at(rect.height),
    }
}

fn rgb(layer: &Layer) -> Rgb {
    Rgb {
        width: WIDTH,
        height: HEIGHT,
        pixels: layer.rgb().to_vec(),
    }
}

/// `path`'s bytes when they are the pinned ones; `None` (a skip) when this
/// checkout has no such file. Any other read failure, or other bytes, fail.
fn pinned(path: &str, sha256: &str) -> Option<Vec<u8>> {
    let bytes = match std::fs::read(psiv_testkit::repo_root().join(path)) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            eprintln!("{path} not present; skipping");
            return None;
        }
        Err(error) => panic!("cannot read {path}: {error}"),
    };
    let digest: String = Sha256::digest(&bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    assert_eq!(digest, sha256, "{path} is not the pinned file");
    Some(bytes)
}

/// The oracle's VDP at the frame: its registers, VRAM, and the first
/// (full-screen) scroll words of each plane, A then B.
#[derive(Clone)]
struct Vdp {
    registers: Vec<u8>,
    vram: Vec<u8>,
    hscroll: [u16; 2],
    vscroll: [u16; 2],
}

impl Vdp {
    fn parse(bytes: &[u8]) -> Vdp {
        let state: Value = serde_json::from_slice(bytes).expect("the VDP state is JSON");
        let region = |name: &str| -> Vec<u8> {
            let hex = state["regions"][name]["bytes_hex"]
                .as_str()
                .unwrap_or_else(|| panic!("the VDP state has no {name}"));
            (0..hex.len())
                .step_by(2)
                .map(|at| u8::from_str_radix(&hex[at..at + 2], 16).expect("hex"))
                .collect()
        };
        let words = |bytes: Vec<u8>| -> [u16; 2] {
            [0, 2].map(|at| u16::from_be_bytes([bytes[at], bytes[at + 1]]))
        };
        Vdp {
            registers: region("vdp_registers"),
            vram: region("vdp_vram"),
            hscroll: words(region("vdp_hscroll_table")),
            vscroll: words(region("vdp_vsram")),
        }
    }

    fn word(&self, address: usize) -> u16 {
        u16::from_be_bytes([self.vram[address], self.vram[address + 1]])
    }

    /// Whether the oracle shows only planes A and B in `band`, both scrolled
    /// to `camera`, with every cell under it on the field's CRAM lines (0 and
    /// 1: the camp's windows draw line 2) and no sprite over it; if not, why.
    fn field_only(&self, band: Rect, camera: (i32, i32)) -> Result<(), String> {
        let reg = |index: usize| self.registers[index];
        let require = |holds: bool, what: &str| {
            if holds { Ok(()) } else { Err(what.to_owned()) }
        };
        require((reg(0x11), reg(0x12)) == (0, 0), "the window plane is on")?;
        require(reg(0x0C) & 0x07 == 1, "expected noninterlaced H40")?;
        require(reg(0x0C) & 0x08 == 0, "shadow/highlight is on")?;
        require(reg(0x0B) & 0x07 == 0, "a scroll is not full-screen")?;
        let cells = |bits: u8| match bits & 3 {
            0 => Ok(32),
            1 => Ok(64),
            3 => Ok(128),
            _ => Err("an invalid plane size".to_owned()),
        };
        let (columns, rows) = (cells(reg(0x10))?, cells(reg(0x10) >> 4)?);
        let scroll = |value: i32| (value & 0x3FF) as u16;
        for plane in 0..2 {
            require(
                self.hscroll[plane] & 0x3FF == scroll(-camera.0)
                    && self.vscroll[plane] & 0x3FF == scroll(camera.1),
                &format!("plane {plane} is not scrolled to the camera"),
            )?;
        }
        let tables = [
            usize::from(reg(2) & 0x38) << 10,
            usize::from(reg(4) & 0x07) << 13,
        ];
        for (plane, table) in tables.into_iter().enumerate() {
            for y in band.y..band.y + band.height {
                for x in band.x..band.x + band.width {
                    let column = ((x + camera.0) / 8).rem_euclid(columns) as usize;
                    let row = ((y + camera.1) / 8).rem_euclid(rows) as usize;
                    let cell = self.word(table + (row * columns as usize + column) * 2);
                    require(
                        (cell >> 13) & 3 < 2,
                        &format!(
                            "plane {plane} cell {cell:#06x} under ({x}, {y}) is not the field's"
                        ),
                    )?;
                }
            }
        }
        for (link, sprite) in self.sprites()? {
            require(
                sprite.x + sprite.width <= band.x
                    || sprite.x >= band.x + band.width
                    || sprite.y + sprite.height <= band.y
                    || sprite.y >= band.y + band.height,
                &format!("sprite {link} at {sprite} reaches {band}"),
            )?;
        }
        Ok(())
    }

    /// The sprites the VDP draws, in link order: each link and its rect on
    /// screen.
    fn sprites(&self) -> Result<Vec<(usize, Rect)>, String> {
        // H40: the sprite table's base drops bit 9.
        let table = usize::from(self.registers[5] & 0x7E) << 9;
        let mut sprites = Vec::new();
        let mut link = 0;
        for _ in 0..80 {
            let entry = table + link * 8;
            let size = self.vram[entry + 2];
            sprites.push((
                link,
                Rect::new(
                    i32::from(self.word(entry + 6) & 0x1FF) - 128,
                    // Noninterlaced VDP sprite Y is nine bits (parse_satb_m5).
                    i32::from(self.word(entry) & 0x1FF) - 128,
                    (i32::from(size >> 2 & 3) + 1) * 8,
                    (i32::from(size & 3) + 1) * 8,
                ),
            ));
            link = usize::from(self.vram[entry + 3] & 0x7F);
            if link == 0 {
                return Ok(sprites);
            }
        }
        Err("the sprite links do not end".to_owned())
    }
}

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
    let check = |vdp: &Vdp| vdp.field_only(region, (0, 0));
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
    assert_eq!(vdp.field_only(BAND, CAMERA), Ok(()));
    let sprites = vdp.sprites().expect("the sprite links end");
    assert!(sprites.len() > 1, "the oracle draws sprites: {sprites:?}");
    // Each sprite on screen is refused: over a window by the window's cells,
    // over the field by the sprite itself, which some sprite is.
    let mut over_the_field = 0;
    for (link, sprite) in sprites {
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
            .field_only(seen, CAMERA)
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
            .field_only(Rect::new(BAND.x, row, BAND.width, 1), CAMERA)
            .expect_err("a window row is refused");
        assert!(why.contains("is not the field's"), "row {row}: {why}");
    }
    for camera in [(CAMERA.0 + 1, CAMERA.1), (CAMERA.0, CAMERA.1 + 1)] {
        assert!(vdp.field_only(BAND, camera).is_err(), "camera {camera:?}");
    }
    let mut window = vdp.clone();
    window.registers[0x12] = 0x81;
    assert_eq!(
        window.field_only(BAND, CAMERA),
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
    layer
        .covered(Rect::new(0, 0, WIDTH as i32, HEIGHT as i32))
        .expect("the map fills the screen");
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
    let whole = region(Rect::new(0, 0, WIDTH as i32, HEIGHT as i32));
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
