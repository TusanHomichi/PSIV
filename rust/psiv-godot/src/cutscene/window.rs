//! Present the generic window between the scene pictures and red flash.
use super::CutsceneLayer;
use godot::prelude::*;
use psiv_core::PresentationAsset;

impl CutsceneLayer {
    pub(super) fn draw_window(&mut self) {
        if let Some(texture) = self.window_texture.compose(&self.window.quads()) {
            self.base_mut().draw_texture(&texture, Vector2::ZERO);
        }
    }

    pub(crate) fn window_destroy(&mut self) {
        self.window.destroy();
        let visible = self.shows_anything();
        self.base_mut().set_visible(visible);
        self.base_mut().queue_redraw();
    }

    pub(crate) fn window_create(&mut self) {
        self.window.create();
        self.base_mut().set_visible(true);
        self.base_mut().queue_redraw();
    }

    pub(crate) fn load_window_tiles(&self, asset: PresentationAsset) {
        godot_print!("scene generic window tiles loaded: {asset:?}");
    }

    pub(crate) fn load_portrait(&self, asset: PresentationAsset) {
        if asset == PresentationAsset::ShopkeeperDialPortrait2 && !self.window.has_portrait() {
            godot_error!("scene shopkeeper portrait was not emitted in the presentation pack");
        }
    }

    pub(crate) fn draw_portrait(&mut self, x: u8, y: u8, width: u8, height: u8) {
        self.window.draw_portrait(x, y, width, height);
        self.base_mut().queue_redraw();
    }
}
