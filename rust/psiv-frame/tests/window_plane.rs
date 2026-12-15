//! Zero-ROM sandbox tests for `psiv_frame::window_plane::WindowPlane` (#886).
//!
//! Covers all six `z = 1000` window families (Dialogue/Choice, Camp, Shop,
//! Destination page & arrival, WorldMap, and Hunter's Guild board lines 1/2/3),
//! YES/NO choice on lit CRAM vs strict `Renderer` refusal, translucent RGBA mod
//! art vs strict `overlays` refusal, missing portrait/glyph non-fatal
//! diagnostics, dirty-key stationary reuse, `WindowLineOverrides` isolation +
//! `UnbindLine`/`RebindLine` negative controls, and repeated/skipped draw
//! immutability.

#[expect(dead_code, reason = "shared sandbox test helpers")]
#[path = "support/sandbox.rs"]
mod sandbox;
#[path = "support/sprite_lines.rs"]
mod sprite_lines;

#[path = "support/destination.rs"]
mod destination;
#[path = "support/guild.rs"]
mod guild;
#[path = "support/png.rs"]
mod raw_png;
#[path = "support/shop.rs"]
mod shop;
#[path = "support/world_map.rs"]
mod world_map;
use guild::line_words;

mod window_plane {
    mod families;
    mod palette_and_strict;
}

use std::fs;
use std::path::Path;

use psiv_data::PackOverlay;
use psiv_frame::palette::CramState;
use psiv_frame::surface::Sheet;
use psiv_frame::window_plane::WindowPlane;
use psiv_frame::{Rect, WIDTH};
use psiv_runtime::Session;
use serde_json::{Value, json};

pub(crate) fn install_window_pal(
    pack: &Path,
    baked_words: [u16; 16],
    live_cram: Option<[u16; 64]>,
) {
    guild::install_palette(pack, baked_words);
    if let Some(words) = live_cram {
        sprite_lines::set_sprite_cram_lines(pack);
        let map_path = pack.join(sandbox::TOWN_JSON);
        let mut map: Value = serde_json::from_slice(&fs::read(&map_path).unwrap()).unwrap();
        map["map_update_palette"] = json!(words.to_vec());
        fs::write(&map_path, serde_json::to_vec_pretty(&map).unwrap()).unwrap();
    }
}

pub(crate) fn cram_from_session(session: &Session) -> CramState {
    let mut cram = CramState::default();
    let view = session.runtime().cram();
    cram.update(view.live, &view.words, view.revision);
    cram
}

pub(crate) fn decode_from(pack: &PackOverlay) -> impl FnMut(&str) -> Option<Sheet> + '_ {
    move |path| Sheet::read_rgba(pack, path).ok()
}

pub(crate) fn configured_plane(session: &Session, pack: &PackOverlay) -> WindowPlane {
    let mut plane = WindowPlane::default();
    let diag = plane.configure(session.runtime().dialogue_pack(), pack, decode_from(pack));
    assert!(
        diag.errors.is_empty(),
        "configure errors: {:?}",
        diag.errors
    );
    plane
}

pub(crate) fn count_opaque_in(rgba: &[u8], rect: Rect) -> usize {
    let pixels = rgba.as_chunks::<4>().0;
    let mut count = 0;
    for y in rect.y..(rect.y + rect.height) {
        for x in rect.x..(rect.x + rect.width) {
            if pixels[y as usize * WIDTH + x as usize][3] == 255 {
                count += 1;
            }
        }
    }
    count
}

pub(crate) fn diff_count(a: &[u8], b: &[u8]) -> usize {
    a.as_chunks::<4>()
        .0
        .iter()
        .zip(b.as_chunks::<4>().0)
        .filter(|(p, q)| p != q)
        .count()
}

pub(crate) fn diff_in(a: &[u8], b: &[u8], rect: Rect) -> usize {
    let pa = a.as_chunks::<4>().0;
    let pb = b.as_chunks::<4>().0;
    let mut count = 0;
    for y in rect.y..(rect.y + rect.height) {
        for x in rect.x..(rect.x + rect.width) {
            let idx = y as usize * WIDTH + x as usize;
            if pa[idx] != pb[idx] {
                count += 1;
            }
        }
    }
    count
}
