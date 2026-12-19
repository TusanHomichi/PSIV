//! Built-in crisp 5x7 bitmap pixel TrueType font wrapper for the Bevy shell.

use bevy::prelude::*;
use bevy::text::{FontSize, FontSmoothing, FontSource};
use kit_bevy_shell::pixel_font::{PixelFont, PixelFontMeta, build_pixel_ttf};

pub use kit_bevy_shell::pixel_font::supports_char;

/// Family name registered in `name` table entries for [`build_shell_pixel_ttf`].
pub const SHELL_PIXEL_FONT_FAMILY: &str = "PSIV Pixel";

const PIXEL_FONT_META: PixelFontMeta<'static> = PixelFontMeta {
    family_name: SHELL_PIXEL_FONT_FAMILY,
    unique_id: "PSIVPixel-1.0",
    postscript_name: "PSIVPixel-Regular",
    vendor_tag: *b"PSIV",
};

/// Active built-in font asset loaded for the Bevy desktop shell.
#[derive(Resource, Debug, Clone)]
pub struct ShellFont {
    pub pixel: Handle<Font>,
}

impl ShellFont {
    /// Synthesizes and registers the built-in crisp pixel font in `fonts`.
    #[must_use]
    pub fn load(fonts: &mut Assets<Font>) -> Self {
        let font = PixelFont::load(fonts, &PIXEL_FONT_META);
        Self {
            pixel: font.handle(),
        }
    }

    /// Returns a [`TextFont`] styled for crisp bitmap rendering at `size_px`.
    #[must_use]
    pub fn text_font(&self, size_px: f32) -> TextFont {
        TextFont {
            font: FontSource::Handle(self.pixel.clone()),
            font_size: FontSize::Px(size_px),
            font_smoothing: FontSmoothing::None,
            ..default()
        }
    }
}

/// Synthesizes PSIV's built-in 5x7 crisp TrueType pixel font in pure Rust.
#[must_use]
pub fn build_shell_pixel_ttf() -> Vec<u8> {
    build_pixel_ttf(&PIXEL_FONT_META)
}

#[cfg(test)]
mod tests {
    use bevy::text::{FontCx, load_font_assets_into_font_collection};
    use psiv_data::settings::{ControllerGlyphs, PlayerSettings};
    use psiv_shell::pause_model::{format_controls_legend, pause_items};

    use super::*;

    fn table_checksum(data: &[u8]) -> u32 {
        let mut padded = data.to_vec();
        while !padded.len().is_multiple_of(4) {
            padded.push(0);
        }
        padded
            .as_chunks::<4>()
            .0
            .iter()
            .fold(0u32, |acc, c| acc.wrapping_add(u32::from_be_bytes(*c)))
    }

    #[test]
    fn builds_spec_compliant_sfnt_with_sorted_tables_and_valid_checksum_adjustment() {
        let ttf = build_shell_pixel_ttf();
        assert_eq!(&ttf[0..4], &[0x00, 0x01, 0x00, 0x00]);
        assert_eq!(ttf.len() % 4, 0);
        let num_tables = u16::from_be_bytes([ttf[4], ttf[5]]) as usize;
        let tags: Vec<[u8; 4]> = (0..num_tables)
            .map(|i| {
                let off = 12 + i * 16;
                [ttf[off], ttf[off + 1], ttf[off + 2], ttf[off + 3]]
            })
            .collect();
        let mut sorted = tags.clone();
        sorted.sort();
        assert_eq!(tags, sorted);
        assert_eq!(table_checksum(&ttf), 0xB1B0_AFBA);
    }

    #[test]
    fn registers_cleanly_in_bevy_font_collection_and_asset_pipeline() {
        let font = Font::from_bytes(build_shell_pixel_ttf());
        let mut cx = FontCx::default();
        let registered = cx.collection.register_fonts(font.data.clone(), None);
        assert!(!registered.is_empty(), "font must register cleanly");
        assert!(cx.collection.family_id(SHELL_PIXEL_FONT_FAMILY).is_some());

        let mut app = App::new();
        app.insert_resource(Assets::<Font>::default());
        app.insert_resource(FontCx::default());
        app.add_systems(Update, load_font_assets_into_font_collection);

        let shell_font = ShellFont::load(&mut app.world_mut().resource_mut::<Assets<Font>>());
        app.world_mut().spawn(shell_font.text_font(14.0));
        app.update();

        let alias = app
            .world()
            .resource::<Assets<Font>>()
            .get(&shell_font.pixel)
            .expect("font asset present")
            .alias
            .clone();
        assert!(alias.starts_with("asset_id:"));
        assert!(
            app.world_mut()
                .resource_mut::<FontCx>()
                .collection
                .family_id(SHELL_PIXEL_FONT_FAMILY)
                .is_some()
        );
    }

    #[test]
    fn supports_every_pause_and_controls_legend_character() {
        for item in pause_items(false) {
            for ch in item.label().chars().chain(item.description().chars()) {
                assert!(supports_char(ch), "missing glyph for {ch:?}");
            }
        }
        let settings = PlayerSettings::default();
        for family in [
            ControllerGlyphs::Auto,
            ControllerGlyphs::Keyboard,
            ControllerGlyphs::Xbox,
            ControllerGlyphs::PlayStation,
            ControllerGlyphs::Nintendo,
        ] {
            for (action, binding) in format_controls_legend(&settings, family) {
                for ch in action.chars().chain(binding.chars()) {
                    assert!(
                        supports_char(ch),
                        "missing glyph for {ch:?} in {action} -> {binding}"
                    );
                }
            }
        }
    }
}
