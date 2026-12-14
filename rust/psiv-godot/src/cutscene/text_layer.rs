//! RunText2 plane text for the opening and staff roll.
//!
//! Observed text cells, crawl fade state, flight caption and CRAM live in
//! `psiv_frame::presenter::PresentationState`. This node only holds Godot
//! font textures and rasterizes what `&PresentationState` exposes.

use crate::SharedPresentation;
use crate::cram_art::IndexedArt;
use crate::plane::frame_rect;
use godot::classes::{INode2D, ImageTexture, Node2D};
use godot::prelude::*;
use psiv_data::DialogueSet;
use psiv_data::color::IndexLayout;
use psiv_frame::palette::CramState;
use psiv_frame::presenter::PresentationState;
use psiv_frame::text_plane::Ink;

/// The opening crawl is a separate drawable child so its CRAM text ramp does
/// not modulate the opaque black/title image behind it. Its coordinates are
/// relative to CutsceneLayer, which owns the retail surface origin.
#[derive(GodotClass)]
#[class(base=Node2D)]
pub(super) struct TextPlaneLayer {
    base: Base<Node2D>,
    font: Option<Gd<ImageTexture>>,
    set: Option<DialogueSet>,
    /// The font on CRAM lines 0-3, one decode shared by the four.
    live_fonts: Vec<IndexedArt>,
    presenter: Option<SharedPresentation>,
}

#[godot_api]
impl INode2D for TextPlaneLayer {
    fn init(base: Base<Node2D>) -> Self {
        Self {
            base,
            font: None,
            set: None,
            live_fonts: Vec::new(),
            presenter: None,
        }
    }

    fn ready(&mut self) {
        self.base_mut().set_z_index(560);
        self.base_mut().set_z_as_relative(false);
        self.base_mut().set_visible(false);
    }

    fn draw(&mut self) {
        let Some(font) = self.font.clone() else {
            return;
        };
        let Some(set) = self.set.as_ref() else {
            return;
        };
        let Some(presenter) = self.presenter.clone() else {
            return;
        };
        let state = presenter.borrow();
        let plane = state.text_plane();
        let cram = state.cram();
        let [r, g, b] = plane.colour();
        let crawl = Color::from_rgb(r, g, b);
        let caption = caption_colour(Some(cram), crawl);
        let mut quads = Vec::new();
        for blit in plane.glyphs(set, state.flight_caption()) {
            let (texture, colour) = match blit.ink {
                Ink::Crawl => (font.clone(), crawl),
                Ink::Caption => (font.clone(), caption),
                Ink::Line(line) => {
                    let Some(live) = self
                        .live_fonts
                        .get_mut(usize::from(line))
                        .and_then(|art| art.texture(cram))
                    else {
                        continue;
                    };
                    (live, Color::WHITE)
                }
            };
            quads.push((texture, frame_rect(blit.dest), frame_rect(blit.src), colour));
        }
        drop(state);
        for (texture, dest, src, colour) in quads {
            self.base_mut()
                .draw_texture_rect_region_ex(&texture, dest, src)
                .modulate(colour)
                .done();
        }
    }
}

impl TextPlaneLayer {
    pub(super) fn configure(&mut self, assets: &crate::pack_assets::PackAssets, set: DialogueSet) {
        self.font = assets.load_texture(&set.font.png);
        self.live_fonts =
            IndexedArt::load_layouts(assets, &set.font.png, &[0, 1, 2, 3].map(IndexLayout::Line))
                .unwrap_or_default();
        self.set = Some(set);
        self.base_mut().set_visible(false);
    }

    pub(super) fn set_presenter(&mut self, presenter: SharedPresentation) {
        self.presenter = Some(presenter);
    }

    /// Reconciles visibility and redraw state from the read-only observed
    /// presentation state. Returns whether any plane text or flight caption is
    /// currently visible.
    pub(super) fn sync_from_presentation(
        &mut self,
        state: &PresentationState,
        dirty: bool,
    ) -> bool {
        let visible = state.text_plane().is_visible() || state.flight_caption().is_some();
        let was_visible = self.base().is_visible();
        if visible != was_visible {
            self.base_mut().set_visible(visible);
        }
        if visible != was_visible || (dirty && visible) {
            self.base_mut().set_modulate(Color::WHITE);
            self.base_mut().queue_redraw();
        }
        visible
    }
}

/// The colour the font's glyphs are baked in: `Pal_Init_Line_3`'s word 15,
/// `$EEE`, the text word's slot on line 2 (`dialogue/font.png`'s opaque
/// index).
const GLYPH_WORD: u16 = 0x0EEE;

/// The caption's modulate: the CRAM's text word over the glyphs' baked
/// colour while the palette is live, so a glyph pixel draws that word's
/// colour; else the layer's own colour (`crawl`), as a pack without a live
/// palette draws it.
fn caption_colour(cram: Option<&CramState>, crawl: Color) -> Color {
    match cram {
        Some(cram) if cram.live() => {
            let word = psiv_data::color::cram_rgb(cram.words()[psiv_runtime::TEXT_COLOUR_SLOT]);
            let baked = psiv_data::color::cram_rgb(GLYPH_WORD);
            let channel = |index: usize| f32::from(word[index]) / f32::from(baked[index]);
            Color::from_rgb(channel(0), channel(1), channel(2))
        }
        _ => crawl,
    }
}

#[cfg(test)]
mod tests {
    use super::{CramState, GLYPH_WORD, caption_colour};

    fn live(word: u16) -> CramState {
        let mut words = [0; 64];
        words[psiv_runtime::TEXT_COLOUR_SLOT] = word;
        let mut cram = CramState::default();
        cram.update(true, &words, 0);
        cram
    }

    /// What a glyph pixel, baked in [`GLYPH_WORD`], draws under `colour`.
    fn glyph(colour: godot::prelude::Color) -> [u8; 3] {
        let baked = psiv_data::color::cram_rgb(GLYPH_WORD);
        let scale = |index: usize, by: f32| (f32::from(baked[index]) * by).round() as u8;
        [scale(0, colour.r), scale(1, colour.g), scale(2, colour.b)]
    }

    /// The caption draws the CRAM's text word: `$EEE` as written, each
    /// level a fade-out pass leaves, black at its end.
    #[test]
    fn the_caption_is_drawn_in_the_live_text_word() {
        let [r, g, b] = psiv_frame::text_plane::crawl_colour(0x0EEE);
        let crawl = godot::prelude::Color::from_rgb(r, g, b);
        for word in [0x0EEE, 0x0DDD, 0x0CCC, 0x0864, 0x0222, 0x0000] {
            assert_eq!(
                glyph(caption_colour(Some(&live(word)), crawl)),
                psiv_data::color::cram_rgb(word),
                "{word:#06x}"
            );
        }
    }

    /// Negative control: without a live palette the layer's own colour
    /// stands, whatever the words hold, so a fade on the words reaches no
    /// caption.
    #[test]
    fn a_palette_that_is_not_live_keeps_the_layer_colour() {
        let [r, g, b] = psiv_frame::text_plane::crawl_colour(0x0EEE);
        let crawl = godot::prelude::Color::from_rgb(r, g, b);
        let mut cram = live(0);
        let words = *cram.words();
        cram.update(false, &words, cram.revision());
        assert_eq!(caption_colour(Some(&cram), crawl), crawl);
        assert_eq!(caption_colour(None, crawl), crawl);
        assert_ne!(glyph(crawl), psiv_data::color::cram_rgb(0));
    }
}
