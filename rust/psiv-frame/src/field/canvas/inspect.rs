//! Read-only inspection adapter over [`FieldCanvas`]'s last valid render.
//!
//! Exposes a visibly placed sprite's live selected sheet (resolved from the
//! canvas's already-decoded strip cache and live CRAM words without re-decoding
//! PNGs), its canvas/map placement rectangles from [`FieldCanvas::sprites`],
//! and a conservative active-frame unoccluded pixel mask built purely from
//! strip alpha, viewport bounds, other placed sprite rectangles and map
//! priority-overlay opacity (never from [`FieldCanvas::rgba`]).

use psiv_core::palette::PALETTE_WORDS;

use super::FieldCanvas;
use crate::field::FieldObject;
use crate::frame::{FieldTarget, Rect};
use crate::software::Unsupported;

/// Selector for inspecting a visibly placed sprite from the last valid
/// [`FieldCanvas`] render.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldSpriteSelector {
    /// The mounted field vehicle (`FieldObject::Vehicle`).
    Vehicle,
    /// A scene-created temporary field object (`FieldObject::Temporary` or
    /// `FieldObject::TemporaryPlatform`) whose packed temporary sheet matches
    /// `object_id`.
    TemporaryObject(u16),
}

/// Live selected sheet art, real placement and unoccluded active-frame mask
/// for one sprite placed in the last valid [`FieldCanvas`] render.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldSpriteSnapshot {
    /// Placed object identity from [`FieldCanvas::sprites`].
    pub object: FieldObject,
    /// Selected sheet identifier (`FieldSprite::sheet`).
    pub sheet: String,
    /// CRAM line (`0..=3`) declared by the cached strip, if any.
    pub cram_line: Option<u8>,
    /// Whether this strip was recoloured from live CRAM in the last draw.
    pub live_palette: bool,
    /// Selected strip frame index (`FieldSprite::frame`).
    pub frame: i32,
    /// Active frame cut inside the full sheet `(frame * frame_w, 0, frame_w, frame_h)`.
    pub region_rect: Rect,
    /// Sprite rectangle in canvas-local coordinates (`FieldSprite::rect`).
    pub viewport_rect: Rect,
    /// Sprite rectangle in map/world coordinates (`viewport.origin + sprite.rect`).
    pub map_rect: Rect,
    /// Full decoded selected sheet dimensions `(width, height)`.
    pub sheet_size: (usize, usize),
    /// Straight-alpha RGBA8 pixels (`sheet_size.0 * sheet_size.1 * 4`) of the
    /// full selected sheet resolved through the last valid render's palette.
    pub sheet_rgba: Vec<u8>,
    /// One byte per active-frame pixel (`region_rect.width * region_rect.height`),
    /// row-major: `1` where the active frame is opaque, inside the rendered
    /// canvas viewport, not overlapped by another placed sprite's rectangle,
    /// and not covered by an opaque pixel of the map priority overlay; `0`
    /// otherwise.
    pub unoccluded_mask: Vec<u8>,
}

/// Outcome of querying [`FieldCanvas::inspect_sprite`] for a
/// [`FieldSpriteSelector`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FieldSpriteLookup {
    /// No valid frame is held or no visible non-withheld placement matched.
    Absent,
    /// Exactly one visible non-withheld placement matched.
    Found(FieldSpriteSnapshot),
    /// Multiple visible placements matched the selector (for example duplicate
    /// temporary object placements sharing one `object_id`).
    Ambiguous { count: usize },
}

struct OverlayMask {
    viewport_size: (usize, usize),
    sprite_rect: Rect,
    occluded: Vec<bool>,
}

impl OverlayMask {
    fn new(viewport_size: (usize, usize), sprite_rect: Rect) -> Self {
        let pixels = (sprite_rect.width as usize) * (sprite_rect.height as usize);
        Self {
            viewport_size,
            sprite_rect,
            occluded: vec![false; pixels],
        }
    }

    fn mark(&mut self, x: i32, y: i32) {
        let Some(dx) = x.checked_sub(self.sprite_rect.x) else {
            return;
        };
        let Some(dy) = y.checked_sub(self.sprite_rect.y) else {
            return;
        };
        if dx < 0 || dy < 0 || dx >= self.sprite_rect.width || dy >= self.sprite_rect.height {
            return;
        }
        let index = (dy as usize) * (self.sprite_rect.width as usize) + (dx as usize);
        self.occluded[index] = true;
    }

