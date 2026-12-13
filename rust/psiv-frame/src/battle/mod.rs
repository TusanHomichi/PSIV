//! Battle loading, the stage and plane A without engine objects.
//!
//! The runtime supplies the snapshot and the signal to advance the
//! pieces. [`stage::Stage`] owns the reusable battle art and drives both
//! the entry sweep and the complete 320x224 battle screen for software
//! comparisons and the shipping shell.

pub mod art;
pub mod attack;
mod chrome;
mod command_window;
pub mod damage;
mod draw;
pub mod enemy;
mod flips;
pub mod geometry;
pub mod layout;
pub mod loading;
mod menu_draw;
mod options;
pub mod palette;
pub mod party;
mod pattern;
pub mod setup;
pub mod stage;
mod status;
#[cfg(test)]
mod tests;
pub mod vehicle_panel;
mod vehicle_ui;
pub mod window_lines;

use std::collections::BTreeMap;

use psiv_data::Role;
use psiv_runtime::BattleView;

use crate::Rect;
use crate::menu_font::{CELL, retail_glyphs};
use crate::window::nine_slice;
pub use chrome::{BattleChrome, CommandTiles, Pictures};
use damage::{DamageWord, damage_cells};
pub use flips::FlippedWord;
pub use pattern::{Pattern, tile_rgba};
use vehicle_panel::{PANEL_COLUMNS, PANEL_ROW, PANEL_ROWS};

/// Source of a blit, addressed independently of the texture cache.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Art {
    /// One pre-flipped cell of the nine-slice frame.
    Frame(Role),
    /// The window strip, including cursor and separator patterns.
    Window {
        line: usize,
        pattern: u16,
    },
    Flipped(FlippedWord),
    /// The menu-font sheet on the specified CRAM line.
    Font(usize),
    /// A command icon or sprite word, with its flip bits.
    Command(Pattern),
    Damage(DamageWord),
    /// The current vehicle's panel, from [`vehicle_panel::pixels`].
    Panel,
}

/// Coordinates in pixels. The source rectangle is relative to the named art.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Blit {
    pub art: Art,
    pub src: Rect,
    pub dest: Rect,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DrawList {
    /// Plane cells in upload order followed by the priority cursor sprite.
    pub blits: Vec<Blit>,
    /// Mounted skill ids without a name. The shell reports the pack defect.
    pub unknown_skills: Vec<u8>,
}

/// Pack-dependent dimensions and glyph positions, prepared once per sheet.
pub struct Layout {
    cell: i32,
    font_columns: i32,
    glyphs: BTreeMap<char, (i32, i32)>,
}

impl Layout {
    /// The window cell size comes from the same geometry as dialogue.
    /// The font's directly addressed patterns wrap at its actual width.
    #[must_use]
    pub fn new(cell_pixels: u32, font_width: i32) -> Option<Self> {
        let cell = i32::try_from(cell_pixels).ok()?;
        // Reserve room in a signed screen coordinate for all 256 positions
        // encoded by a byte, including the offset of a growing window.
        if cell == 0 || font_width <= 0 || cell.checked_mul(512).is_none() {
            return None;
        }
        Some(Self {
            cell,
            font_columns: (font_width / cell).max(1),
            glyphs: retail_glyphs(),
        })
    }

    /// Reading a snapshot never advances the battle or its animation clocks.
    #[must_use]
    pub fn draw(
        &self,
        view: &BattleView,
        mounted: bool,
        enemy_positions: &BTreeMap<u8, u8>,
    ) -> DrawList {
        let mut out = Composer {
            layout: self,
            list: DrawList::default(),
        };
        draw::compose(&mut out, view, mounted, enemy_positions);
        out.list
    }
}

struct Composer<'a> {
    layout: &'a Layout,
    list: DrawList,
}

