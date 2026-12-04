//! The generic cutscene dialogue window: its tiles, its portrait and the
//! rectangle one `DrawPortrait` names.
//!
//! Retail reuses one nine-tile window for scene dialogue that is not a panel;
//! `window_create`/`window_destroy` own its visibility and `draw_window` emits
//! it with the portrait in the layer's frame order.

use godot::prelude::*;
use psiv_core::PresentationAsset;

use super::CutsceneLayer;
use crate::window_chrome::nine_slice;

impl CutsceneLayer {
    /// Draws the generic window and its portrait, when the window is up.
    pub(super) fn draw_window(&mut self) {
        if self.generic_window_visible {
            self.draw_generic_window();
        }
        if let (Some(texture), Some(rect)) =
            (self.generic_portrait.clone(), self.generic_portrait_rect)
        {
            self.base_mut().draw_texture_rect(&texture, rect, true);
        }
    }

    pub(crate) fn window_destroy(&mut self) {
        self.generic_window_visible = false;
        self.generic_portrait_rect = None;
        let visible = self.shows_anything();
        self.base_mut().set_visible(visible);
        self.base_mut().queue_redraw();
    }

    pub(crate) fn window_create(&mut self) {
        self.generic_window_visible = true;
        self.base_mut().set_visible(true);
        self.base_mut().queue_redraw();
    }

    pub(crate) fn load_window_tiles(&self, asset: PresentationAsset) {
        godot_print!("scene generic window tiles loaded: {asset:?}");
    }

    pub(crate) fn load_portrait(&mut self, asset: PresentationAsset) {
        if asset == PresentationAsset::ShopkeeperDialPortrait2 && self.generic_portrait.is_none() {
            godot_error!("scene shopkeeper portrait was not emitted in the presentation pack");
        }
    }

    pub(crate) fn draw_portrait(&mut self, x: u8, y: u8, width: u8, height: u8) {
        self.generic_portrait_rect = Some(Rect2::new(
            Vector2::new(f32::from(x) * 8.0, f32::from(y) * 8.0),
            Vector2::new(f32::from(width) * 8.0, f32::from(height) * 8.0),
        ));
        self.base_mut().queue_redraw();
    }

    fn draw_generic_window(&mut self) {
        let Some(tiles) = self.window_tiles.as_ref() else {
            return;
        };
        let rect = self.generic_window_rect;
        let columns = (rect.size.x / 8.0).round() as i32;
        let rows = (rect.size.y / 8.0).round() as i32;
        let cells: Vec<_> = nine_slice(columns, rows)
            .map(|(role, x, y)| {
                let dest = Rect2::new(
                    rect.position + Vector2::new(x as f32 * 8.0, y as f32 * 8.0),
                    Vector2::new(8.0, 8.0),
                );
                (tiles.get(role).clone(), dest)
            })
            .collect();
        for (texture, dest) in cells {
            self.base_mut().draw_texture_rect(&texture, dest, false);
        }
    }
}