    fn is_occluded(&self, dx: usize, dy: usize) -> bool {
        self.occluded[dy * (self.sprite_rect.width as usize) + dx]
    }
}

impl FieldTarget for OverlayMask {
    fn width(&self) -> usize {
        self.viewport_size.0
    }

    fn height(&self) -> usize {
        self.viewport_size.1
    }

    fn put_rgb(&mut self, x: i32, y: i32, _rgb: [u8; 3]) {
        self.mark(x, y);
    }

    fn put_rgb_uncovered(&mut self, x: i32, y: i32, _rgb: [u8; 3]) {
        self.mark(x, y);
    }

    fn put_rgba(&mut self, x: i32, y: i32, pixel: [u8; 4]) {
        if pixel[3] != 0 {
            self.mark(x, y);
        }
    }

    fn uncover(&mut self, _x: i32, _y: i32) {}

    fn mark_uncovered(&mut self, _x: i32, _y: i32) {}
}

fn rect_contains(rect: Rect, x: i32, y: i32) -> bool {
    let Some(dx) = x.checked_sub(rect.x) else {
        return false;
    };
    let Some(dy) = y.checked_sub(rect.y) else {
        return false;
    };
    dx >= 0 && dy >= 0 && dx < rect.width && dy < rect.height
}

impl FieldCanvas {
    /// Inspects a visibly placed sprite from the last valid render without
    /// re-decoding PNGs or mutating canvas state.
    ///
    /// # Errors
    ///
    /// Returns [`Unsupported::Art`] or [`Unsupported::Sprite`] if the cached
    /// strip or frame coordinates of a matched placement are inconsistent with
    /// the last valid render.
    pub fn inspect_sprite(
        &self,
        selector: FieldSpriteSelector,
    ) -> Result<FieldSpriteLookup, Unsupported> {
        let Some(viewport) = self.viewport else {
            return Ok(FieldSpriteLookup::Absent);
        };
        let Some(frame_key) = self.last_frame_key.as_ref() else {
            return Ok(FieldSpriteLookup::Absent);
        };

        let mut matched: Option<usize> = None;
        let mut match_count = 0usize;
        for (index, sprite) in self.last_sprites.iter().enumerate() {
            if sprite.frame.is_none() {
                continue;
            }
            let is_match = match (selector, sprite.object) {
                (FieldSpriteSelector::Vehicle, FieldObject::Vehicle) => true,
                (
                    FieldSpriteSelector::TemporaryObject(id),
                    FieldObject::Temporary(_) | FieldObject::TemporaryPlatform(_),
                ) => self
                    .temporary_sheets
                    .as_ref()
                    .and_then(|cached| cached.sheets.by_sheet_id(&sprite.sheet))
                    .is_some_and(|spec| spec.object_id == id),
                _ => false,
            };
            if is_match {
                matched = Some(index);
                match_count += 1;
            }
        }

        if match_count == 0 {
            return Ok(FieldSpriteLookup::Absent);
        }
        if match_count > 1 {
            return Ok(FieldSpriteLookup::Ambiguous { count: match_count });
        }

        let target_index = matched.expect("match_count == 1 implies matched");
        let sprite = &self.last_sprites[target_index];
        let frame = sprite
            .frame
            .expect("matched sprite is guaranteed non-withheld");
        let strip = self
            .strips
            .strips()
            .strips
            .get(&sprite.sheet)
            .ok_or_else(|| Unsupported::Art(format!("sheet {}, not loaded", sprite.sheet)))?;
        let (frame_w, frame_h) = strip.frame;
        if frame_w <= 0
            || frame_h <= 0
            || !(0..strip.frame_count).contains(&frame)
            || (sprite.rect.width, sprite.rect.height) != (frame_w, frame_h)
        {
            return Err(Unsupported::Art(format!(
                "frame {frame} of sheet {} at {}",
                sprite.sheet, sprite.rect
            )));
        }
        let region_x = frame.checked_mul(frame_w).ok_or_else(|| {
            Unsupported::Art(format!(
                "frame {frame} of sheet {} overflows sheet coordinates",
                sprite.sheet
            ))
        })?;
        let region_end_x = region_x.checked_add(frame_w).ok_or_else(|| {
            Unsupported::Art(format!(
                "frame {frame} of sheet {} overflows sheet width",
                sprite.sheet
            ))
        })?;
        if (region_end_x as usize) > strip.picture.width()
            || (frame_h as usize) > strip.picture.height()
        {
            return Err(Unsupported::Art(format!(
                "frame {frame} of sheet {} leaves {}x{} sheet",
                sprite.sheet,
                strip.picture.width(),
                strip.picture.height()
            )));
        }
        let region_rect = Rect::new(region_x, 0, frame_w, frame_h);
        let (origin_x, origin_y) = viewport.origin();
        let map_x = origin_x.checked_add(sprite.rect.x).ok_or_else(|| {
            Unsupported::Sprite(format!("{:?} leaves map coordinate range", sprite.object))
        })?;
        let map_y = origin_y.checked_add(sprite.rect.y).ok_or_else(|| {
            Unsupported::Sprite(format!("{:?} leaves map coordinate range", sprite.object))
        })?;
        let map_rect = Rect::new(map_x, map_y, sprite.rect.width, sprite.rect.height);

        let palette = match strip.live_cram_line().filter(|_| frame_key.cram_live) {
            Some(line) => Some(
                frame_key.sprite_palette[usize::from(line)]
                    .as_ref()
                    .ok_or_else(|| {
                        Unsupported::Art(format!(
                            "sheet {}: no cached CRAM line {line}",
                            sprite.sheet
                        ))
                    })?,
            ),
            None => None,
        };
        let pixel_count = strip.picture.width() * strip.picture.height();
        let mut sheet_rgba = Vec::with_capacity(pixel_count * 4);
        for at in 0..pixel_count {
            let rgba = strip.colour(&sprite.sheet, at, palette)?.unwrap_or([0; 4]);
            sheet_rgba.extend_from_slice(&rgba);
        }

        let mut overlay_mask = OverlayMask::new((viewport.width(), viewport.height()), sprite.rect);
        if self.map_visible
            && let (Some(base_key), Some(over_frame), Some(cached_map)) = (
                frame_key.base.as_ref(),
                frame_key.over_frame,
                self.map.as_ref(),
            )
        {
            // This probe only reads the overlay. A transient belt atlas belongs to the base pass.
            let active = cached_map.active(base_key.base_frame, Some(over_frame), None);
            if let Some(over) = active.over {
                let dummy_words = [0u16; PALETTE_WORDS];
                over.draw_into(
                    &mut overlay_mask,
                    viewport.origin(),
                    active.edges,
                    &dummy_words,
                );
            }
        }

        let fw = frame_w as usize;
        let fh = frame_h as usize;
        let sheet_w = strip.picture.width();
        let rx = region_x as usize;
        let vp_w = viewport.width() as i32;
        let vp_h = viewport.height() as i32;
        let mut unoccluded_mask = vec![0u8; fw * fh];
        for dy in 0..fh {
            let Some(cy) = sprite.rect.y.checked_add(dy as i32) else {
                continue;
            };
            if cy < 0 || cy >= vp_h {
                continue;
            }
            for dx in 0..fw {
                let Some(cx) = sprite.rect.x.checked_add(dx as i32) else {
                    continue;
                };
                if cx < 0 || cx >= vp_w {
                    continue;
                }
                let alpha = sheet_rgba[(dy * sheet_w + (rx + dx)) * 4 + 3];
                if alpha == 0 || overlay_mask.is_occluded(dx, dy) {
                    continue;
                }
                let hit_other =
                    self.last_sprites.iter().enumerate().any(|(idx, other)| {
                        idx != target_index && rect_contains(other.rect, cx, cy)
                    });
                if !hit_other {
                    unoccluded_mask[dy * fw + dx] = 1;
                }
            }
        }

        Ok(FieldSpriteLookup::Found(FieldSpriteSnapshot {
            object: sprite.object,
            sheet: sprite.sheet.clone(),
            cram_line: strip.line,
            live_palette: palette.is_some(),
            frame,
            region_rect,
            viewport_rect: sprite.rect,
            map_rect,
            sheet_size: (strip.picture.width(), strip.picture.height()),
            sheet_rgba,
            unoccluded_mask,
        }))
    }
}
