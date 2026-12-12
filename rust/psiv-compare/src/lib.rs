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

/// An RGB image, three bytes a pixel, row-major.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rgb {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<u8>,
}

/// A rectangle of the 320x224 frame, in pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Region {
    pub x: usize,
    pub y: usize,
    pub width: usize,
    pub height: usize,
}

impl Region {
    /// `x,y,width,height`, refused unless it is a non-empty rectangle inside
    /// the frame.
    pub fn parse(text: &str) -> Result<Region, CompareError> {
        let parts = text
            .split(',')
            .map(|part| part.trim().parse::<usize>())
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| CompareError(format!("region {text:?} is not x,y,width,height")))?;
        let [x, y, width, height] = parts[..] else {
            return Err(CompareError(format!(
                "region {text:?} is not x,y,width,height"
            )));
        };
        let region = Region {
            x,
            y,
            width,
            height,
        };
        region.check()?;
        Ok(region)
    }

    /// Refused unless a non-empty rectangle inside the frame; edges that
    /// overflow are outside it.
    fn check(self) -> Result<(), CompareError> {
        let fits = |start: usize, length: usize, limit: usize| {
            length > 0 && start.checked_add(length).is_some_and(|end| end <= limit)
        };
        if fits(self.x, self.width, WIDTH) && fits(self.y, self.height, HEIGHT) {
            Ok(())
        } else {
            Err(CompareError(format!(
                "region {self} is not inside the {WIDTH}x{HEIGHT} frame"
            )))
        }
    }
}

impl fmt::Display for Region {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{},{},{},{}", self.x, self.y, self.width, self.height)
    }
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

/// The byte rows of `frame` that `region` covers, each `region.width * 3`
/// bytes, after checking the frame is a whole 320x224 RGB image and the
/// region lies inside it.
fn region_rows(frame: &Rgb, region: Region) -> Result<impl Iterator<Item = &[u8]>, CompareError> {
    if (frame.width, frame.height) != (WIDTH, HEIGHT) {
        return Err(CompareError(format!(
            "a region is cut from a {WIDTH}x{HEIGHT} frame, not {}x{}",
            frame.width, frame.height
        )));
    }
    check_pixels(frame.width, frame.height, 3, frame.pixels.len())?;
    region.check()?;
    Ok((region.y..region.y + region.height).map(move |row| {
        let start = (row * WIDTH + region.x) * 3;
        &frame.pixels[start..start + region.width * 3]
    }))
}

/// The `region` rectangle of a 320x224 frame.
pub fn crop(frame: &Rgb, region: Region) -> Result<Rgb, CompareError> {
    let mut pixels = Vec::with_capacity(region.width * region.height * 3);
    for row in region_rows(frame, region)? {
        pixels.extend_from_slice(row);
    }
    Ok(Rgb {
        width: region.width,
        height: region.height,
        pixels,
    })
}

/// The RGB root-mean-square error over every channel of two equal images.
pub fn rmse(left: &Rgb, right: &Rgb) -> Result<f64, CompareError> {
    if (left.width, left.height) != (right.width, right.height)
        || left.pixels.len() != right.pixels.len()
        || left.pixels.is_empty()
    {
        return Err(CompareError("images do not have equal RGB sizes".into()));
    }
    Ok(root_mean(
        squared(&left.pixels, &right.pixels),
        left.pixels.len(),
    ))
}

/// The sum of squared differences of two equal-length byte runs.
fn squared(left: &[u8], right: &[u8]) -> u64 {
    left.iter()
        .zip(right)
        .map(|(&a, &b)| {
            let difference = u64::from(a.abs_diff(b));
            difference * difference
        })
        .sum()
}

fn root_mean(squared: u64, count: usize) -> f64 {
    (squared as f64 / count as f64).sqrt()
}

/// [`rmse`] of the two 320x224 frames' `region` crops, without copying them
/// out.
///
/// # Errors
///
/// Either frame is not a whole 320x224 RGB image, or the region leaves it.
pub fn region_rmse(left: &Rgb, right: &Rgb, region: Region) -> Result<f64, CompareError> {
    let total = region_rows(left, region)?
        .zip(region_rows(right, region)?)
        .map(|(a, b)| squared(a, b))
        .sum();
    Ok(root_mean(total, region.width * region.height * 3))
}

/// The first pixel of a region, in reading order, where two frames differ.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mismatch {
    pub x: usize,
    pub y: usize,
    pub left: [u8; 3],
    pub right: [u8; 3],
}

impl fmt::Display for Mismatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [lr, lg, lb] = self.left;
        let [rr, rg, rb] = self.right;
        write!(
            f,
            "first mismatch at ({}, {}): #{lr:02x}{lg:02x}{lb:02x} against #{rr:02x}{rg:02x}{rb:02x}",
            self.x, self.y
        )
    }
}

/// Where two 320x224 frames first differ inside `region`, reading row by row,
/// or `None` when every pixel there is equal.
///
/// # Errors
///
/// Either frame is not a whole 320x224 RGB image, or the region leaves it.
pub fn first_mismatch(
    left: &Rgb,
    right: &Rgb,
    region: Region,
) -> Result<Option<Mismatch>, CompareError> {
    for (row, (a, b)) in region_rows(left, region)?
        .zip(region_rows(right, region)?)
        .enumerate()
    {
        let pixels = a.as_chunks::<3>().0.iter().zip(b.as_chunks::<3>().0);
        if let Some((column, (&left, &right))) = pixels.enumerate().find(|(_, (a, b))| a != b) {
            return Ok(Some(Mismatch {
                x: region.x + column,
                y: region.y + row,
                left,
                right,
            }));
        }
    }
    Ok(None)
}

/// One comparison's report line, as `tools/certify.py` reads it:
/// `godot=WxH normalized=320x224 oracle=320x224[ region=x,y,w,h] rmse=R`.
pub fn compare(
    godot_png: &[u8],
    oracle_png: &[u8],
    region: Option<Region>,
) -> Result<String, CompareError> {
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
    let (scope, error) = match region {
        Some(region) => (
            format!(" region={region}"),
            region_rmse(&normalized, &oracle, region)?,
        ),
        None => (String::new(), rmse(&normalized, &oracle)?),
    };
    Ok(format!(
        "godot={}x{} normalized={WIDTH}x{HEIGHT} oracle={}x{}{scope} rmse={error:.6}",
        godot.width, godot.height, oracle.width, oracle.height,
    ))
}

#[cfg(test)]
mod tests;

/// Cartridge capture and timing checks for Tyler's grave.
pub mod tyler_grave;

/// Raw CRAM and instruction-boundary checks for tape 35 flight fades.
pub mod flight_fades;

/// Cartridge scene-load work analysis, routine boundary identity, and compiled scene queries.
pub mod scene_loads;
