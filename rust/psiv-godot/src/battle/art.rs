//! Engine image formats, uploads and diagnostics. The pack index,
//! placement and palette rules belong to psiv_frame::battle::art.

use godot::classes::{Image, ImageTexture, image::Format};
use godot::prelude::*;
use psiv_frame::battle::art::{BattleArt, Pictures};
use psiv_frame::surface::Sheet;

use crate::pack_assets::PackAssets;

impl Pictures for PackAssets {
    fn sheet(&self, path: &str) -> Result<Sheet, String> {
        self.load_image(path)
            .and_then(crate::plane::sheet)
            .ok_or_else(|| format!("battle art: cannot load {path}"))
    }

    fn missing_actor(&self, error: String) -> Result<(), String> {
        godot_error!("battle: {error}");
        Ok(())
    }

    fn unknown_colour(&self, path: &str) -> Result<(), String> {
        // Keep showing mod pixels outside the palette, as before. The
        // engine-free comparison refuses them rather than certify them.
        godot_error!("battle art: {path} contains a pixel outside its declared CRAM palette");
        Ok(())
    }
}

pub(super) fn loaded<T>(result: Result<T, String>) -> Option<T> {
    result
        .inspect_err(|error| {
            godot_error!("battle: {error}");
        })
        .ok()
}

pub(super) fn image(sheet: &Sheet) -> Option<Gd<Image>> {
    let size = sheet.bounds();
    Image::create_from_data(
        size.width,
        size.height,
        false,
        Format::RGBA8,
        &PackedByteArray::from(sheet.rgba()),
    )
}

pub(super) fn texture(sheet: &Sheet) -> Option<Gd<ImageTexture>> {
    ImageTexture::create_from_image(&image(sheet)?)
}

pub(super) fn enemy_texture(
    index: &BattleArt,
    assets: &PackAssets,
    id: u16,
    position: u8,
) -> Option<Gd<ImageTexture>> {
    texture(&loaded(index.enemy_base(assets, id, position))?)
}
