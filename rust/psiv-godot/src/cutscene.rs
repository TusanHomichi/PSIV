//! Godot consumer for the scene presentation stream. The runtime supplies
//! ordered scene operations. The frame crate stages and composites panels,
//! plane-A pictures, the opening stage and the generic window onto reusable
//! 320×224 planes. This node uploads those planes, hosts the text/credits/flash
//! overlays and applies the shared scene visuals alongside the music cues.

mod credits;
mod manifest;
mod opening;
mod ops;
mod panels;
mod picture;
mod state;
mod text_layer;
mod window;

use godot::classes::{INode2D, Node2D, Sprite2D};
use godot::prelude::*;
use psiv_data::DialogueSet;
use psiv_frame::scene::planes::{OpeningPlane, RedFlash, ScenePanels, ScenePictureLayer};
use psiv_frame::scene::window::SceneWindow;

use crate::cram_art::SharedCram;
use crate::pack_assets::PackAssets;
use crate::plane::{MenuTexture, PlaneTexture, sheet};

use manifest::SceneAssets;
use text_layer::TextPlaneLayer;

pub(crate) use state::{MusicRestore, PresentationState};

const SCREEN: Vector2 = crate::retail_surface::SURFACE;

/// The scene presentation node the field shell drives: staged panel planes,
/// the opening image and its narration layer, the generic cutscene window and
/// the sprite bookkeeping `psiv-runtime` deliberately does not hold.
#[derive(GodotClass)]
#[class(base=Node2D)]
pub(crate) struct CutsceneLayer {
    base: Base<Node2D>,
    pack_assets: PackAssets,
    /// The field's live palette; `None` until the field hands it over.
    cram: Option<SharedCram>,
    panels: ScenePanels,
    panel_texture: PlaneTexture,
    opening: OpeningPlane,
    opening_texture: PlaneTexture,
    text_layer: Option<Gd<TextPlaneLayer>>,
    window: SceneWindow,
    window_texture: MenuTexture,
    flash: RedFlash,
    reduce_flashes: bool,
    picture: ScenePictureLayer,
    picture_texture: PlaneTexture,
    /// Drawn under the sprites; created on first use.
    picture_sprite: Option<Gd<Sprite2D>>,
    /// `Cutscene_Ending`'s 320×224 indexed credits plane surface.
    credits: Option<credits::CreditsSurface>,
}

#[godot_api]
impl INode2D for CutsceneLayer {
    fn init(base: Base<Node2D>) -> Self {
        Self {
            base,
            pack_assets: PackAssets::default(),
            cram: None,
            panels: ScenePanels::default(),
            panel_texture: PlaneTexture::default(),
            opening: OpeningPlane::default(),
            opening_texture: PlaneTexture::default(),
            text_layer: None,
            window: SceneWindow::default(),
            window_texture: MenuTexture::default(),
            flash: RedFlash::default(),
            reduce_flashes: false,
            picture: ScenePictureLayer::default(),
            picture_texture: PlaneTexture::default(),
            picture_sprite: None,
            credits: None,
        }
    }

    fn ready(&mut self) {
        self.base_mut().set_z_index(550);
        self.base_mut().set_z_as_relative(false);
        self.base_mut().set_visible(false);
    }

    fn draw(&mut self) {
        self.draw_opening();
        self.draw_credits();
        self.draw_planes();
        self.draw_window();
        self.draw_red_flash();
    }
}

impl CutsceneLayer {
    /// Loads the pack's scene art into the tables this layer draws from.
    pub(crate) fn configure(&mut self, pack_assets: &PackAssets, set: &DialogueSet) {
        self.pack_assets = pack_assets.clone();
        self.panels = ScenePanels::default();
        self.panel_texture.invalidate();
        self.opening = OpeningPlane::default();
        self.opening_texture.invalidate();
        self.picture = ScenePictureLayer::default();
        self.picture_texture.invalidate();
        if let Some(sprite) = self.picture_sprite.as_mut() {
            sprite.set_visible(false);
        }
        let assets = SceneAssets::load(pack_assets);
        if let Some(screen_y) = assets.opening_screen_y {
            self.opening.set_screen_y(screen_y);
        }
        for record in assets.panels {
            self.panels.register_record(&record);
        }
        if let Some(path) = assets.opening_background_path {
            self.opening.load_background(path);
        }
        if let Some(path) = assets.portrait_path {
            self.window
                .load_portrait(pack_assets.load_image(&path).and_then(sheet));
        }
        let strip = &set.window.png;
        match pack_assets.load_image(strip).and_then(sheet) {
            None => {
                godot_error!("generic scene window failed to load: {strip}");
            }
            Some(image) => {
                if !self.window.load_window(&image, set) {
                    godot_error!("generic scene window tiles failed to cut: {strip}");
                }
            }
        }
        for record in assets.pictures {
            if !self.picture.register_record(&record) {
                godot_error!("scene picture record unreadable: {record:?}");
            }
        }

        let mut text = TextPlaneLayer::new_alloc();
        text.bind_mut().configure(pack_assets, set.clone());
        self.base_mut().add_child(&text);
        self.text_layer = Some(text);
    }

    pub(crate) fn place(&mut self) {
        let position = crate::retail_surface::surface_origin(
            self.base().get_canvas_transform().affine_inverse(),
            self.base().get_viewport_rect(),
        );
        self.base_mut().set_position(position);
    }

    pub(crate) fn tick(&mut self) {
        let had_flash = self.flash.tick();
        self.tick_opening_text();
        if had_flash {
            // The last frame's redraw takes the flash down; the layer hides
            // with it when nothing else is up.
            if !self.flash.active() {
                let visible = self.shows_anything();
                self.base_mut().set_visible(visible);
            }
            self.base_mut().queue_redraw();
        }
    }

    pub(crate) fn set_reduce_flashes(&mut self, reduce: bool) {
        self.reduce_flashes = reduce;
    }
}
