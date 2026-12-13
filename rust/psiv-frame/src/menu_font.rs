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
