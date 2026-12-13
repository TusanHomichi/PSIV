//! Overworld planet map screen (`FieldRoutine_WorldMap`, #122).
//!
//! Draws the decoded Motavia (256x256) or Dezolis (256x128) overview image
//! wrapped smoothly at `(scroll_x, scroll_y)`, a blinking party marker at
//! `(marker_x, marker_y)`, and a small top-left planet label box.

use std::collections::HashMap;
use std::rc::Rc;

use godot::classes::{INode2D, ImageTexture, Node2D};
use godot::prelude::*;

use psiv_frame::{overview::world_map, surface::Sheet};
use psiv_runtime::WorldMapView;

use crate::Field;
use crate::pack_assets::PackAssets;
use crate::window_chrome::init_overlay_node;
use crate::window_layer::WindowLayer;
use psiv_frame::camp::CampChrome;

#[derive(GodotClass)]
#[class(base=Node2D)]
pub(crate) struct WorldMapScreen {
    base: Base<Node2D>,
    pack_assets: PackAssets,
    chrome: Option<Rc<CampChrome>>,
    windows: Option<Gd<WindowLayer>>,
    pictures: HashMap<String, Sheet>,
    texture: Option<Gd<ImageTexture>>,
    view: Option<WorldMapView>,
}

#[godot_api]
impl INode2D for WorldMapScreen {
    fn init(base: Base<Node2D>) -> Self {
        Self {
            base,
            pack_assets: PackAssets::default(),
            chrome: None,
            windows: None,
            pictures: HashMap::new(),
            texture: None,
            view: None,
        }
    }

    fn ready(&mut self) {
        init_overlay_node(&mut self.base_mut());
        self.windows();
    }

    fn draw(&mut self) {
        let Some(view) = self.view.as_ref() else {
            return;
        };
        if !self.pictures.contains_key(&view.png)
            && let Some(sheet) = self
                .pack_assets
                .load_image(&view.png)
                .and_then(crate::plane::sheet)
        {
            self.pictures.insert(view.png.clone(), sheet);
        }
        let plane = world_map(view, self.pictures.get(&view.png));
        if let Some(texture) = crate::plane::upload(&plane, &mut self.texture) {
            self.base_mut().draw_texture(&texture, Vector2::ZERO);
        } else {
            godot_error!("world map: cannot upload overview");
        }
    }
}

impl WorldMapScreen {
    pub(crate) fn configure(&mut self, assets: &PackAssets, chrome: Option<Rc<CampChrome>>) {
        self.pack_assets = assets.clone();
        self.chrome = chrome;
    }

    pub(crate) fn sync(&mut self, view: Option<WorldMapView>) {
        let changed = self.view != view;
        self.view = view;
        let visible = self.view.is_some();
        self.base_mut().set_visible(visible);
        if changed {
            self.sync_label();
            self.base_mut().queue_redraw();
        }
    }

    fn sync_label(&mut self) {
        let Some(chrome) = self.chrome.as_ref() else {
            return;
        };
        let quads = match self.view.as_ref() {
            Some(view) => chrome.world_label(view),
            None => Vec::new(),
        };
        let mut layer = self.windows();
        layer.bind_mut().show(quads);
    }

    /// The layer the planet label box is drawn on, for the shell to give
    /// line 2's window material (`window_palette::WindowNode::WorldMap`).
    pub(crate) fn windows(&mut self) -> Gd<WindowLayer> {
        if let Some(layer) = self.windows.as_ref() {
            return layer.clone();
        }
        let mut layer = WindowLayer::named("Windows");
        layer.set_z_index(10);
        self.base_mut().add_child(&layer);
        self.windows = Some(layer.clone());
        layer
    }
}

impl Field {
    pub(crate) fn present_world_map(&mut self) {
        let view = self
            .session
            .as_ref()
            .and_then(|session| session.world_map_view());
        let visible = view.is_some();
        if let Some(screen) = self.world_map.as_mut() {
            screen.bind_mut().sync(view);
        }
        if visible
            && let Some(top_left) = self.surface_top_left()
            && let Some(screen) = self.world_map.as_mut()
        {
            screen.set_position(top_left);
        }
    }
}
