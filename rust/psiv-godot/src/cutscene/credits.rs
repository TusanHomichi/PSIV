//! Godot texture upload and presentation for the ending credits.
//! `psiv_frame::credits` composites the planes when the view or CRAM changes.

use godot::classes::image::Format;
use godot::classes::{Image, ImageTexture};
use godot::prelude::*;
use psiv_data::{EndingCreditsAssets, FontFile};
use psiv_frame::credits::{CreditsCompositor, PIXEL_BYTES};
use psiv_frame::{HEIGHT, WIDTH};
use psiv_runtime::EndingCreditsView;

use super::{CutsceneLayer, SCREEN};
use psiv_frame::palette::CramState;

/// Godot-side texture buffer holding the latest composited credits frame.
pub(super) struct CreditsSurface {
    compositor: CreditsCompositor,
    /// Staging RGBA8 byte buffer reused across every credits frame.
    rgba: PackedByteArray,
    /// Staging Godot image reused across every credits frame.
    image: Gd<Image>,
    texture: Gd<ImageTexture>,
    last_view_rev: Option<u64>,
    /// The CRAM generation (`CramState::generation`) last composited.
    last_cram_generation: Option<u64>,
    visible: bool,
}

impl CreditsSurface {
    fn load(
        assets: &EndingCreditsAssets,
        pack: &crate::pack_assets::PackAssets,
        font: &FontFile,
    ) -> Option<Self> {
        let mut font_img = pack.load_image(&font.png)?;
        font_img.convert(Format::RGBA8);
        let font_w = usize::try_from(font_img.get_width()).ok()?;
        let font_h = usize::try_from(font_img.get_height()).ok()?;
        let font_data = font_img.get_data();
        let compositor = CreditsCompositor::new(assets, font, font_data.as_slice(), font_w, font_h);
        let mut rgba = PackedByteArray::new();
        rgba.resize(PIXEL_BYTES);
        let image =
            Image::create_from_data(WIDTH as i32, HEIGHT as i32, false, Format::RGBA8, &rgba)?;
        let texture = ImageTexture::create_from_image(&image)?;
        Some(Self {
            compositor,
            rgba,
            image,
            texture,
            last_view_rev: None,
            last_cram_generation: None,
            visible: false,
        })
    }

    fn sync(&mut self, view: &EndingCreditsView, cram: &CramState) -> bool {
        let dirty = !self.visible
            || self.last_view_rev != Some(view.revision)
            || self.last_cram_generation != Some(cram.generation());
        if !dirty {
            return false;
        }
        self.compositor
            .compose(view, cram.words(), self.rgba.as_mut_slice());
        self.image.set_data(
            WIDTH as i32,
            HEIGHT as i32,
            false,
            Format::RGBA8,
            &self.rgba,
        );
        self.texture.update(&self.image);
        self.last_view_rev = Some(view.revision);
        self.last_cram_generation = Some(cram.generation());
        self.visible = true;
        true
    }
}

impl CutsceneLayer {
    /// Initializes the credits tile compositor from the loaded pack.
    pub(crate) fn configure_credits(
        &mut self,
        assets: &EndingCreditsAssets,
        pack: &crate::pack_assets::PackAssets,
        font: &FontFile,
    ) {
        self.credits = CreditsSurface::load(assets, pack, font);
        if self.credits.is_none() {
            godot_error!("ending credits compositor failed to load dialogue font strip");
        }
    }

    pub(super) fn credits_visible(&self) -> bool {
        self.credits.as_ref().is_some_and(|surface| surface.visible)
    }

    /// Updates the credits surface from the runtime's live credits view and CRAM.
    pub(crate) fn sync_credits(&mut self, view: Option<&EndingCreditsView>) {
        let Some(presenter) = self.presenter.clone() else {
            return;
        };
        let state = presenter.borrow();
        let cram = state.cram();
        let changed = match (self.credits.as_mut(), view) {
            (Some(surface), Some(view)) => surface.sync(view, cram),
            (Some(surface), None) if surface.visible => {
                surface.visible = false;
                true
            }
            _ => false,
        };
        if changed {
            let text_visible = self
                .text_layer
                .as_ref()
                .is_some_and(|text| text.is_visible());
            let visible = self.shows_anything_for(&state, text_visible);
            drop(state);
            self.base_mut().set_visible(visible);
            self.base_mut().queue_redraw();
        }
    }

    pub(super) fn draw_credits(&mut self) {
        let Some(texture) = self
            .credits
            .as_ref()
            .filter(|surface| surface.visible)
            .map(|surface| surface.texture.clone())
        else {
            return;
        };
        self.base_mut()
            .draw_texture_rect(&texture, Rect2::new(Vector2::ZERO, SCREEN), false);
    }
}