impl Composer<'_> {
    fn blit(&mut self, art: Art, src: Rect, dest: Rect) {
        self.list.blits.push(Blit { art, src, dest });
    }

    fn panel(&mut self) {
        let (w, h) = (PANEL_COLUMNS as i32 * 8, PANEL_ROWS as i32 * 8);
        self.blit(
            Art::Panel,
            Rect::new(0, 0, w, h),
            Rect::new(0, PANEL_ROW * 8, w, h),
        );
    }

    fn frame(&mut self, rect: Rect) -> bool {
        self.frame_excluding(rect, &[])
    }

    /// The strip is one frame with separator columns punched through it.
    fn frame_excluding(&mut self, rect: Rect, excluded: &[(i32, i32)]) -> bool {
        let cell = self.layout.cell;
        // The bridge rounded the size in cells to the nearest integer.
        let (cols, rows) = (
            (rect.width + cell / 2) / cell,
            (rect.height + cell / 2) / cell,
        );
        if cols < 2 || rows < 2 {
            return false;
        }
        let src = Rect::new(0, 0, cell, cell);
        for (role, x, y) in nine_slice(cols, rows) {
            if !excluded.contains(&(x, y)) {
                let dest = Rect::new(rect.x + x * cell, rect.y + y * cell, cell, cell);
                self.blit(Art::Frame(role), src, dest);
            }
        }
        true
    }

    /// Scanlines still showing the old plane during the first upload.
    fn uploading_frame(&mut self, rect: Rect, unwritten: &[i32]) {
        let start = self.list.blits.len();
        self.frame(rect);
        for blit in self.list.blits.split_off(start) {
            for row in 0..blit.dest.height {
                let y = blit.dest.y + row;
                if !unwritten.contains(&(y - rect.y)) {
                    self.blit(
                        blit.art,
                        Rect {
                            y: blit.src.y + row,
                            height: 1,
                            ..blit.src
                        },
                        Rect {
                            y,
                            height: 1,
                            ..blit.dest
                        },
                    );
                }
            }
        }
    }

    fn cell(&mut self, art: Art, dest: Rect) {
        let cell = self.layout.cell;
        self.blit(art, Rect::new(0, 0, cell, cell), dest);
    }

    fn window_word(&mut self, pattern: u16, dest: Rect) {
        self.window_word_on(3, pattern, dest);
    }

    fn window_word_on(&mut self, line: usize, pattern: u16, dest: Rect) {
        self.cell(Art::Window { line, pattern }, dest);
    }

    fn flipped_word(&mut self, word: FlippedWord, dest: Rect) {
        self.cell(Art::Flipped(word), dest);
    }

    fn command(&mut self, word: u16, dest: Rect) {
        self.blit(
            Art::Command(Pattern::decode(word)),
            Rect::new(0, 0, 8, 8),
            dest,
        );
    }

    /// The menu font's second VRAM load begins at tile $7C0.
    fn font_word_on(&mut self, line: usize, pattern: u16, dest: Rect) {
        let Some(index) = pattern.checked_sub(0x7C0) else {
            return;
        };
        let index = i32::from(index);
        let cell = self.layout.cell;
        let cols = self.layout.font_columns;
        self.blit(
            Art::Font(line),
            Rect::new(index % cols * cell, index / cols * cell, cell, cell),
            dest,
        );
    }

    fn text(&mut self, text: &str, rect: Rect) {
        self.text_on(3, text, rect);
    }

    fn text_on(&mut self, line: usize, text: &str, rect: Rect) {
        self.glyphs(line, text, rect, CELL);
    }

    fn text_with_pitch(&mut self, text: &str, rect: Rect, pitch: i32) {
        self.glyphs(3, text, rect, pitch);
    }

    fn glyphs(&mut self, line: usize, text: &str, rect: Rect, pitch: i32) {
        let (cols, rows) = (rect.width / CELL, rect.height / pitch);
        if cols == 0 || rows == 0 {
            return;
        }
        let (mut col, mut row) = (0, 0);
        for ch in text.chars() {
            if ch == '\n' {
                col = 0;
                row += 1;
                continue;
            }
            if col >= cols {
                col = 0;
                row += 1;
            }
            if row >= rows {
                break;
            }
            let dest = Rect::new(rect.x + col * CELL, rect.y + row * pitch, CELL, CELL);
            // The enemy-name run in battle_command_idle uses the window
            // fill for a space. Font cell zero is a letter.
            if ch == ' ' {
                self.window_word_on(line, 0x680, dest);
            } else if let Some(&(x, y)) = self
                .layout
                .glyphs
                .get(&ch)
                .or_else(|| self.layout.glyphs.get(&'?'))
            {
                self.blit(Art::Font(line), Rect::new(x, y, CELL, CELL), dest);
            }
            col += 1;
        }
    }

    /// The status strip uses the widened $7E4..$7ED run of ArtNem_Font,
    /// whose source cells 36..45 are eight pixels wide.
    fn battle_number_on(&mut self, line: usize, text: &str, rect: Rect) {
        let cols = self.layout.font_columns;
        for (col, ch) in text.chars().enumerate() {
            if let Some(digit) = ch.to_digit(10) {
                let index = 36 + digit as i32;
                let src = Rect::new(
                    index % cols * self.layout.cell,
                    index / cols * self.layout.cell,
                    CELL,
                    CELL,
                );
                self.blit(
                    Art::Font(line),
                    src,
                    Rect::new(rect.x + col as i32 * CELL, rect.y, CELL, CELL),
                );
            }
        }
    }

    /// Victory uses the active digit run at $7DA..$7E3.
    fn victory_number(&mut self, value: u16, x: i32, y: i32) {
        for (col, digit) in value.to_string().bytes().enumerate() {
            self.font_word_on(
                3,
                0x7da + u16::from(digit - b'0'),
                Rect::new(x + col as i32 * CELL, y, CELL, CELL),
            );
        }
    }

    fn victory(&mut self, rect: Rect, title: Rect, rewards: Option<(u16, u16)>) {
        if !self.frame(rect) {
            return;
        }
        if let Some((experience, meseta)) = rewards {
            let (x, y) = (rect.x, rect.y);
            self.text("Each got", Rect::new(x + 8, y + 8, 64, 8));
            self.victory_number(experience, x + 80, y + 8);
            self.text("EXP", Rect::new(x + 96, y + 8, 24, 8));
            self.victory_number(meseta, x + 8, y + 24);
            self.text("meseta!", Rect::new(x + 24, y + 24, 56, 8));
        } else {
            self.text("Victory!", title);
        }
    }

    /// The loader builds all the damage words together. The complete set
    /// covers every five-by-two block emitted by Fighter_OpenDamageWindow.
    fn damage(&mut self, amount: u16, rect: Rect) {
        let cell = self.layout.cell;
        for (index, word) in damage_cells(amount).into_iter().enumerate() {
            self.cell(
                Art::Damage(word),
                Rect::new(
                    rect.x + index as i32 % 5 * cell,
                    rect.y + index as i32 / 5 * cell,
                    cell,
                    cell,
                ),
            );
        }
    }
}
