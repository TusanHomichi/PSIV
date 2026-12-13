//! The committed MIT sandbox pack as the software layers' contract tests
//! use it: its field, its town's picture, and a lit copy whose town record
//! carries a 64-word CRAM shadow, so hosted CI runs them (no ROM, no oracle
//! frame).

use std::path::Path;

use psiv_data::GameData;
use psiv_pack::png;
use psiv_runtime::{Pad, Session};
use serde_json::{Value, json};

pub const TOWN_JSON: &str = "maps/010_SandboxTown.json";
pub const TOWN_PNG: &str = "maps/010_SandboxTown.png";
pub const TOWN_INDICES: &str = "maps/010_SandboxTown_indices.png";

pub fn field(pack: &Path) -> Session {
    Session::start(GameData::load(pack).expect("the pack loads"))
        .field()
        .expect("the sandbox field boots")
}

/// The town's picture: its indices, row-major, and its own palette.
pub fn town_picture(pack: &Path) -> (usize, Vec<u8>, Vec<[u8; 3]>) {
    let bytes = std::fs::read(pack.join(TOWN_PNG)).expect("the town's picture");
    let image = png::decode(&bytes).expect("it decodes");
    assert_eq!(image.colour, 3, "it is indexed");
    let palette = image.plte.as_chunks::<3>().0.to_vec();
    (image.width, image.pixels, palette)
}

/// 64 distinct CRAM words for the copied town's shadow.
pub fn words() -> Vec<u16> {
    (0..64u16)
        .map(|slot| ((slot & 7) << 1) | (((slot >> 3) & 7) << 5))
        .collect()
}

/// The sandbox with the town's record given a 64-word CRAM shadow, and,
/// with `redirect`, an index image for its picture whose indices are not
/// the picture's own: index `i` becomes `31 - i`.
pub fn lit_sandbox(label: &str, redirect: bool) -> psiv_testkit::TempDir {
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
pub fn lit_field(pack: &Path) -> Session {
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
