//! VDP register 1's display-enable bit, presented.
//!
//! While the runtime's bit is clear ([`psiv_runtime::CramView::display`]) the
//! cartridge shows the backdrop alone: no plane, sprite or window. The shell
//! draws that as one rect over the 320x224 frame in the backdrop's colour,
//! above the windows and the scene's covers. A battle and the title enable
//! the display themselves, so neither shows it. Off a palette that is not
//! live the shell's covers stand in, as they do for the fades.

use godot::classes::ColorRect;
use godot::prelude::*;
use psiv_frame::display::display_off_colour;

use crate::Field;

/// Above the dialogue window and the menus (z 1000).
const DISPLAY_OFF_Z: i32 = 1001;

impl Field {
    /// Shows or hides the display-off rect for this frame. `field` is false
    /// on the frames a battle or the title presents.
    pub(super) fn sync_display(&mut self, field: bool) {
        let colour = self
            .session
            .as_ref()
            .filter(|_| field)
            .and_then(|session| display_off_colour(session.runtime().cram()));
        let Some([r, g, b]) = colour else {
            if let Some(node) = self.display_off.as_mut() {
                node.set_visible(false);
            }
            return;
        };
        // The authentic 320x224 frame; the letterbox masks the rest.
        let Some(top_left) = self.surface_top_left() else {
            return;
        };
        let frame = crate::retail_surface::SURFACE;
        if self.display_off.is_none() {
            let mut node = ColorRect::new_alloc();
            node.set_z_index(DISPLAY_OFF_Z);
            self.base_mut().add_child(&node);
            self.display_off = Some(node);
        }
        if let Some(node) = self.display_off.as_mut() {
            node.set_color(Color::from_rgba8(r, g, b, 255));
            node.set_position(top_left);
            node.set_size(frame);
            node.set_visible(true);
        }
    }
}
