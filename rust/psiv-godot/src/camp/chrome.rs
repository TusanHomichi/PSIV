//! Retail menu window and menu-font blits: the camp menu's, shared by the
//! shop, the Hunter's Guild board, the destination screen and the world
//! map's label, which draw the same window words and font.
//!
//! The frame, the quad and the word cutter are `window_chrome`'s; this adds
//! the window words and the menu font those screens draw from.

use std::collections::BTreeMap;

use godot::classes::ImageTexture;
use godot::prelude::*;

use psiv_data::DialogueSet;

use super::layout::{CELL, CellRect, TOWN_ARROW_PATTERN};
use crate::pack_assets::PackAssets;
pub(crate) use crate::window_chrome::Quad;
use crate::window_chrome::{WindowTiles, cut_word, nine_slice};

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

pub(crate) struct CampChrome {
    tiles: WindowTiles,
    window_words: BTreeMap<u16, Gd<ImageTexture>>,
    /// `$CEE6`: the town list's page arrow, mirrored, the one flipped word
    /// the menus draw.
    town_arrow_ahead: Gd<ImageTexture>,
    font: Gd<ImageTexture>,
    glyph_at: BTreeMap<char, Vector2>,
}

impl CampChrome {
    pub(crate) fn build(assets: &PackAssets, set: &DialogueSet) -> Option<CampChrome> {
        let strip = assets.load_image(&set.window.png)?;
        let mut window_words = BTreeMap::new();
        for pattern in WINDOW_WORDS {
            window_words.insert(pattern, cut_word(&strip, pattern, false, false)?);
        }
        let menu_image = assets.load_menu_font_image()?;
        Some(CampChrome {
            tiles: WindowTiles::cut(&strip, set)?,
            window_words,
            town_arrow_ahead: cut_word(&strip, TOWN_ARROW_PATTERN, true, false)?,
            font: ImageTexture::create_from_image(&menu_image)?,
            glyph_at: crate::menu_font::retail_glyphs(),
        })
    }

    /// Appends a window frame by its cell rectangle directly into `out`:
    /// `(x, y)` is the top-left cell and `(w, h)` the size in cells, frame
    /// included.
    pub(crate) fn push_frame_cells(&self, out: &mut Vec<Quad>, x: i32, y: i32, w: i32, h: i32) {
        self.push_frame(out, CellRect::new(x, y, w, h));
    }

    pub(super) fn push_frame(&self, out: &mut Vec<Quad>, rect: CellRect) {
        out.extend(
            nine_slice(rect.w, rect.h)
                .map(|(role, x, y)| self.tiles.quad(role, cell_rect((rect.x + x, rect.y + y)))),
        );
    }

    pub(crate) fn window_word(&self, pattern: u16, cell: (i32, i32)) -> Option<Quad> {
        Some(cell_quad(self.window_words.get(&pattern)?, cell))
    }

    /// `$CEE6` at `cell`: the town list's arrow to the next page.
    pub(crate) fn town_arrow_ahead(&self, cell: (i32, i32)) -> Quad {
        cell_quad(&self.town_arrow_ahead, cell)
    }

    /// The menu font's glyph for `character` at `cell`, `?`'s for a
    /// character the font lacks.
    pub(crate) fn glyph(&self, character: char, cell: (i32, i32)) -> Option<Quad> {
        let source = self
            .glyph_at
            .get(&character)
            .or_else(|| self.glyph_at.get(&'?'))?;
        Some(Quad {
            texture: self.font.clone(),
            dest: cell_rect(cell),
            src: Rect2::new(*source, Vector2::new(CELL, CELL)),
        })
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
    pub(crate) fn push_text(&self, out: &mut Vec<Quad>, text: &str, cell: (i32, i32)) {
        for (column, character) in text.chars().enumerate() {
            let dest_cell = (cell.0 + column as i32, cell.1);
            out.extend(self.text_quad(character, dest_cell, true));
        }
    }

    /// Appends shop text line by line directly into `out`: spaces use `$680`
    /// while every other character (including `/`) uses the menu font.
    pub(crate) fn push_shop_text(&self, out: &mut Vec<Quad>, text: &str, cell: (i32, i32)) {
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
    pub(crate) fn text_parts(&self, text: &str, cell: (i32, i32)) -> (Vec<Quad>, Vec<Quad>) {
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
        let columns = (self.font.get_width() / CELL as i32).max(1);
        let mut quads = Vec::new();
        for (column, character) in text.chars().enumerate() {
            let Some(digit) = character.to_digit(10) else {
                continue;
            };
            let index = 36 + digit as i32;
            let source = Vector2::new(
                (index % columns) as f32 * CELL,
                (index / columns) as f32 * CELL,
            );
            quads.push(Quad {
                texture: self.font.clone(),
                dest: Rect2::new(
                    Vector2::new((cell.0 + column as i32) as f32 * CELL, cell.1 as f32 * CELL),
                    Vector2::new(CELL, CELL),
                ),
                src: Rect2::new(source, Vector2::new(CELL, CELL)),
            });
        }
        quads
    }
}

/// A cell-sized quad of all of `texture` at `cell`.
fn cell_quad(texture: &Gd<ImageTexture>, cell: (i32, i32)) -> Quad {
    Quad {
        texture: texture.clone(),
        dest: cell_rect(cell),
        src: Rect2::new(Vector2::ZERO, Vector2::new(CELL, CELL)),
    }
}

fn cell_rect(cell: (i32, i32)) -> Rect2 {
    Rect2::new(
        Vector2::new(cell.0 as f32 * CELL, cell.1 as f32 * CELL),
        Vector2::new(CELL, CELL),
    )
}
