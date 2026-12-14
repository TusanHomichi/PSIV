//! RunText2's plane cells, character patterns, redraw state and software
//! rasterizer, independent of Godot.
//!
//! US `$06AAF2..$06AC98`: clear the preceding row, map 32 pairs of
//! tiles, upload monochrome glyphs at d3's tile index. Plane cells become
//! visible at DMA; patterns are VRAM, so reusing a tile replaces its art.

mod raster;

pub use raster::{GLYPH_WORD, TextFont, TextFontSource, TextPlaneRenderer, caption_colour};

use crate::{HEIGHT, Rect, WIDTH};
use psiv_core::{PresentationOp, SceneOp};
use psiv_data::{DialogueEntry, DialogueSet};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextCell {
    pub ch: char,
    pub half: u8,
    pub line: u8,
}

pub struct TextPlane {
    crawl: Crawl,
    staged: [u16; 2048],
    visible: [u16; 2048],
    patterns: BTreeMap<u16, (char, u8)>,
    revision: u64,
}

impl Default for TextPlane {
    fn default() -> Self {
        Self {
            crawl: Crawl::default(),
            staged: [0; 2048],
            visible: [0; 2048],
            patterns: BTreeMap::new(),
            revision: 0,
        }
    }
}

impl TextPlane {
    /// Monotonic revision bumped whenever visible cells, visible VRAM
    /// patterns, crawl activation or crawl colour change.
    #[must_use]
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// RunText2 takes the first line of the entry's first page.
    pub fn draw_entry(
        &mut self,
        entry: &DialogueEntry,
        plane: u32,
        tile: u32,
    ) -> Result<(), &'static str> {
        let line = entry
            .pages
            .first()
            .and_then(|p| p.lines.first())
            .map(String::as_str)
            .unwrap_or_default();
        self.draw(plane, tile, line)
    }

    pub fn draw(&mut self, plane: u32, tile: u32, text: &str) -> Result<(), &'static str> {
        if !(0xFFFF_8000..0xFFFF_9000).contains(&plane) || plane & 1 != 0 || tile > 0xFFFF {
            return Err("RunText2 needs an aligned plane-A buffer address and a tile word");
        }
        let origin = (plane as usize & 0xFFF) / 2;
        let row = origin / 64;
        let column = origin % 64;
        let cell = |dy: usize, dx: usize| (((row + dy) % 32) * 64) + (column + dx) % 64;
        // loc_6AAF2 clears 32 cells one row above, wrapping within plane A.
        for x in 0..32 {
            self.staged[cell(31, x)] = 0;
            for half in 0..2 {
                self.staged[cell(half, x)] = (tile as u16).wrapping_add((x * 2 + half) as u16);
            }
        }
        let base = tile as u16 & 0x7FF;
        let mut chars = [None; 32];
        for (slot, ch) in chars.iter_mut().zip(text.chars()) {
            *slot = Some(ch);
        }
        let mut visible_pattern_changed = false;
        // loc_6AA86 blanks the 64-pattern text allocation before its upload.
        for offset in 0..64u16 {
            let idx = (base + offset) & 0x7FF;
            let old = self.patterns.remove(&idx);
            let new = chars[usize::from(offset / 2)].map(|ch| (ch, (offset & 1) as u8));
            if let Some(entry) = new {
                self.patterns.insert(idx, entry);
            }
            if old != new && self.visible_uses_pattern(idx) {
                visible_pattern_changed = true;
            }
        }
        if visible_pattern_changed {
            self.revision += 1;
        }
        Ok(())
    }

    fn visible_uses_pattern(&self, pattern_index: u16) -> bool {
        (0..HEIGHT / 8)
            .any(|y| (0..WIDTH / 8).any(|x| (self.visible[y * 64 + x] & 0x7FF) == pattern_index))
    }

    pub fn consume(&mut self, op: &SceneOp) {
        match op {
            SceneOp::DmaPlanes => {
                if self.visible != self.staged {
                    self.visible = self.staged;
                    self.revision += 1;
                }
            }
            SceneOp::Presentation(PresentationOp::ClearPlanes) => self.staged.fill(0),
            SceneOp::InitVramAndCram | SceneOp::LoadMap { .. } => self.clear(),
            SceneOp::Presentation(PresentationOp::ReloadMapChunks) => self.clear_cells(),
            _ => {}
        }
    }

    pub fn clear(&mut self) {
        let crawl_was_active = self.crawl.active;
        self.clear_cells();
        self.crawl.active = false;
        self.crawl.direction = 0;
        if crawl_was_active {
            self.revision += 1;
        }
    }

    fn clear_cells(&mut self) {
        let had_visible = self.visible.iter().any(|&word| word != 0) || !self.patterns.is_empty();
        self.staged.fill(0);
        self.visible.fill(0);
        self.patterns.clear();
        if had_visible {
            self.revision += 1;
        }
    }

    pub fn cell(&self, x: usize, y: usize) -> Option<TextCell> {
        let word = self.visible[(y % 32) * 64 + x % 64];
        let &(ch, half) = self.patterns.get(&(word & 0x7FF))?;
        Some(TextCell {
            ch,
            half,
            line: ((word >> 13) & 3) as u8,
        })
    }

    fn screen_cells(&self) -> impl Iterator<Item = (i32, i32, TextCell)> {
        (0..HEIGHT / 8).flat_map(move |y| {
            (0..WIDTH / 8).filter_map(move |x| {
                self.cell(x, y)
                    .map(|cell| ((x * 8) as i32, (y * 8) as i32, cell))
            })
        })
    }

    pub fn is_visible(&self) -> bool {
        self.screen_cells().any(|(_, _, cell)| cell.ch != ' ')
    }

    /// Whether either visible plane cells or a non-empty flight caption can
    /// show on this plane.
    #[must_use]
    pub fn has_visible_content(&self, caption: Option<&str>) -> bool {
        self.is_visible() || caption.is_some_and(|text| !text.is_empty())
    }

    /// The two halves of each glyph use independent cells. The flight
    /// caption draws last at GetPlaneAOffset d3=4,d4=$17 (ps4.asm:134662).
    /// Missing glyphs still take up a column.
    pub fn glyphs<'a>(
        &'a self,
        set: &'a DialogueSet,
        caption: Option<&'a str>,
    ) -> impl Iterator<Item = TextBlit> + 'a {
        let cells = self.screen_cells().filter_map(move |(x, y, cell)| {
            let glyph = set.glyph(cell.ch)?;
            Some(TextBlit {
                src: Rect::new(glyph.x, glyph.y + i32::from(cell.half) * 8, 8, 8),
                dest: Rect::new(x, y, 8, 8),
                ink: if self.crawl.active {
                    Ink::Crawl
                } else {
                    Ink::Line(cell.line)
                },
            })
        });
        let caption =
            caption
                .unwrap_or_default()
                .chars()
                .enumerate()
                .filter_map(move |(column, ch)| {
                    let glyph = set.glyph(ch)?;
                    Some(TextBlit {
                        src: Rect::new(glyph.x, glyph.y, 8, 16),
                        dest: Rect::new(32 + column as i32 * 8, 184, 8, 16),
                        ink: Ink::Caption,
                    })
                });
        cells.chain(caption)
    }

    pub fn set_colour(&mut self, raw: u16) {
        let next = crawl_colour(raw);
        if !self.crawl.active || self.crawl.colour != next {
            self.crawl.active = true;
            self.crawl.colour = next;
            self.revision += 1;
        }
    }

    /// Retain the last modulation after clearing the plane. A flight caption
    /// on a pack without live CRAM still uses it.
    pub fn colour(&self) -> [f32; 3] {
        self.crawl.colour
    }

    pub fn set_fade(&mut self, direction: i8) {
        self.crawl.direction = direction;
        self.crawl.remaining = 20;
    }

    /// The opening's fade routines ($073E86 and $073EA4). A redraw is due
    /// on every fourth tick, including the last tick of the twenty.
    pub fn tick(&mut self) -> bool {
        let fade = &mut self.crawl;
        if fade.direction == 0 || fade.remaining == 0 {
            return false;
        }
        fade.remaining -= 1;
        if !fade.remaining.is_multiple_of(4) {
            return false;
        }
        let step = 2.0 / 7.0;
        let mut changed = false;
        for channel in &mut fade.colour {
            let next = if fade.direction > 0 {
                (*channel + step).min(1.0)
            } else {
                (*channel - step).max(0.0)
            };
            if next != *channel {
                *channel = next;
                changed = true;
            }
        }
        if changed {
            self.revision += 1;
        }
        true
    }
}

#[derive(Default)]
struct Crawl {
    active: bool,
    colour: [f32; 3],
    direction: i8,
    remaining: u8,
}

/// Modulation of the opening's baked font, independent of the live palette.
pub fn crawl_colour(raw: u16) -> [f32; 3] {
    [1, 5, 9].map(|shift| f32::from((raw >> shift) & 7u16) / 7.0)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ink {
    Line(u8),
    Crawl,
    Caption,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextBlit {
    pub src: Rect,
    pub dest: Rect,
    pub ink: Ink,
}
