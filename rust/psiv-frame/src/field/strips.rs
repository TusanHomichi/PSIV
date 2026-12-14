//! Decoded sprite strips for the software field layer ([`crate::field`]).
//!
//! Shares `psiv-godot`'s (`view.rs`, `cram_art.rs`, `cutscene/manifest.rs`)
//! strip loading and fallback rules:
//! - Non-indexed 8-bit PNGs (colour types 0, 2, 4 or 6, honoring `tRNS`) decode
//!   via [`rgba_from_png`] to baked straight-alpha RGBA8 ([`Sheet`]) and always
//!   draw their baked colours, independent of live CRAM (`is_baked_png`).
//! - 8-bit indexed PNGs (colour type 3) on a live palette with a valid CRAM
//!   line (`0..4`) decode as live indices ([`Indexed`]), refusing partial
//!   `tRNS` alpha and opaque indices past 15 rather than silently falling back
//!   to baked colours or dropping pixels.
//! - 8-bit indexed PNGs when CRAM is not live draw their baked PNG palette and
//!   `tRNS` alpha (preserving partial `tRNS` alpha in [`Sheet`]).
//! - Unlined indexed PNGs (`cram_line` absent or `>= 4`) on a live palette stay
//!   refused in strict verification mode and fall back to baked PNG colours in
//!   live presentation mode while withholding strict coverage.

use std::cmp::Ordering;
use std::collections::BTreeMap;

use psiv_core::CameraEdges;
use psiv_core::palette::PALETTE_WORDS;
use psiv_data::color::IndexLayout;
use psiv_data::{PackOverlay, Sheet as SpriteSheet};
use psiv_pack::png;
use psiv_runtime::Runtime;

use super::actors::{TemporarySheetSpec, TemporarySheets};
use super::order::{self, FieldSpriteOrder, compare_sprites, feet_y, z_index};
use super::{FieldSprite, RenderMode};
use crate::frame::{FieldTarget, HEIGHT, Layer, WIDTH};
use crate::indexed::{Indexed, rgba_from_png};
use crate::map::picture_shows_in;
use crate::software::{ArtError, Unsupported};
use crate::surface::Sheet;

/// The sheets a set of field sprites draws, decoded once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpriteStrips {
    pub(super) strips: BTreeMap<String, Strip>,
}

/// Decoded pixel storage for one field sprite strip.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum StripPicture {
    /// 8-bit indexed PNG with binary `tRNS`: draws via `Strip::line` while
    /// CRAM is live, or from its own PNG palette when unlit (or unlined in
    /// presentation mode).
    Indexed(Indexed),
    /// Non-indexed 8-bit PNG (colour types 0, 2, 4 or 6, honoring `tRNS`),
    /// always drawn in baked straight-alpha RGBA8 regardless of live CRAM.
    Baked(Sheet),
    /// 8-bit indexed PNG with partial `tRNS` alpha, expanded to straight-alpha
    /// RGBA8 when drawn baked (unlit CRAM, or unlined in presentation mode).
    BakedIndexed(Sheet),
}

impl StripPicture {
    pub(super) fn width(&self) -> usize {
        match self {
            Self::Indexed(picture) => picture.width,
            Self::Baked(sheet) | Self::BakedIndexed(sheet) => sheet.bounds().width as usize,
        }
    }

    pub(super) fn height(&self) -> usize {
        match self {
            Self::Indexed(picture) => picture.height,
            Self::Baked(sheet) | Self::BakedIndexed(sheet) => sheet.bounds().height as usize,
        }
    }

