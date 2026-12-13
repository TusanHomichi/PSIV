//! Draw the loader's two planes from their uploaded rows and live palette.
use super::BattleScreen;
use godot::classes::image::Format;
use godot::classes::{Image, ImageTexture, Sprite2D};
use godot::prelude::*;
use psiv_frame::{
    HEIGHT, WIDTH,
    battle::loading::{Loading, Plane},
    surface::Surface,
};
use psiv_runtime::BattleLoadView;

fn plane(sprite: &Gd<Sprite2D>) -> Option<Plane> {
    let mut image = sprite.get_texture()?.get_image()?;
    // The prepared plane contains only the full resolution picture.
    if image.has_mipmaps() {
        image.clear_mipmaps();
    }
    let picture = crate::plane::sheet(image)?;
    let at = sprite.get_position();
    Some(Plane::from_sheet(&picture, [at.x as i32, at.y as i32]))
}

pub(super) struct LoadingStage {
    node: Gd<Sprite2D>,
    pictures: Loading,
    plane: Surface,
    surface: Option<(Gd<Image>, Gd<ImageTexture>)>,
}

impl BattleScreen {
    pub(crate) fn loading(&self) -> bool {
        self.load.is_some()
    }

    pub(crate) fn finish_loading(&mut self) {
        if let Some(mut load) = self.load.take() {
            load.node.queue_free();
        }
    }

    pub(crate) fn draw_load(&mut self, view: BattleLoadView) {
        if self.load.is_none() {
            for enemy in &mut self.enemy_nodes {
                enemy.node.set_visible(view.enemy_visible(enemy.fighter));
            }
            let mut node = Sprite2D::new_alloc();
            node.set_centered(false);
            node.set_z_index(20);
            self.base_mut().add_child(&node);
            self.load = Some(LoadingStage {
                node,
                pictures: Loading {
                    background: self.background.as_ref().and_then(plane),
                    enemies: self
                        .enemy_nodes
                        .iter()
                        .filter_map(|enemy| Some((enemy.fighter, plane(&enemy.node)?)))
                        .collect(),
                },
                plane: Surface::default(),
                surface: None,
            });
        }
        let Some(load) = self.load.as_mut() else {
            return;
        };
        load.pictures.draw(view, &mut load.plane);
        let bytes = PackedByteArray::from(load.plane.rgba());
        match load.surface.as_mut() {
            Some((image, texture)) => {
                image.set_data(WIDTH as i32, HEIGHT as i32, false, Format::RGBA8, &bytes);
                texture.update(&*image);
            }
            None => {
                if let Some(image) = Image::create_from_data(
                    WIDTH as i32,
                    HEIGHT as i32,
                    false,
                    Format::RGBA8,
                    &bytes,
                ) && let Some(texture) = ImageTexture::create_from_image(&image)
                {
                    load.node.set_texture(&texture);
                    load.surface = Some((image, texture));
                }
            }
        }
    }
}
