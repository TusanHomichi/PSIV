//! Uploading the plane-A scene picture below `FieldCanvas` (`PICTURE_Z = 1`).

use godot::classes::Sprite2D;
use godot::prelude::*;
use psiv_frame::palette::CramState;

use super::CutsceneLayer;

/// Below the single `FieldCanvas` sprite (`FIELD_CANVAS_Z = 5`), which clears
/// its map planes to transparent alpha while a scene picture is shown so
/// field sprites still composite over the picture.
const PICTURE_Z: i32 = 1;

impl CutsceneLayer {
    /// Uploads the composed plane-A picture onto the picture sprite.
    pub(super) fn sync_picture(&mut self, cram: &CramState) {
        let texture = {
            let status = match self.picture.sync(Some(cram), &self.pack_assets) {
                Ok(status) => status,
                Err(error) => {
                    godot_error!("scene picture: {error}");
                    self.picture_texture.invalidate();
                    if let Some(sprite) = self.picture_sprite.as_mut() {
                        sprite.set_visible(false);
                    }
                    return;
                }
            };
            self.picture_texture.sync(status, "scene picture")
        };
        match texture {
            Some(texture) => {
                let sprite = self.picture_sprite();
                sprite.set_texture(&texture);
                sprite.set_visible(true);
            }
            None => {
                if let Some(sprite) = self.picture_sprite.as_mut() {
                    sprite.set_visible(false);
                }
            }
        }
    }

    fn picture_sprite(&mut self) -> &mut Gd<Sprite2D> {
        if self.picture_sprite.is_none() {
            let mut sprite = Sprite2D::new_alloc();
            sprite.set_centered(false);
            sprite.set_z_as_relative(false);
            sprite.set_z_index(PICTURE_Z);
            sprite.set_visible(false);
            self.base_mut().add_child(&sprite);
            self.picture_sprite = Some(sprite);
        }
        self.picture_sprite.as_mut().expect("created above")
    }
}
