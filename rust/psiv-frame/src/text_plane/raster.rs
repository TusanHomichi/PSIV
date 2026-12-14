//! Reusable engine-free software rasterizer and redraw cache for [`TextPlane`].
//!
//! Renders `RunText2` plane cells (opening crawl on baked modulated glyphs or
//! ending staff roll on live CRAM lines 0–3) followed by flight captions
//! (`TEXT_COLOUR_SLOT` when CRAM is live, else the crawl colour) onto a
//! reusable transparent 320×224 [`Surface`]. Font pixels load lazily through
//! [`TextFontSource`] only while visible and drop immediately on hide,
//! invalidation or reconfiguration.

use psiv_data::color::{IndexLayout, cram_rgb};
use psiv_data::{DialogueSet, PackOverlay};
use psiv_pack::png;
use psiv_runtime::TEXT_COLOUR_SLOT;

use super::{Ink, TextBlit, TextPlane};
use crate::indexed::{rgba_from_png, validate_indexed_chunks};
use crate::palette::CramState;
use crate::scene::planes::{PlaneResidency, PlaneStatus};
use crate::software::ArtError;
use crate::surface::{Sheet, Surface, over};
use crate::{HEIGHT, Rect, WIDTH};

/// The colour the retail font's glyphs are baked in: `Pal_Init_Line_3`'s
/// word 15 (`$0EEE`), the text word's slot on line 2 (`dialogue/font.png`'s
/// opaque index).
pub const GLYPH_WORD: u16 = 0x0EEE;

/// RGB modulation for flight captions ([`Ink::Caption`]).
///
/// While CRAM is live, scales baked `$0EEE` glyph pixels to the live word at
/// [`TEXT_COLOUR_SLOT`] (`$005E / 2`). When CRAM is absent or not live, keeps
/// `crawl` so a pack without live CRAM draws with the layer's own colour.
#[must_use]
pub fn caption_colour(cram: Option<&CramState>, crawl: [f32; 3]) -> [f32; 3] {
    match cram {
        Some(cram) if cram.live() => {
            let word = cram_rgb(cram.words()[TEXT_COLOUR_SLOT]);
            let baked = cram_rgb(GLYPH_WORD);
            [0, 1, 2].map(|index| f32::from(word[index]) / f32::from(baked[index]))
        }
        _ => crawl,
    }
}

/// Decoded `dialogue/font.png` pixels shared by all [`TextPlane`] ink modes.
///
/// Always carries a straight-alpha baked RGBA8 [`Sheet`] (for [`Ink::Crawl`]
/// and [`Ink::Caption`]) and additionally carries per-pixel `[index, alpha]`
/// pairs when decoded from an 8-bit indexed PNG (for live CRAM [`Ink::Line`]
/// draws).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextFont {
    baked: Sheet,
    indexed: Option<Box<[[u8; 2]]>>,
}

impl TextFont {
    /// Wraps an already-decoded straight-alpha RGBA8 font sheet with no live
    /// palette indices (for non-indexed mod art or engine decoder fallbacks).
    #[must_use]
    pub fn from_baked(baked: Sheet) -> Self {
        Self {
            baked,
            indexed: None,
        }
    }

    /// Decodes an 8-bit non-interlaced PNG once into a baked RGBA8 [`Sheet`]
    /// plus per-pixel `[index, alpha]` pairs when colour type 3 (indexed),
    /// preserving full 8-bit `tRNS` alpha.
    pub fn decode_png(bytes: &[u8]) -> Result<Self, ArtError> {
        let image = png::decode(bytes).map_err(|error| ArtError(error.0))?;
        let indexed = if image.colour == 3 {
            if image.width == 0 || image.height == 0 {
                return Err(ArtError(format!(
                    "text font has invalid dimensions {}x{}",
                    image.width, image.height
                )));
            }
            let palette = validate_indexed_chunks("text font", image.plte, image.trns)?;
            if let Some(&bad) = image
                .pixels
                .iter()
                .find(|&&index| usize::from(index) >= palette.len())
            {
                return Err(ArtError(format!(
                    "text font references palette index {bad} out of {}",
                    palette.len()
                )));
            }
            let pairs: Box<[[u8; 2]]> = image
                .pixels
                .iter()
                .map(|&index| {
                    let alpha = image.trns.get(usize::from(index)).copied().unwrap_or(255);
                    [index, alpha]
                })
                .collect();
            Some(pairs)
        } else {
            None
        };
        let baked = rgba_from_png("text font", image)?;
        Ok(Self { baked, indexed })
    }

