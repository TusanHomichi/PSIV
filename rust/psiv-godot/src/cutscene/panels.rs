//! Panel-plane upload and red-flash draw over read-only observed state.

use godot::prelude::*;
use psiv_frame::palette::CramState;
use psiv_frame::presenter::PresentationState;
use psiv_frame::scene::planes::RedFlash;

use super::{CutsceneLayer, SCREEN};

impl CutsceneLayer {
    /// Draws the composed panel plane for the last observed `DmaPlanes`.
    pub(super) fn draw_planes(&mut self, cram: &CramState) {
        let texture = {
            let status = match self.panels.sync(Some(cram), &self.pack_assets) {
                Ok(status) => status,
                Err(error) => {
                    godot_error!("scene panels: {error}");
                    self.panel_texture.invalidate();
                    return;
                }
            };
            self.panel_texture.sync(status, "scene panels")
        };
        if let Some(texture) = texture {
            self.base_mut().draw_texture(&texture, Vector2::ZERO);
        }
    }

    /// Whether the layer has anything to draw from `state` or its credits surface.
    pub(super) fn shows_anything_for(&self, state: &PresentationState, text_visible: bool) -> bool {
        state.shows_cutscene_layer(self.credits_visible(), text_visible)
    }

    /// Draws the red-palette overlay while observed `RedFlash` frames remain.
    pub(super) fn draw_red_flash(&mut self, flash: &RedFlash) {
        if flash.active() {
            let style = if self.reduce_flashes {
                psiv_frame::display::PresentationStyle::ReduceFlashes
            } else {
                psiv_frame::display::PresentationStyle::Retail
            };
            let [r, g, b, a] = psiv_frame::display::red_flash_color(style);
            let color = Color::from_rgba(r, g, b, a);
            self.base_mut()
                .draw_rect(Rect2::new(Vector2::ZERO, SCREEN), color);
        }
    }
}
