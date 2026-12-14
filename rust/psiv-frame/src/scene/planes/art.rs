//! On-demand scene plane art built on [`Sheet`] and [`IndexedPixels`].
//!
//! Each visible scene plane image resolves to at most one pixel buffer at a
//! time: a live recolourable [`IndexedSheet`] while CRAM is live and the pack
//! asset is an 8-bit indexed PNG, or a baked straight-alpha [`Sheet`] when CRAM
//! is unlit or a mod supplies a valid non-indexed image. Full 8-bit `tRNS`
//! alpha is preserved.

use psiv_data::PackOverlay;
use psiv_data::color::IndexLayout;
use psiv_pack::png;

use crate::indexed::{rgba_from_png, validate_indexed_chunks};
use crate::palette::{CramState, IndexedPixels};
use crate::software::ArtError;
use crate::surface::Sheet;

/// Dimensions and palette indices of one indexed image, paired with its
/// reusable RGBA8 [`Sheet`] output buffer.
#[derive(Debug)]
pub struct IndexedSheet {
    pixels: IndexedPixels,
    sheet: Sheet,
}

impl IndexedSheet {
    /// Pairs `width`×`height` dimensions with `pixels`. Returns `None` when
    /// the dimensions are nonpositive or disagree with `pixels.byte_len()`.
    #[must_use]
    pub fn new(width: i32, height: i32, pixels: IndexedPixels) -> Option<Self> {
        let sheet = Sheet::from_rgba(width, height, vec![0; pixels.byte_len()])?;
        Some(Self { pixels, sheet })
    }

    /// Updates the reusable [`Sheet`] if `cram` is live and any tracked line
    /// changed. Returns whether the RGBA8 buffer was repainted.
    pub fn recolor(&mut self, cram: &CramState) -> Result<bool, ArtError> {
        self.pixels.recolor_into(cram, self.sheet.rgba_mut())
    }

    #[must_use]
    pub fn sheet(&self) -> &Sheet {
        &self.sheet
    }

    pub(super) fn byte_len(&self) -> usize {
        // 2 bytes per pixel ([index, alpha]) plus the 4-byte RGBA8 output sheet.
        self.sheet.rgba().len() + self.pixels.byte_len() / 2
    }
}

/// Decoded pixel representation for one currently visible scene plane image.
#[derive(Debug)]
pub enum SceneArt {
    /// Palette-indexed image recoloured in place when tracked CRAM lines change.
    Indexed(Box<IndexedSheet>),
    /// Straight-alpha RGBA8 image drawn with baked colours (unlit CRAM or
    /// non-indexed mod art).
    Baked(Sheet),
}

impl SceneArt {
    /// Decodes an 8-bit non-interlaced PNG once into either a live
    /// [`IndexedSheet`] (when `prefer_live` is `true` and the PNG is colour
    /// type 3) or a baked straight-alpha [`Sheet`] (for unlit CRAM or valid
    /// non-indexed mod PNGs), preserving full 8-bit `tRNS` alpha.
    pub fn decode_png(
        bytes: &[u8],
        layout: IndexLayout,
        prefer_live: bool,
    ) -> Result<Self, ArtError> {
        let image = png::decode(bytes).map_err(|error| ArtError(error.0))?;
        if prefer_live && image.colour == 3 {
            indexed_from_decoded(image, layout).map(|sheet| Self::Indexed(Box::new(sheet)))
        } else {
            rgba_from_png("scene art", image).map(Self::Baked)
        }
    }

    /// Reads and decodes `path` from `pack` once, preferring live CRAM-indexed
    /// pixels when `prefer_live` is `true` and falling back quietly to baked
    /// RGBA8 for valid non-indexed mod PNGs.
    pub fn read_pack(
        pack: &PackOverlay,
        path: &str,
        layout: IndexLayout,
        prefer_live: bool,
    ) -> Result<Self, ArtError> {
        let bytes = pack
            .read_asset_bytes(path)
            .map_err(|error| ArtError(format!("{path}: {error}")))?;
        Self::decode_png(&bytes, layout, prefer_live)
            .map_err(|error| ArtError(format!("{path}: {error}")))
    }
}

