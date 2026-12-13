//! Local oracle pins and conversions shared by the software layer tests.

use kit_oracle::FrameReceipt;
use psiv_compare::{Region, Rgb, read_rgb};
use psiv_frame::{HEIGHT, Layer, Rect, WIDTH};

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

/// Verify the raw RGB24 bytes as well as the encoded capture file.
pub fn verify(bytes: &[u8], frame: u64, digest: &str) -> Rgb {
    let pin = FrameReceipt::from_digest(frame, WIDTH, HEIGHT, digest.into()).unwrap();
    let oracle = read_rgb(bytes).expect("the oracle frame decodes");
    oracle
        .verify_frame(frame, &pin)
        .expect("the full RGB frame matches");
    oracle
}