    /// Reads and decodes `path` from `pack`.
    pub fn read_pack(pack: &PackOverlay, path: &str) -> Result<Self, ArtError> {
        let bytes = pack
            .read_asset_bytes(path)
            .map_err(|error| ArtError(format!("{path}: {error}")))?;
        Self::decode_png(&bytes).map_err(|error| ArtError(format!("{path}: {error}")))
    }

    /// Straight-alpha baked RGBA8 font sheet.
    #[must_use]
    pub fn baked(&self) -> &Sheet {
        &self.baked
    }

    /// Whether the decoded font carries palette indices for live CRAM
    /// [`Ink::Line`] draws.
    #[must_use]
    pub fn is_indexed(&self) -> bool {
        self.indexed.is_some()
    }

    #[must_use]
    fn byte_len(&self) -> usize {
        self.baked.rgba().len() + self.indexed.as_ref().map_or(0, |pixels| pixels.len() * 2)
    }
}

/// On-demand loader for `dialogue/font.png` used by [`TextPlaneRenderer`].
///
/// Returning `Ok(None)` marks the font unavailable for the current visibility
/// span without retrying every frame; returning `Err` aborts the draw
/// atomically.
pub trait TextFontSource {
    fn load_text_font(&mut self, path: &str) -> Result<Option<TextFont>, ArtError>;
}

impl TextFontSource for PackOverlay {
    fn load_text_font(&mut self, path: &str) -> Result<Option<TextFont>, ArtError> {
        TextFont::read_pack(self, path).map(Some)
    }
}

impl TextFontSource for &PackOverlay {
    fn load_text_font(&mut self, path: &str) -> Result<Option<TextFont>, ArtError> {
        TextFont::read_pack(self, path).map(Some)
    }
}

impl<T: TextFontSource + ?Sized> TextFontSource for &mut T {
    fn load_text_font(&mut self, path: &str) -> Result<Option<TextFont>, ArtError> {
        (**self).load_text_font(path)
    }
}

#[derive(Debug)]
enum ResidentFont {
    Loaded { font: TextFont, revision: u64 },
    Unavailable,
}