fn indexed_from_decoded(
    image: png::Image<'_>,
    layout: IndexLayout,
) -> Result<IndexedSheet, ArtError> {
    if image.width == 0 || image.height == 0 {
        return Err(ArtError(format!(
            "indexed scene art has invalid dimensions {}x{}",
            image.width, image.height
        )));
    }
    let palette = validate_indexed_chunks("indexed scene art", image.plte, image.trns)?;
    if let Some(&bad) = image
        .pixels
        .iter()
        .find(|&&i| usize::from(i) >= palette.len())
    {
        return Err(ArtError(format!(
            "indexed scene art references palette index {bad} out of {}",
            palette.len()
        )));
    }
    let width = i32::try_from(image.width)
        .map_err(|_| ArtError(format!("image width {} overflows i32", image.width)))?;
    let height = i32::try_from(image.height)
        .map_err(|_| ArtError(format!("image height {} overflows i32", image.height)))?;
    let pixels = IndexedPixels::new(
        layout,
        image.pixels.iter().map(|&index| {
            let alpha = image.trns.get(usize::from(index)).copied().unwrap_or(255);
            [index, alpha]
        }),
    );
    IndexedSheet::new(width, height, pixels)
        .ok_or_else(|| ArtError(format!("invalid indexed dimensions {width}x{height}")))
}

/// On-demand loader for scene panels, plane-A pictures and the opening
/// background.
///
/// Implementations prefer live CRAM-indexed decoding when `prefer_live` is
/// `true` and fall back quietly to [`SceneArt::Baked`] for valid non-indexed
/// mod art. Returning `Ok(None)` marks the image unavailable for its current
/// visibility span; returning `Err` aborts the draw atomically.
pub trait SceneArtSource {
    fn load_scene_art(
        &mut self,
        path: &str,
        layout: IndexLayout,
        prefer_live: bool,
    ) -> Result<Option<SceneArt>, ArtError>;
}

impl SceneArtSource for PackOverlay {
    fn load_scene_art(
        &mut self,
        path: &str,
        layout: IndexLayout,
        prefer_live: bool,
    ) -> Result<Option<SceneArt>, ArtError> {
        SceneArt::read_pack(self, path, layout, prefer_live).map(Some)
    }
}

impl SceneArtSource for &PackOverlay {
    fn load_scene_art(
        &mut self,
        path: &str,
        layout: IndexLayout,
        prefer_live: bool,
    ) -> Result<Option<SceneArt>, ArtError> {
        SceneArt::read_pack(self, path, layout, prefer_live).map(Some)
    }
}

impl<T: SceneArtSource + ?Sized> SceneArtSource for &mut T {
    fn load_scene_art(
        &mut self,
        path: &str,
        layout: IndexLayout,
        prefer_live: bool,
    ) -> Result<Option<SceneArt>, ArtError> {
        (**self).load_scene_art(path, layout, prefer_live)
    }
}

/// Live pixel residency currently held by one scene plane.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct PlaneResidency {
    /// Number of decoded live or baked scene images currently resident.
    pub images: usize,
    /// Pixel buffer bytes held by those resident scene images.
    pub image_bytes: usize,
    /// Pixel buffer bytes held by the plane's reusable 320×224 [`crate::surface::Surface`].
    pub surface_bytes: usize,
}

impl PlaneResidency {
    #[must_use]
    pub const fn total_bytes(&self) -> usize {
        self.image_bytes + self.surface_bytes
    }
}

/// Which pixel buffer a visible scene image currently supplies, tagged with a
/// monotonic revision so plane caches stay level-triggered across interleaved
/// `paint`/`sync`, reloads, live/unlit transitions and errors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ImageSource {
    Baked(u64),
    Live(u64),
}

/// Decoded art currently retained for one visible scene image.
#[derive(Debug)]
pub(super) enum ResidentArt {
    /// Live CRAM-indexed sheet for a visible image.
    Live {
        sheet: Box<IndexedSheet>,
        revision: u64,
    },
    /// Baked RGBA8 sheet for a visible image. `live_unavailable` is true when
    /// live decoding was already attempted (mod non-indexed art) so later live
    /// frames reuse this sheet without re-reading or re-decoding.
    Baked {
        sheet: Sheet,
        revision: u64,
        live_unavailable: bool,
    },
    /// Asset was reported unavailable (`Ok(None)`) during this visibility span.
    Unavailable { attempted_live: bool },
}

