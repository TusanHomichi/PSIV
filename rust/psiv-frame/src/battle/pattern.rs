//! The shared 8×8 tile addressing and flips for command art, mounted
//! windows, damage digits and vehicle panels. Each source supplies its own
//! CRAM line. Priority is a property of the draw order.

use super::window_lines::{FLIP_H, FLIP_V};

/// One pre-flipped pattern, suitable for an engine's texture cache key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Pattern {
    pub tile: u16,
    pub flip_h: bool,
    pub flip_v: bool,
}

impl Pattern {
    /// The low eleven bits are the VRAM pattern number. Bits 11 and 12
    /// reflect its columns and rows, including in the mounted panel map.
    #[must_use]
    pub const fn decode(word: u16) -> Self {
        Self {
            tile: word & 0x07ff,
            flip_h: word & FLIP_H != 0,
            flip_v: word & FLIP_V != 0,
        }
    }
}

/// Convert the VDP indices to row-major RGBA. Zero is transparent. A
/// missing colour or an index outside the four-bit range rejects the tile.
pub fn tile_rgba(
    rows: &[[u8; 8]; 8],
    color: impl Fn(usize) -> Option<[u8; 3]>,
    flip_h: bool,
    flip_v: bool,
) -> Option<[u8; 256]> {
    let mut pixels = [0; 256];
    for y in 0..8 {
        let row = rows[if flip_v { 7 - y } else { y }];
        for x in 0..8 {
            let index = row[if flip_h { 7 - x } else { x }];
            if index == 0 {
                continue;
            }
            if index > 15 {
                return None;
            }
            let at = (8 * y + x) * 4;
            pixels[at..at + 3].copy_from_slice(&color(usize::from(index))?);
            pixels[at + 3] = 255;
        }
    }
    Some(pixels)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_axis_bits_reflect_transparent_and_colored_pixels() {
        let mut rows = [[0; 8]; 8];
        rows[1][3] = 15;
        for (word, x, y) in [
            (0xe003, 3, 1),
            (0xe803, 4, 1),
            (0xf003, 3, 6),
            (0xf803, 4, 6),
        ] {
            let pattern = Pattern::decode(word);
            assert_eq!(pattern.tile, 3);
            let pixels = tile_rgba(
                &rows,
                |slot| (slot == 15).then_some([17, 71, 41]),
                pattern.flip_h,
                pattern.flip_v,
            )
            .unwrap();
            let at = (y * 8 + x) * 4;
            assert_eq!(&pixels[at..at + 4], &[17, 71, 41, 255]);
            assert_eq!(pixels.iter().filter(|&&b| b != 0).count(), 4);
        }
        assert!(tile_rgba(&rows, |_| None, false, false).is_none());
        rows[0][0] = 16;
        assert!(tile_rgba(&rows, |_| Some([0; 3]), false, false).is_none());
    }
}
