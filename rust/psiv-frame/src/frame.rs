//! The retail frame as software draws it: 320x224 RGB pixels, and which of
//! them a supported layer drew.
//!
//! A pixel no supported layer drew is *uncovered*: the frame does not know
//! what the cartridge shows there (a field plane, a sprite, a panel this slice
//! does not draw yet). A comparison asks [`Frame::covered`] for its region
//! first, so a check can never pass on pixels the renderer did not produce.

use std::fmt;

/// The retail frame's width.
pub const WIDTH: usize = 320;
/// The retail frame's height.
pub const HEIGHT: usize = 224;

/// A rectangle in pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Rect {
    #[must_use]
    pub const fn new(x: i32, y: i32, width: i32, height: i32) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }
}

impl fmt::Display for Rect {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{},{},{},{}", self.x, self.y, self.width, self.height)
    }
}

/// A region a comparison asked for that the frame cannot answer for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Coverage {
    /// The region leaves the frame.
    Outside(Rect),
    /// The first pixel of the region, in reading order, that no supported
    /// layer drew.
    Uncovered { x: usize, y: usize },
}

impl fmt::Display for Coverage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Coverage::Outside(rect) => {
                write!(f, "region {rect} is not inside the {WIDTH}x{HEIGHT} frame")
            }
            Coverage::Uncovered { x, y } => write!(
                f,
                "pixel ({x}, {y}) shows a layer the software frame does not draw"
            ),
        }
    }
}

impl std::error::Error for Coverage {}

/// One software frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    /// `WIDTH * HEIGHT` RGB triples, row-major.
    rgb: Vec<u8>,
    /// Whether a supported layer drew each pixel.
    drawn: Vec<bool>,
}

impl Default for Frame {
    fn default() -> Self {
        Frame::new()
    }
}

impl Frame {
    /// A frame nothing has drawn: black and uncovered.
    #[must_use]
    pub fn new() -> Frame {
        Frame {
            rgb: vec![0; WIDTH * HEIGHT * 3],
            drawn: vec![false; WIDTH * HEIGHT],
        }
    }

    /// The pixels, `WIDTH * HEIGHT` RGB triples, row-major.
    #[must_use]
    pub fn rgb(&self) -> &[u8] {
        &self.rgb
    }

    /// The pixel at (`x`, `y`), or `None` outside the frame.
    #[must_use]
    pub fn pixel(&self, x: usize, y: usize) -> Option<[u8; 3]> {
        (x < WIDTH && y < HEIGHT).then(|| {
            let at = (y * WIDTH + x) * 3;
            [self.rgb[at], self.rgb[at + 1], self.rgb[at + 2]]
        })
    }

    /// Draws `colour` at (`x`, `y`); a pixel outside the frame is clipped, as
    /// the VDP clips it.
    pub fn put(&mut self, x: i32, y: i32, colour: [u8; 3]) {
        let (Ok(x), Ok(y)) = (usize::try_from(x), usize::try_from(y)) else {
            return;
        };
        if x >= WIDTH || y >= HEIGHT {
            return;
        }
        let index = y * WIDTH + x;
        self.rgb[index * 3..index * 3 + 3].copy_from_slice(&colour);
        self.drawn[index] = true;
    }

    /// `Ok` when a supported layer drew every pixel of `region`.
    ///
    /// # Errors
    ///
    /// The region leaves the frame, or names the first pixel no supported
    /// layer drew.
    pub fn covered(&self, region: Rect) -> Result<(), Coverage> {
        let inside = |start: i32, length: i32, limit: usize| {
            usize::try_from(start).is_ok_and(|start| {
                usize::try_from(length).is_ok_and(|length| length > 0 && start + length <= limit)
            })
        };
        if !inside(region.x, region.width, WIDTH) || !inside(region.y, region.height, HEIGHT) {
            return Err(Coverage::Outside(region));
        }
        let (x0, y0) = (region.x as usize, region.y as usize);
        for y in y0..y0 + region.height as usize {
            for x in x0..x0 + region.width as usize {
                if !self.drawn[y * WIDTH + x] {
                    return Err(Coverage::Uncovered { x, y });
                }
            }
        }
        Ok(())
    }
}
