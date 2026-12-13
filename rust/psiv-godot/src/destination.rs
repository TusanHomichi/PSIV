//! The ship's destination screen.
//!
//! [`DestinationScreen`] draws a [`DestinationView`] and nothing else: the
//! planetary map, the two windows, the cursor boxes and the typed message.
//! Which rows exist, where the cursor is, what has been typed and when the
//! windows close are the session's (`psiv-runtime/src/session/destination.rs`);
//! the map's pixels are the pack's (`ship_menu/`, built from the ROM by
//! [retired ship_menu_pack](https://github.com/TusanHomichi/PSIV/blob/902868b517fd6b8eb0aee15b5dd500623cc7954c/psiv_tools/ship_menu_pack.py)), turned into colours by the shared renderer with the palette
//! state the view names.
//!
//! The window art, the font and the cursor patterns are the shared window set
//! the camp draws with (`rust/psiv-frame/src/camp/chrome.rs`): `loc_63BC4` writes the same window
//! words (`$C000 + $680 + tile`, `ps4.asm:133556-133575`), so they are CRAM
//! line 2's. The screen draws them on its `Windows` child, a [`WindowLayer`]
//! that carries line 2's window material (`window_palette::WindowNode`), and
//! the map under them itself: the map is lines 0 and 1, which the screen's
//! own palette state colours (`ShipMenu::render`).

use std::rc::Rc;

use godot::classes::image::Format;
use godot::classes::{INode2D, Image, ImageTexture, Node2D};
use godot::prelude::*;

use psiv_data::ShipMenu;
use psiv_runtime::DestinationView;

use crate::Field;
use crate::window_chrome::init_overlay_node;
use crate::window_layer::WindowLayer;
use psiv_frame::camp::{CampChrome, DestinationPicture};

/// The destination screen node. `Field` owns it and hands it the session's
/// view each frame.
#[derive(GodotClass)]
#[class(base=Node2D)]
pub(crate) struct DestinationScreen {
    base: Base<Node2D>,
    chrome: Option<Rc<CampChrome>>,
    menu: Option<ShipMenu>,
    /// Reusable staging image + texture for the 320×224 planetary map across
    /// palette cycles and fade steps.
    picture_surface: Option<(Gd<Image>, Gd<ImageTexture>)>,
    picture_key: Option<DestinationPicture>,
    /// The windows, their text and the cursor boxes; made on first use.
    windows: Option<Gd<WindowLayer>>,
    /// The windows layer holds quads.
    windows_drawn: bool,
}

#[godot_api]
impl INode2D for DestinationScreen {
    fn init(base: Base<Node2D>) -> Self {
        DestinationScreen {
            base,
            chrome: None,
            menu: None,
            picture_surface: None,
            picture_key: None,
            windows: None,
            windows_drawn: false,
        }
    }

    fn ready(&mut self) {
        init_overlay_node(&mut self.base_mut());
        self.windows();
    }

    fn draw(&mut self) {
        if self.picture_key.is_some()
            && let Some((_, picture)) = self.picture_surface.as_ref()
        {
            let picture = picture.clone();
            self.base_mut().draw_texture(&picture, Vector2::ZERO);
        }
    }
}

impl DestinationScreen {
    /// Loads the shared window art and keeps the pack's screen.
    pub(crate) fn configure(
        &mut self,
        assets: &crate::pack_assets::PackAssets,
        chrome: Option<Rc<CampChrome>>,
        menu: Option<ShipMenu>,
    ) {
        self.chrome = chrome;
        if self.chrome.is_none() {
            godot_error!(
                "destination menu: window art failed to load from {}",
                assets.display_root()
            );
        }
        self.menu = menu;
    }

    /// The layer the windows are drawn on, for the shell to give line 2's
    /// window material.
    pub(crate) fn windows(&mut self) -> Gd<WindowLayer> {
        if let Some(windows) = self.windows.as_ref() {
            return windows.clone();
        }
        let windows = WindowLayer::named("Windows");
        self.base_mut().add_child(&windows);
        self.windows = Some(windows.clone());
        windows
    }

    /// Shows the session's menu, or hides the node when there is none.
    pub(crate) fn sync(
        &mut self,
        page: Option<(&DestinationView, DestinationPicture)>,
        arrival: Option<&str>,
    ) {
        let changed = match page {
            Some((_, picture)) => self.rebuild_picture(picture),
            None => self.picture_key.take().is_some(),
        };
        if changed {
            self.base_mut().queue_redraw();
        }
        self.base_mut()
            .set_visible(page.is_some() || arrival.is_some());
        let quads = match (&self.chrome, &self.menu) {
            (Some(chrome), Some(menu)) => {
                chrome.destination(menu, page.map(|(view, _)| view), arrival)
            }
            _ => Vec::new(),
        };
        // Closed, the layer stays empty without a redraw every frame.
        if !quads.is_empty() || self.windows_drawn {
            self.windows_drawn = !quads.is_empty();
            self.windows().bind_mut().show(quads);
        }
    }

    /// The planetary map for the view's cover set and palette state, built
    /// only when either changes. True when the picture changed.
    fn rebuild_picture(&mut self, key: DestinationPicture) -> bool {
        let Some(menu) = self.menu.as_ref() else {
            return false;
        };
        if self.picture_key == Some(key) {
            return false;
        }
        let Some(pixels) = key.rgba(menu) else {
            godot_error!(
                "destination menu: no background for cover set {}",
                key.covers()
            );
            return false;
        };
        let bytes = PackedByteArray::from(pixels);
        let width = psiv_data::SCREEN_WIDTH as i32;
        let height = psiv_data::SCREEN_HEIGHT as i32;
        match self.picture_surface.as_mut() {
            Some((image, texture)) => {
                image.set_data(width, height, false, Format::RGBA8, &bytes);
                texture.update(&*image);
            }
            None => {
                let Some(image) =
                    Image::create_from_data(width, height, false, Format::RGBA8, &bytes)
                else {
                    return false;
                };
                let Some(texture) = ImageTexture::create_from_image(&image) else {
                    return false;
                };
                self.picture_surface = Some((image, texture));
            }
        }
        self.picture_key = Some(key);
        true
    }
}

impl Field {
    /// Hands the destination node what the session shows, and places it over
    /// the camera's frame.
    pub(crate) fn present_destination(&mut self) {
        let top_left = self.surface_top_left();
        let session = self.session.as_ref();
        let page = session.and_then(|s| {
            let view = s.destination_view()?;
            Some((
                view,
                DestinationPicture::new(view, &s.runtime().cram().words),
            ))
        });
        let flight = session.and_then(|session| session.flight_view());
        let arrival = flight.and_then(|view| view.arrival.as_deref());
        let open = page.is_some() || arrival.is_some();
        if let Some(screen) = self.destination.as_mut() {
            screen.bind_mut().sync(page, arrival);
            if open && let Some(top_left) = top_left {
                screen.set_position(top_left);
            }
        }
        if let Some(layer) = self.cutscene_layer.as_mut() {
            layer
                .bind_mut()
                .sync_flight_caption(flight.and_then(|view| view.caption.as_deref()));
        }
    }
}
