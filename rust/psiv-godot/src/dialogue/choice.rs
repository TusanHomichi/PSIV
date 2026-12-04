//! The retail yes/no window's art: two rows, a cursor, and nothing else.
//!
//! The answer rules — up/down edges, Speak on the cursor's row, Cancel as the
//! direct NO — live in `psiv-runtime`'s dialogue choice state. This module
//! only knows how the prompt looks: the `yes_no` record's window from the
//! pack, the menu font, and `ArtNem_Window` pattern $6E8 as the cursor.
use super::{Quad, WindowView};
use crate::pack_assets::PackAssets;
use crate::window_chrome::{cut_word, nine_slice};
use godot::classes::ImageTexture;
use godot::prelude::*;
use psiv_data::DialogueSet;

pub(super) struct ChoiceView {
    font: Gd<ImageTexture>,
    cursor: Gd<ImageTexture>,
    origin: Vector2,
    cells: (i32, i32),
}

impl ChoiceView {
    pub(super) fn build(assets: &PackAssets, set: &DialogueSet) -> Option<Self> {
        let record = set.window.windows.iter().find(|w| w.name == "yes_no")?;
        let text = set.window.text_window.rect;
        let strip = assets.load_image(&set.window.png)?;
        Some(Self {
            font: assets.load_texture("dialogue/menu_font.png")?,
            // ArtNem_Window pattern $6E8.
            cursor: cut_word(&strip, 0x6E8, false, false)?,
            origin: Vector2::new(
                (record.rect.x - text.x) as f32,
                (record.rect.y - text.y) as f32,
            ),
            cells: (record.width_cells as i32, record.height_cells as i32),
        })
    }

    pub(super) fn quads(&self, view: &WindowView, selected: usize) -> Vec<Quad> {
        let mut out = Vec::new();
        let cell = Vector2::new(8.0, 8.0);
        for (role, x, y) in nine_slice(self.cells.0, self.cells.1) {
            out.push(Quad {
                texture: view.tiles.get(role).clone(),
                dest: Rect2::new(
                    self.origin + Vector2::new(x as f32 * 8.0, y as f32 * 8.0),
                    cell,
                ),
                src: Rect2::new(Vector2::ZERO, cell),
            });
        }
        for (row, label) in ["YES", "NO"].iter().enumerate() {
            for (column, ch) in label.bytes().enumerate() {
                let glyph = ch - b'A';
                out.push(Quad {
                    texture: self.font.clone(),
                    dest: Rect2::new(
                        self.origin
                            + Vector2::new(16.0 + column as f32 * 8.0, 8.0 + row as f32 * 16.0),
                        cell,
                    ),
                    src: Rect2::new(
                        Vector2::new(f32::from(glyph % 16) * 8.0, f32::from(glyph / 16) * 8.0),
                        cell,
                    ),
                });
            }
        }
        out.push(Quad {
            texture: self.cursor.clone(),
            dest: Rect2::new(
                self.origin + Vector2::new(8.0, 8.0 + selected as f32 * 16.0),
                cell,
            ),
            src: Rect2::new(Vector2::ZERO, cell),
        });
        out
    }
}
