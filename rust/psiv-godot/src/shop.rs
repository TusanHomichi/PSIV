//! Retail shop and inn windows.
//!
//! The session supplies the shop view. The window plane in psiv-frame
//! lays out the counter, portrait, stock and prompts. This node owns the
//! Godot texture, art loading, visibility and camera placement.

use psiv_frame::surface::Sheet;
use std::rc::Rc;
use std::sync::Arc;

use godot::classes::{INode2D, Node2D};
use godot::prelude::*;

use psiv_runtime::ShopView;

use crate::pack_assets::PackAssets;
use crate::plane::MenuTexture;
use crate::window_chrome::init_overlay_node;
use psiv_frame::camp::CampChrome;

/// A modal shop/inn window owned by the field shell.
#[derive(GodotClass)]
#[class(base=Node2D)]
pub(crate) struct ShopWindow {
    base: Base<Node2D>,
    pack_assets: PackAssets,
    chrome: Option<Rc<CampChrome>>,
    plane: MenuTexture,
    /// The session's window, as of the last frame; `None` while closed.
    view: Option<ShopView>,
    portrait: Option<Arc<Sheet>>,
    /// The counter the portrait was loaded for.
    portrait_for: Option<usize>,
}

#[godot_api]
impl INode2D for ShopWindow {
    fn init(base: Base<Node2D>) -> Self {
        ShopWindow {
            base,
            pack_assets: PackAssets::default(),
            chrome: None,
            plane: MenuTexture::default(),
            view: None,
            portrait: None,
            portrait_for: None,
        }
    }

    fn ready(&mut self) {
        init_overlay_node(&mut self.base_mut());
    }

    fn draw(&mut self) {
        let (Some(chrome), Some(view)) = (&self.chrome, &self.view) else {
            return;
        };
        let quads = chrome.shop(view, self.portrait.as_ref());
        if let Some(plane) = self.plane.compose(&quads) {
            self.base_mut().draw_texture(&plane, Vector2::ZERO);
        }
    }
}

impl ShopWindow {
    /// Takes the shared window art.
    pub(crate) fn configure(&mut self, assets: &PackAssets, chrome: Option<Rc<CampChrome>>) {
        self.pack_assets = assets.clone();
        self.chrome = chrome;
        if self.chrome.is_none() {
            godot_error!(
                "shop: window/font art failed to load from {}",
                assets.display_root()
            );
        }
    }

    pub(crate) fn is_open(&self) -> bool {
        self.view.is_some()
    }

    pub(crate) fn debug_menu(&self) -> serde_json::Value {
        let Some(view) = self.view.as_ref() else {
            return serde_json::Value::Null;
        };
        serde_json::json!({
            "mode": format!("{:?}", view.page),
            "root": view.root_selection,
            "item": view.item_selection,
            "confirm": view.confirm_selection,
            "stock": view.stock.iter().map(|item| serde_json::json!({
                "id": item.item_id, "name": item.name, "price": item.price,
            })).collect::<Vec<_>>(),
            "message": view.message,
            "money": view.money,
        })
    }

    /// Shows the session's window, or hides the node when there is none.
    pub(crate) fn sync(&mut self, view: Option<&ShopView>) {
        match view {
            Some(view) => {
                if self.portrait_for != Some(view.counter.id) {
                    self.portrait = view
                        .counter
                        .portrait_png
                        .as_deref()
                        .and_then(|png| self.load_portrait(png));
                    self.portrait_for = Some(view.counter.id);
                }
                self.base_mut().set_visible(true);
                // The portrait follows the counter, which is in the view.
                if self.view.as_ref() != Some(view) {
                    self.view = Some(view.clone());
                    self.base_mut().queue_redraw();
                }
            }
            None => {
                if self.view.take().is_some() {
                    self.portrait = None;
                    self.portrait_for = None;
                    self.base_mut().set_visible(false);
                    self.base_mut().queue_redraw();
                }
            }
        }
    }

    fn load_portrait(&self, relative: &str) -> Option<Arc<Sheet>> {
        crate::plane::sheet(self.pack_assets.load_image(relative)?).map(Arc::new)
    }
}

impl crate::Field {
    /// Hands the shop window what the session shows, and places it. Run after
    /// the session's frame, whichever mode owned it.
    pub(crate) fn present_shop(&mut self) {
        let view = self
            .session
            .as_ref()
            .and_then(|session| session.shop_view());
        let visible = view.is_some();
        if let Some(shop) = self.shop.as_mut() {
            shop.bind_mut().sync(view);
        }
        if visible {
            self.place_shop_window();
        }
    }

    pub(crate) fn place_shop_window(&mut self) {
        let Some(top_left) = self.surface_top_left() else {
            return;
        };
        if let Some(shop) = self.shop.as_mut() {
            shop.set_position(top_left);
        }
    }
}
