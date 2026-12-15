//! Unfiltered RGBA sheets and a transparent 320×224 plane.
//!
//! The sheet owns straight-alpha RGBA8 like the PNG loader. A draw clips
//! only at the destination. A source rectangle outside its sheet is an art
//! error, even if the whole destination is outside the viewport.

use crate::indexed::Indexed;
use crate::software::ArtError;
use crate::{HEIGHT, Layer, Rect, WIDTH};
use psiv_data::PackOverlay;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sheet {
    width: usize,
    height: usize,
    bytes: Vec<u8>,
}

impl Sheet {
    /// Accept only complete, unpadded rows addressable by a frame rectangle.
    pub fn from_rgba(width: i32, height: i32, bytes: Vec<u8>) -> Option<Self> {
        let width = usize::try_from(width).ok()?;
        let height = usize::try_from(height).ok()?;
        let size = width.checked_mul(height)?.checked_mul(4)?;
        (size != 0 && bytes.len() == size).then_some(Self {
            width,
            height,
            bytes,
        })
    }

    /// The indexed pictures in an extracted pack. An engine that also
    /// supports mod-supplied formats can pass its decoded RGBA directly.
    pub fn read_indexed(pack: &PackOverlay, path: &str) -> Result<Self, ArtError> {
        Indexed::read(pack, path)?.to_sheet(path)
    }

    /// Any 8-bit non-interlaced PNG in a pack (indexed, greyscale, RGB or
    /// RGBA, honoring `tRNS`), expanded into straight-alpha RGBA8.
    pub fn read_rgba(pack: &PackOverlay, path: &str) -> Result<Self, ArtError> {
        let data = pack
            .read_asset_bytes(path)
            .map_err(|error| ArtError(format!("{path}: {error}")))?;
        let image = psiv_pack::png::decode(&data)
            .map_err(|error| ArtError(format!("{path}: {}", error.0)))?;
        crate::indexed::rgba_from_png(path, image)
    }

    #[must_use]
    pub fn bounds(&self) -> Rect {
        Rect::new(0, 0, self.width as i32, self.height as i32)
    }

    #[must_use]
    pub fn rgba(&self) -> &[u8] {
        &self.bytes
    }

    pub(crate) fn rgba_mut(&mut self) -> &mut [u8] {
        &mut self.bytes
    }

    pub(crate) fn contains(&self, src: Rect) -> bool {
        src.x >= 0
            && src.y >= 0
            && src.width > 0
            && src.height > 0
            && src
                .x
                .checked_add(src.width)
                .is_some_and(|x| x as usize <= self.width)
            && src
                .y
                .checked_add(src.height)
                .is_some_and(|y| y as usize <= self.height)
    }

    /// Overwrite a pattern run at its original coordinates. Unlike a
    /// surface blit, a transparent source pixel *erases* the old one.
    pub(crate) fn replace_rect(&mut self, src: &Self, rect: Rect) -> Option<()> {
        if !self.contains(rect) || !src.contains(rect) {
            return None;
        }
        let length = rect.width as usize * 4;
        for row in rect.y as usize..(rect.y + rect.height) as usize {
            let at = |width| (row * width + rect.x as usize) * 4;
            let (to, from) = (at(self.width), at(src.width));
            self.bytes[to..to + length].copy_from_slice(&src.bytes[from..from + length]);
        }
        Some(())
    }

    /// Cut, then flip within the bounds of the cut.
    #[must_use]
    pub fn cut(&self, src: Rect, flip_h: bool, flip_v: bool) -> Option<Self> {
        if !self.contains(src) {
            return None;
        }
        let mut bytes = Vec::with_capacity(src.width as usize * src.height as usize * 4);
        for y in 0..src.height {
            let sy = src.y + if flip_v { src.height - y - 1 } else { y };
            for x in 0..src.width {
                let sx = src.x + if flip_h { src.width - x - 1 } else { x };
                let at = 4 * (sy as usize * self.width + sx as usize);
                bytes.extend_from_slice(&self.bytes[at..at + 4]);
            }
        }
        Self::from_rgba(src.width, src.height, bytes)
    }
}

