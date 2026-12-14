//! RunText2 plane text for the opening and staff roll.

use crate::cram_art::{IndexedArt, SharedCram};
use crate::plane::frame_rect;
use godot::classes::{INode2D, ImageTexture, Node2D};
use godot::prelude::*;
use psiv_core::SceneOp;
use psiv_data::color::IndexLayout;
use psiv_data::{DialogueEntry, DialogueSet};
use psiv_frame::palette::CramState;
use psiv_frame::text_plane::{Ink, TextPlane};

/// The opening crawl is a separate drawable child so its CRAM text ramp does
/// not modulate the opaque black/title image behind it. Its coordinates are
/// relative to CutsceneLayer, which owns the retail surface origin.
#[derive(GodotClass)]
#[class(base=Node2D)]
pub(super) struct TextPlaneLayer {
    base: Base<Node2D>,
    font: Option<Gd<ImageTexture>>,
    set: Option<DialogueSet>,
    plane: TextPlane,
    /// The font on CRAM lines 0-3, one decode shared by the four.
    live_fonts: Vec<IndexedArt>,
    cram: Option<SharedCram>,
    flight_caption: Option<String>,
}

#[godot_api]
impl INode2D for TextPlaneLayer {
    fn init(base: Base<Node2D>) -> Self {
        Self {
            base,
            font: None,
            set: None,
            plane: TextPlane::default(),
            live_fonts: Vec::new(),
            cram: None,
            flight_caption: None,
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
        let [r, g, b] = self.plane.colour();
        let crawl = Color::from_rgb(r, g, b);
        let caption = caption_colour(
            self.cram.as_ref().map(|cram| cram.borrow()).as_deref(),
            crawl,
        );
        let mut quads = Vec::new();
        for blit in self.plane.glyphs(set, self.flight_caption.as_deref()) {
            let (texture, colour) = match blit.ink {
                Ink::Crawl => (font.clone(), crawl),
                Ink::Caption => (font.clone(), caption),
                Ink::Line(line) => {
                    let Some(cram) = self.cram.as_ref() else {
                        continue;
                    };
                    let Some(live) = self
                        .live_fonts
                        .get_mut(usize::from(line))
                        .and_then(|art| art.texture(&cram.borrow()))
                    else {
                        continue;
                    };
                    (live, Color::WHITE)
                }
            };
            quads.push((texture, frame_rect(blit.dest), frame_rect(blit.src), colour));
        }
        for (texture, dest, src, colour) in quads {
            self.base_mut()
                .draw_texture_rect_region_ex(&texture, dest, src)
                .modulate(colour)
                .done();
        }
    }
}

impl TextPlaneLayer {
    pub(super) fn flight_caption(&mut self, caption: Option<&str>) {
        if self.flight_caption.as_deref() == caption {
            return;
        }
        self.flight_caption = caption.map(str::to_owned);
        let visible = self.flight_caption.is_some() || self.plane.is_visible();
        self.base_mut().set_visible(visible);
        self.base_mut().queue_redraw();
    }
    pub(super) fn configure(&mut self, assets: &crate::pack_assets::PackAssets, set: DialogueSet) {
        self.font = assets.load_texture(&set.font.png);
        self.live_fonts =
            IndexedArt::load_layouts(assets, &set.font.png, &[0, 1, 2, 3].map(IndexLayout::Line))
                .unwrap_or_default();
        self.set = Some(set);
        self.base_mut().set_visible(false);
    }

    pub(super) fn entry(&self, tree_rom_addr: Option<u32>, entry: u16) -> Option<&DialogueEntry> {
        let set = self.set.as_ref()?;
        let address = tree_rom_addr?;
        let tree = set
            .trees
            .trees
            .iter()
            .find(|tree| tree.rom_address() == Some(address))?;
        tree.entry(entry)
    }

    pub(super) fn draw_entry(&mut self, entry: &DialogueEntry, plane: u32, tile: u32) {
        if let Err(error) = self.plane.draw_entry(entry, plane, tile) {
            godot_error!("{error}: {plane:#010x}, {tile:#06x}");
        }
        self.refresh();
    }

    pub(super) fn consume(&mut self, op: &SceneOp) {
        self.plane.consume(op);
        if matches!(op, SceneOp::InitVramAndCram | SceneOp::LoadMap { .. }) {
            self.base_mut().set_modulate(Color::WHITE);
        }
        self.refresh();
    }

    pub(super) fn set_cram(&mut self, cram: SharedCram) {
        self.cram = Some(cram);
    }

    pub(super) fn refresh(&mut self) {
        let visible = self.plane.is_visible() || self.flight_caption.is_some();
        self.base_mut().set_visible(visible);
        self.base_mut().queue_redraw();
    }

    pub(super) fn clear(&mut self) {
        self.plane.clear();
        self.base_mut().set_modulate(Color::WHITE);
        self.refresh();
    }

    pub(super) fn set_colour(&mut self, raw: u16) {
        self.plane.set_colour(raw);
        self.base_mut().queue_redraw();
    }

    pub(super) fn set_fade(&mut self, direction: i8) {
        self.plane.set_fade(direction);
    }

    pub(super) fn tick(&mut self) {
        if self.plane.tick() {
            self.base_mut().queue_redraw();
        }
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