impl ResidentArt {
    pub(super) fn needs_load(&self, prefer_live: bool) -> bool {
        match self {
            Self::Live { .. } => !prefer_live,
            Self::Baked {
                live_unavailable, ..
            } => prefer_live && !*live_unavailable,
            Self::Unavailable { attempted_live } => prefer_live && !*attempted_live,
        }
    }

    pub(super) fn recolor_if_live(
        &mut self,
        cram: Option<&CramState>,
        next_revision: &mut u64,
    ) -> Result<Option<ImageSource>, ArtError> {
        match self {
            Self::Live { sheet, revision } => {
                let cram = cram
                    .filter(|state| state.live())
                    .expect("Live resident art requires live CRAM");
                if sheet.recolor(cram)? {
                    *next_revision += 1;
                    *revision = *next_revision;
                }
                Ok(Some(ImageSource::Live(*revision)))
            }
            Self::Baked { revision, .. } => Ok(Some(ImageSource::Baked(*revision))),
            Self::Unavailable { .. } => Ok(None),
        }
    }

    pub(super) fn load_and_resolve(
        path: &str,
        layout: IndexLayout,
        cram: Option<&CramState>,
        next_revision: &mut u64,
        source: &mut impl SceneArtSource,
    ) -> Result<(Self, Option<ImageSource>), ArtError> {
        let prefer_live = cram.is_some_and(CramState::live);
        let mut art = match source.load_scene_art(path, layout, prefer_live)? {
            Some(SceneArt::Indexed(sheet)) if prefer_live => {
                *next_revision += 1;
                Self::Live {
                    sheet,
                    revision: *next_revision,
                }
            }
            Some(SceneArt::Indexed(_)) => {
                return Err(ArtError(format!(
                    "{path}: scene art source returned live indexed sheet for unlit draw"
                )));
            }
            Some(SceneArt::Baked(sheet)) => {
                *next_revision += 1;
                Self::Baked {
                    sheet,
                    revision: *next_revision,
                    live_unavailable: prefer_live,
                }
            }
            None => Self::Unavailable {
                attempted_live: prefer_live,
            },
        };
        let resolved = art.recolor_if_live(cram, next_revision)?;
        Ok((art, resolved))
    }

    pub(super) fn sheet(&self) -> Option<&Sheet> {
        match self {
            Self::Live { sheet, .. } => Some(sheet.sheet()),
            Self::Baked { sheet, .. } => Some(sheet),
            Self::Unavailable { .. } => None,
        }
    }

    pub(super) fn is_loaded(&self) -> bool {
        !matches!(self, Self::Unavailable { .. })
    }

    pub(super) fn byte_len(&self) -> usize {
        match self {
            Self::Live { sheet, .. } => sheet.byte_len(),
            Self::Baked { sheet, .. } => sheet.rgba().len(),
            Self::Unavailable { .. } => 0,
        }
    }
}

/// Ensures `slot` holds the right live or baked pixels for `(path, layout, cram)`,
/// dropping any superseded representation before loading the replacement and
/// clearing `*slot` on error so no stale or partial sheet remains.
pub(super) fn resolve_slot(
    slot: &mut Option<ResidentArt>,
    next_revision: &mut u64,
    path: &str,
    layout: IndexLayout,
    cram: Option<&CramState>,
    source: &mut impl SceneArtSource,
) -> Result<Option<ImageSource>, ArtError> {
    let prefer_live = cram.is_some_and(CramState::live);
    if let Some(art) = slot.as_mut() {
        if !art.needs_load(prefer_live) {
            return match art.recolor_if_live(cram, next_revision) {
                Ok(resolved) => Ok(resolved),
                Err(error) => {
                    *slot = None;
                    Err(error)
                }
            };
        }
        *slot = None;
    }
    let (art, resolved) = ResidentArt::load_and_resolve(path, layout, cram, next_revision, source)?;
    *slot = Some(art);
    Ok(resolved)
}
