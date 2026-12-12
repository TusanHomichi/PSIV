//! Indexed pictures as the pack stores them: one palette index and one
//! opacity per pixel, decoded once and drawn through a palette by the layer
//! that owns them (the dialogue window's art, the field map's pictures).

use psiv_data::PackOverlay;
use psiv_pack::png;

use crate::software::ArtError;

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
        let palette = image.plte.as_chunks::<3>().0.to_vec();
        if let Some(index) = image
            .pixels
            .iter()
            .find(|&&index| usize::from(index) >= palette.len())
        {
            return Err(ArtError(format!(
                "{path}: index {index} has no palette entry"
            )));
        }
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
}