/// A reusable screen-sized upload. A transparent pixel leaves a lower
/// plane visible. No colour is treated as a transparency key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Surface {
    bytes: Vec<u8>,
}

impl Default for Surface {
    fn default() -> Self {
        Self {
            bytes: vec![0; WIDTH * HEIGHT * 4],
        }
    }
}

impl Surface {
    pub fn clear(&mut self) {
        self.bytes.fill(0);
    }

    #[must_use]
    pub fn rgba(&self) -> &[u8] {
        &self.bytes
    }

    pub(crate) fn pixels_mut(&mut self) -> &mut [[u8; 4]] {
        self.bytes.as_chunks_mut::<4>().0
    }

    /// Replaces the entire 320×224 RGBA8 buffer with `rgba`.
    pub(crate) fn copy_rgba(&mut self, rgba: &[u8]) {
        debug_assert_eq!(rgba.len(), self.bytes.len());
        self.bytes.copy_from_slice(rgba);
    }

    /// Straight-alpha composites `top` over `self` in place.
    pub(crate) fn composite_over(&mut self, top: &Self) {
        for (dst, &src) in self
            .bytes
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(top.bytes.as_chunks::<4>().0)
        {
            if src[3] != 0 {
                over(dst, src);
            }
        }
    }

    /// Straight-alpha blends one solid RGBA tint over every pixel in `self`.
    pub(crate) fn blend_fill(&mut self, rgba: [u8; 4]) {
        if rgba[3] == 0 {
            return;
        }
        for dst in self.bytes.as_chunks_mut::<4>().0 {
            over(dst, rgba);
        }
    }

    /// Only fully opaque results establish the visible pixel independent
    /// of the layers behind this one.
    #[must_use]
    pub fn layer(&self) -> Layer {
        let mut layer = Layer::new();
        for (i, &[r, g, b, alpha]) in self.bytes.as_chunks::<4>().0.iter().enumerate() {
            if alpha == 255 {
                layer.put((i % WIDTH) as i32, (i / WIDTH) as i32, [r, g, b]);
            }
        }
        layer
    }

    /// Fill the visible part of an opaque rectangle.
    pub(crate) fn fill(&mut self, rect: Rect, [r, g, b]: [u8; 3]) {
        let x = rect.x.clamp(0, WIDTH as i32) as usize;
        let right = rect.x.saturating_add(rect.width).clamp(0, WIDTH as i32) as usize;
        if x >= right {
            return;
        }
        let bottom = rect.y.saturating_add(rect.height).min(HEIGHT as i32);
        let pixels = self.bytes.as_chunks_mut::<4>().0;
        for y in rect.y.max(0)..bottom {
            let at = y as usize * WIDTH;
            pixels[at + x..at + right].fill([r, g, b, 255]);
        }
    }

    /// Blit at the centres of destination pixels. Returns None on invalid
    /// geometry without writing even a partial row.
    pub fn blit(&mut self, sheet: &Sheet, src: Rect, dest: Rect) -> Option<()> {
        self.copy(sheet, src, dest, false, None)
    }

    /// Blit an entire sheet at `(x, y)` without scaling, clipping cleanly to
    /// the 320×224 surface for any integer offset.
    pub fn blit_at(&mut self, sheet: &Sheet, x: i32, y: i32) {
        let bounds = sheet.bounds();
        let x0 = i64::from(x);
        let y0 = i64::from(y);
        let vis_x0 = x0.max(0);
        let vis_y0 = y0.max(0);
        let vis_x1 = (x0 + i64::from(bounds.width)).min(WIDTH as i64);
        let vis_y1 = (y0 + i64::from(bounds.height)).min(HEIGHT as i64);
        if vis_x0 >= vis_x1 || vis_y0 >= vis_y1 {
            return;
        }
        let w = (vis_x1 - vis_x0) as i32;
        let h = (vis_y1 - vis_y0) as i32;
        let src = Rect::new((vis_x0 - x0) as i32, (vis_y0 - y0) as i32, w, h);
        let dest = Rect::new(vis_x0 as i32, vis_y0 as i32, w, h);
        self.blit(sheet, src, dest)
            .expect("clipped full-sheet blit is in bounds");
    }

