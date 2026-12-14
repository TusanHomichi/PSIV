//! Present the generic scene window between the scene pictures and red flash.

use super::CutsceneLayer;
use godot::prelude::*;
use psiv_frame::scene::window::SceneWindow;

impl CutsceneLayer {
    pub(super) fn draw_window(&mut self, window: &SceneWindow) {
        if let Some(texture) = self.window_texture.compose(&window.quads()) {
            self.base_mut().draw_texture(&texture, Vector2::ZERO);
        }
    }
}
