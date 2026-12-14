//! The staged panel-plane stack, palette notifications and the red-flash
//! overlay.
//!
//! [`psiv_frame::scene::planes::ScenePanels`] owns the backup stack, DMA
//! visibility, palette selection and tiled 320×224 composition. This bridge
//! forwards scene ops and uploads the single composed plane texture.

use godot::prelude::*;

use crate::cram_art::SharedCram;

use super::{CutsceneLayer, SCREEN};

impl CutsceneLayer {
    /// Draws the composed panel plane for the last `DmaPlanes`.
    pub(super) fn draw_planes(&mut self) {
        let texture = {
            let cram = self.cram.as_ref().map(|c| c.borrow());
            let status = match self.panels.sync(cram.as_deref(), &self.pack_assets) {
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

    /// Hands over the field's live palette.
    pub(crate) fn set_cram(&mut self, cram: SharedCram) {
        if let Some(text) = self.text_layer.as_mut() {
            text.bind_mut().set_cram(std::rc::Rc::clone(&cram));
        }
        self.cram = Some(cram);
    }

    /// The live palette changed: redraw any visible panel, picture or opening.
    pub(crate) fn palette_changed(&mut self) {
        if let Some(text) = self.text_layer.as_mut() {
            text.bind_mut().refresh();
        }
        if !self.panels.visible().is_empty() {
            self.base_mut().queue_redraw();
        }
        if self.picture_visible() {
            self.sync_picture();
        }
        if self.opening.visible() {
            self.base_mut().queue_redraw();
        }
    }

    pub(crate) fn panel_create(&mut self, id: u16) {
        if self.panels.create(id) {
            godot_print!("scene panel staged: {id:#05x}");
        } else {
            godot_error!("scene panel {id:#05x} is not decoded in the runtime pack");
        }
    }

    pub(crate) fn panel_destroy_last(&mut self) {
        match self.panels.destroy_last() {
            Some(id) => godot_print!("scene panel destroyed: last {id:#05x}"),
            None => {
                godot_warn!("Panel_Destroy stack underflow: no staged panel");
            }
        }
    }

    /// A `$F2` palette action: the runtime's CRAM model applied it; redraw
    /// so the panels show it.
    pub(crate) fn refresh_palette(&mut self) {
        self.base_mut().queue_redraw();
        godot_print!("dialogue action: palette refresh");
    }

    /// Small red-palette overlay used by the three retail dialogue effects
    /// whose source writes CRAM synchronously instead of loading a panel.
    pub(crate) fn red_flash(&mut self, frames: u8) {
        self.flash.extend(frames);
        let visible = self.shows_anything();
        self.base_mut().set_visible(visible);
        self.base_mut().queue_redraw();
    }

    /// Ends a red flash early: the title a defeat restores takes the screen.
    pub(crate) fn clear_red_flash(&mut self) {
        if !self.flash.active() {
            return;
        }
        self.flash.clear();
        let visible = self.shows_anything();
        self.base_mut().set_visible(visible);
        self.base_mut().queue_redraw();
    }

    pub(crate) fn panel_destroy_all(&mut self) {
        self.panels.destroy_all();
        let visible = self.shows_anything();
        self.base_mut().set_visible(visible);
        self.base_mut().queue_redraw();
        godot_print!("scene panels destroyed: all");
    }

    pub(crate) fn stage_clear_planes(&mut self) {
        self.panels.stage_clear();
    }

    pub(crate) fn dma_planes(&mut self) {
        self.panels.dma();
        let visible = self.shows_anything();
        self.base_mut().set_visible(visible);
        self.base_mut().queue_redraw();
        godot_print!(
            "scene DMA planes: {} visible panel(s){}",
            self.panels.visible().len(),
            if self.picture_visible() {
                ", plane A picture"
            } else {
                ""
            }
        );
    }

    /// Whether the layer has anything to draw: the opening, credits, the generic
    /// window, a visible panel, a plane-A picture or a red flash.
    pub(super) fn shows_anything(&self) -> bool {
        self.text_layer
            .as_ref()
            .is_some_and(|text| text.is_visible())
            || self.opening.visible()
            || self.credits_visible()
            || self.window.visible()
            || !self.panels.visible().is_empty()
            || self.picture_visible()
            || self.flash.active()
    }

    /// Draws the red-palette overlay while `red_flash` frames remain.
    pub(super) fn draw_red_flash(&mut self) {
        if self.flash.active() {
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