    /// Repeat `sheet` across `dest`, clipping incomplete tiles at `dest`'s far
    /// edges and clipping the result to the 320×224 surface.
    pub fn blit_tiled(&mut self, sheet: &Sheet, dest: Rect) {
        if dest.width <= 0 || dest.height <= 0 {
            return;
        }
        for (src_y, dst_y, h) in tiled_spans(dest.y, dest.height, sheet.height, HEIGHT) {
            for (src_x, dst_x, w) in tiled_spans(dest.x, dest.width, sheet.width, WIDTH) {
                self.blit(
                    sheet,
                    Rect::new(src_x, src_y, w, h),
                    Rect::new(dst_x, dst_y, w, h),
                )
                .expect("clipped tiled blit is in bounds");
            }
        }
    }

    /// An unscaled sprite, optionally mirrored in its canvas and tinted
    /// with the four 8-bit modulation channels of an attack flash.
    pub(crate) fn sprite(
        &mut self,
        sheet: &Sheet,
        [x, y]: [i32; 2],
        mirror: bool,
        tint: Option<[u8; 4]>,
    ) {
        let src = sheet.bounds();
        self.copy(sheet, src, Rect { x, y, ..src }, mirror, tint)
            .expect("a full sheet has nonempty bounds");
    }

    fn copy(
        &mut self,
        sheet: &Sheet,
        src: Rect,
        dest: Rect,
        mirror: bool,
        tint: Option<[u8; 4]>,
    ) -> Option<()> {
        if !sheet.contains(src) || dest.width <= 0 || dest.height <= 0 {
            return None;
        }
        let right = dest.x.saturating_add(dest.width).min(WIDTH as i32);
        let bottom = dest.y.saturating_add(dest.height).min(HEIGHT as i32);
        let sample = |d: i32, from: i32, to: i32| {
            if from == to {
                return d as usize;
            }
            ((2 * d as u64 + 1) * from as u64 / (2 * to as u64)) as usize
        };
        let dst = self.bytes.as_chunks_mut::<4>().0;
        let pixels = sheet.bytes.as_chunks::<4>().0;
        for y in dest.y.max(0)..bottom {
            let sy = src.y as usize + sample(y - dest.y, src.height, dest.height);
            for x in dest.x.max(0)..right {
                let col = sample(x - dest.x, src.width, dest.width);
                let sx = src.x as usize
                    + if mirror {
                        src.width as usize - 1 - col
                    } else {
                        col
                    };
                let mut pixel = pixels[sy * sheet.width + sx];
                if let Some(tint) = tint {
                    for (channel, factor) in pixel.iter_mut().zip(tint) {
                        *channel = ((u16::from(*channel) * u16::from(factor) + 127) / 255) as u8;
                    }
                }
                let out = &mut dst[y as usize * WIDTH + x as usize];
                over(out, pixel);
            }
        }
        Some(())
    }
}

// Visible 1D tile slices `(src_offset, dst_offset, span_len)` for repeating
// `tile_len` across `[dest_start, dest_start + dest_len)` clipped to `[0, limit)`.
fn tiled_spans(
    dest_start: i32,
    dest_len: i32,
    tile_len: usize,
    limit: usize,
) -> impl Iterator<Item = (i32, i32, i32)> {
    let start = i64::from(dest_start);
    let len = i64::from(dest_len).max(0);
    let tile = tile_len as i64;
    let limit = limit as i64;
    let vis_start = start.max(0);
    let vis_end = (start + len).min(limit);
    let range = if vis_start < vis_end {
        let first = (vis_start - start) / tile;
        let last = (vis_end - 1 - start) / tile;
        first..last + 1
    } else {
        0..0
    };
    range.map(move |index| {
        let offset = index * tile;
        let tile_span = (offset + tile).min(len) - offset;
        let dst = start + offset;
        let clip_start = (-dst).max(0);
        let clip_end = (dst + tile_span - limit).max(0);
        let span = tile_span - clip_start - clip_end;
        (clip_start as i32, (dst + clip_start) as i32, span as i32)
    })
}

