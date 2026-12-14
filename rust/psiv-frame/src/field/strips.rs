//! Decoded sprite strips for the software field layer ([`crate::field`]).

use std::collections::BTreeMap;

use psiv_core::palette::PALETTE_WORDS;
use psiv_data::color::IndexLayout;
use psiv_data::{PackOverlay, Sheet};
use psiv_runtime::Runtime;

use super::FieldSprite;
use super::actors::{TemporarySheetSpec, TemporarySheets};
use crate::frame::{HEIGHT, Layer, WIDTH};
use crate::indexed::Indexed;
use crate::software::Unsupported;

/// The sheets a set of field sprites draws, decoded once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpriteStrips {
    pub(super) strips: BTreeMap<String, Strip>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Strip {
    pub(super) picture: Indexed,
    /// The CRAM line its indices draw on, when the record names one.
    pub(super) line: Option<u8>,
    pub(super) frame_count: i32,
    /// One frame's width and height.
    pub(super) frame: (i32, i32),
}

impl Strip {
    pub(super) fn byte_size(&self) -> usize {
        self.picture.index.len() + self.picture.opaque.len() + self.picture.palette.len() * 3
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

    /// Decodes the strips of `sprites`' sheets through `pack`.
    ///
    /// # Errors
    ///
    /// A sheet the pack does not have, a strip that will not decode or is
    /// not indexed, or that is narrower than its frames.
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
        let mut strips = BTreeMap::new();
        for sprite in sprites {
            if strips.contains_key(&sprite.sheet) {
                continue;
            }
            let strip = if let Some(spec) = temporary.by_sheet_id(&sprite.sheet) {
                load_temporary_strip(pack, spec)?
            } else {
                let sheet = runtime
                    .data()
                    .sheet(&sprite.sheet)
                    .ok_or_else(|| Unsupported::Art(format!("sheet {}", sprite.sheet)))?;
                load_sheet_strip(pack, sheet)?
            };
            strips.insert(sprite.sheet.clone(), strip);
        }
        Ok(SpriteStrips { strips })
    }

    /// The colour of `sprite`'s frame pixel (`sx`, `sy`), `None` where it is
    /// transparent: index `i` on its sheet's CRAM line while `live`
    /// ([`IndexLayout::Line`], colour 0 transparent), else the strip's own
    /// colour.
    fn colour(
        &self,
        sprite: &FieldSprite,
        strip: &Strip,
        (sx, sy): (usize, usize),
        words: &[u16; PALETTE_WORDS],
        live: bool,
    ) -> Result<Option<[u8; 3]>, Unsupported> {
        let picture = &strip.picture;
        let at = sy * picture.width + sx;
        if !picture.opaque[at] {
            return Ok(None);
        }
        let index = picture.index[at];
        if !live {
            return Ok(Some(picture.palette[usize::from(index)]));
        }
        let line = strip.line.ok_or_else(|| {
            Unsupported::Art(format!(
                "sheet {}, which names no CRAM line, on a live palette",
                sprite.sheet
            ))
        })?;
        if index > 15 {
            return Err(Unsupported::Art(format!(
                "sheet {}: index {index}, past its CRAM line",
                sprite.sheet
            )));
        }
        Ok(IndexLayout::Line(line)
            .slot(index)
            .map(|slot| psiv_data::color::cram_rgb(words[slot])))
    }

    /// Draws `sprite`'s opaque pixels into `layer` over whatever is there.
    /// A withheld sprite draws nothing.
    ///
    /// # Errors
    ///
    /// Its sheet is not one of these, its frame is not the sheet's, or its
    /// art draws a colour past its CRAM line or on no line at all while the
    /// palette is live.
    pub fn draw(
        &self,
        layer: &mut Layer,
        sprite: &FieldSprite,
        words: &[u16; PALETTE_WORDS],
        live: bool,
    ) -> Result<(), Unsupported> {
        self.each_pixel(sprite, words, live, |x, y, colour| layer.put(x, y, colour))
    }

    /// Calls `put` with every opaque on-screen pixel of `sprite`.
    pub(super) fn each_pixel(
        &self,
        sprite: &FieldSprite,
        words: &[u16; PALETTE_WORDS],
        live: bool,
        put: impl FnMut(i32, i32, [u8; 3]),
    ) -> Result<(), Unsupported> {
        self.each_pixel_in(sprite, words, live, (WIDTH, HEIGHT), put)
    }

    /// Calls `put` with every opaque pixel of `sprite` clipped to `viewport`.
    pub(super) fn each_pixel_in(
        &self,
        sprite: &FieldSprite,
        words: &[u16; PALETTE_WORDS],
        live: bool,
        viewport: (usize, usize),
        mut put: impl FnMut(i32, i32, [u8; 3]),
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
        for dy in dy_start..dy_end {
            let y = (rect_y + i64::from(dy)) as i32;
            for dx in dx_start..dx_end {
                let x = (rect_x + i64::from(dx)) as i32;
                // Inside the strip: `load` checked its frames fit.
                let source = ((frame * width + dx) as usize, dy as usize);
                if let Some(colour) = self.colour(sprite, strip, source, words, live)? {
                    put(x, y, colour);
                }
            }
        }
        Ok(())
    }
}

pub(super) fn load_sheet_strip(pack: &PackOverlay, sheet: &Sheet) -> Result<Strip, Unsupported> {
    let picture = Indexed::read(pack, &sheet.png).map_err(|error| Unsupported::Art(error.0))?;
    let wide = sheet
        .frame_count
        .checked_mul(sheet.frame_width)
        .and_then(|width| usize::try_from(width).ok());
    let tall = usize::try_from(sheet.frame_height).ok();
    if wide.is_none_or(|wide| wide > picture.width) || tall.is_none_or(|tall| tall > picture.height)
    {
        return Err(Unsupported::Art(format!(
            "{}, narrower than its {} frames",
            sheet.png, sheet.frame_count
        )));
    }
    Ok(Strip {
        picture,
        line: sheet.cram_line(),
        frame_count: sheet.frame_count as i32,
        frame: (sheet.frame_width as i32, sheet.frame_height as i32),
    })
}

pub(super) fn load_temporary_strip(
    pack: &PackOverlay,
    spec: &TemporarySheetSpec,
) -> Result<Strip, Unsupported> {
    if spec.frame_width <= 0 || spec.frame_height <= 0 {
        return Err(Unsupported::Art(format!(
            "{}: non-positive frame dimensions {}x{}",
            spec.png, spec.frame_width, spec.frame_height
        )));
    }
    let picture = Indexed::read(pack, &spec.png).map_err(|error| Unsupported::Art(error.0))?;
    let frame_width = spec.frame_width as usize;
    let frame_height = spec.frame_height as usize;
    if frame_width > picture.width || frame_height > picture.height {
        return Err(Unsupported::Art(format!(
            "{}: image {}x{} smaller than frame {}x{}",
            spec.png, picture.width, picture.height, frame_width, frame_height
        )));
    }
    let frame_count = i32::try_from(picture.width / frame_width)
        .map_err(|_| Unsupported::Art(format!("{}: frame count overflow", spec.png)))?;
    Ok(Strip {
        picture,
        line: spec.cram_line,
        frame_count,
        frame: (spec.frame_width, spec.frame_height),
    })
}
