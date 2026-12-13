//! The message box as a draw list: the cartridge's dialogue window, laid out
//! from the pack and the runtime's [`DialogueView`], with no engine type.
//!
//! Every rule (the byte walk, the open animation's frame count, the
//! typewriter clock, the choices) lives in `psiv-runtime`'s dialogue runner.
//! This module only says what the box draws where: nine frame roles laid out
//! by `window.json`'s geometry rule, the pack's glyph strip at 32 characters
//! on two lines, the portrait an entry asks for, the YES/NO window and the
//! byte-verified retail scroll arrow, whose screen position is the text-side
//! `scroll_arrow` record. [`DialoguePlane`] paints the list from mounted
//! RGBA images. The verifier retains the pack's colour indices through
//! the same source and destination selection ([`crate::software`]).
//!
//! The box is centred horizontally at the row in `text_window.rect`. Art
//! offsets are relative to the pack's original rectangle. Scene portraits
//! also apply the runtime's [`DialogueView::portrait_offset`].

mod plane;
pub use plane::DialoguePlane;
pub(crate) use plane::Pictures;

use std::collections::HashMap;
use std::fmt;

use psiv_data::{CHARS_PER_LINE, DialogueSet, LINES_PER_WINDOW, Role};
use psiv_runtime::DialogueView;

use crate::frame::{Rect, WIDTH};

/// `TextBufferToPlane` writes the 32x4 text map at screen tile (4,21): one
/// cell in from the box's frame on both axes.
const TEXT_ORIGIN: (i32, i32) = (8, 8);
/// The two 8x16 glyph rows' pitch.
const TEXT_LINE_PITCH: i32 = 16;
/// `ArtNem_Window` pattern `$6E8`: the YES/NO cursor.
pub const CHOICE_CURSOR_PATTERN: u16 = 0x6E8;
/// The menu font the YES/NO labels are cut from: letters from `A`, sixteen
/// 8x8 cells a row.
pub const MENU_FONT_PNG: &str = "dialogue/menu_font.png";
/// The YES/NO window's record in `window.json`.
const CHOICE_WINDOW: &str = "yes_no";
/// The YES/NO window's rows.
const CHOICE_LABELS: [&str; 2] = ["YES", "NO"];

/// The art a blit is cut from. Each renderer holds its own image for each.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Art {
    /// A frame role, pre-flipped (`crate::window::pack_window_atlas`); its
    /// source rectangle is inside the role's own cell.
    Window(Role),
    /// The dialogue glyph strip (`font.json`).
    Font,
    /// A portrait (`portraits.json`), by `$F4` id.
    Portrait(u8),
    /// The scroll-arrow sprite (`trees.json`'s `scroll_arrow`).
    ScrollArrow,
    /// The YES/NO labels' font ([`MENU_FONT_PNG`]).
    MenuFont,
    /// The YES/NO cursor, pattern [`CHOICE_CURSOR_PATTERN`] of the window
    /// strip.
    ChoiceCursor,
}

/// One blit: which art, which part of it, and where it goes relative to the
/// box's top-left corner. Nothing scales: the destination is the source's
/// size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Blit {
    pub art: Art,
    pub src: Rect,
    pub x: i32,
    pub y: i32,
}

impl Blit {
    /// Where the blit lands, relative to the box's top-left corner.
    #[must_use]
    pub const fn dest(&self) -> Rect {
        Rect::new(self.x, self.y, self.src.width, self.src.height)
    }
}

/// One frame of the box, in drawing order: the frame cells, the glyphs, the
/// portrait, the YES/NO window and, last, the scroll arrow.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DrawList {
    pub blits: Vec<Blit>,
    /// Characters with no glyph in the pack: load-time validation proves
    /// every retail character has one, so any here is a pack defect. They
    /// take their place in the reveal budget and draw nothing.
    pub missing_glyphs: Vec<char>,
}

/// The YES/NO window's place and size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ChoiceLayout {
    /// Relative to the box's top-left corner.
    origin: (i32, i32),
    cells: (i32, i32),
}

/// A pack the layout cannot be built from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LayoutError(pub String);

impl fmt::Display for LayoutError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for LayoutError {}

