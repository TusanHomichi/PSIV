//! The ship's destination screen.
//!
//! [`DestinationScreen`] draws a [`DestinationView`] and nothing else: the
//! planetary map, the two windows, the cursor boxes and the typed message.
//! Which rows exist, where the cursor is, what has been typed and when the
//! windows close are the session's (`psiv-runtime/src/session/destination.rs`);
//! the map's pixels are the pack's (`ship_menu/`, built from the ROM by
//! [retired ship_menu_pack](https://github.com/TusanHomichi/PSIV/blob/902868b517fd6b8eb0aee15b5dd500623cc7954c/psiv_tools/ship_menu_pack.py)), turned into colours here with the palette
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

use psiv_data::{ShipMenu, ShipPalette};
use psiv_runtime::{DestinationPhase, DestinationView};

use crate::Field;
use crate::window_chrome::init_overlay_node;
use crate::window_layer::WindowLayer;
use psiv_frame::camp::{CampChrome, Quad};

/// The window the prompt (and then the typed message) sits in: `WinGroup_Event`
/// record 5 (`ps4.asm:141166`).
const PROMPT_WINDOW: u8 = 5;
/// `WinTiles_CursorBox`: byte `$67` plus the `$680` window base
/// (`ps4.asm:340368`).
const CURSOR_BOX_PATTERN: u16 = 0x6E7;
/// The pattern `loc_69A32` stamps over a chosen row's box (`$C6E8`,
/// `ps4.asm:141817`), and the red cursor object's own art (`$6E8`).
const SELECTED_PATTERN: u16 = 0x6E8;
/// The prompt window's text origin, inside its frame (`LoadWindowTiles` at the
/// window's x and y plus one, `ps4.asm:133548-133556`).
const MESSAGE_LINE_ROWS: i32 = 2;

