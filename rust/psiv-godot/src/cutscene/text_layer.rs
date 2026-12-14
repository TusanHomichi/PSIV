//! RunText2 plane text and flight captions uploaded from `psiv-frame`.
//!
//! Observed text cells, crawl fade state, flight caption and CRAM live in
//! `psiv_frame::presenter::PresentationState`. Rasterization, draw order,
//! palette/crawl modulation, lazy font residency and redraw checks live in
//! `psiv_frame::text_plane::TextPlaneRenderer`. This node owns only the Godot
//! `Node2D` at `z = 560` and its single reusable `PlaneTexture`.

use crate::SharedPresentation;
use crate::pack_assets::PackAssets;
use crate::plane::PlaneTexture;
use godot::classes::{INode2D, Node2D};
use godot::prelude::*;
use psiv_data::DialogueSet;
use psiv_frame::presenter::PresentationState;
use psiv_frame::text_plane::TextPlaneRenderer;

/// Separate drawable child at `z = 560` (above panels/opening/credits/red-flash
/// and below scene fades and windows). Its coordinates are relative to
/// `CutsceneLayer`, which owns the retail surface origin.
#[derive(GodotClass)]
#[class(base=Node2D)]
pub(super) struct TextPlaneLayer {
    base: Base<Node2D>,
    pack_assets: PackAssets,
    raster: TextPlaneRenderer,
    texture: PlaneTexture,
    presenter: Option<SharedPresentation>,
}

#[godot_api]
impl INode2D for TextPlaneLayer {
    fn init(base: Base<Node2D>) -> Self {
        Self {
            base,
            pack_assets: PackAssets::default(),
            raster: TextPlaneRenderer::default(),
            texture: PlaneTexture::default(),
            presenter: None,
        }
    }

    fn ready(&mut self) {
        self.base_mut().set_z_index(560);
        self.base_mut().set_z_as_relative(false);
        self.base_mut().set_visible(false);
    }

    fn draw(&mut self) {
        let Some(presenter) = self.presenter.clone() else {
            return;
        };
        let texture = {
            let state = presenter.borrow();
            let status = match self.raster.sync(
                state.text_plane(),
                state.flight_caption(),
                Some(state.cram()),
                &self.pack_assets,
            ) {
                Ok(status) => status,
                Err(error) => {
                    godot_error!("text plane: {error}");
                    self.texture.invalidate();
                    return;
                }
            };
            self.texture.sync(status, "text plane")
        };
        if let Some(texture) = texture {
            self.base_mut().draw_texture(&texture, Vector2::ZERO);
        }
    }
}

impl TextPlaneLayer {
    pub(super) fn configure(&mut self, assets: &PackAssets, set: DialogueSet) {
        self.pack_assets = assets.clone();
        self.raster.configure(set);
        self.texture.invalidate();
        self.base_mut().set_visible(false);
    }

    pub(super) fn set_presenter(&mut self, presenter: SharedPresentation) {
        self.presenter = Some(presenter);
    }

    /// Reconciles visibility, lazy residency and redraw state from the
    /// read-only observed presentation state. Returns whether any plane text
    /// or flight caption is currently visible.
    pub(super) fn sync_from_presentation(&mut self, state: &PresentationState) -> bool {
        let (visible, dirty) = self.raster.reconcile(
            state.text_plane(),
            state.flight_caption(),
            Some(state.cram()),
        );
        if !visible {
            self.texture.invalidate();
        }
        let was_visible = self.base().is_visible();
        if visible != was_visible {
            self.base_mut().set_visible(visible);
        }
        if visible && (visible != was_visible || dirty) {
            self.base_mut().set_modulate(Color::WHITE);
            self.base_mut().queue_redraw();
        }
        visible
    }
}
