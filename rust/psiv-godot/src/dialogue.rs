//! Display a transparent dialogue plane at the retail surface origin.
//! The session owns the text and choices. The renderer owns the artwork,
//! their placement and the resulting pixels. The window shader can still
//! update the live palette without repainting a held page.

use crate::named_caches::CacheReport;
use crate::pack_assets::PackAssets;
use crate::plane::{sheet, upload};
use crate::window_chrome::{OVERLAY_Z_INDEX, init_overlay_node};
use godot::classes::{INode2D, ImageTexture, Node2D};
use godot::prelude::*;
use psiv_data::DialogueSet;
use psiv_frame::dialogue::DialoguePlane;
use psiv_runtime::DialogueView;

pub(crate) const Z_INDEX: i32 = OVERLAY_Z_INDEX;

#[derive(GodotClass)]
#[class(base=Node2D)]
pub(crate) struct DialogueWindow {
    base: Base<Node2D>,
    art: Option<DialoguePlane>,
    texture: Option<Gd<ImageTexture>>,
    pack_assets: PackAssets,
    snapshot: Option<DialogueView>,
}

#[godot_api]
impl INode2D for DialogueWindow {
    fn init(base: Base<Node2D>) -> Self {
        Self {
            base,
            art: None,
            texture: None,
            pack_assets: PackAssets::default(),
            snapshot: None,
        }
    }

    fn ready(&mut self) {
        init_overlay_node(&mut self.base_mut());
    }

    fn physics_process(&mut self, _delta: f64) {
        if self.snapshot.is_none() {
            return;
        }
        // Centre the 320x224 surface even on a taller viewport. Anchoring
        // to the viewport itself shifted the certified box by 21 pixels.
        let origin = crate::retail_surface::surface_origin(
            self.base().get_canvas_transform().affine_inverse(),
            self.base().get_viewport_rect(),
        );
        self.base_mut().set_position(origin);
    }

    fn draw(&mut self) {
        let (Some(art), Some(snapshot)) = (&self.art, &self.snapshot) else {
            return;
        };
        let (plane, missing) = match art.draw(snapshot) {
            Ok(output) => output,
            Err(error) => {
                godot_error!("dialogue: {error}");
                return;
            }
        };
        for ch in missing {
            godot_error!("dialogue: no glyph for {ch:?}");
        }
        if let Some(texture) = upload(&plane, &mut self.texture) {
            self.base_mut().draw_texture(&texture, Vector2::ZERO);
        } else {
            godot_error!("dialogue: cannot upload its window plane");
        }
    }
}

impl DialogueWindow {
    pub(crate) fn configure(&mut self, assets: &PackAssets, set: &DialogueSet) {
        self.pack_assets = assets.clone();
        self.art = match DialoguePlane::load(set, |path| sheet(assets.load_image(path)?)) {
            Ok(art) => Some(art),
            Err(error) => {
                godot_error!("dialogue: {error} in {}", assets.display_root());
                None
            }
        };
        self.cache_portrait();
        self.base_mut().queue_redraw();
    }

    pub(crate) fn set_view(&mut self, snapshot: Option<DialogueView>) {
        let changed = self.snapshot != snapshot;
        let visible = snapshot.is_some();
        self.snapshot = snapshot;
        self.cache_portrait();
        self.base_mut().set_visible(visible);
        if changed {
            self.base_mut().queue_redraw();
        }
    }

    fn cache_portrait(&mut self) {
        if let Some(id) = self.snapshot.as_ref().and_then(|view| view.portrait)
            && let Some(art) = &mut self.art
            && let Err(error) =
                art.cache_portrait(id, |path| sheet(self.pack_assets.load_image(path)?))
        {
            godot_error!("dialogue: {error}");
        }
    }

    /// The CPU cache contributes only to the Rust heap. Its pictures
    /// count against the pack ceiling, but their bytes and objects must
    /// never be subtracted from Godot's static memory (#92).
    pub(crate) fn cache_reports(&self) -> [CacheReport; 2] {
        let (entries, ceiling) = self.art.as_ref().map_or((0, 0), |art| {
            let (sheets, ceiling) = art.portrait_cache();
            (sheets.len(), ceiling)
        });
        [
            CacheReport {
                name: "dialogue_portraits",
                entries,
                textures: 0,
                nodes: 0,
                other_objects: 0,
                bytes: 0,
                ceiling,
            },
            CacheReport::textures("dialogue_plane", self.texture.iter(), 1),
        ]
    }
}
