//! The opening image and the narration text drawn over it.
//!
//! `LoadTitleImage` puts the stage on the frame and hands the crawl to
//! [`TextPlaneLayer`](super::text_layer::TextPlaneLayer), a child node with
//! its own CRAM text ramp. [`psiv_frame::scene::planes::OpeningPlane`] owns the
//! backdrop colour, band offset, tiled clipping and live-CRAM vs baked
//! selection; this module uploads that plane in frame order.

use godot::prelude::*;

use super::CutsceneLayer;

impl CutsceneLayer {
    /// The Session's full RunText2 record; the shell never types or waits.
    pub(crate) fn sync_flight_caption(&mut self, caption: Option<&str>) {
        if let Some(text) = self.text_layer.as_mut() {
            text.bind_mut().flight_caption(caption);
        }
    }

    /// Draws the composed opening stage and narration band while active.
    pub(super) fn draw_opening(&mut self) {
        let texture = {
            let cram = self.cram.as_ref().map(|c| c.borrow());
            let status = match self.opening.sync(cram.as_deref(), &self.pack_assets) {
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

    pub(crate) fn begin_opening(&mut self) {
        self.opening.begin();
        if let Some(text) = self.text_layer.as_mut() {
            text.bind_mut().clear();
        }
        self.base_mut().set_visible(true);
        self.base_mut().queue_redraw();
    }

    pub(crate) fn end_opening(&mut self) {
        self.opening.end();
        if let Some(text) = self.text_layer.as_mut() {
            text.bind_mut().clear();
        }
        let visible = self.shows_anything();
        self.base_mut().set_visible(visible);
        self.base_mut().queue_redraw();
    }

    pub(crate) fn draw_text(
        &mut self,
        tree_rom_addr: Option<u32>,
        entry: u16,
        plane: u32,
        vram: u32,
    ) {
        if let Some(text) = self.text_layer.as_mut() {
            let decoded = { text.bind().entry(tree_rom_addr, entry).cloned() };
            if let Some(entry) = decoded {
                text.bind_mut().draw_entry(&entry, plane, vram);
            } else {
                godot_warn!("plane text entry {entry} has no decoded tree record");
            }
        }
        self.base_mut().set_visible(true);
        self.base_mut().queue_redraw();
    }

    pub(crate) fn set_text_colour(&mut self, colour: u16) {
        if let Some(text) = self.text_layer.as_mut() {
            text.bind_mut().set_colour(colour);
        }
    }

    pub(crate) fn fade_text(&mut self, direction: i8) {
        if let Some(text) = self.text_layer.as_mut() {
            text.bind_mut().set_fade(direction);
        }
    }

    /// Advances the narration layer's own typewriter and fade clock.
    pub(super) fn tick_opening_text(&mut self) {
        if let Some(text) = self.text_layer.as_mut() {
            text.bind_mut().tick();
        }
    }
}

impl CutsceneLayer {
    pub(crate) fn consume_text_op(&mut self, op: &psiv_core::SceneOp) {
        if let Some(text) = self.text_layer.as_mut() {
            text.bind_mut().consume(op);
        }
    }
}
