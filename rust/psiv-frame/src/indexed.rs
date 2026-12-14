//! Indexed and baked RGBA pictures as the pack stores them, decoded once from
//! 8-bit non-interlaced PNGs and drawn by the layer that owns them (the
//! dialogue window's art, the field sprites, the field map's pictures).

use psiv_data::PackOverlay;
use psiv_pack::png;

use crate::software::ArtError;
use crate::surface::Sheet;

/// An indexed picture: one palette index and one opacity per pixel, and the
/// file's palette.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Indexed {
    pub(crate) width: usize,
    pub(crate) height: usize,
    pub(crate) index: Vec<u8>,
    pub(crate) opaque: Vec<bool>,
    pub(crate) palette: Vec<[u8; 3]>,
}

impl Indexed {
    /// An 8-bit indexed PNG whose transparency is all or nothing.
    pub(crate) fn decode(path: &str, data: &[u8]) -> Result<Indexed, ArtError> {
        let image = png::decode(data).map_err(|error| ArtError(format!("{path}: {}", error.0)))?;
        Self::from_png(path, image)
    }

    /// Validates a decoded 8-bit indexed PNG whose transparency is all or nothing.
    pub(crate) fn from_png(path: &str, image: png::Image<'_>) -> Result<Indexed, ArtError> {
        if image.width == 0 || image.height == 0 {
            return Err(ArtError(format!(
                "{path}: invalid dimensions {}x{}",
                image.width, image.height
            )));
        }
        if image.colour != 3 {
            return Err(ArtError(format!(
                "{path} is colour type {}, not indexed",
                image.colour
            )));
        }
        if let Some(alpha) = image.trns.iter().find(|&&alpha| alpha != 0 && alpha != 255) {
            return Err(ArtError(format!(
                "{path} has a partial alpha {alpha}, which the VDP cannot show"
            )));
        }
        let palette = indexed_palette(path, &image)?;
        let opaque = image
            .pixels
            .iter()
            .map(|&index| image.trns.get(usize::from(index)) != Some(&0))
            .collect();
        Ok(Indexed {
            width: image.width,
            height: image.height,
            index: image.pixels,
            opaque,
            palette,
        })
    }

    pub(crate) fn read(pack: &PackOverlay, path: &str) -> Result<Indexed, ArtError> {
        let data = pack
            .read_asset_bytes(path)
            .map_err(|error| ArtError(format!("{path}: {error}")))?;
        Indexed::decode(path, &data)
    }

    /// The `(x, y, width, height)` cut of this picture, or `None` when it
    /// leaves the picture.
    pub(crate) fn cut(&self, (x, y, width, height): (i32, i32, i32, i32)) -> Option<Indexed> {
        let x = usize::try_from(x).ok()?;
        let y = usize::try_from(y).ok()?;
        let width = usize::try_from(width).ok()?;
        let height = usize::try_from(height).ok()?;
        if x + width > self.width || y + height > self.height {
            return None;
        }
        let mut index = Vec::with_capacity(width * height);
        let mut opaque = Vec::with_capacity(width * height);
        for row in y..y + height {
            let start = row * self.width + x;
            index.extend_from_slice(&self.index[start..start + width]);
            opaque.extend_from_slice(&self.opaque[start..start + width]);
        }
        Some(Indexed {
            width,
            height,
            index,
            opaque,
            palette: self.palette.clone(),
        })
    }

    /// Expands this indexed image into a straight-alpha RGBA8 [`Sheet`].
    pub(crate) fn to_sheet(&self, path: &str) -> Result<Sheet, ArtError> {
        let width = i32::try_from(self.width)
            .ok()
            .filter(|&w| w > 0)
            .ok_or_else(|| ArtError(format!("invalid dimensions for {path}")))?;
        let height = i32::try_from(self.height)
            .ok()
            .filter(|&h| h > 0)
            .ok_or_else(|| ArtError(format!("invalid dimensions for {path}")))?;
        let bytes = self
            .index
            .iter()
            .zip(&self.opaque)
            .flat_map(|(&index, &opaque)| {
                let [r, g, b] = self.palette[usize::from(index)];
                [r, g, b, if opaque { 255 } else { 0 }]
            })
            .collect();
        Sheet::from_rgba(width, height, bytes)
            .ok_or_else(|| ArtError(format!("invalid dimensions for {path}")))
    }
}

/// Validates an indexed PNG's `PLTE` and `tRNS` chunks before reading pixels.
pub(crate) fn validate_indexed_chunks<'a>(
    path: &str,
    plte: &'a [u8],
    trns: &'a [u8],
) -> Result<&'a [[u8; 3]], ArtError> {
    if plte.is_empty() || plte.len() > 768 || !plte.len().is_multiple_of(3) {
        return Err(ArtError(format!(
            "{path}: invalid PLTE length {}",
            plte.len()
        )));
    }
    let palette = plte.as_chunks::<3>().0;
    if trns.len() > palette.len() {
        return Err(ArtError(format!(
            "{path}: tRNS has {} entries for a {}-colour palette",
            trns.len(),
            palette.len()
        )));
    }
    Ok(palette)
}

