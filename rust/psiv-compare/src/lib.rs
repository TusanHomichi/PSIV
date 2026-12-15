//! The presentation comparison: a Godot capture against a 320x224 oracle
//! frame, as the RGB root-mean-square error over the frame or one region.
//!
//! Godot's debug screenshots are normally 1280x800. The field camera renders
//! the retail 320x224 surface at 3x, centred in that viewport, so
//! [`normalize_godot`] crops that surface and samples one pixel from each
//! 3x3 block. An already-normalized 320x224 capture passes through.
//! `tools/certify.py` runs the `presentation-rmse` binary on each pair, and a
//! pair whose recipe names a region is compared over that rectangle only.

use std::fmt;

use kit_oracle::{FrameReceipt, Rgb24};
pub use kit_oracle::{Mismatch, Region};
use psiv_pack::png::{self, Image};

/// The retail frame.
pub const WIDTH: usize = 320;
pub const HEIGHT: usize = 224;
/// Godot's 3x surface.
const SCALE: usize = 3;

/// A capture or frame the comparison can't read, or a region outside the frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompareError(pub String);

impl fmt::Display for CompareError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for CompareError {}

impl From<png::PngError> for CompareError {
    fn from(error: png::PngError) -> Self {
        CompareError(error.0)
    }
}

impl From<kit_oracle::Error> for CompareError {
    fn from(error: kit_oracle::Error) -> Self {
        Self(error.to_string())
    }
}

/// An RGB image, three bytes a pixel, row-major.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rgb {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<u8>,
}

impl Rgb {
    fn view(&self) -> Result<Rgb24<'_>, CompareError> {
        Ok(Rgb24::new(self.width, self.height, &self.pixels)?)
    }

    fn retail(&self) -> Result<Rgb24<'_>, CompareError> {
        if (self.width, self.height) != (WIDTH, HEIGHT) {
            return Err(CompareError(format!(
                "expected a {WIDTH}x{HEIGHT} frame, got {}x{}",
                self.width, self.height
            )));
        }
        self.view()
    }

    /// Check the full decoded oracle image before selecting a comparison region.
    /// The caller checks the encoded PNG's artifact hash separately.
    pub fn verify_frame(&self, frame: u64, pin: &FrameReceipt) -> Result<(), CompareError> {
        Ok(pin.verify(frame, self.retail()?)?)
    }
}

/// Parse `x,y,width,height` as a nonempty region of the retail screen.
pub fn parse_region(text: &str) -> Result<Region, CompareError> {
    let bad = || CompareError(format!("region {text:?} is not x,y,width,height"));
    let mut parts = text.split(',');
    let mut number = || {
        parts
            .next()
            .ok_or_else(bad)?
            .trim()
            .parse::<usize>()
            .map_err(|_| bad())
    };
    let region = Region {
        x: number()?,
        y: number()?,
        width: number()?,
        height: number()?,
    };
    if parts.next().is_some() {
        return Err(bad());
    }
    region.check(WIDTH, HEIGHT)?;
    Ok(region)
}

/// `width * height` pixels of `channels` bytes each, or an error naming the
/// mismatch: no index past the buffer is ever read.
fn check_pixels(
    width: usize,
    height: usize,
    channels: usize,
    bytes: usize,
) -> Result<(), CompareError> {
    let expected = width
        .checked_mul(height)
        .and_then(|pixels| pixels.checked_mul(channels));
    if expected == Some(bytes) {
        Ok(())
    } else {
        Err(CompareError(format!(
            "a {width}x{height} image of {channels}-byte pixels has {bytes} pixel bytes"
        )))
    }
}

/// One decoded PNG read a pixel at a time, as [`rgb`] converts it: its colour
/// type, palette and buffer are checked once, up front.
struct Pixels<'i, 'a> {
    image: &'i Image<'a>,
}

