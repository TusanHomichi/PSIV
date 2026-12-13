//! Materialize the battle plane in display order. All placement and
//! window decisions come from the engine-free draw list.

use super::BattleScreen;
use crate::window_chrome::Quad;
use godot::prelude::*;
use psiv_frame::Rect;
use psiv_frame::battle::{Art, Blit};

fn rect(r: Rect) -> Rect2 {
    Rect2::new(
        Vector2::new(r.x as f32, r.y as f32),
        Vector2::new(r.width as f32, r.height as f32),
    )
}

pub(super) fn compose(screen: &mut BattleScreen) {
    let windows = match screen.vehicle_index {
        Some(vehicle) => screen.mounted_chromes.get(&vehicle),
        None => screen.chrome.as_ref(),
    };
    let (Some(chrome), Some(view)) = (windows, screen.view.as_ref()) else {
        return;
    };
    let panel = screen
        .vehicle_index
        .and_then(|id| screen.vehicle_panels.get(&id));
    let list = chrome.layout.draw(
        view,
        screen.vehicle_index.is_some(),
        &screen.enemy_positions,
    );
    for id in list.unknown_skills {
        godot_error!("vehicle skill id {id} has no VehicleAttackNames entry");
    }
    let quads: Vec<_> = list
        .blits
        .into_iter()
        .filter_map(|Blit { art, dest, src }| {
            let texture = match art {
                Art::Panel => panel?.texture.clone(),
                Art::Command(pattern) => screen.tiles.texture(pattern)?,
                _ => chrome.texture(art)?.clone(),
            };
            Some(Quad {
                texture,
                src: rect(src),
                dest: rect(dest),
            })
        })
        .collect();
    crate::window_chrome::draw_quads(&mut screen.base_mut(), &quads);
}