/// Validates an indexed PNG's `PLTE`, `tRNS` length and pixel indices.
fn indexed_palette(path: &str, image: &png::Image<'_>) -> Result<Vec<[u8; 3]>, ArtError> {
    let palette = validate_indexed_chunks(path, image.plte, image.trns)?;
    if let Some(&index) = image
        .pixels
        .iter()
        .find(|&&index| usize::from(index) >= palette.len())
    {
        return Err(ArtError(format!(
            "{path}: index {index} has no palette entry"
        )));
    }
    Ok(palette.to_vec())
}

/// Validated colour-type decoder expanding unfiltered PNG scanlines into
/// straight-alpha RGBA8, shared between full-image [`rgba_from_png`] and
/// streaming bounded map decoders.
pub(crate) enum PngRgbaFormat<'a> {
    Grey {
        key: Option<u16>,
    },
    Rgb {
        key: Option<[u16; 3]>,
    },
    Indexed {
        palette: &'a [[u8; 3]],
        trns: &'a [u8],
    },
    GreyAlpha,
    Rgba,
}

impl<'a> PngRgbaFormat<'a> {
    pub(crate) fn from_chunks(
        path: &str,
        colour: u8,
        plte: &'a [u8],
        trns: &'a [u8],
    ) -> Result<Self, ArtError> {
        match colour {
            0 => {
                let key = match trns {
                    [] => None,
                    [hi, lo] => Some(u16::from_be_bytes([*hi, *lo])),
                    other => {
                        return Err(ArtError(format!(
                            "{path}: invalid greyscale tRNS length {}",
                            other.len()
                        )));
                    }
                };
                Ok(Self::Grey { key })
            }
            2 => {
                let key = match trns {
                    [] => None,
                    [r0, r1, g0, g1, b0, b1] => Some([
                        u16::from_be_bytes([*r0, *r1]),
                        u16::from_be_bytes([*g0, *g1]),
                        u16::from_be_bytes([*b0, *b1]),
                    ]),
                    other => {
                        return Err(ArtError(format!(
                            "{path}: invalid RGB tRNS length {}",
                            other.len()
                        )));
                    }
                };
                Ok(Self::Rgb { key })
            }
            3 => {
                let palette = validate_indexed_chunks(path, plte, trns)?;
                Ok(Self::Indexed { palette, trns })
            }
            4 => {
                if !trns.is_empty() {
                    return Err(ArtError(format!("{path}: colour type 4 cannot carry tRNS")));
                }
                Ok(Self::GreyAlpha)
            }
            6 => {
                if !trns.is_empty() {
                    return Err(ArtError(format!("{path}: colour type 6 cannot carry tRNS")));
                }
                Ok(Self::Rgba)
            }
            colour => Err(ArtError(format!(
                "{path}: unsupported colour type {colour}"
            ))),
        }
    }

    pub(crate) fn decode_row(
        &self,
        path: &str,
        row: &[u8],
        out: &mut Vec<u8>,
    ) -> Result<(), ArtError> {
        match self {
            Self::Grey { key } => {
                for &g in row {
                    let a = if *key == Some(u16::from(g)) { 0 } else { 255 };
                    out.extend_from_slice(&[g, g, g, a]);
                }
            }
            Self::Rgb { key } => {
                for &[r, g, b] in row.as_chunks::<3>().0 {
                    let a = if *key == Some([u16::from(r), u16::from(g), u16::from(b)]) {
                        0
                    } else {
                        255
                    };
                    out.extend_from_slice(&[r, g, b, a]);
                }
            }
            Self::Indexed { palette, trns } => {
                for &index in row {
                    let Some(&[r, g, b]) = palette.get(usize::from(index)) else {
                        return Err(ArtError(format!(
                            "{path}: index {index} has no palette entry"
                        )));
                    };
                    let a = trns.get(usize::from(index)).copied().unwrap_or(255);
                    out.extend_from_slice(&[r, g, b, a]);
                }
            }
            Self::GreyAlpha => {
                for &[g, a] in row.as_chunks::<2>().0 {
                    out.extend_from_slice(&[g, g, g, a]);
                }
            }
            Self::Rgba => {
                out.extend_from_slice(row);
            }
        }
        Ok(())
    }
}

/// Expands any decoded 8-bit non-interlaced PNG (colour types 0, 2, 3, 4 or 6)
/// into a straight-alpha RGBA8 [`Sheet`], honoring `tRNS` transparency keys
/// and preserving full 8-bit alpha.
pub(crate) fn rgba_from_png(path: &str, image: png::Image<'_>) -> Result<Sheet, ArtError> {
    let bad_dims = || {
        ArtError(format!(
            "{path}: invalid dimensions {}x{}",
            image.width, image.height
        ))
    };
    let width = i32::try_from(image.width)
        .ok()
        .filter(|&w| w > 0)
        .ok_or_else(bad_dims)?;
    let height = i32::try_from(image.height)
        .ok()
        .filter(|&h| h > 0)
        .ok_or_else(bad_dims)?;
    let byte_len = image
        .width
        .checked_mul(image.height)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or_else(bad_dims)?;
    let format = PngRgbaFormat::from_chunks(path, image.colour, image.plte, image.trns)?;
    let rgba = match format {
        PngRgbaFormat::Rgba => image.pixels,
        other => {
            let mut out = Vec::with_capacity(byte_len);
            other.decode_row(path, &image.pixels, &mut out)?;
            out
        }
    };
    Sheet::from_rgba(width, height, rgba).ok_or_else(bad_dims)
}
