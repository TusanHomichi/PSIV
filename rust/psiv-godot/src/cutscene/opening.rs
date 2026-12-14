//! Opening background upload from the reconciled `OpeningPlane` cache.

use godot::prelude::*;
use psiv_frame::palette::CramState;

use super::CutsceneLayer;

impl CutsceneLayer {
    /// Draws the composed opening stage and narration band while active.
    pub(super) fn draw_opening(&mut self, cram: &CramState) {
        let texture = {
            let status = match self.opening.sync(Some(cram), &self.pack_assets) {
                Ok(status) => status,
                Err(error) => {
                    godot_error!("opening background: {error}");
                    self.opening_texture.invalidate();
                    return;
                }
            };
            self.opening_texture.sync(status, "opening background")
        };
        if let Some(texture) = texture {
            self.base_mut().draw_texture(&texture, Vector2::ZERO);
        }
    }
}