/// The message box's metrics, copied out of the [`DialogueSet`] once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DialogueLayout {
    /// The box's top-left corner in the 320x224 frame.
    origin: (i32, i32),
    cell: i32,
    /// The whole box in cells, frame included.
    cells: (i32, i32),
    glyph: (i32, i32),
    /// Character -> the top-left of its cell in the strip.
    glyph_at: HashMap<char, (i32, i32)>,
    /// Relative to the box's top-left corner.
    portrait_offset: (i32, i32),
    portrait_size: (i32, i32),
    /// Relative to the box's top-left corner.
    arrow_offset: (i32, i32),
    arrow_size: (i32, i32),
    /// `None` when the pack has no YES/NO record.
    choice: Option<ChoiceLayout>,
}

impl DialogueLayout {
    /// The box as `set` describes it.
    ///
    /// # Errors
    ///
    /// A cell size, box or sprite size that is not a positive number of
    /// pixels.
    pub fn new(set: &DialogueSet) -> Result<DialogueLayout, LayoutError> {
        let positive = |value: u32, what: &str| {
            i32::try_from(value)
                .ok()
                .filter(|&value| value > 0)
                .ok_or_else(|| LayoutError(format!("dialogue {what} is {value} pixels")))
        };
        let cell = positive(set.window.geometry.cell_pixels, "cell")?;
        let text = &set.window.text_window;
        let portrait = &set.window.portrait_window;
        let arrow = &set.trees.window.scroll_arrow;
        if text.rect.width <= 0 || text.rect.height <= 0 {
            return Err(LayoutError(format!(
                "dialogue box is {}x{} pixels",
                text.rect.width, text.rect.height
            )));
        }
        let glyph_at = set
            .font
            .by_char
            .iter()
            .filter_map(|(ch, byte)| {
                let glyph = set.font.glyphs.iter().find(|g| g.byte == *byte)?;
                Some((*ch, (glyph.x, glyph.y)))
            })
            .collect();
        let choice = set
            .window
            .windows
            .iter()
            .find(|window| window.name == CHOICE_WINDOW)
            .and_then(|record| {
                Some(ChoiceLayout {
                    origin: (record.rect.x - text.rect.x, record.rect.y - text.rect.y),
                    cells: (
                        i32::try_from(record.width_cells).ok()?,
                        i32::try_from(record.height_cells).ok()?,
                    ),
                })
            });
        Ok(DialogueLayout {
            // Centred across the retail frame, at the pack's own row.
            origin: ((WIDTH as i32 - text.rect.width).div_euclid(2), text.rect.y),
            cell,
            cells: (text.rect.width / cell, text.rect.height / cell),
            glyph: (
                positive(text.glyph_width, "glyph width")?,
                positive(text.glyph_height, "glyph height")?,
            ),
            glyph_at,
            portrait_offset: (portrait.rect.x - text.rect.x, portrait.rect.y - text.rect.y),
            portrait_size: (portrait.rect.width, portrait.rect.height),
            arrow_offset: (arrow.screen_x - text.rect.x, arrow.screen_y - text.rect.y),
            arrow_size: (
                positive(arrow.width, "arrow width")?,
                positive(arrow.height, "arrow height")?,
            ),
            choice,
        })
    }

    /// The box's top-left corner in the 320x224 frame.
    #[must_use]
    pub const fn origin(&self) -> (i32, i32) {
        self.origin
    }

    /// The whole box, frame included, in pixels.
    #[must_use]
    pub const fn size(&self) -> (i32, i32) {
        (self.cells.0 * self.cell, self.cells.1 * self.cell)
    }

    /// Whether the layout includes the YES/NO window.
    #[must_use]
    pub const fn has_choice(&self) -> bool {
        self.choice.is_some()
    }

    /// Load the optional YES/NO art only for packs with a choice window.
    /// A client that cannot load the font or cursor omits the entire prompt,
    /// including the border drawn from the ordinary window tiles.
    pub fn load_choice<T>(&mut self, load: impl FnOnce() -> Option<T>) -> Option<T> {
        self.choice?;
        let art = load();
        if art.is_none() {
            self.choice = None;
        }
        art
    }

