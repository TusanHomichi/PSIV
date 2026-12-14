//! Presenting the plane-A picture a scene draws itself, outside `Panel_Create`.
//!
//! [`psiv_frame::scene::planes::ScenePictureLayer`] owns staging, DMA
//! visibility, screen-offset placement, clipping and live-CRAM vs baked
//! selection on a reusable 320×224 plane. This module uploads that single plane
//! onto a child `Sprite2D` drawn at an absolute z between the map and the
//! party.

use godot::classes::Sprite2D;
use godot::prelude::*;
use psiv_core::SceneOp;
use psiv_frame::scene::planes::PictureChange;

use super::CutsceneLayer;

/// Below the single `FieldCanvas` sprite (`FIELD_CANVAS_Z = 5`), which clears
/// its map planes to transparent alpha while a scene picture is shown so
/// field sprites still composite over the picture.
const PICTURE_Z: i32 = 1;

impl CutsceneLayer {
    /// Applies one scene op to the picture plane, before the op's other
    /// presentation. `art_loaded` says whether the scene ran a `LoadArt`.
    pub(crate) fn consume_picture_op(
        &mut self,
        op: &SceneOp,
        art_loaded: impl Fn(u32, u16) -> bool,
    ) -> PictureChange {
        let had_state = self.picture.has_state();
        let before_visible = self.picture.visible();
        let change = self.picture.consume(op, art_loaded);
        match change {
            PictureChange::Staged(source) => {
                godot_print!("scene picture staged: {source:#08x}");
            }
            PictureChange::ArtMissing { source, art, tile } => {
                godot_error!(
                    "scene picture {source:#08x} needs LoadArt {art:#08x} at tile {tile:#05x} first"
                );
            }
            PictureChange::Cleared if had_state => {
                godot_print!("scene picture cleared");
            }
            _ => {}
        }
        if self.picture.visible() != before_visible {
            self.sync_picture();
        }
        change
    }

    /// Whether plane A shows a picture.
    pub(crate) fn picture_visible(&self) -> bool {
        self.picture.visible().is_some()
    }

    /// The planes are replaced outside the scene's own ops (the scene's
    /// end, a field reload, a map change, the return to title): no picture
    /// is staged or shown, and no panel is. A later DMA revives neither.
    /// Every such teardown takes this one call, so none can drop the panels
    /// and keep the picture.
    pub(crate) fn clear_planes(&mut self) {
        if self.picture.has_state() {
            godot_print!("scene picture cleared");
        }
        if let Some(text) = self.text_layer.as_mut() {
            text.bind_mut().clear();
        }
        self.picture.clear();
        self.sync_picture();
        self.panel_destroy_all();
    }

    /// Uploads the composed plane-A picture onto the picture sprite.
    pub(super) fn sync_picture(&mut self) {
        let texture = {
            let cram = self.cram.as_ref().map(|c| c.borrow());
            let status = match self.picture.sync(cram.as_deref(), &self.pack_assets) {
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
