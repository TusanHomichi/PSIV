//! Upload of the mounted panel that the shared plane places.
use godot::classes::{Image, ImageTexture, image::Format};
use godot::prelude::*;
use psiv_data::VehiclePanelArt;
use psiv_frame::battle::vehicle_panel::{PANEL_COLUMNS, PANEL_ROWS, pixels};

/// One machine's panel, drawn whole.
pub(super) struct VehiclePanel {
    pub(super) texture: Gd<ImageTexture>,
}

impl VehiclePanel {
    /// The panel of `art` in the vehicle's `line_3`.
    pub(super) fn build(art: &VehiclePanelArt, line_3: &[u16; 15]) -> Option<VehiclePanel> {
        let bytes = pixels(art, line_3)?;
        let image = Image::create_from_data(
            (PANEL_COLUMNS * 8) as i32,
            (PANEL_ROWS * 8) as i32,
            false,
            Format::RGBA8,
            &PackedByteArray::from(bytes),
        )?;
        Some(VehiclePanel {
            texture: ImageTexture::create_from_image(&image)?,
        })
    }
}
