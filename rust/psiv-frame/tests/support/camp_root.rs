//! Certify's `camp-root` pair as the oracle checks read it (#886): the
//! native session at the pair's clone tick, the hash-pinned oracle frame,
//! and the oracle's VDP state at that frame, which says what each region of
//! the frame shows before any pixel is compared.
//!
//! The pair (`tools/certify.py`, `camp-root`) certifies the whole native
//! frame at tick 60 against tape 22's frame 7675, the camp's root over map
//! `$13`. The session is the `PSIV_DEBUG_CAMP=1` fixture, driven headless as
//! the shell drives it. The ROM-derived pack and the oracle files are local
//! inputs: without them a check skips, and with files whose bytes are not
//! the pinned ones it fails.

use kit_oracle::FrameReceipt;
use psiv_compare::{Region, Rgb, read_rgb};
use psiv_core::StepFrames;
use psiv_data::{BattleFiles, GameData, PackOverlay};
use psiv_frame::{HEIGHT, Layer, Rect, WIDTH};
use psiv_runtime::{Pad, Session, camp_fixture};
use serde_json::Value;

/// The shell opens the camp at tick 30 (`debug_hooks_tick`,
/// `psiv-godot/src/debug.rs`).
const CAMP_TICK: u32 = 30;
/// The pair's clone tick.
const SHOT_TICK: u32 = 60;
/// `main_frame_count` in certify's state dump for the pair at `SHOT_TICK`
/// (`camp-root-state.json`).
pub const NATIVE_MAIN_FRAME_COUNT: u16 = 59;
/// The receipt's map and settled camera (`docs/scenes/SCENE_PRESENTATION.md`,
/// "Camp root idle").
pub const MAP: u16 = 0x13;
pub const CAMERA: (i32, i32) = (0x258, 0xE8);
/// The pair's oracle frame and the oracle's VDP state at that frame.
pub const ORACLE_FRAME: &str = "oracle/frames/frame_7675.png";
pub const ORACLE_SHA256: &str = "9bf283d9f48b4c0d959eb297ca0b1a997b62f227385ec25cae921e078ceaeca0";
pub const VDP_STATE: &str = "oracle/states/camp_root_idle_vdp_7675.json";
pub const VDP_SHA256: &str = "d9bc8f071a6d9ade69b0252ca1fad8ce36edb9f9cf78d72d1d014e6817494450";
/// The field's band: the root menu window's last row is y 135, the meseta
/// window's first y 184.
pub const BAND: Rect = Rect::new(0, 136, 320, 48);
pub const SCREEN: Rect = Rect::new(0, 0, WIDTH as i32, HEIGHT as i32);

/// The session the native capture shows at `SHOT_TICK`: as in
/// `oracle_window.rs`, the shot at tick `t` shows the session after `t - 1`
/// frames, the camp opened before the `CAMP_TICK`th. No input reaches it.
pub fn session_at_shot(data: GameData, overlay: &PackOverlay) -> Session {
    let mut session = camp_fixture(data, StepFrames::default()).expect("the camp fixture builds");
    // Like the bridge, install the mounted battle data before stepping.
    // The camp snapshot needs it for the roster and numeric windows.
    let files = BattleFiles::load_overlay(overlay).expect("the mounted battle records");
    session
        .enable_battles(&files)
        .expect("install the battle records");
    for tick in 1..SHOT_TICK {
        if tick == CAMP_TICK {
            assert!(session.open_camp_menu(), "the camp opens");
        }
        session.frame(Pad::NEUTRAL);
    }
    session
}

pub fn region(rect: Rect) -> Region {
    let at = |value: i32| usize::try_from(value).expect("a region inside the frame");
    Region {
        x: at(rect.x),
        y: at(rect.y),
        width: at(rect.width),
        height: at(rect.height),
    }
}

pub fn rgb(layer: &Layer) -> Rgb {
    Rgb {
        width: WIDTH,
        height: HEIGHT,
        pixels: layer.rgb().to_vec(),
    }
}

