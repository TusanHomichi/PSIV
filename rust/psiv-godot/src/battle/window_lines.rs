//! What a battle window draws with, on foot and mounted: `Battle_SetupWindow`'s
//! frame words, the red-cursor pair that blinks in it, and the colours the
//! battle's four CRAM lines give the window and font art.
//!
//! The window and font PNGs bake the dialogue palette (`Pal_Init_Line_3`), one
//! colour per CRAM index. A battle draws that art on its own lines, so
//! [`WindowLines`] says which index each line recolours and to what, and
//! [`recolor_rgba`] applies it in one pass. `loc_7634` (`ps4.asm:11212`)
//! writes the battle's lines: index 14, the window fill, is `$0600` on lines
//! 0-2 and line 3 is `loc_76A4`'s on-foot entry. With `Vehicle_Index` set it
//! copies the vehicle's own line 3 (`loc_76A4` plus 30 bytes per index) and
//! gives line 2 the mounted fill and ink (`ps4.asm:11246`).

use psiv_data::Role;

/// The three words `Battle_SetupWindow` (`ps4.asm:311176`) frames a window
/// with: corner, top/bottom edge and side, priority and line 3.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct FrameWords {
    corner: u16,
    edge: u16,
    side: u16,
}

impl FrameWords {
    /// `move.w #$E6E9, d3` / `#$E6EA, d4` / `#$E6F3, d5`.
    pub(super) const ON_FOOT: FrameWords = FrameWords {
        corner: 0xE6E9,
        edge: 0xE6EA,
        side: 0xE6F3,
    };
    /// The words it takes instead while `Vehicle_Index` is set:
    /// `$E198`/`$E199`/`$E19A` (US ROM `$27DB10`).
    pub(super) const MOUNTED: FrameWords = FrameWords {
        corner: 0xE198,
        edge: 0xE199,
        side: 0xE19A,
    };
}

/// `$800` and `$1000`: a plane word's horizontal and vertical flips.
pub(super) const FLIP_H: u16 = 0x0800;
pub(super) const FLIP_V: u16 = 0x1000;
/// `move.w #$E680, d0`: the interior every window fills with.
const FILL_WORD: u16 = 0xE680;

/// The plane word `Battle_SetupWindow2` writes for `role`: the corner as it
/// is top left, `ori.w #$800` top right, `andi.w #$F7FF` then `ori.w #$1000`
/// bottom left and both bottom right; the edge as it is on top and with
/// `$1000` below; the side cleared of `$800` on the left and with it on the
/// right.
pub(super) const fn frame_word(role: Role, words: FrameWords) -> u16 {
    match role {
        Role::CornerTopLeft => words.corner,
        Role::CornerTopRight => words.corner | FLIP_H,
        Role::CornerBottomLeft => (words.corner & !FLIP_H) | FLIP_V,
        Role::CornerBottomRight => words.corner | FLIP_H | FLIP_V,
        Role::EdgeTop => words.edge,
        Role::EdgeBottom => words.edge | FLIP_V,
        Role::EdgeLeft => words.side & !FLIP_H,
        Role::EdgeRight => words.side | FLIP_H,
        Role::Fill => FILL_WORD,
    }
}

/// A red-cursor row's two patterns, both drawn on line 3.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct CursorWords {
    /// The selected row while the blink is on.
    pub(super) red: u16,
    /// The selected row while it is off, and every row the cursor has left.
    pub(super) blue: u16,
}

impl CursorWords {
    /// `Battle_UpdateRedCursor2`, every on-foot window: `$E6E8` / `$E6E7`.
    pub(super) const ON_FOOT: CursorWords = CursorWords {
        red: 0x6E8,
        blue: 0x6E7,
    };
    /// `Battle_UpdateRedCursor` (`ps4.asm:1567`), which
    /// `Battle_VehMainOptions` and `Battle_VehSkills` call: `$E197` / `$E196`.
    pub(super) const MOUNTED: CursorWords = CursorWords {
        red: 0x197,
        blue: 0x196,
    };