impl<'i, 'a> Pixels<'i, 'a> {
    fn new(image: &'i Image<'a>) -> Result<Self, CompareError> {
        let channels = match image.colour {
            2 => 3,
            6 => 4,
            3 => {
                if image.plte.is_empty() {
                    return Err(CompareError("indexed PNG has no palette".into()));
                }
                let entries = image.plte.len() / 3;
                if let Some(index) = image.pixels.iter().find(|&&i| usize::from(i) >= entries) {
                    return Err(CompareError(format!(
                        "pixel index {index} has no palette entry"
                    )));
                }
                1
            }
            colour => {
                return Err(CompareError(format!(
                    "unsupported PNG colour type {colour}"
                )));
            }
        };
        check_pixels(image.width, image.height, channels, image.pixels.len())?;
        Ok(Pixels { image })
    }

    /// Pixel `index` (row-major) as RGB, premultiplied by its alpha onto black.
    fn at(&self, index: usize) -> [u8; 3] {
        let premultiply =
            |channel: u8, alpha: u8| (u16::from(channel) * u16::from(alpha) / 255) as u8;
        let image = self.image;
        match image.colour {
            2 => {
                let start = index * 3;
                [0, 1, 2].map(|c| image.pixels[start + c])
            }
            6 => {
                let start = index * 4;
                let alpha = image.pixels[start + 3];
                [0, 1, 2].map(|c| premultiply(image.pixels[start + c], alpha))
            }
            _ => {
                let entry = usize::from(image.pixels[index]);
                let alpha = image.trns.get(entry).copied().unwrap_or(255);
                [0, 1, 2].map(|c| premultiply(image.plte[entry * 3 + c], alpha))
            }
        }
    }
}

/// A decoded PNG as RGB: RGBA and indexed pixels are premultiplied by their
/// alpha onto black, so a transparent pixel is black.
pub fn rgb(image: &Image<'_>) -> Result<Rgb, CompareError> {
    let reader = Pixels::new(image)?;
    let count = image.width * image.height;
    let mut pixels = Vec::with_capacity(count * 3);
    for index in 0..count {
        pixels.extend(reader.at(index));
    }
    Ok(Rgb {
        width: image.width,
        height: image.height,
        pixels,
    })
}

/// Read a PNG file's bytes as RGB.
pub fn read_rgb(data: &[u8]) -> Result<Rgb, CompareError> {
    rgb(&png::decode(data)?)
}

/// The capture's retail surface: a 320x224 capture as it is, or one pixel
/// from each 3x3 block of the 960x672 surface centred in a larger one.
pub fn normalize_godot(capture: &Rgb) -> Result<Rgb, CompareError> {
    check_pixels(capture.width, capture.height, 3, capture.pixels.len())?;
    normalized(capture.width, capture.height, |index| {
        let start = index * 3;
        [0, 1, 2].map(|c| capture.pixels[start + c])
    })
}

/// [`normalize_godot`] of [`rgb`] straight from the decoded PNG: only the
/// pixels the surface samples are converted.
pub fn normalize_image(image: &Image<'_>) -> Result<Rgb, CompareError> {
    let reader = Pixels::new(image)?;
    normalized(image.width, image.height, |index| reader.at(index))
}

/// The retail surface of a `width`x`height` capture whose pixel `index`
/// (row-major) is `pixel(index)`.
fn normalized(
    width: usize,
    height: usize,
    pixel: impl Fn(usize) -> [u8; 3],
) -> Result<Rgb, CompareError> {
    let mut pixels = Vec::with_capacity(WIDTH * HEIGHT * 3);
    if (width, height) == (WIDTH, HEIGHT) {
        for index in 0..WIDTH * HEIGHT {
            pixels.extend(pixel(index));
        }
    } else {
        let (surface_width, surface_height) = (WIDTH * SCALE, HEIGHT * SCALE);
        if width < surface_width || height < surface_height {
            return Err(CompareError(format!(
                "Godot capture is {width}x{height}, expected {WIDTH}x{HEIGHT} or at least \
                 {surface_width}x{surface_height}"
            )));
        }
        let left = (width - surface_width) / 2;
        let top = (height - surface_height) / 2;
        for y in 0..HEIGHT {
            for x in 0..WIDTH {
                pixels.extend(pixel((top + y * SCALE) * width + left + x * SCALE));
            }
        }
    }
    Ok(Rgb {
        width: WIDTH,
        height: HEIGHT,
        pixels,
    })
}