    pub(super) fn byte_size(&self) -> usize {
        match self {
            Self::Indexed(picture) => {
                picture.index.len() + picture.opaque.len() + picture.palette.len() * 3
            }
            Self::Baked(sheet) | Self::BakedIndexed(sheet) => sheet.rgba().len(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Strip {
    pub(super) picture: StripPicture,
    /// The CRAM line (`0..4`) its indices draw on, when the record names one.
    pub(super) line: Option<u8>,
    pub(super) frame_count: i32,
    /// One frame's width and height.
    pub(super) frame: (i32, i32),
}

impl Strip {
    pub(super) fn byte_size(&self) -> usize {
        self.picture.byte_size()
    }

    /// Valid CRAM line (`0..4`), normalizing out-of-range lines (`>= 4`) to
    /// `None` (matching `Sheet::cram_line` and `TemporaryObjectRecord::layout`).
    fn valid_line(&self) -> Option<u8> {
        self.line.filter(|&line| line < 4)
    }

    /// Whether this strip came from an indexed PNG whose record names no valid
    /// CRAM line (`0..4`).
    pub(super) fn is_unlined_indexed(&self) -> bool {
        self.valid_line().is_none()
            && matches!(
                self.picture,
                StripPicture::Indexed(_) | StripPicture::BakedIndexed(_)
            )
    }

    /// The CRAM line (`0..4`) this strip reads while CRAM is live, or `None`
    /// when its pixels are baked and never depend on CRAM.
    pub(super) fn live_cram_line(&self) -> Option<u8> {
        match &self.picture {
            StripPicture::Indexed(_) => self.valid_line(),
            StripPicture::Baked(_) | StripPicture::BakedIndexed(_) => None,
        }
    }
}

impl SpriteStrips {
    pub(super) fn new() -> Self {
        Self {
            strips: BTreeMap::new(),
        }
    }

    pub(super) fn clear(&mut self) {
        self.strips.clear();
    }

    pub(super) fn len(&self) -> usize {
        self.strips.len()
    }

    pub(super) fn byte_size(&self) -> usize {
        self.strips.values().map(Strip::byte_size).sum()
    }

    pub(super) fn is_unlined_indexed(&self, sheet: &str) -> bool {
        self.strips
            .get(sheet)
            .is_some_and(Strip::is_unlined_indexed)
    }

    pub(super) fn live_cram_line(&self, sheet: &str) -> Option<u8> {
        self.strips.get(sheet).and_then(Strip::live_cram_line)
    }

    /// Decodes the strips of `sprites`' sheets through `pack`.
    ///
    /// # Errors
    ///
    /// A sheet the pack does not have, a strip that will not decode or violates
    /// live-indexed palette/alpha limits, or that is narrower than its frames.
    pub fn load(
        runtime: &Runtime,
        pack: &PackOverlay,
        sprites: &[FieldSprite],
    ) -> Result<SpriteStrips, Unsupported> {
        Self::load_with_temporary(runtime, pack, sprites, &TemporarySheets::default())
    }

    /// Decodes the strips of `sprites`' sheets through `pack`, resolving both
    /// regular map sheets and packed temporary sheets (`presentation/panels.json`).
    ///
    /// # Errors
    ///
    /// As [`Self::load`], plus non-positive temporary frame sizes or a
    /// temporary strip smaller than one frame.
    pub fn load_with_temporary(
        runtime: &Runtime,
        pack: &PackOverlay,
        sprites: &[FieldSprite],
        temporary: &TemporarySheets,
    ) -> Result<SpriteStrips, Unsupported> {
        let live = runtime.cram().live;
        let mut strips = BTreeMap::new();
        for sprite in sprites {
            if strips.contains_key(&sprite.sheet) {
                continue;
            }
            let strip = if let Some(spec) = temporary.by_sheet_id(&sprite.sheet) {
                load_temporary_strip(pack, spec, live)?
            } else {
                let sheet = runtime
                    .data()
                    .sheet(&sprite.sheet)
                    .ok_or_else(|| Unsupported::Art(format!("sheet {}", sprite.sheet)))?;
                load_sheet_strip(pack, sheet, live)?
            };
            strips.insert(sprite.sheet.clone(), strip);
        }
        Ok(SpriteStrips { strips })
    }

    /// The straight-alpha RGBA8 pixel of `sprite`'s frame at strip coordinates
    /// `(sx, sy)`, or `None` where it is completely transparent (`alpha == 0`
    /// or colour 0 on a live CRAM line).
    fn colour(
        &self,
        sprite: &FieldSprite,
        strip: &Strip,
        (sx, sy): (usize, usize),
        words: &[u16; PALETTE_WORDS],
        live: bool,
        allow_unlined_live: bool,
    ) -> Result<Option<[u8; 4]>, Unsupported> {
        match &strip.picture {
            StripPicture::Baked(sheet) => {
                let width = sheet.bounds().width as usize;
                let pixel = sheet.rgba().as_chunks::<4>().0[sy * width + sx];
                Ok((pixel[3] != 0).then_some(pixel))
            }
            StripPicture::BakedIndexed(sheet) => {
                if live {
                    if strip.valid_line().is_some() {
                        return Err(Unsupported::Art(format!(
                            "sheet {}: baked indexed strip cannot draw on a live CRAM line",
                            sprite.sheet
                        )));
                    }
                    if !allow_unlined_live {
                        return Err(Unsupported::Art(format!(
                            "sheet {}, which names no CRAM line, on a live palette",
                            sprite.sheet
                        )));
                    }
                }
                let width = sheet.bounds().width as usize;
                let pixel = sheet.rgba().as_chunks::<4>().0[sy * width + sx];
                Ok((pixel[3] != 0).then_some(pixel))
            }
            StripPicture::Indexed(picture) => {
                let at = sy * picture.width + sx;
                if !picture.opaque[at] {
                    return Ok(None);
                }
                let index = picture.index[at];
                if !live {
                    let [r, g, b] = picture.palette[usize::from(index)];
                    return Ok(Some([r, g, b, 255]));
                }
                let Some(line) = strip.valid_line() else {
                    if allow_unlined_live {
                        let [r, g, b] = picture.palette[usize::from(index)];
                        return Ok(Some([r, g, b, 255]));
                    }
                    return Err(Unsupported::Art(format!(
                        "sheet {}, which names no CRAM line, on a live palette",
                        sprite.sheet
                    )));
                };
                if index > 15 {
                    return Err(Unsupported::Art(format!(
                        "sheet {}: index {index}, past its CRAM line",
                        sprite.sheet
                    )));
                }
                Ok(IndexLayout::Line(line).slot(index).map(|slot| {
                    let [r, g, b] = psiv_data::color::cram_rgb(words[slot]);
                    [r, g, b, 255]
                }))
            }
        }
    }

    /// Draws `sprite`'s pixels into `layer` over whatever is there: opaque
    /// pixels overwrite and cover, transparent pixels leave lower pixels
    /// alone, and partial-alpha baked pixels leave that pixel uncovered. A
    /// withheld sprite draws nothing.
    ///
    /// # Errors
    ///
    /// Its sheet is not one of these, its frame is not the sheet's, or its
    /// indexed art draws a colour past its CRAM line or on no line at all
    /// while the palette is live.
    pub fn draw(
        &self,
        layer: &mut Layer,
        sprite: &FieldSprite,
        words: &[u16; PALETTE_WORDS],
        live: bool,
    ) -> Result<(), Unsupported> {
        self.each_pixel_in(sprite, words, live, false, (WIDTH, HEIGHT), |x, y, rgba| {
            layer.put_rgba(x, y, rgba);
        })
    }

    /// Calls `put` with every non-transparent straight-alpha RGBA8 pixel of
    /// `sprite` clipped to `viewport`.
    pub(super) fn each_pixel_in(
        &self,
        sprite: &FieldSprite,
        words: &[u16; PALETTE_WORDS],
        live: bool,
        allow_unlined_live: bool,
        viewport: (usize, usize),
        mut put: impl FnMut(i32, i32, [u8; 4]),
    ) -> Result<(), Unsupported> {
        let Some(frame) = sprite.frame else {
            return Ok(());
        };
        let strip = self
            .strips
            .get(&sprite.sheet)
            .ok_or_else(|| Unsupported::Art(format!("sheet {}, not loaded", sprite.sheet)))?;
        let (width, height) = strip.frame;
        if !(0..strip.frame_count).contains(&frame)
            || (sprite.rect.width, sprite.rect.height) != (width, height)
        {
            return Err(Unsupported::Art(format!(
                "frame {frame} of sheet {} at {}",
                sprite.sheet, sprite.rect
            )));
        }
        if live {
            if matches!(strip.picture, StripPicture::BakedIndexed(_))
                && strip.valid_line().is_some()
            {
                return Err(Unsupported::Art(format!(
                    "sheet {}: baked indexed strip cannot draw on a live CRAM line",
                    sprite.sheet
                )));
            }
            if !allow_unlined_live && strip.is_unlined_indexed() {
                return Err(Unsupported::Art(format!(
                    "sheet {}, which names no CRAM line, on a live palette",
                    sprite.sheet
                )));
            }
        }
        if width <= 0 || height <= 0 {
            return Ok(());
        }
        let vp_w = viewport.0 as i64;
        let vp_h = viewport.1 as i64;
        let rect_x = i64::from(sprite.rect.x);
        let rect_y = i64::from(sprite.rect.y);
        let dy_start = (-rect_y).clamp(0, i64::from(height)) as i32;
        let dy_end = (vp_h - rect_y).clamp(0, i64::from(height)) as i32;
        let dx_start = (-rect_x).clamp(0, i64::from(width)) as i32;
        let dx_end = (vp_w - rect_x).clamp(0, i64::from(width)) as i32;
        if dy_start >= dy_end || dx_start >= dx_end {
            return Ok(());
        }
        let frame_x = frame as usize * width as usize;
        for dy in dy_start..dy_end {
            let y = (rect_y + i64::from(dy)) as i32;
            for dx in dx_start..dx_end {
                let x = (rect_x + i64::from(dx)) as i32;
                // Inside the strip: `load` checked its frames fit.
                let source = (frame_x + dx as usize, dy as usize);
                if let Some(rgba) =
                    self.colour(sprite, strip, source, words, live, allow_unlined_live)?
                {
                    put(x, y, rgba);
                }
            }
        }
        Ok(())
    }
}

fn first_index_past_sprite_line(picture: &Indexed) -> Option<u8> {
    picture
        .index
        .iter()
        .zip(&picture.opaque)
        .find_map(|(&index, &opaque)| (opaque && index > 15).then_some(index))
}

/// Decodes one 8-bit non-interlaced strip PNG using `psiv-godot`'s
/// live-indexed vs baked-RGBA rules, reusing [`Indexed::from_png`] and
/// [`rgba_from_png`].
pub(super) fn decode_strip_picture(
    path: &str,
    data: &[u8],
    wants_live: bool,
) -> Result<StripPicture, ArtError> {
    let image = png::decode(data).map_err(|error| ArtError(format!("{path}: {}", error.0)))?;
    match image.colour {
        3 => {
            let has_partial_alpha = image.trns.iter().any(|&alpha| alpha != 0 && alpha != 255);
            if wants_live || !has_partial_alpha {
                let indexed = Indexed::from_png(path, image)?;
                if wants_live && let Some(index) = first_index_past_sprite_line(&indexed) {
                    return Err(ArtError(format!(
                        "{path}: index {index}, past its CRAM line"
                    )));
                }
                Ok(StripPicture::Indexed(indexed))
            } else {
                Ok(StripPicture::BakedIndexed(rgba_from_png(path, image)?))
            }
        }
        _ => Ok(StripPicture::Baked(rgba_from_png(path, image)?)),
    }
}

fn read_strip_picture(
    pack: &PackOverlay,
    path: &str,
    wants_live: bool,
) -> Result<StripPicture, Unsupported> {
    let data = pack
        .read_asset_bytes(path)
        .map_err(|error| Unsupported::Art(format!("{path}: {error}")))?;
    decode_strip_picture(path, &data, wants_live).map_err(|error| Unsupported::Art(error.0))
}

pub(super) fn load_sheet_strip(
    pack: &PackOverlay,
    sheet: &SpriteSheet,
    live: bool,
) -> Result<Strip, Unsupported> {
    let line = sheet.cram_line();
    let picture = read_strip_picture(pack, &sheet.png, live && line.is_some())?;
    let wide = sheet
        .frame_count
        .checked_mul(sheet.frame_width)
        .and_then(|width| usize::try_from(width).ok());
    let tall = usize::try_from(sheet.frame_height).ok();
    if wide.is_none_or(|wide| wide > picture.width())
        || tall.is_none_or(|tall| tall > picture.height())
    {
        return Err(Unsupported::Art(format!(
            "{}, narrower than its {} frames",
            sheet.png, sheet.frame_count
        )));
    }
    let frame_count = i32::try_from(sheet.frame_count)
        .map_err(|_| Unsupported::Art(format!("{}: frame count overflow", sheet.png)))?;
    let frame_width = i32::try_from(sheet.frame_width)
        .map_err(|_| Unsupported::Art(format!("{}: frame width overflow", sheet.png)))?;
    let frame_height = i32::try_from(sheet.frame_height)
        .map_err(|_| Unsupported::Art(format!("{}: frame height overflow", sheet.png)))?;
    Ok(Strip {
        picture,
        line,
        frame_count,
        frame: (frame_width, frame_height),
    })
}

pub(super) fn load_temporary_strip(
    pack: &PackOverlay,
    spec: &TemporarySheetSpec,
    live: bool,
) -> Result<Strip, Unsupported> {
    if spec.frame_width <= 0 || spec.frame_height <= 0 {
        return Err(Unsupported::Art(format!(
            "{}: non-positive frame dimensions {}x{}",
            spec.png, spec.frame_width, spec.frame_height
        )));
    }
    let line = spec.cram_line.filter(|&line| line < 4);
    let picture = read_strip_picture(pack, &spec.png, live && line.is_some())?;
    let frame_width = spec.frame_width as usize;
    let frame_height = spec.frame_height as usize;
    if frame_width > picture.width() || frame_height > picture.height() {
        return Err(Unsupported::Art(format!(
            "{}: image {}x{} smaller than frame {}x{}",
            spec.png,
            picture.width(),
            picture.height(),
            frame_width,
            frame_height
        )));
    }
    let frame_count = i32::try_from(picture.width() / frame_width)
        .map_err(|_| Unsupported::Art(format!("{}: frame count overflow", spec.png)))?;
    Ok(Strip {
        picture,
        line,
        frame_count,
        frame: (spec.frame_width, spec.frame_height),
    })
}

#[derive(Clone, Copy)]
pub(super) enum SpritePixel {
    Empty,
    Known(usize),
    Ambiguous(usize),
}

pub(super) struct SpritePass<'a> {
    pub(super) base_size: (usize, usize),
    pub(super) origin: (i32, i32),
    pub(super) edges: CameraEdges,
    pub(super) words: &'a [u16; PALETTE_WORDS],
    pub(super) live: bool,
    pub(super) sprites: &'a [FieldSprite],
    pub(super) strips: &'a SpriteStrips,
    pub(super) order: Option<&'a FieldSpriteOrder>,
    pub(super) mode: RenderMode,
}

fn sprite_tier(sprite: &FieldSprite) -> (i32, i64) {
    (z_index(sprite.object), feet_y(sprite.rect))
}

/// Shared back-to-front sprite composition pass for both 320x224 [`Layer`]
/// draws and variable-viewport [`super::FieldCanvas`] renders. `target` must
/// already hold the base picture and conveyor-belt tiles for
/// `(pass.origin, target.width(), target.height())`.
pub(super) fn compose_sprites_into<T: FieldTarget>(
    target: &mut T,
    pass: &SpritePass<'_>,
    drawn: &mut Vec<SpritePixel>,
) -> Result<(), Unsupported> {
    let (vw, vh) = (target.width(), target.height());
    drawn.clear();
    drawn.resize(vw * vh, SpritePixel::Empty);
    let strict = pass.mode == RenderMode::Strict;
    for index in order::front_to_back_drawn(pass.sprites, pass.order)
        .into_iter()
        .rev()
    {
        let sprite = &pass.sprites[index];
        let tier = sprite_tier(sprite);
        pass.strips.each_pixel_in(
            sprite,
            pass.words,
            pass.live,
            !strict,
            (vw, vh),
            |x, y, rgba| {
                let in_base = picture_shows_in(
                    pass.base_size.0,
                    pass.base_size.1,
                    pass.origin,
                    (vw, vh),
                    pass.edges,
                    x,
                    y,
                );
                if !in_base && strict {
                    return;
                }
                let at = y as usize * vw + x as usize;
                let opaque = rgba[3] == 255;
                let put_known = |target: &mut T| {
                    if opaque {
                        let rgb = [rgba[0], rgba[1], rgba[2]];
                        if in_base {
                            target.put_rgb(x, y, rgb);
                        } else {
                            target.put_rgb_uncovered(x, y, rgb);
                        }
                    } else {
                        target.put_rgba(x, y, rgba);
                    }
                };
                let put_ambiguous = |target: &mut T| {
                    if strict {
                        target.uncover(x, y);
                    } else {
                        target.put_rgba(x, y, rgba);
                        target.mark_uncovered(x, y);
                    }
                };
                match drawn[at] {
                    SpritePixel::Empty => {
                        drawn[at] = SpritePixel::Known(index);
                        put_known(target);
                    }
                    SpritePixel::Known(prev) => {
                        if compare_sprites(&pass.sprites[prev], sprite, pass.order)
                            == Some(Ordering::Less)
                        {
                            drawn[at] = SpritePixel::Known(index);
                            put_known(target);
                        } else {
                            drawn[at] = SpritePixel::Ambiguous(index);
                            put_ambiguous(target);
                        }
                    }
                    SpritePixel::Ambiguous(amb) => {
                        if tier > sprite_tier(&pass.sprites[amb]) {
                            if opaque {
                                drawn[at] = SpritePixel::Known(index);
                                put_known(target);
                            } else {
                                drawn[at] = SpritePixel::Ambiguous(index);
                                put_ambiguous(target);
                            }
                        } else {
                            put_ambiguous(target);
                        }
                    }
                }
            },
        )?;
    }
    let (vp_w, vp_h) = (vw as i32, vh as i32);
    for sprite in pass.sprites.iter().filter(|sprite| sprite.frame.is_none()) {
        let rect = sprite.rect;
        let x0 = rect.x.max(0);
        let y0 = rect.y.max(0);
        let x1 = rect.x.saturating_add(rect.width).min(vp_w);
        let y1 = rect.y.saturating_add(rect.height).min(vp_h);
        for y in y0..y1 {
            for x in x0..x1 {
                target.uncover(x, y);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
