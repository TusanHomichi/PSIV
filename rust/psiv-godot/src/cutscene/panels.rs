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
        text_visible
            || state.opening_visible()
            || self.credits_visible()
            || state.scene_window().visible()
            || !state.panels().visible().is_empty()
            || state.picture().visible().is_some()
            || state.red_flash().active()
    }

    /// Draws the red-palette overlay while observed `RedFlash` frames remain.
    pub(super) fn draw_red_flash(&mut self, flash: &RedFlash) {
        if flash.active() {
            let color = if self.reduce_flashes {
                Color::from_rgba(0.65, 0.10, 0.14, 0.24)
            } else {
                Color::from_rgba(0.8, 0.0, 0.0, 0.55)
            };
            self.base_mut()
                .draw_rect(Rect2::new(Vector2::ZERO, SCREEN), color);
        }
    }
}
