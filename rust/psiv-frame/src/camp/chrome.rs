//! The field menus share the same nine-slice roles, window words and
//! glyphs. Guild rows may send their text and window words to different
//! palette layers. The caller chooses a layer and submits it in order.
use std::collections::BTreeMap;
use std::sync::Arc;

use super::layout::{CellRect, TOWN_ARROW_PATTERN};
use crate::Rect;
use crate::menu_font::{CELL, retail_glyphs};
use crate::surface::Sheet;
use crate::window::{Quad, WindowTiles, cut_word};
use psiv_data::DialogueSet;

/// Retail's HP/TP separator is loaded from the window charset, not the
/// ordinary menu font. `WinTiles_CharStatsOverview` emits raw byte `$77`,
/// which becomes pattern `$6F7` after the `$680` window base is added.
pub(super) const STATUS_SLASH_PATTERN: u16 = 0x6F7;

/// The window words the menus draw, unflipped.
const WINDOW_WORDS: [u16; 9] = [
    0x680,
    0x6E6,
    0x6E7,
    0x6E8,
    0x6E9,
    STATUS_SLASH_PATTERN,
    0x6F8,
    0x6F9,
    0x6FA,
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CampChrome {
    tiles: WindowTiles,
    window_words: BTreeMap<u16, Arc<Sheet>>,
    town_arrow_ahead: Arc<Sheet>,
    font: Arc<Sheet>,
    glyph_at: BTreeMap<char, (i32, i32)>,
}
impl CampChrome {
    /// Build from the mounted window strip and menu-font sheets.
    pub fn new(strip: &Sheet, font: Sheet, set: &DialogueSet) -> Option<Self> {
        let tiles = WindowTiles::cut(strip, set)?;
        let mut window_words = BTreeMap::new();
        for pattern in WINDOW_WORDS {
            window_words.insert(pattern, Arc::new(cut_word(strip, pattern, false, false)?));
        }
        Some(Self {
            tiles,
            window_words,
            town_arrow_ahead: Arc::new(cut_word(strip, TOWN_ARROW_PATTERN, true, false)?),
            font: Arc::new(font),
            glyph_at: retail_glyphs(),
        })
    }

    /// Appends a window frame by its cell rectangle directly into `out`:
    /// `(x, y)` is the top-left cell and `(w, h)` the size in cells, frame
    /// included.
    pub fn push_frame_cells(&self, out: &mut Vec<Quad>, x: i32, y: i32, w: i32, h: i32) {
        self.push_frame(out, CellRect::new(x, y, w, h));
    }

    pub(super) fn push_frame(&self, out: &mut Vec<Quad>, rect: CellRect) {
        let origin = rect.pixels();
        self.tiles.append(out, (origin.x, origin.y), rect.w, rect.h);
    }

    pub fn window_word(&self, pattern: u16, cell: (i32, i32)) -> Option<Quad> {
        Some(cell_quad(self.window_words.get(&pattern)?, cell))
    }

    /// `$CEE6` at `cell`: the town list's arrow to the next page.
    pub fn town_arrow_ahead(&self, cell: (i32, i32)) -> Quad {
        cell_quad(&self.town_arrow_ahead, cell)
    }

    /// The menu font's glyph for `character` at `cell`, `?`'s for a
    /// character the font lacks.
    pub fn glyph(&self, character: char, cell: (i32, i32)) -> Option<Quad> {
        let source = self
            .glyph_at
            .get(&character)
            .or_else(|| self.glyph_at.get(&'?'))?;
        Some(Quad::region(
            &self.font,
            Rect::new(source.0, source.1, CELL, CELL),
            cell_rect(cell),
        ))
    }

    fn text_quad(&self, character: char, cell: (i32, i32), status_slash: bool) -> Option<Quad> {
        if character == ' ' {
            self.window_word(0x680, cell)
        } else if status_slash && character == '/' {
            self.window_word(STATUS_SLASH_PATTERN, cell)
        } else {
            self.glyph(character, cell)
        }
    }

    /// Appends camp/menu text quads directly into `out`, using the status
    /// slash window word for `/` and `$680` for spaces.
    pub fn push_text(&self, out: &mut Vec<Quad>, text: &str, cell: (i32, i32)) {
        for (column, character) in text.chars().enumerate() {
            let dest_cell = (cell.0 + column as i32, cell.1);
            out.extend(self.text_quad(character, dest_cell, true));
        }
    }

    /// Appends shop text line by line directly into `out`: spaces use `$680`
    /// while every other character (including `/`) uses the menu font.
    pub fn push_shop_text(&self, out: &mut Vec<Quad>, text: &str, cell: (i32, i32)) {
        for (row, line) in text.lines().enumerate() {
            for (column, character) in line.chars().enumerate() {
                let dest_cell = (cell.0 + column as i32, cell.1 + row as i32);
                out.extend(self.text_quad(character, dest_cell, false));
            }
        }
    }

    /// Splits a string into menu-font glyphs and window-word fills (`' '`, `'/'`).
    /// The Hunter's Guild board draws a row's glyphs on the row's own CRAM
    /// line (`job_board.rs`).
    pub fn text_parts(&self, text: &str, cell: (i32, i32)) -> (Vec<Quad>, Vec<Quad>) {
        let mut glyphs = Vec::new();
        let mut words = Vec::new();
        for (column, character) in text.chars().enumerate() {
            let dest_cell = (cell.0 + column as i32, cell.1);
            if character == '/' {
                words.extend(self.window_word(STATUS_SLASH_PATTERN, dest_cell));
                continue;
            }
            if character == ' ' {
                words.extend(self.window_word(0x680, dest_cell));
                continue;
            }
            glyphs.extend(self.glyph(character, dest_cell));
        }
        (glyphs, words)
    }

    /// The status routine's current/max HP and TP values use the second
    /// numeric run in `menu_font.png` (source cells 36..45). Level, money,
    /// and ordinary menu strings retain the first run used by `text`; the
    /// status labels themselves come from the window charset.
    pub(super) fn number(&self, text: &str, cell: (i32, i32)) -> Vec<Quad> {
        let columns = (self.font.bounds().width / CELL).max(1);
        let mut quads = Vec::new();
        for (column, ch) in text.chars().enumerate() {
            let Some(digit) = ch.to_digit(10) else {
                continue;
            };
            let index = 36 + digit as i32;
            quads.push(Quad::region(
                &self.font,
                cell_rect((index % columns, index / columns)),
                cell_rect((cell.0 + column as i32, cell.1)),
            ));
        }
        quads
    }
}

fn cell_quad(sheet: &Arc<Sheet>, cell: (i32, i32)) -> Quad {
    Quad::whole(sheet, cell_rect(cell))
}

fn cell_rect(cell: (i32, i32)) -> Rect {
    CellRect::new(cell.0, cell.1, 1, 1).pixels()
}
