//! The retail window font's glyph positions on `dialogue/menu_font.png`, the
//! one map the camp, shop and battle windows share.

use std::collections::BTreeMap;

use godot::prelude::Vector2;

#[cfg(test)]
const CELL: f32 = psiv_frame::menu_font::CELL as f32;

/// The shared sheet positions converted to the shell's coordinates.
pub(crate) fn retail_glyphs() -> BTreeMap<char, Vector2> {
    psiv_frame::menu_font::retail_glyphs()
        .into_iter()
        .map(|(ch, (x, y))| (ch, Vector2::new(x as f32, y as f32)))
        .collect()
}

#[cfg(test)]
mod glyph_tests {
    use super::{CELL, retail_glyphs};

    /// A glyph's place on the sheet from its window-charset byte.
    fn at(byte: u8) -> (f32, f32) {
        let index = f32::from(byte - 1);
        ((index % 16.0) * CELL, (index / 16.0).floor() * CELL)
    }

    #[test]
    fn punctuation_sits_where_the_window_charset_puts_it() {
        let glyphs = retail_glyphs();
        for (ch, byte) in [
            ('-', 0x31),
            ('!', 0x32),
            ('?', 0x33),
            (':', 0x34),
            ('.', 0x53),
            ('\'', 0x54),
            (',', 0x55),
        ] {
            let glyph = glyphs[&ch];
            assert_eq!((glyph.x, glyph.y), at(byte), "{ch:?}");
        }
        assert_eq!((glyphs[&'a'].x, glyphs[&'a'].y), at(0x39));
        assert_eq!((glyphs[&'z'].x, glyphs[&'z'].y), at(0x52));
    }

    /// Every line a counter's buy list can show draws in this font: the window
    /// draws a character the font lacks as its `?` (`CampChrome::glyph`).
    #[test]
    fn every_stocked_description_draws_in_the_menu_font() {
        let Some(data) = crate::test_support::retail_game_data() else {
            return;
        };
        let shops = data.shops().expect("the pack has shops");
        let glyphs = retail_glyphs();
        for inventory in &shops.inventories {
            for item in &inventory.items {
                for ch in item
                    .description
                    .chars()
                    .filter(|ch| !matches!(ch, ' ' | '\n'))
                {
                    assert!(glyphs.contains_key(&ch), "{ch:?} in item {}", item.item_id);
                }
            }
        }
    }
}
