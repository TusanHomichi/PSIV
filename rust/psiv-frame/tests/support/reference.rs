//! Local oracle pins and conversions shared by the software layer tests.

#[path = "pin.rs"]
mod pin;
pub use pin::pinned;
use psiv_compare::{Region, Rgb};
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

pub fn verify(bytes: &[u8], frame: u64, digest: &str) -> Rgb {
    pin::verified(bytes, frame, digest).0
}