/// `path`'s bytes when they are the pinned ones; `None` (a skip) when this
/// checkout has no such file. Any other read failure, or other bytes, fail.
pub fn pinned(path: &str, sha256: &str) -> Option<Vec<u8>> {
    let bytes = match std::fs::read(psiv_testkit::repo_root().join(path)) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            eprintln!("{path} not present; skipping");
            return None;
        }
        Err(error) => panic!("cannot read {path}: {error}"),
    };
    let digest = kit_oracle::sha256(&bytes);
    assert_eq!(digest, sha256, "{path} is not the pinned file");
    Some(bytes)
}

/// Pin all decoded RGB24 bytes as well as the original PNG file.
pub fn oracle_frame(bytes: &[u8]) -> Rgb {
    let pin = FrameReceipt::from_digest(
        7675,
        WIDTH,
        HEIGHT,
        "c0ddb501df6eea8b5c93aaba01e190c9640f87118b5a86f521bcea7cff01c097".into(),
    )
    .unwrap();
    let oracle = read_rgb(bytes).expect("the oracle frame decodes");
    oracle
        .verify_frame(7675, &pin)
        .expect("the full RGB frame matches");
    oracle
}

/// One sprite the oracle's VDP draws.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OracleSprite {
    /// Its place in the link order.
    pub link: usize,
    /// Its rectangle on screen.
    pub rect: Rect,
    /// The priority bit: drawn above the planes' priority tiles.
    pub priority: bool,
    /// Its palette select: the CRAM line its colours come from.
    pub line: u8,
}

/// The oracle's VDP at the frame: its registers, VRAM, and the first
/// (full-screen) scroll words of each plane, A then B.
#[derive(Clone)]
pub struct Vdp {
    pub registers: Vec<u8>,
    pub vram: Vec<u8>,
    pub hscroll: [u16; 2],
    pub vscroll: [u16; 2],
}

impl Vdp {
    pub fn parse(bytes: &[u8]) -> Vdp {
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
    /// 1: the camp's windows draw line 2), and no sprite over it but the
    /// field's own: those `field_sprites` names by link, each below the
    /// planes' priority tiles and on the CRAM line given with it; if not,
    /// why. A plane cell's priority bit is not asked: the field's priority
    /// tiles are the map's overlay.
    pub fn field_only(
        &self,
        band: Rect,
        camera: (i32, i32),
        field_sprites: &[(usize, u8)],
    ) -> Result<(), String> {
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
        for sprite in self.sprites()? {
            if let Some(&(_, line)) = field_sprites.iter().find(|(link, _)| *link == sprite.link) {
                require(
                    !sprite.priority && sprite.line == line,
                    &format!(
                        "sprite {} is not a field sprite on line {line}: {sprite:?}",
                        sprite.link
                    ),
                )?;
                continue;
            }
            let rect = sprite.rect;
            require(
                rect.x + rect.width <= band.x
                    || rect.x >= band.x + band.width
                    || rect.y + rect.height <= band.y
                    || rect.y >= band.y + band.height,
                &format!("sprite {} at {rect} reaches {band}", sprite.link),
            )?;
        }
        Ok(())
    }

    /// The sprites the VDP draws, in link order.
    pub fn sprites(&self) -> Result<Vec<OracleSprite>, String> {
        // H40: the sprite table's base drops bit 9.
        let table = usize::from(self.registers[5] & 0x7E) << 9;
        let mut sprites = Vec::new();
        let mut link = 0;
        for _ in 0..80 {
            let entry = table + link * 8;
            let size = self.vram[entry + 2];
            let attributes = self.word(entry + 4);
            sprites.push(OracleSprite {
                link,
                rect: Rect::new(
                    i32::from(self.word(entry + 6) & 0x1FF) - 128,
                    // Noninterlaced VDP sprite Y is nine bits (parse_satb_m5).
                    i32::from(self.word(entry) & 0x1FF) - 128,
                    (i32::from(size >> 2 & 3) + 1) * 8,
                    (i32::from(size & 3) + 1) * 8,
                ),
                priority: attributes & 0x8000 != 0,
                line: ((attributes >> 13) & 3) as u8,
            });
            link = usize::from(self.vram[entry + 3] & 0x7F);
            if link == 0 {
                return Ok(sprites);
            }
        }
        Err("the sprite links do not end".to_owned())
    }
}
