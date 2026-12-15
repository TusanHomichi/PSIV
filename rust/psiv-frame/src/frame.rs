//! The retail frame as software draws it: 320x224 RGB pixels, and which of
//! them a supported layer drew.
//!
//! A pixel no supported layer drew is *uncovered*: the frame does not know
//! what the cartridge shows there (a field plane, a sprite, a panel this slice
//! does not draw yet). A comparison asks [`Frame::covered`] for its region
//! first, so a check can never pass on pixels the renderer did not produce.
//!
//! A [`Layer`] is one plane group drawn alone (the field map's pictures,
//! [`crate::map`]). Its coverage says only which pixels the layer itself
//! drew: a sprite or a window the renderer does not draw may sit above any
//! of them, so a layer is not a frame, and the types keep the two apart. A
//! layer compared against an oracle frame stands for it only where the
//! oracle's own state shows nothing above the layer.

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

/// A region a comparison asked for that the frame or layer cannot answer
/// for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Coverage {
    /// The region leaves the frame.
    Outside(Rect),
    /// The first pixel of the region, in reading order, that nothing drew:
    /// in a [`Frame`], no supported layer; in a [`Layer`], the layer itself.
    Uncovered { x: usize, y: usize },
}

impl fmt::Display for Coverage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Coverage::Outside(rect) => {
                write!(f, "region {rect} is not inside the {WIDTH}x{HEIGHT} frame")
            }
            Coverage::Uncovered { x, y } => {
                write!(
                    f,
                    "nothing the software renderer drew covers pixel ({x}, {y})"
                )
            }
        }
    }
}

impl std::error::Error for Coverage {}

/// 320x224 RGB pixels and which of them were drawn: the storage a [`Frame`]
/// and a [`Layer`] share. What "drawn" means is theirs to say.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Canvas {
    /// `WIDTH * HEIGHT` RGB triples, row-major.
    rgb: Vec<u8>,
    drawn: Vec<bool>,
}

impl Canvas {
    fn new() -> Canvas {
        Canvas {
            rgb: vec![0; WIDTH * HEIGHT * 3],
            drawn: vec![false; WIDTH * HEIGHT],
        }
    }

    fn pixel(&self, x: usize, y: usize) -> Option<[u8; 3]> {
        (x < WIDTH && y < HEIGHT).then(|| {
            let at = (y * WIDTH + x) * 3;
            [self.rgb[at], self.rgb[at + 1], self.rgb[at + 2]]
        })
    }