    /// What the box draws for `view`, in drawing order, relative to
    /// [`Self::origin`]. Nothing while the box is under two cells wide.
    #[must_use]
    pub fn draw_list(&self, view: &DialogueView) -> DrawList {
        let mut list = DrawList::default();
        let (full_cells, height_cells) = self.cells;
        let width_cells = view.open_cells.clamp(0, full_cells);
        if width_cells < 2 {
            return list;
        }
        let cell = self.cell;
        let cell_rect = Rect::new(0, 0, cell, cell);
        // The frame grows from the centre, so a partial box is inset by half
        // the cells it is still missing.
        let left = (full_cells - width_cells).div_euclid(2) * cell;
        for (role, column, row) in crate::window::nine_slice(width_cells, height_cells) {
            list.blits.push(Blit {
                art: Art::Window(role),
                src: cell_rect,
                x: left + column * cell,
                y: row * cell,
            });
        }

        let mut arrow = None;
        if width_cells == full_cells {
            // The retail `TextBufferToPlane` coordinates, not a generic
            // centre-in-window guess.
            let mut budget = view.revealed;
            'lines: for (row, line) in view.lines.iter().enumerate().take(LINES_PER_WINDOW) {
                for (column, ch) in line.chars().enumerate().take(CHARS_PER_LINE) {
                    if budget == 0 {
                        break 'lines;
                    }
                    budget -= 1;
                    let Some(&(gx, gy)) = self.glyph_at.get(&ch) else {
                        list.missing_glyphs.push(ch);
                        continue;
                    };
                    list.blits.push(Blit {
                        art: Art::Font,
                        src: Rect::new(gx, gy, self.glyph.0, self.glyph.1),
                        x: TEXT_ORIGIN.0 + column as i32 * self.glyph.0,
                        y: TEXT_ORIGIN.1 + row as i32 * TEXT_LINE_PITCH,
                    });
                }
            }

            if let Some(id) = view.portrait {
                // The portrait art covers its own frame completely: the PNGs
                // carry the border, so no chrome is drawn under them. It rides
                // the window plane, placed with the box.
                let (dx, dy) = view.portrait_offset();
                list.blits.push(Blit {
                    art: Art::Portrait(id),
                    src: Rect::new(0, 0, self.portrait_size.0, self.portrait_size.1),
                    x: self.portrait_offset.0 + dx,
                    y: self.portrait_offset.1 + dy,
                });
            }

            if view.waiting && view.revealed >= view.total {
                arrow = Some(Blit {
                    art: Art::ScrollArrow,
                    src: Rect::new(0, 0, self.arrow_size.0, self.arrow_size.1),
                    x: self.arrow_offset.0,
                    y: self.arrow_offset.1,
                });
            }
        }

        if let Some(cursor) = view
            .choice
            .as_ref()
            .filter(|choice| choice.ready)
            .map(|choice| choice.cursor)
            && let Some(choice) = self.choice
        {
            choice_blits(&mut list.blits, choice, cursor);
        }
        list.blits.extend(arrow);
        list
    }
}

/// The YES/NO window: its frame, its two labels and the cursor on `cursor`'s
/// row.
fn choice_blits(blits: &mut Vec<Blit>, choice: ChoiceLayout, cursor: usize) {
    const CELL: i32 = 8;
    let (ox, oy) = choice.origin;
    for (role, x, y) in crate::window::nine_slice(choice.cells.0, choice.cells.1) {
        blits.push(Blit {
            art: Art::Window(role),
            src: Rect::new(0, 0, CELL, CELL),
            x: ox + x * CELL,
            y: oy + y * CELL,
        });
    }
    for (row, label) in CHOICE_LABELS.iter().enumerate() {
        for (column, ch) in label.bytes().enumerate() {
            let glyph = i32::from(ch - b'A');
            blits.push(Blit {
                art: Art::MenuFont,
                src: Rect::new((glyph % 16) * CELL, (glyph / 16) * CELL, CELL, CELL),
                x: ox + 16 + column as i32 * CELL,
                y: oy + 8 + row as i32 * 16,
            });
        }
    }
    blits.push(Blit {
        art: Art::ChoiceCursor,
        src: Rect::new(0, 0, CELL, CELL),
        x: ox + 8,
        y: oy + 8 + cursor as i32 * 16,
    });
}

#[cfg(test)]
mod tests;
