//! Attach the presenter's two display layers to the visible game surface.
//! Reuse both nodes across camera changes, title restores and battle holds.

use crate::Field;
use crate::field_overlay::{framed_surface, world_view_size};
use godot::classes::ColorRect;
use godot::prelude::*;

impl Field {
    pub(super) fn poison_flash_node(&self) -> Option<&Gd<ColorRect>> {
        let [flash, _] = &self.display_layers;
        flash.as_ref()
    }

    pub(super) fn sync_display_layers(&mut self) {
        let overlays = self
            .session
            .as_ref()
            .map_or_else(Default::default, |session| {
                self.presenter
                    .borrow()
                    .display_overlays(session, self.presentation_style())
            });
        let surface = if overlays.poison_flash.is_some() || overlays.display_off.is_some() {
            self.camera.as_ref().map(|camera| {
                let (width, height) = self.presentation_aperture();
                let view = world_view_size(self.base().get_viewport_rect().size, camera.get_zoom());
                framed_surface(Vector2::ZERO, view, Vector2::new(width, height))
            })
        } else {
            None
        };
        for (index, (z, colour)) in overlays.layers().into_iter().enumerate() {
            let Some(((position, size), [r, g, b, a])) = surface.zip(colour) else {
                if let Some(node) = self.display_layers[index].as_mut() {
                    node.hide();
                }
                continue;
            };
            let mut node = self.display_layers[index].take().unwrap_or_else(|| {
                let mut node = ColorRect::new_alloc();
                node.set_z_index(z);
                // Use the same camera-local space as the frame bars.
                self.camera
                    .as_mut()
                    .expect("display surface needs a camera")
                    .add_child(&node);
                node
            });
            node.set_color(Color::from_rgba(r, g, b, a));
            node.set_position(position);
            node.set_size(size);
            node.show();
            self.display_layers[index] = Some(node);
        }
    }
}