    /// The pair for `mounted` or on foot.
    pub(super) const fn of(mounted: bool) -> CursorWords {
        if mounted {
            CursorWords::MOUNTED
        } else {
            CursorWords::ON_FOOT
        }
    }

    /// The word of a cursor row: red on the selected row while the blink is
    /// on, blue otherwise.
    pub(super) const fn word(self, selected: bool, red: bool) -> u16 {
        if selected && red { self.red } else { self.blue }
    }
}

/// Line 3's fill (index 14) on foot and the window ink (index 15).
const ON_FOOT_LINE_3_FILL: u16 = 0x0600;
const WINDOW_INK: u16 = 0x0EEE;

/// The CRAM words a battle's four lines give the window and font art, by
/// index: `None` keeps the dialogue colour the PNGs bake.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct WindowLines {
    words: [[Option<u16>; 16]; 4],
}

impl WindowLines {
    /// On foot: index 14 is `fill` on lines 0-2 (`UI_COLOR_14`) and `$0600`
    /// on line 3 (`loc_76A4`), index 15 each line's ink, line 3's the white
    /// `loc_76A4` ends with.
    pub(super) fn on_foot(fill: u16, ink: [u16; 3]) -> WindowLines {
        let mut words = [[None; 16]; 4];
        for (line, ink) in ink.into_iter().enumerate() {
            words[line][14] = Some(fill);
            words[line][15] = Some(ink);
        }
        words[3][14] = Some(ON_FOOT_LINE_3_FILL);
        words[3][15] = Some(WINDOW_INK);
        WindowLines { words }
    }

    /// These lines with `Vehicle_Index` set: all of line 3 is the vehicle's
    /// (`line_3`, indices 1-15) and line 2 takes the mounted fill and ink.
    pub(super) fn mounted(&self, line_3: [u16; 15], line_2_fill: u16, line_2_ink: u16) -> Self {
        let mut words = self.words;
        for (index, word) in line_3.into_iter().enumerate() {
            words[3][index + 1] = Some(word);
        }
        words[2][14] = Some(line_2_fill);
        words[2][15] = Some(line_2_ink);
        WindowLines { words }
    }

    /// The CRAM word `line` gives `index`, when the battle sets it.
    pub(super) fn word(&self, line: usize, index: usize) -> Option<u16> {
        *self.words.get(line)?.get(index)?
    }

    /// The colour `line` gives `index`: the battle's word, or the dialogue
    /// palette's colour where the battle leaves it.
    pub(super) fn color(&self, dialogue: &[[u8; 3]; 16], line: usize, index: usize) -> [u8; 3] {
        self.word(line, index)
            .map_or(dialogue[index], psiv_data::color::cram_rgb)
    }

    /// The recolour from the baked dialogue colours to `line`, one entry per
    /// index the line changes. Index 0 is never drawn by the window art, and
    /// shares its black with index 1; `None` when two drawn indices bake the
    /// same colour, which would make the recolour ambiguous.
    pub(super) fn recolor_table(
        &self,
        dialogue: &[[u8; 3]; 16],
        line: usize,
    ) -> Option<Vec<([u8; 3], [u8; 3])>> {
        let drawn = &dialogue[1..];
        if (0..drawn.len()).any(|a| drawn[a + 1..].contains(&drawn[a])) {
            return None;
        }
        Some(
            (1..16)
                .map(|index| (dialogue[index], self.color(dialogue, line, index)))
                .filter(|(from, to)| from != to)
                .collect(),
        )
    }
}

/// Recolours RGBA8 pixels by `table` in one pass, so no pixel is recoloured
/// twice; a transparent pixel, or a colour the table does not name, keeps
/// its value.
pub(super) fn recolor_rgba(bytes: &mut [u8], table: &[([u8; 3], [u8; 3])]) {
    for pixel in bytes.as_chunks_mut::<4>().0 {
        if pixel[3] == 0 {
            continue;
        }
        let rgb = [pixel[0], pixel[1], pixel[2]];
        if let Some((_, to)) = table.iter().find(|(from, _)| *from == rgb) {
            pixel[..3].copy_from_slice(to);
        }
    }
}
