//! Present the complete battle plane at the same z-order as the stage's
//! previous window canvas. Transparent pixels expose lower art.
use super::BattleScreen;
use crate::pack_assets::PackAssets;
use godot::classes::{Image, ImageTexture, image::Format};
use godot::prelude::*;
use psiv_data::{DamageDigitArt, DialogueSet};
use psiv_frame::battle::Pictures;
use psiv_frame::surface::Sheet;
use psiv_frame::{HEIGHT, WIDTH};

/// Keep Godot's file-format support for mod images. Only the decode and
/// conversion to RGBA8 are engine specific.
fn sheet(mut image: Gd<Image>) -> Option<Sheet> {
    image.convert(Format::RGBA8);
    Sheet::from_rgba(
        image.get_width(),
        image.get_height(),
        image.get_data().to_vec(),
    )
}

pub(super) fn pictures(assets: &PackAssets, set: &DialogueSet) -> Option<Pictures> {
    let damage = DamageDigitArt::load_overlay(assets.overlay())
        .inspect_err(|error| {
            godot_error!("battle: damage-number art failed to load: {error}");
        })
        .ok()?;
    Some(Pictures {
        strip: sheet(assets.load_image(&set.window.png)?)?,
        font: sheet(assets.load_menu_font_image()?)?,
        damage,
    })
}

pub(super) fn compose(screen: &mut BattleScreen) {
    let windows = match screen.vehicle_index {
        Some(vehicle) => screen.mounted_chromes.get(&vehicle),
        None => screen.chrome.as_ref(),
    };
    let (Some(chrome), Some(commands), Some(view)) =
        (windows, screen.commands.as_ref(), screen.view.as_ref())
    else {
        return;
    };
    let list = chrome.draw_list(view, &screen.enemy_positions);
    for id in &list.unknown_skills {
        godot_error!("vehicle skill id {id} has no VehicleAttackNames entry");
    }
    if let Err(blit) = chrome.rasterize(&list, commands, &mut screen.plane) {
        godot_error!("battle: cannot draw {blit:?}");
        return;
    }
    let Some(image) = Image::create_from_data(
        WIDTH as i32,
        HEIGHT as i32,
        false,
        Format::RGBA8,
        &PackedByteArray::from(screen.plane.rgba()),
    ) else {
        godot_error!("battle: cannot build the window plane image");
        return;
    };
    if let Some(texture) = &mut screen.plane_texture {
        texture.update(&image);
    } else {
        screen.plane_texture = ImageTexture::create_from_image(&image);
    }
    if let Some(texture) = screen.plane_texture.clone() {
        screen.base_mut().draw_texture(&texture, Vector2::ZERO);
    } else {
        godot_error!("battle: cannot upload the window plane");
    }
}
