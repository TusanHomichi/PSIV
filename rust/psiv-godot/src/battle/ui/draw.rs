//! Present the complete battle plane at the same z-order as the stage's
//! previous window canvas. Transparent pixels expose lower art.
use super::BattleScreen;
use crate::pack_assets::PackAssets;
use crate::plane::{sheet, upload};
use godot::prelude::*;
use psiv_data::{DamageDigitArt, DialogueSet};
use psiv_frame::battle::Pictures;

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
    if let Some(texture) = upload(&screen.plane, &mut screen.plane_texture) {
        screen.base_mut().draw_texture(&texture, Vector2::ZERO);
    } else {
        godot_error!("battle: cannot upload the window plane");
    }
}