/// The `region` rectangle of a 320x224 frame.
pub fn crop(frame: &Rgb, region: Region) -> Result<Rgb, CompareError> {
    let rows = frame.retail()?.rows(region)?;
    let mut pixels = Vec::with_capacity(region.width * region.height * 3);
    for row in rows {
        pixels.extend_from_slice(row);
    }
    Ok(Rgb {
        width: region.width,
        height: region.height,
        pixels,
    })
}

/// The RGB root-mean-square error over every channel of two complete images.
pub fn rmse(left: &Rgb, right: &Rgb) -> Result<f64, CompareError> {
    let left = left.view()?;
    Ok(left.rmse(right.view()?, left.bounds())?)
}

/// The error on the given rectangle of two 320x224 frames, without copying.
pub fn region_rmse(left: &Rgb, right: &Rgb, region: Region) -> Result<f64, CompareError> {
    Ok(left.retail()?.rmse(right.retail()?, region)?)
}

/// First differing pixel in the region, in absolute screen coordinates.
pub fn first_mismatch(
    left: &Rgb,
    right: &Rgb,
    region: Region,
) -> Result<Option<Mismatch>, CompareError> {
    Ok(left.retail()?.first_mismatch(right.retail()?, region)?)
}

/// A measured error and the dimensions needed for a presentation report.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Comparison {
    godot_width: usize,
    godot_height: usize,
    region: Option<Region>,
    /// RGB root-mean-square error in the selected region.
    pub rmse: f64,
}

impl Comparison {
    /// Six-decimal value used by both the receipt and the command-line report.
    #[must_use]
    pub fn metric(&self) -> String {
        format!("{:.6}", self.rmse)
    }
}

impl fmt::Display for Comparison {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "godot={}x{} normalized={WIDTH}x{HEIGHT} oracle={WIDTH}x{HEIGHT}",
            self.godot_width, self.godot_height
        )?;
        if let Some(region) = self.region {
            write!(f, " region={region}")?;
        }
        write!(f, " rmse={}", self.metric())
    }
}

/// Compare a Godot capture with a retail-sized reference over a region or the whole frame.
pub fn compare(
    godot_png: &[u8],
    oracle_png: &[u8],
    region: Option<Region>,
) -> Result<Comparison, CompareError> {
    let godot = png::decode(godot_png)?;
    let pixels = Pixels::new(&godot)?;
    let oracle = read_rgb(oracle_png)?;
    if (oracle.width, oracle.height) != (WIDTH, HEIGHT) {
        return Err(CompareError(format!(
            "oracle frame is {}x{}, expected {WIDTH}x{HEIGHT}",
            oracle.width, oracle.height
        )));
    }
    let normalized = normalized(godot.width, godot.height, |index| pixels.at(index))?;
    let rmse = match region {
        Some(region) => region_rmse(&normalized, &oracle, region)?,
        None => rmse(&normalized, &oracle)?,
    };
    Ok(Comparison {
        godot_width: godot.width,
        godot_height: godot.height,
        region,
        rmse,
    })
}

#[cfg(test)]
mod tests;

/// Cartridge capture and timing checks for Tyler's grave.
pub mod tyler_grave;

/// Raw CRAM and instruction-boundary checks for tape 35 flight fades.
pub mod flight_fades;

/// Cartridge scene-load work analysis, routine boundary identity, and compiled scene queries.
pub mod scene_loads;