type LineLut = [Option<[u8; 3]>; 16];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LinePaletteKey {
    Unused,
    Unlit,
    Live([u16; 16]),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DrawKey {
    config_revision: u64,
    font_revision: u64,
    blits: Vec<TextBlit>,
    crawl_bits: Option<[u32; 3]>,
    caption_bits: Option<[u32; 3]>,
    line_palettes: [LinePaletteKey; 4],
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum DrawnState {
    Hidden(DrawKey),
    Surface(DrawKey),
}

struct DrawPlan {
    blits: Vec<TextBlit>,
    crawl: [f32; 3],
    caption: [f32; 3],
    has_crawl: bool,
    has_caption: bool,
    has_live_line: bool,
    line_palettes: [LinePaletteKey; 4],
}

impl DrawPlan {
    fn build(
        set: &DialogueSet,
        plane: &TextPlane,
        caption_text: Option<&str>,
        cram: Option<&CramState>,
    ) -> Self {
        let blits: Vec<TextBlit> = plane.glyphs(set, caption_text).collect();
        let crawl = plane.colour();
        let caption = caption_colour(cram, crawl);
        let live_words = cram.filter(|state| state.live()).map(CramState::words);
        let mut has_crawl = false;
        let mut has_caption = false;
        let mut has_live_line = false;
        let mut line_palettes = [LinePaletteKey::Unused; 4];
        for blit in &blits {
            match blit.ink {
                Ink::Crawl => has_crawl = true,
                Ink::Caption => has_caption = true,
                Ink::Line(line) => {
                    let index = usize::from(line & 3);
                    if line_palettes[index] == LinePaletteKey::Unused {
                        line_palettes[index] = match live_words {
                            Some(all) => {
                                has_live_line = true;
                                LinePaletteKey::Live(all.as_chunks::<16>().0[index])
                            }
                            None => LinePaletteKey::Unlit,
                        };
                    }
                }
            }
        }
        Self {
            blits,
            crawl,
            caption,
            has_crawl,
            has_caption,
            has_live_line,
            line_palettes,
        }
    }

    fn any_drawable_without_font(&self) -> bool {
        self.has_crawl || self.has_caption || self.has_live_line
    }

    fn any_drawable_with_indexed(&self, is_indexed: bool) -> bool {
        self.has_crawl || self.has_caption || (self.has_live_line && is_indexed)
    }

    fn into_key(self, config_revision: u64, font_revision: u64) -> DrawKey {
        DrawKey {
            config_revision,
            font_revision,
            blits: self.blits,
            crawl_bits: self.has_crawl.then(|| canonical_rgb_bits(self.crawl)),
            caption_bits: self.has_caption.then(|| canonical_rgb_bits(self.caption)),
            line_palettes: self.line_palettes,
        }
    }
}

fn canonical_rgb_bits(rgb: [f32; 3]) -> [u32; 3] {
    rgb.map(|channel| {
        if channel == 0.0 {
            0.0_f32.to_bits()
        } else {
            channel.to_bits()
        }
    })
}

/// Reusable engine-free rasterizer and redraw cache for [`TextPlane`] and
/// flight captions over a transparent 320×224 [`Surface`].
///
/// Registers compact [`DialogueSet`] metadata only, loads font pixels lazily
/// through [`TextFontSource`] when visible, skips repaints when visible blits
/// and tracked palette/crawl colours are unchanged, and immediately drops
/// resident font art and surfaces on hide, invalidation or reconfiguration.
#[derive(Debug, Default)]
pub struct TextPlaneRenderer {
    set: Option<DialogueSet>,
    resident_font: Option<ResidentFont>,
    config_revision: u64,
    next_font_revision: u64,
    surface: Option<Surface>,
    last_draw: Option<DrawnState>,
}

impl TextPlaneRenderer {
    /// Registers (or replaces) compact dialogue font metadata without decoding
    /// pixels. Drops any previously resident font and surface immediately.
    pub fn configure(&mut self, set: DialogueSet) {
        self.set = Some(set);
        self.resident_font = None;
        self.surface = None;
        self.last_draw = None;
        self.config_revision += 1;
    }

    /// Drops resident font art and the reusable surface (for pack/mod reloads)
    /// while preserving registered [`DialogueSet`] metadata.
    pub fn invalidate(&mut self) {
        self.resident_font = None;
        self.surface = None;
        self.last_draw = None;
        self.config_revision += 1;
    }

    /// Immediately drops resident font art, the reusable surface and cached
    /// draw state while preserving registered [`DialogueSet`] metadata.
    pub fn clear_residency(&mut self) {
        self.resident_font = None;
        self.surface = None;
        self.last_draw = None;
    }

    /// Pixel buffers currently held in memory by this text-plane renderer.
    #[must_use]
    pub fn residency(&self) -> PlaneResidency {
        let (images, image_bytes) = match self.resident_font.as_ref() {
            Some(ResidentFont::Loaded { font, .. }) => (1, font.byte_len()),
            Some(ResidentFont::Unavailable) | None => (0, 0),
        };
        PlaneResidency {
            images,
            image_bytes,
            surface_bytes: self.surface.as_ref().map_or(0, |s| s.rgba().len()),
        }
    }

    fn current_font_revision(&self) -> u64 {
        match self.resident_font.as_ref() {
            Some(ResidentFont::Loaded { revision, .. }) => *revision,
            Some(ResidentFont::Unavailable) | None => 0,
        }
    }

    /// Whether a redraw is needed for `(plane, caption, cram)` compared with
    /// the last completed [`Self::sync`]. Read-only and never loads font art.
    #[must_use]
    pub fn needs_redraw(
        &self,
        plane: &TextPlane,
        caption: Option<&str>,
        cram: Option<&CramState>,
    ) -> bool {
        let Some(set) = self.set.as_ref() else {
            return false;
        };
        if !plane.has_visible_content(caption) {
            return self.surface.is_some() || self.resident_font.is_some();
        }
        let plan = DrawPlan::build(set, plane, caption, cram);
        let key = plan.into_key(self.config_revision, self.current_font_revision());
        match self.last_draw.as_ref() {
            Some(DrawnState::Surface(prev)) => self.surface.is_none() || *prev != key,
            Some(DrawnState::Hidden(prev)) => *prev != key,
            None => true,
        }
    }

    /// Reconciles residency and redraw state against observed `(plane, caption,
    /// cram)`. Immediately drops resident font art and the reusable surface
    /// when nothing is visible.
    ///
    /// Returns `(visible, needs_redraw)`.
    pub fn reconcile(
        &mut self,
        plane: &TextPlane,
        caption: Option<&str>,
        cram: Option<&CramState>,
    ) -> (bool, bool) {
        if !plane.has_visible_content(caption) {
            let had_surface = self.surface.is_some();
            self.clear_residency();
            return (false, had_surface);
        }
        (true, self.needs_redraw(plane, caption, cram))
    }

    fn resolve_font(
        &mut self,
        source: &mut impl TextFontSource,
    ) -> Result<Option<(u64, bool)>, ArtError> {
        let Some(path) = self.set.as_ref().map(|set| set.font.png.as_str()) else {
            return Ok(None);
        };
        if self.resident_font.is_none() {
            let loaded = match source.load_text_font(path)? {
                Some(font) => {
                    self.next_font_revision += 1;
                    ResidentFont::Loaded {
                        font,
                        revision: self.next_font_revision,
                    }
                }
                None => ResidentFont::Unavailable,
            };
            self.resident_font = Some(loaded);
        }
        Ok(match self.resident_font.as_ref() {
            Some(ResidentFont::Loaded { font, revision }) => Some((*revision, font.is_indexed())),
            Some(ResidentFont::Unavailable) | None => None,
        })
    }

    /// Composites visible text blits in retail order (plane cells row-major,
    /// then flight caption last) over `surface` without clearing it first.
    ///
    /// Returns whether any blit drew. On error, `surface` is left untouched.
    /// Does not modify the cached [`Self::sync`] surface or draw key.
    pub fn paint_over(
        &mut self,
        plane: &TextPlane,
        caption: Option<&str>,
        cram: Option<&CramState>,
        surface: &mut Surface,
        mut source: impl TextFontSource,
    ) -> Result<bool, ArtError> {
        if !plane.has_visible_content(caption) {
            return Ok(false);
        }
        let plan = {
            let Some(set) = self.set.as_ref() else {
                return Ok(false);
            };
            DrawPlan::build(set, plane, caption, cram)
        };
        if !plan.any_drawable_without_font() {
            return Ok(false);
        }
        let Some((_, is_indexed)) = self.resolve_font(&mut source)? else {
            return Ok(false);
        };
        if !plan.any_drawable_with_indexed(is_indexed) {
            return Ok(false);
        }
        let Some(ResidentFont::Loaded { font, .. }) = self.resident_font.as_ref() else {
            unreachable!("font resolved above");
        };
        rasterize_blits(&plan.blits, font, plan.crawl, plan.caption, cram, surface)
    }

    /// Clears `surface` and composites visible text blits in retail order.
    ///
    /// Returns whether any blit drew. On error, `surface` stays cleanly
    /// cleared. Does not modify the cached [`Self::sync`] surface or draw key.
    pub fn paint(
        &mut self,
        plane: &TextPlane,
        caption: Option<&str>,
        cram: Option<&CramState>,
        surface: &mut Surface,
        source: impl TextFontSource,
    ) -> Result<bool, ArtError> {
        surface.clear();
        self.paint_over(plane, caption, cram, surface, source)
    }

    /// Synchronizes the reusable internal 320×224 [`Surface`] for `(plane,
    /// caption, cram)`, skipping repaints when unchanged. Clears cached draw
    /// state and drops the surface on error or hide so stale pixels are never
    /// reused.
    pub fn sync(
        &mut self,
        plane: &TextPlane,
        caption: Option<&str>,
        cram: Option<&CramState>,
        mut source: impl TextFontSource,
    ) -> Result<PlaneStatus<'_>, ArtError> {
        if !plane.has_visible_content(caption) {
            self.clear_residency();
            return Ok(PlaneStatus::Hidden);
        }
        let plan = {
            let Some(set) = self.set.as_ref() else {
                self.clear_residency();
                return Ok(PlaneStatus::Hidden);
            };
            DrawPlan::build(set, plane, caption, cram)
        };
        if !plan.any_drawable_without_font() {
            self.resident_font = None;
            self.surface = None;
            let key = plan.into_key(self.config_revision, 0);
            self.last_draw = Some(DrawnState::Hidden(key));
            return Ok(PlaneStatus::Hidden);
        }
        let resolved = match self.resolve_font(&mut source) {
            Ok(resolved) => resolved,
            Err(error) => {
                self.resident_font = None;
                self.surface = None;
                self.last_draw = None;
                return Err(error);
            }
        };
        let Some((font_revision, is_indexed)) = resolved else {
            self.surface = None;
            let key = plan.into_key(self.config_revision, 0);
            self.last_draw = Some(DrawnState::Hidden(key));
            return Ok(PlaneStatus::Hidden);
        };
        if !plan.any_drawable_with_indexed(is_indexed) {
            self.surface = None;
            let key = plan.into_key(self.config_revision, font_revision);
            self.last_draw = Some(DrawnState::Hidden(key));
            return Ok(PlaneStatus::Hidden);
        }
        let crawl = plan.crawl;
        let caption_rgb = plan.caption;
        let key = plan.into_key(self.config_revision, font_revision);
        let unchanged = self.surface.is_some()
            && self.last_draw.as_ref().is_some_and(
                |prev| matches!(prev, DrawnState::Surface(prev_key) if *prev_key == key),
            );
        if unchanged {
            return Ok(PlaneStatus::Ready {
                surface: self.surface.as_ref().expect("checked above"),
                changed: false,
            });
        }
        let live_cram = cram.filter(|state| state.live());
        let Some(ResidentFont::Loaded { font, .. }) = self.resident_font.as_ref() else {
            unreachable!("font resolved above");
        };
        if let Err(error) = validate_blits(&key.blits, font, live_cram) {
            self.surface = None;
            self.last_draw = None;
            return Err(error);
        }
        let surface = self.surface.get_or_insert_with(Surface::default);
        surface.clear();
        rasterize_validated_blits(&key.blits, font, crawl, caption_rgb, live_cram, surface);
        self.last_draw = Some(DrawnState::Surface(key));
        Ok(PlaneStatus::Ready {
            surface: self.surface.as_ref().expect("inserted above"),
            changed: true,
        })
    }
}

fn validate_blits(
    blits: &[TextBlit],
    font: &TextFont,
    live_cram: Option<&CramState>,
) -> Result<(), ArtError> {
    for blit in blits {
        let drawable = match blit.ink {
            Ink::Crawl | Ink::Caption => true,
            Ink::Line(_) => live_cram.is_some() && font.is_indexed(),
        };
        if drawable
            && (!font.baked.contains(blit.src)
                || blit.dest.width != blit.src.width
                || blit.dest.height != blit.src.height)
        {
            return Err(ArtError(format!(
                "text glyph blit {} -> {} outside font sheet {}",
                blit.src,
                blit.dest,
                font.baked.bounds()
            )));
        }
    }
    Ok(())
}

fn rasterize_blits(
    blits: &[TextBlit],
    font: &TextFont,
    crawl: [f32; 3],
    caption: [f32; 3],
    cram: Option<&CramState>,
    surface: &mut Surface,
) -> Result<bool, ArtError> {
    let live_cram = cram.filter(|state| state.live());
    validate_blits(blits, font, live_cram)?;
    Ok(rasterize_validated_blits(
        blits, font, crawl, caption, live_cram, surface,
    ))
}

fn rasterize_validated_blits(
    blits: &[TextBlit],
    font: &TextFont,
    crawl: [f32; 3],
    caption: [f32; 3],
    live_cram: Option<&CramState>,
    surface: &mut Surface,
) -> bool {
    let line_luts: Option<[LineLut; 4]> =
        live_cram.map(|state| std::array::from_fn(|line| line_lut(state, line as u8)));
    let sheet_width = font.baked.bounds().width as usize;
    let mut drew = false;
    for blit in blits {
        match blit.ink {
            Ink::Crawl => {
                blit_glyph_modulated(surface, &font.baked, blit.src, blit.dest, crawl);
                drew = true;
            }
            Ink::Caption => {
                blit_glyph_modulated(surface, &font.baked, blit.src, blit.dest, caption);
                drew = true;
            }
            Ink::Line(line) => {
                if let (Some(luts), Some(indexed)) = (line_luts.as_ref(), font.indexed.as_deref()) {
                    blit_glyph_indexed(
                        surface,
                        indexed,
                        sheet_width,
                        blit.src,
                        blit.dest,
                        &luts[usize::from(line & 3)],
                    );
                    drew = true;
                }
            }
        }
    }
    drew
}

fn line_lut(cram: &CramState, line: u8) -> LineLut {
    let layout = IndexLayout::Line(line);
    std::array::from_fn(|index| {
        layout
            .slot(index as u8)
            .and_then(|slot| cram.words().get(slot).copied())
            .map(cram_rgb)
    })
}

fn modulate_channel(channel: u8, factor: f32) -> u8 {
    (f32::from(channel) * factor).round().clamp(0.0, 255.0) as u8
}

fn visible_rect(dest: Rect) -> Option<(i64, i64, i64, i64)> {
    let x0 = i64::from(dest.x).max(0);
    let y0 = i64::from(dest.y).max(0);
    let x1 = (i64::from(dest.x) + i64::from(dest.width)).min(WIDTH as i64);
    let y1 = (i64::from(dest.y) + i64::from(dest.height)).min(HEIGHT as i64);
    (x0 < x1 && y0 < y1).then_some((x0, y0, x1, y1))
}

fn blit_glyph_modulated(
    surface: &mut Surface,
    sheet: &Sheet,
    src: Rect,
    dest: Rect,
    factor: [f32; 3],
) {
    let Some((x0, y0, x1, y1)) = visible_rect(dest) else {
        return;
    };
    let sheet_width = sheet.bounds().width as usize;
    let src_pixels = sheet.rgba().as_chunks::<4>().0;
    let dst_pixels = surface.pixels_mut();
    for y in y0..y1 {
        let sy = (i64::from(src.y) + (y - i64::from(dest.y))) as usize;
        let dy = y as usize;
        for x in x0..x1 {
            let sx = (i64::from(src.x) + (x - i64::from(dest.x))) as usize;
            let [r, g, b, a] = src_pixels[sy * sheet_width + sx];
            if a == 0 {
                continue;
            }
            let tinted = [
                modulate_channel(r, factor[0]),
                modulate_channel(g, factor[1]),
                modulate_channel(b, factor[2]),
                a,
            ];
            over(&mut dst_pixels[dy * WIDTH + x as usize], tinted);
        }
    }
}

fn blit_glyph_indexed(
    surface: &mut Surface,
    indexed: &[[u8; 2]],
    sheet_width: usize,
    src: Rect,
    dest: Rect,
    lut: &LineLut,
) {
    let Some((x0, y0, x1, y1)) = visible_rect(dest) else {
        return;
    };
    let dst_pixels = surface.pixels_mut();
    for y in y0..y1 {
        let sy = (i64::from(src.y) + (y - i64::from(dest.y))) as usize;
        let dy = y as usize;
        for x in x0..x1 {
            let sx = (i64::from(src.x) + (x - i64::from(dest.x))) as usize;
            let [index, alpha] = indexed[sy * sheet_width + sx];
            if alpha == 0 {
                continue;
            }
            if let Some(Some([r, g, b])) = lut.get(usize::from(index)) {
                over(
                    &mut dst_pixels[dy * WIDTH + x as usize],
                    [*r, *g, *b, alpha],
                );
            }
        }
    }
}