    fn put(&mut self, x: i32, y: i32, colour: [u8; 3]) {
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

    /// Forgets the pixel at (`x`, `y`): black and not drawn. Clipped like
    /// [`Canvas::put`].
    fn uncover(&mut self, x: i32, y: i32) {
        let (Ok(x), Ok(y)) = (usize::try_from(x), usize::try_from(y)) else {
            return;
        };
        if x >= WIDTH || y >= HEIGHT {
            return;
        }
        let index = y * WIDTH + x;
        self.rgb[index * 3..index * 3 + 3].fill(0);
        self.drawn[index] = false;
    }

    fn covered(&self, region: Rect) -> Result<(), Coverage> {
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

/// One software frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame(Canvas);

impl Default for Frame {
    fn default() -> Self {
        Frame::new()
    }
}

impl Frame {
    /// Start composition from a layer once every higher plane has been
    /// accounted for. Only opaque pixels carry coverage; a translucent cover
    /// preserves gaps.
    pub(crate) fn from_layer(layer: Layer) -> Self {
        Self(layer.0)
    }

    pub(crate) fn fill(&mut self, colour: [u8; 3]) {
        self.0.drawn.fill(true);
        for pixel in self.0.rgb.as_chunks_mut::<3>().0 {
            *pixel = colour;
        }
    }

    /// Remapping the rendered channels preserves all coverage gaps.
    pub(crate) fn darken(&mut self, channels: &[u8; 256]) {
        for byte in &mut self.0.rgb {
            *byte = channels[usize::from(*byte)];
        }
    }

    /// A frame nothing has drawn: black and uncovered.
    #[must_use]
    pub fn new() -> Frame {
        Frame(Canvas::new())
    }

    /// The pixels, `WIDTH * HEIGHT` RGB triples, row-major.
    #[must_use]
    pub fn rgb(&self) -> &[u8] {
        &self.0.rgb
    }

    /// The pixel at (`x`, `y`), or `None` outside the frame.
    #[must_use]
    pub fn pixel(&self, x: usize, y: usize) -> Option<[u8; 3]> {
        self.0.pixel(x, y)
    }

    /// Draws `colour` at (`x`, `y`); a pixel outside the frame is clipped, as
    /// the VDP clips it.
    pub fn put(&mut self, x: i32, y: i32, colour: [u8; 3]) {
        self.0.put(x, y, colour);
    }

    /// Marks (`x`, `y`) as uncovered (black, not drawn), clipped to the frame.
    pub(crate) fn uncover(&mut self, x: i32, y: i32) {
        self.0.uncover(x, y);
    }

    /// Straight-alpha composites `src` onto (`x`, `y`): transparent leaves the
    /// pixel untouched, opaque writes and covers, and partial alpha blends over
    /// a covered pixel while leaving an uncovered pixel uncovered.
    pub(crate) fn blend_over(&mut self, x: i32, y: i32, src: [u8; 4]) {
        let alpha = src[3];
        if alpha == 0 {
            return;
        }
        if alpha == 255 {
            self.0.put(x, y, [src[0], src[1], src[2]]);
            return;
        }
        let (Ok(ux), Ok(uy)) = (usize::try_from(x), usize::try_from(y)) else {
            return;
        };
        if ux >= WIDTH || uy >= HEIGHT {
            return;
        }
        let index = uy * WIDTH + ux;
        if !self.0.drawn[index] {
            return;
        }
        let at = index * 3;
        let a = u16::from(alpha);
        let inv = 255 - a;
        for c in 0..3 {
            let dst = u16::from(self.0.rgb[at + c]);
            self.0.rgb[at + c] = ((u16::from(src[c]) * a + dst * inv + 127) / 255) as u8;
        }
    }

    /// Straight-alpha composites a solid rectangle `color` across `rect`,
    /// preserving uncovered pixels when `color[3] < 255`.
    pub(crate) fn blend_rect(&mut self, rect: Rect, color: [u8; 4]) {
        if color[3] == 0 {
            return;
        }
        let x0 = rect.x.max(0);
        let y0 = rect.y.max(0);
        let x1 = rect.x.saturating_add(rect.width).min(WIDTH as i32);
        let y1 = rect.y.saturating_add(rect.height).min(HEIGHT as i32);
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        if color[3] == 255 && x0 == 0 && y0 == 0 && x1 == WIDTH as i32 && y1 == HEIGHT as i32 {
            self.fill([color[0], color[1], color[2]]);
            return;
        }
        for y in y0..y1 {
            for x in x0..x1 {
                self.blend_over(x, y, color);
            }
        }
    }

    /// `Ok` when a supported layer drew every pixel of `region`.
    ///
    /// # Errors
    ///
    /// The region leaves the frame, or names the first pixel no supported
    /// layer drew.
    pub fn covered(&self, region: Rect) -> Result<(), Coverage> {
        self.0.covered(region)
    }
}

/// One layer drawn alone, under whatever the renderer does not draw above it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layer(Canvas);

impl Default for Layer {
    fn default() -> Self {
        Layer::new()
    }
}

impl Layer {
    /// A layer that has drawn nothing.
    #[must_use]
    pub fn new() -> Layer {
        Layer(Canvas::new())
    }

    /// The pixels, `WIDTH * HEIGHT` RGB triples, row-major; black where the
    /// layer drew nothing.
    #[must_use]
    pub fn rgb(&self) -> &[u8] {
        &self.0.rgb
    }

    /// The pixel at (`x`, `y`), or `None` outside the frame.
    #[must_use]
    pub fn pixel(&self, x: usize, y: usize) -> Option<[u8; 3]> {
        self.0.pixel(x, y)
    }

    /// Draws `colour` at (`x`, `y`), clipped to the frame.
    pub fn put(&mut self, x: i32, y: i32, colour: [u8; 3]) {
        self.0.put(x, y, colour);
    }

    /// Takes back the pixel at (`x`, `y`): something the layer does not
    /// know may show there ([`crate::field`]'s withheld sprites).
    pub(crate) fn uncover(&mut self, x: i32, y: i32) {
        self.0.uncover(x, y);
    }

    /// `Ok` when the layer drew every pixel of `region`. That is the layer's
    /// coverage, not the frame's: it says nothing of what sits above.
    ///
    /// # Errors
    ///
    /// The region leaves the frame, or names the first pixel the layer did
    /// not draw.
    pub fn covered(&self, region: Rect) -> Result<(), Coverage> {
        self.0.covered(region)
    }
}

/// Shared pixel and conservative-coverage destination for 320x224 [`Layer`]
/// draws and variable-viewport field canvases so map, belt, sprite and
/// priority-overlay passes never duplicate rasterization logic.
pub(crate) trait FieldTarget {
    fn width(&self) -> usize;
    fn height(&self) -> usize;
    fn put_rgb(&mut self, x: i32, y: i32, colour: [u8; 3]);
    fn put_rgb_uncovered(&mut self, _x: i32, _y: i32, _colour: [u8; 3]) {}
    fn put_rgba(&mut self, x: i32, y: i32, pixel: [u8; 4]);
    fn uncover(&mut self, x: i32, y: i32);
    fn mark_uncovered(&mut self, x: i32, y: i32) {
        self.uncover(x, y);
    }
}

impl FieldTarget for Layer {
    fn width(&self) -> usize {
        WIDTH
    }

    fn height(&self) -> usize {
        HEIGHT
    }

    fn put_rgb(&mut self, x: i32, y: i32, colour: [u8; 3]) {
        self.put(x, y, colour);
    }

    fn put_rgba(&mut self, x: i32, y: i32, [r, g, b, a]: [u8; 4]) {
        match a {
            0 => {}
            255 => self.put(x, y, [r, g, b]),
            _ => self.uncover(x, y),
        }
    }

    fn uncover(&mut self, x: i32, y: i32) {
        Layer::uncover(self, x, y);
    }
}