// Extracted tiles have binary alpha. Mod images can also have translucent
// pixels. Combine them in straight alpha, rounding once per output channel.
pub(crate) fn over(dst: &mut [u8; 4], src: [u8; 4]) {
    if src[3] == 0 {
        return;
    }
    if src[3] == 255 || dst[3] == 0 {
        *dst = src;
        return;
    }
    let top = u32::from(src[3]) * 255;
    let bottom = u32::from(dst[3]) * (255 - u32::from(src[3]));
    let sum = top + bottom;
    for i in 0..3 {
        dst[i] = ((top * u32::from(src[i]) + bottom * u32::from(dst[i]) + sum / 2) / sum) as u8;
    }
    dst[3] = ((sum + 127) / 255) as u8;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cut_and_flip_then_clip_in_screen_space() {
        let pixels = (0..12).flat_map(|v| [v, v, v, 255]).collect();
        let sheet = Sheet::from_rgba(4, 3, pixels).unwrap();
        let cut = Rect::new(1, 1, 2, 2);
        for (h, v, expected) in [
            (false, false, [5, 6, 9, 10]),
            (true, false, [6, 5, 10, 9]),
            (false, true, [9, 10, 5, 6]),
            (true, true, [10, 9, 6, 5]),
        ] {
            let picture = sheet.cut(cut, h, v).unwrap();
            assert_eq!(
                picture
                    .rgba()
                    .iter()
                    .step_by(4)
                    .copied()
                    .collect::<Vec<_>>(),
                expected
            );
            let mut plane = Surface::default();
            plane
                .blit(&picture, picture.bounds(), Rect::new(-1, 222, 2, 2))
                .unwrap();
            let layer = plane.layer();
            assert_eq!(layer.pixel(0, 222), Some([expected[1]; 3]));
            assert_eq!(layer.pixel(0, 223), Some([expected[3]; 3]));
            assert_eq!(
                layer.covered(Rect::new(1, 222, 1, 1)),
                Err(crate::Coverage::Uncovered { x: 1, y: 222 })
            );
        }
    }

    #[test]
    fn alpha_coverage_and_nearest_scaling_are_independent_of_clipping() {
        let sheet =
            Sheet::from_rgba(3, 1, vec![42, 1, 2, 0, 255, 0, 0, 128, 0, 0, 255, 255]).unwrap();
        let mut plane = Surface::default();
        plane
            .blit(&sheet, sheet.bounds(), Rect::new(0, 0, 6, 1))
            .unwrap();
        let layer = plane.layer();
        for x in 0..4 {
            assert_eq!(
                layer.covered(Rect::new(x, 0, 1, 1)),
                Err(crate::Coverage::Uncovered {
                    x: x as usize,
                    y: 0
                })
            );
        }
        layer.covered(Rect::new(4, 0, 2, 1)).unwrap();
        for x in 4..6 {
            assert_eq!(layer.pixel(x, 0), Some([0, 0, 255]));
        }
        assert_eq!(&plane.rgba()[8..12], &[255, 0, 0, 128]);
        plane
            .blit(&sheet, sheet.bounds(), Rect::new(2, 0, 6, 1))
            .unwrap();
        assert_eq!(plane.layer().pixel(4, 0), Some([128, 0, 127]));
        assert_eq!(&plane.rgba()[8..12], &[255, 0, 0, 128]);
        plane.clear();
        plane
            .blit(&sheet, sheet.bounds(), Rect::new(-1, -1, 6, 2))
            .unwrap();
        assert_eq!(plane.layer().pixel(3, 0), Some([0, 0, 255]));
        assert_eq!(
            plane.layer().covered(Rect::new(5, 0, 1, 1)),
            Err(crate::Coverage::Uncovered { x: 5, y: 0 })
        );
    }

    #[test]
    fn malformed_sources_and_empty_destinations_never_partially_draw() {
        for (w, h) in [(0, 1), (1, -1), (i32::MAX, i32::MAX), (2, 1)] {
            assert!(Sheet::from_rgba(w, h, vec![1, 2, 3, 255]).is_none());
        }
        let picture = Sheet::from_rgba(1, 1, vec![1, 2, 3, 255]).unwrap();
        let cell = picture.bounds();
        let mut plane = Surface::default();
        for src in [
            Rect::new(-1, 0, 2, 1),
            Rect::new(0, 0, 2, 1),
            Rect::new(i32::MAX, 0, 8, 1),
        ] {
            assert!(plane.blit(&picture, src, cell).is_none());
            assert!(picture.cut(src, false, false).is_none());
        }
        assert!(plane.blit(&picture, cell, Rect::new(0, 0, 0, 0)).is_none());
        for x in [i32::MIN, i32::MAX] {
            plane
                .blit(&picture, cell, Rect::new(x, 0, i32::MAX, 1))
                .unwrap();
        }
        assert!(plane.rgba().iter().all(|&b| b == 0));
    }

    #[test]
    fn blit_at_and_blit_tiled_clip_offsets_and_preserve_tile_phase() {
        // 3x2 tile whose pixels encode (x, y) in R, G.
        let pixels = vec![
            10, 0, 1, 255, 20, 0, 1, 255, 30, 0, 1, 255, // row 0
            10, 100, 2, 255, 20, 100, 2, 255, 30, 100, 2, 255, // row 1
        ];
        let tile = Sheet::from_rgba(3, 2, pixels).unwrap();
        let mut plane = Surface::default();
        // Negative origin shifts phase; far edges crop partial tiles.
        plane.blit_tiled(&tile, Rect::new(-1, -1, 6, 4));
        let at =
            |plane: &Surface, x: usize, y: usize| plane.rgba().as_chunks::<4>().0[y * WIDTH + x];
        // Screen (0..5, 0..3) maps to tile coordinates ((x + 1) % 3, (y + 1) % 2).
        for y in 0..4 {
            for x in 0..6 {
                let expected = if x < 5 && y < 3 {
                    let tx = (x + 1) % 3;
                    let ty = (y + 1) % 2;
                    [[10, 20, 30][tx], [0, 100][ty], (ty + 1) as u8, 255]
                } else {
                    [0, 0, 0, 0]
                };
                assert_eq!(at(&plane, x, y), expected, "tiled ({x}, {y})");
            }
        }
        // Extreme offscreen offsets and empty rects draw nothing and never overflow.
        plane.clear();
        for rect in [
            Rect::new(0, 0, 0, 10),
            Rect::new(0, 0, 10, -1),
            Rect::new(i32::MIN, 0, 100, 100),
            Rect::new(i32::MAX, i32::MAX, 100, 100),
            Rect::new(WIDTH as i32, 0, 16, 16),
            Rect::new(0, HEIGHT as i32, 16, 16),
        ] {
            plane.blit_tiled(&tile, rect);
        }
        for (x, y) in [(i32::MIN, 0), (i32::MAX, 0), (-3, 0), (WIDTH as i32, 0)] {
            plane.blit_at(&tile, x, y);
        }
        assert!(plane.rgba().iter().all(|&b| b == 0));

        // Partial offscreen clip for blit_at keeps the visible corner.
        plane.blit_at(&tile, -2, -1);
        assert_eq!(at(&plane, 0, 0), [30, 100, 2, 255]);
        assert_eq!(at(&plane, 1, 0), [0, 0, 0, 0]);
        assert_eq!(at(&plane, 0, 1), [0, 0, 0, 0]);
    }
}
