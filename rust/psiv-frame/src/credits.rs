//! Indexed VDP compositor for `Cutscene_Ending`'s credits (`$079D0C..$07A139`).
//!
//! The runtime supplies the visible planes, scroll registers and `RunText2`
//! slots in [`EndingCreditsView`], plus live CRAM. The shell decodes the font
//! PNG and uploads the composited pixels to its texture.

use psiv_core::palette::PALETTE_WORDS;
use psiv_data::color::cram_rgb;
use psiv_data::{EndingCreditsAssets, FontFile};
use psiv_runtime::EndingCreditsView;

use crate::{HEIGHT, WIDTH};

/// Length of the caller-owned RGBA8 buffer for one credits frame.
pub const PIXEL_BYTES: usize = WIDTH * HEIGHT * 4;
const VRAM_TILES: usize = 2048;

/// Decoded VDP tiles and glyph halves reused across the ending credits.
pub struct CreditsCompositor {
    tiles: Box<[[u8; 64]; VRAM_TILES]>,
    font_glyphs: Box<[([u8; 64], [u8; 64]); 256]>,
}

impl CreditsCompositor {
    /// Decodes the packed 4bpp tiles from `assets` and the 8×16 `RunText2`
    /// glyph strip from `font` + its decoded RGBA8 strip pixels.
    #[must_use]
    pub fn new(
        assets: &EndingCreditsAssets,
        font: &FontFile,
        font_rgba: &[u8],
        font_width: usize,
        font_height: usize,
    ) -> Self {
        let mut tiles = Box::new([[0u8; 64]; VRAM_TILES]);
        for art in &assets.art {
            let base = usize::from(art.vram_destination / 32);
            let (chunks, _) = art.tiles.as_chunks::<32>();
            for (offset, bytes) in chunks.iter().enumerate() {
                let Some(slot) = tiles.get_mut(base + offset) else {
                    break;
                };
                for (i, &byte) in bytes.iter().enumerate() {
                    slot[i * 2] = (byte >> 4) & 0x0F;
                    slot[i * 2 + 1] = byte & 0x0F;
                }
            }
        }
        let mut font_glyphs = Box::new([([0u8; 64], [0u8; 64]); 256]);
        for glyph in &font.glyphs {
            let gx = usize::try_from(glyph.x).unwrap_or(0);
            let gy = usize::try_from(glyph.y).unwrap_or(0);
            if gx + 8 > font_width || gy + 16 > font_height {
                continue;
            }
            let (top, bottom) = &mut font_glyphs[usize::from(glyph.byte)];
            for row in 0..16 {
                let dst = if row < 8 {
                    &mut top[row * 8..row * 8 + 8]
                } else {
                    &mut bottom[(row - 8) * 8..(row - 8) * 8 + 8]
                };
                let src_row = (gy + row) * font_width + gx;
                for (col, pixel) in dst.iter_mut().enumerate() {
                    let alpha = font_rgba.get((src_row + col) * 4 + 3).copied().unwrap_or(0);
                    *pixel = if alpha != 0 { 0x0F } else { 0 };
                }
            }
        }
        Self { tiles, font_glyphs }
    }

    fn sample(
        &self,
        plane: &[u16; 2048],
        x: usize,
        y: usize,
        runtext2: Option<&EndingCreditsView>,
    ) -> (bool, Option<usize>) {
        let word = plane[((y >> 3) & 31) * 64 + ((x >> 3) & 63)];
        let tile_idx = word & 0x7FF;
        if tile_idx == 0 {
            return (false, None);
        }
        let priority = word & 0x8000 != 0;
        let line = usize::from((word >> 13) & 3);
        let flip_v = word & 0x1000 != 0;
        let flip_h = word & 0x0800 != 0;
        let tx = if flip_h { 7 - (x & 7) } else { x & 7 };
        let ty = if flip_v { 7 - (y & 7) } else { y & 7 };
        let idx = if let Some((byte, half)) = runtext2.and_then(|v| v.runtext2_tile(tile_idx)) {
            let (top, bottom) = &self.font_glyphs[usize::from(byte)];
            if half == 0 {
                top[ty * 8 + tx]
            } else {
                bottom[ty * 8 + tx]
            }
        } else {
            self.tiles[usize::from(tile_idx)][ty * 8 + tx]
        };
        if idx == 0 {
            (priority, None)
        } else {
            (priority, Some(line * 16 + usize::from(idx)))
        }
    }

    /// Renders into `out` ([`PIXEL_BYTES`] bytes, row-major RGBA8) using
    /// live `cram` words and Mega Drive VDP priority order:
    /// High A > High B > Low A > Low B > Backdrop (CRAM word 0).
    pub fn compose(&self, view: &EndingCreditsView, cram: &[u16; PALETTE_WORDS], out: &mut [u8]) {
        debug_assert_eq!(out.len(), PIXEL_BYTES);
        let palette: [[u8; 3]; PALETTE_WORDS] = std::array::from_fn(|i| cram_rgb(cram[i]));
        let fg_scroll = usize::from(view.fg_y_scroll);
        let bg_scroll = usize::from(view.bg_y_scroll);
        let column_scroll = view.column_scroll;

        for sy in 0..HEIGHT {
            let by = (sy + bg_scroll) & 0xFF;
            let row_off = sy * WIDTH * 4;
            for sx in 0..WIDTH {
                let a_scroll = if column_scroll && sx >= 128 {
                    0
                } else {
                    fg_scroll
                };
                let ay = (sy + a_scroll) & 0xFF;
                let (prio_a, slot_a) = self.sample(&view.plane_a, sx, ay, Some(view));
                let (prio_b, slot_b) = self.sample(&view.plane_b, sx, by, None);
                let slot = if prio_a && slot_a.is_some() {
                    slot_a
                } else if prio_b && slot_b.is_some() {
                    slot_b
                } else if slot_a.is_some() {
                    slot_a
                } else if slot_b.is_some() {
                    slot_b
                } else {
                    Some(0)
                }
                .unwrap_or(0);
                let [r, g, b] = palette[slot];
                let dst = row_off + sx * 4;
                out[dst] = r;
                out[dst + 1] = g;
                out[dst + 2] = b;
                out[dst + 3] = 255;
            }
        }
    }
}
