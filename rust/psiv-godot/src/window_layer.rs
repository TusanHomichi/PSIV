//! A node that draws a list of window quads and nothing else.
//!
//! A canvas item draws through one material, and the window materials are
//! one per CRAM line (`window_palette::WindowNode::line`). A screen whose
//! window art sits on more than one line, or over a picture that is not
//! window art, hands each line's quads to its own [`WindowLayer`] child, and
//! the shell gives that child its line's material (`Field::attach_window_line`).

use godot::classes::{INode2D, Node2D};
use godot::prelude::*;

use crate::plane::MenuTexture;
use psiv_frame::window::Quad;

/// One line's window quads.
#[derive(GodotClass)]
#[class(base=Node2D)]
pub(crate) struct WindowLayer {
    base: Base<Node2D>,
    quads: Vec<Quad>,
    plane: MenuTexture,
}

#[godot_api]
impl INode2D for WindowLayer {
    fn init(base: Base<Node2D>) -> Self {
        WindowLayer {
            base,
            quads: Vec::new(),
            plane: MenuTexture::default(),
        }
    }

    fn draw(&mut self) {
        if let Some(texture) = self.plane.compose(&self.quads) {
            self.base_mut().draw_texture(&texture, Vector2::ZERO);
        }
    }
}

impl WindowLayer {
    /// A new layer named `name`, for its screen to add as a child.
    pub(crate) fn named(name: &str) -> Gd<WindowLayer> {
        let mut layer = WindowLayer::new_alloc();
        layer.set_name(name);
        layer
    }

    /// Draws `quads` from the next frame on; the same quads again draw
    /// nothing new.
    pub(crate) fn show(&mut self, quads: Vec<Quad>) {
        let same = self.quads.len() == quads.len()
            && self
                .quads
                .iter()
                .zip(&quads)
                .all(|(shown, next)| shown.same(next));
        if same {
            return;
        }
        self.quads = quads;
        self.base_mut().queue_redraw();
    }
}
