//! The retail window font's glyph positions on `dialogue/menu_font.png`, the
//! one map the camp, shop and battle windows share.

use std::collections::BTreeMap;

/// One glyph cell on the sheet.
pub const CELL: i32 = 8;

/// Where each character's glyph sits on the window-font sheet.
pub fn retail_glyphs() -> BTreeMap<char, (i32, i32)> {
    // The sheet is the window font from VRAM tile `$681`, so a glyph's index
    // is its window-charset byte less one (see `rust/psiv-pack/src/text.rs`, `WINDOW`):
    // `-` `$31`, `!` `$32`, `?` `$33`, `:` `$34`, `.` `$53`, `'` `$54`,
    // `,` `$55` (#128: `.` and `,` were read from two other glyphs).
    let punctuation = [
        (48, '-'),
        (49, '!'),
        (50, '?'),
        (51, ':'),
        (54, '<'),
        (55, '>'),
        (82, '.'),
        (83, '\''),
        (84, ','),
    ];
    (0..)
        .zip('A'..='Z')
        .chain((26..).zip('0'..='9'))
        .chain((56..).zip('a'..='z'))
        .chain(punctuation)
        .map(|(index, ch)| (ch, ((index % 16) * CELL, (index / 16) * CELL)))
        .collect()
}

#[cfg(test)]
mod glyph_tests {
    use super::{CELL, retail_glyphs};

    /// A glyph's place on the sheet from its window-charset byte.
    fn at(byte: u8) -> (i32, i32) {
        let index = i32::from(byte - 1);
        ((index % 16) * CELL, (index / 16) * CELL)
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
            assert_eq!(glyph, at(byte), "{ch:?}");
        }
        assert_eq!(glyphs[&'a'], at(0x39));
        assert_eq!(glyphs[&'z'], at(0x52));
    }

    /// Every line a counter's buy list can show draws in this font: the window
    /// draws a character the font lacks as its `?` (`CampChrome::glyph`).
    #[test]
    fn every_stocked_description_draws_in_the_menu_font() {
        let Some(data) = psiv_testkit::runtime_pack("manifest.json")
            .map(|dir| psiv_data::GameData::load(&dir).expect("retail pack loads"))
        else {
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
