//! Godot view/upload layer over [`psiv_frame::presenter::PresentationState`].
//!
//! All cutscene staging, DMA visibility, opening visibility, generic scene
//! window state, red-flash ticks, text-plane state and CRAM live in the shared
//! [`PresentationState`]. This node owns only lazy 320×224 plane caches, GPU
//! textures and Godot draw calls.

mod credits;
mod manifest;
mod opening;
mod panels;
mod picture;
mod state;
mod text_layer;
mod window;

use godot::classes::{INode2D, Node2D, Sprite2D};
use godot::prelude::*;
use psiv_data::DialogueSet;
use psiv_frame::presenter::PresentationState;
use psiv_frame::scene::planes::{OpeningPlane, ScenePanels, ScenePictureLayer};
use psiv_frame::scene::window::SceneWindow;

use crate::SharedPresentation;
use crate::pack_assets::PackAssets;
use crate::plane::{MenuTexture, PlaneTexture, sheet};

use manifest::SceneAssets;
use text_layer::TextPlaneLayer;

pub(crate) use state::{DebugMusicCue, MusicRestore};

const SCREEN: Vector2 = crate::retail_surface::SURFACE;

/// The scene presentation node the field shell drives: lazy plane caches,
/// texture uploaders, text child and ending credits over the shared
/// [`PresentationState`].
#[derive(GodotClass)]
#[class(base=Node2D)]
pub(crate) struct CutsceneLayer {
    base: Base<Node2D>,
    pack_assets: PackAssets,
    /// Shared read-only view of the field's observed presentation state.
    presenter: Option<SharedPresentation>,
    panels: ScenePanels,
    panel_texture: PlaneTexture,
    opening: OpeningPlane,
    opening_texture: PlaneTexture,
    text_layer: Option<Gd<TextPlaneLayer>>,
    window_texture: MenuTexture,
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
            presenter: None,
            panels: ScenePanels::default(),
            panel_texture: PlaneTexture::default(),
            opening: OpeningPlane::default(),
            opening_texture: PlaneTexture::default(),
            text_layer: None,
            window_texture: MenuTexture::default(),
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
        let Some(presenter) = self.presenter.clone() else {
            return;
        };
        let state = presenter.borrow();
        let cram = state.cram();
        self.draw_opening(cram);
        self.draw_credits();
        self.draw_planes(cram);
        self.draw_window(state.scene_window());
        self.draw_red_flash(state.red_flash());
    }
}

impl CutsceneLayer {
    /// Loads compact scene plane metadata into lazy caches and mounts the
    /// generic scene window's window/portrait sheets onto `scene_window`.
    pub(crate) fn configure(
        &mut self,
        pack_assets: &PackAssets,
        set: &DialogueSet,
        scene_window: &mut SceneWindow,
    ) {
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
        *scene_window = SceneWindow::default();
        if let Some(path) = assets.portrait_path {
            scene_window.load_portrait(pack_assets.load_image(&path).and_then(sheet));
        }
        let strip = &set.window.png;
        match pack_assets.load_image(strip).and_then(sheet) {
            None => {
                godot_error!("generic scene window failed to load: {strip}");
            }
            Some(image) => {
                if !scene_window.load_window(&image, set) {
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
        if let Some(presenter) = self.presenter.as_ref() {
            text.bind_mut().set_presenter(std::rc::Rc::clone(presenter));
        }
        self.base_mut().add_child(&text);
        self.text_layer = Some(text);
    }

    /// Attaches the shared read-only presentation handle to this layer and its
    /// child [`TextPlaneLayer`].
    pub(crate) fn set_presenter(&mut self, presenter: SharedPresentation) {
        if let Some(text) = self.text_layer.as_mut() {
            text.bind_mut()
                .set_presenter(std::rc::Rc::clone(&presenter));
        }
        self.presenter = Some(presenter);
    }

    pub(crate) fn place(&mut self) {
        let position = crate::retail_surface::surface_origin(
            self.base().get_canvas_transform().affine_inverse(),
            self.base().get_viewport_rect(),
        );
        self.base_mut().set_position(position);
    }

    /// Reconciles lazy plane caches, visibility and redraw flags against the
    /// immutable observed [`PresentationState`]. Drops resident plane art and
    /// surfaces immediately when planes clear or hide.
    pub(crate) fn sync_from_presentation(
        &mut self,
        state: &PresentationState,
        cram_changed: bool,
        text_changed: bool,
        palette_refresh: bool,
        cutscene_changed: bool,
    ) {
        let panels_changed = self.panels.reconcile_visible(state.panels().visible());
        let picture_changed = self.picture.reconcile_visible(state.picture().visible());
        let opening_changed = self.opening.reconcile_visible(state.opening_visible());

        if picture_changed || (cram_changed && state.picture().visible().is_some()) {
            self.sync_picture(state.cram());
        }

        let text_visible = self.text_layer.as_mut().is_some_and(|text| {
            text.bind_mut()
                .sync_from_presentation(state, cram_changed || text_changed)
        });

        let visible = self.shows_anything_for(state, text_visible);
        let was_visible = self.base().is_visible();
        if visible != was_visible {
            self.base_mut().set_visible(visible);
        }
        let palette_redraw =
            cram_changed && (!state.panels().visible().is_empty() || state.opening_visible());
        if visible != was_visible
            || panels_changed
            || opening_changed
            || palette_refresh
            || palette_redraw
            || cutscene_changed
        {
            self.base_mut().queue_redraw();
        }
    }

    pub(crate) fn set_reduce_flashes(&mut self, reduce: bool) {
        self.reduce_flashes = reduce;
    }
}