/// The destination screen node. `Field` owns it and hands it the session's
/// view each frame.
#[derive(GodotClass)]
#[class(base=Node2D)]
pub(crate) struct DestinationScreen {
    base: Base<Node2D>,
    chrome: Option<Rc<CampChrome>>,
    menu: Option<ShipMenu>,
    /// The session's menu, as of the last frame; `None` while closed.
    view: Option<DestinationView>,
    arrival: Option<String>,
    /// Reusable staging image + texture for the 320×224 planetary map across
    /// palette cycles and fade steps.
    picture_surface: Option<(Gd<Image>, Gd<ImageTexture>)>,
    picture_key: Option<(usize, ShipPalette, Option<[u16; 32]>)>,
    fading_palette: Option<[u16; 32]>,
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
            view: None,
            arrival: None,
            picture_surface: None,
            picture_key: None,
            fading_palette: None,
            windows: None,
            windows_drawn: false,
        }
    }

    fn ready(&mut self) {
        init_overlay_node(&mut self.base_mut());
        self.windows();
    }

    fn draw(&mut self) {
        if self.view.is_some()
            && self.picture_key.is_some()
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
        view: Option<&DestinationView>,
        arrival: Option<&str>,
        fading_palette: Option<[u16; 32]>,
    ) {
        self.fading_palette = fading_palette;
        self.sync_state(view, arrival);
        let quads = self.quads();
        // Closed, the layer stays empty without a redraw every frame.
        if !quads.is_empty() || self.windows_drawn {
            self.windows_drawn = !quads.is_empty();
            self.windows().bind_mut().show(quads);
        }
    }

    fn sync_state(&mut self, view: Option<&DestinationView>, arrival: Option<&str>) {
        self.arrival = arrival.map(str::to_owned);
        match view {
            Some(view) => {
                if self.view.as_ref() != Some(view) {
                    self.view = Some(view.clone());
                }
                // The node draws only the picture.
                if self.rebuild_picture() {
                    self.base_mut().queue_redraw();
                }
                self.base_mut().set_visible(true);
            }
            None => {
                if self.view.take().is_some() {
                    self.picture_key = None;
                    self.base_mut().set_visible(false);
                    self.base_mut().queue_redraw();
                }
                if self.arrival.is_some() {
                    self.base_mut().set_visible(true);
                } else {
                    self.base_mut().set_visible(false);
                }
            }
        }
    }

    /// The planetary map for the view's cover set and palette state, built
    /// only when either changes. True when the picture changed.
    fn rebuild_picture(&mut self) -> bool {
        let (Some(view), Some(menu)) = (self.view.as_ref(), self.menu.as_ref()) else {
            return false;
        };
        let key = (view.covers(), view.palette(), self.fading_palette);
        if self.picture_key == Some(key) {
            return false;
        }
        let Some(pixels) = key.2.map_or_else(
            || menu.render(key.0, key.1),
            |words| menu.render_cram(key.0, &words),
        ) else {
            godot_error!("destination menu: no background for cover set {}", key.0);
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

    /// The windows, text and cursor boxes, in the order the cartridge wrote
    /// them: the prompt window, the list window, the boxes, the names.
    fn quads(&self) -> Vec<Quad> {
        if self
            .view
            .as_ref()
            .is_some_and(|view| view.phase == DestinationPhase::Fading)
        {
            return Vec::new();
        }
        if let (Some(chrome), Some(menu), Some(name)) = (
            self.chrome.as_ref(),
            self.menu.as_ref(),
            self.arrival.as_deref(),
        ) {
            if let Some(window) = menu.place_window(name.chars().count()) {
                let (x, y) = (i32::from(window.x), i32::from(window.y));
                let mut quads = Vec::new();
                chrome.push_frame_cells(
                    &mut quads,
                    x,
                    y,
                    i32::from(window.width),
                    i32::from(window.height),
                );
                chrome.push_text(&mut quads, name, (x + 2, y + 1));
                return quads;
            }
            return Vec::new();
        }
        let (Some(chrome), Some(menu), Some(view)) =
            (self.chrome.as_ref(), self.menu.as_ref(), self.view.as_ref())
        else {
            return Vec::new();
        };
        let mut quads = Vec::new();
        if let Some(window) = menu.window(PROMPT_WINDOW)
            && view.prompt_columns > 0
        {
            let (x, y) = (i32::from(window.x), i32::from(window.y));
            chrome.push_frame_cells(
                &mut quads,
                x + i32::from(window.width.saturating_sub(view.prompt_columns)) / 2,
                y,
                i32::from(view.prompt_columns),
                i32::from(window.height),
            );
            if view.prompt_ready
                && matches!(
                    view.phase,
                    DestinationPhase::Choosing | DestinationPhase::Opening
                )
            {
                chrome.push_text(&mut quads, menu.prompt(), (x + 1, y + 1));
            } else {
                for (line, text) in view.typed.split('\n').enumerate() {
                    chrome.push_text(
                        &mut quads,
                        text,
                        (x + 1, y + 1 + line as i32 * MESSAGE_LINE_ROWS),
                    );
                }
            }
        }
        // `Window_Create` with `d0 = rows + 5`: the list window's id.
        let list_id = view.rows.len() as u8 + PROMPT_WINDOW;
        if !view.rows.is_empty()
            && view.list_columns > 0
            && let Some(window) = menu.window(list_id)
        {
            let (x, y) = (i32::from(window.x), i32::from(window.y));
            chrome.push_frame_cells(
                &mut quads,
                x + i32::from(window.width.saturating_sub(view.list_columns)) / 2,
                y,
                i32::from(view.list_columns),
                i32::from(window.height),
            );
            if view.phase == DestinationPhase::Opening {
                return quads;
            }
            for (row, &world) in view.rows.iter().enumerate() {
                let line = y + 1 + row as i32 * 2;
                // The box is the hollow pattern; the red cursor object (while
                // it is in its visible half) and the stamp a confirm leaves
                // draw the solid one over it.
                let lit = row == view.cursor
                    && match view.phase {
                        DestinationPhase::Opening => false,
                        DestinationPhase::Choosing => view.cursor_visible,
                        DestinationPhase::Confirmed | DestinationPhase::Closing => true,
                        DestinationPhase::Fading => false,
                    };
                let pattern = if lit {
                    SELECTED_PATTERN
                } else {
                    CURSOR_BOX_PATTERN
                };
                quads.extend(chrome.window_word(pattern, (x + 1, line)));
                if let Some(name) = menu.name(world) {
                    chrome.push_text(&mut quads, name, (x + 3, line));
                }
            }
        }
        quads
    }
}

impl Field {
    /// Hands the destination node what the session shows, and places it over
    /// the camera's frame.
    pub(crate) fn present_destination(&mut self) {
        let top_left = self.surface_top_left();
        let session = self.session.as_ref();
        let view = session.and_then(|session| session.destination_view());
        let flight = session.and_then(|session| session.flight_view());
        let arrival = flight.and_then(|view| view.arrival.as_deref());
        let fading_palette = view
            .filter(|view| view.phase == DestinationPhase::Fading)
            .and(session)
            .map(|session| session.runtime().cram().words[..32].try_into().unwrap());
        let open = view.is_some() || arrival.is_some();
        if let Some(screen) = self.destination.as_mut() {
            screen.bind_mut().sync(view, arrival, fading_palette);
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
