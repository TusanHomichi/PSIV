//! The display boundary for transparent 320x224 software planes. Keep
//! native image decoding for mod formats and reuse the GPU texture.
use godot::classes::{Image, ImageTexture, Node2D, image::Format};
use godot::prelude::*;
use psiv_frame::surface::{Sheet, Surface};
use psiv_frame::window::{Quad, rasterize};
use psiv_frame::{HEIGHT, WIDTH};

/// Keep Godot's file-format support for mod images. Only the decode and
/// conversion to RGBA8 are engine specific.
pub(crate) fn sheet(mut image: Gd<Image>) -> Option<Sheet> {
    image.convert(Format::RGBA8);
    Sheet::from_rgba(
        image.get_width(),
        image.get_height(),
        image.get_data().to_vec(),
    )
}

pub(crate) fn upload(
    plane: &Surface,
    texture: &mut Option<Gd<ImageTexture>>,
) -> Option<Gd<ImageTexture>> {
    let image = Image::create_from_data(
        WIDTH as i32,
        HEIGHT as i32,
        false,
        Format::RGBA8,
        &PackedByteArray::from(plane.rgba()),
    )?;
    if let Some(existing) = texture {
        existing.update(&image);
    } else {
        *texture = ImageTexture::create_from_image(&image);
    }
    texture.clone()
}

/// Each window layer keeps its own texture and therefore its own CRAM
/// material. Only redraws allocate the temporary CPU buffer.
#[derive(Default)]
pub(crate) struct MenuTexture(Option<Gd<ImageTexture>>);
impl MenuTexture {
    pub(crate) fn compose(&mut self, quads: &[Quad]) -> Option<Gd<ImageTexture>> {
        if quads.is_empty() {
            return None;
        }
        let mut plane = Surface::default();
        if let Err((src, dest)) = rasterize(quads, &mut plane) {
            godot_error!("menu: cannot draw {src} at {dest}");
            return None;
        }
        let texture = upload(&plane, &mut self.0);
        if texture.is_none() {
            godot_error!("menu: cannot upload its window plane");
        }
        texture
    }
}

/// Shared field-window z-index: above field actors and sprites, below screen transitions.
pub(crate) const OVERLAY_Z_INDEX: i32 = 1000;

/// Configures an overlay window node's z-layer and initial hidden state.
pub(crate) fn init_overlay_node(node: &mut Node2D) {
    node.set_z_index(OVERLAY_Z_INDEX);
    node.set_z_as_relative(false);
    node.set_visible(false);
}

/// Convert an unscaled frame or atlas rectangle into Godot coordinates.
pub(crate) fn frame_rect(r: psiv_frame::Rect) -> Rect2 {
    Rect2::new(
        Vector2::new(r.x as f32, r.y as f32),
        Vector2::new(r.width as f32, r.height as f32),
    )
}
