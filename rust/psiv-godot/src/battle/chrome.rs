use std::collections::{BTreeMap, BTreeSet};

use godot::classes::{Image, ImageTexture, image::Format};
use godot::prelude::*;

use psiv_data::{CommandUiArt, DamageDigitArt, DialogueSet, Role};

use super::window_lines::{
    CursorWords, FLIP_H, FLIP_V, FrameWords, WindowLines, frame_word, recolor_rgba,
};
use crate::pack_assets::PackAssets;
pub(super) use crate::window_chrome::Quad;
use crate::window_chrome::{cut_word, nine_slice};

const FONT_BASE_TILE: u16 = 0x7c0;

/// The window words the battle planes draw unflipped, on every CRAM line:
/// the non-role patterns observed in the decoded battle planes, the `$680`
/// space/fill, the selected/disabled cursor, the separator top/middle/bottom,
/// and the HP/TP label glyphs. The source PNG is the `$680` window-tile load.
const WINDOW_WORDS: [u16; 10] = [
    0x680, 0x6e6, 0x6e7, 0x6e8, 0x6f4, 0x6f5, 0x6f8, 0x6f9, 0x6fa, 0x6ff,
];

/// The only flipped window words the battle planes draw, on line 3.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum FlippedWord {
    /// `$6E6` mirrored: a command list's arrow to the rows after it.
    ListArrowAhead,
    /// `$6F4` upside down: the foot of a status separator column.
    SeparatorFoot,
}

impl FlippedWord {
    const ALL: [FlippedWord; 2] = [FlippedWord::ListArrowAhead, FlippedWord::SeparatorFoot];

    /// The plane word: `(pattern, flip_h, flip_v)`.
    const fn word(self) -> (u16, bool, bool) {
        match self {
            FlippedWord::ListArrowAhead => (0x6e6, true, false),
            FlippedWord::SeparatorFoot => (0x6f4, false, true),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct WindowRect {
    pub(super) x: f32,
    pub(super) y: f32,
    pub(super) w: f32,
    pub(super) h: f32,
}

impl WindowRect {
    pub(super) fn inset(self, amount: f32) -> WindowRect {
        WindowRect {
            x: self.x + amount,
            y: self.y + amount,
            w: (self.w - amount * 2.0).max(0.0),
            h: (self.h - amount * 2.0).max(0.0),
        }
    }
}

/// Which art a battle's windows draw with: on foot, or with `Vehicle_Index`
/// set, when `Battle_SetupWindow` frames them with `loc_740E`'s tiles and
/// `Battle_UpdateRedCursor` blinks its cursor in them.
#[derive(Clone, Copy)]
pub(super) enum WindowArt<'a> {
    OnFoot,
    Mounted(&'a CommandUiArt),
}

pub(super) struct BattleChrome {
    /// `Battle_SetupWindow`'s nine words, indexed by `Role as usize`.
    frame: [Gd<ImageTexture>; 9],
    /// The unflipped window words per CRAM line: `[line][pattern]`. A
    /// mounted chrome's line 3 also holds the vehicle cursor words.
    window_words: [BTreeMap<u16, Gd<ImageTexture>>; 4],
    /// [`FlippedWord`]s, on line 3.
    flipped_words: BTreeMap<FlippedWord, Gd<ImageTexture>>,
    damage_words: BTreeMap<DamageWord, Gd<ImageTexture>>,
    /// The menu font per CRAM line. Every glyph pixel is CRAM index 14 (the
    /// window fill) or 15 (the ink), so a line changes those two
    /// (`ps4.asm:11056`, `Battle_DrawCommandIcons`, picks the line from the
    /// status byte).
    fonts: [Gd<ImageTexture>; 4],
    glyph_at: BTreeMap<char, Vector2>,
    glyph: Vector2,
    pub(super) cell: f32,
}

impl BattleChrome {
    /// Uses the same pack assets as `dialogue.rs`, without borrowing the
    /// dialogue renderer or changing its >1k-line module.
    ///
    /// The window and font PNGs bake the dialogue palette; `lines` says what
    /// each battle CRAM line draws each index as. Retail's battle lines set
    /// index 14 (the window fill) to CRAM `$0600` — pure blue, no green —
    /// where the field dialogue line uses `$0620` (receipt:
    /// `oracle/states/battle_command_idle_vdp_25000.json`, slot 14 of every
    /// line), and index 15 to each line's ink.
    pub(super) fn build(
        assets: &PackAssets,
        set: &DialogueSet,
        lines: &WindowLines,
        art: WindowArt<'_>,
    ) -> Option<BattleChrome> {
        let dialogue: [[u8; 3]; 16] = set.window.palette.colors.clone().try_into().ok()?;
        let strip = Rgba::of(&assets.load_image(&set.window.png)?)?;
        // Battle/menu text is the retail 8x8 ArtNem_Font, not the 8x16
        // dialogue font. The pack asset is preferred; the generated copy is
        // a development fallback until older packs are regenerated.
        let font = Rgba::of(&assets.load_menu_font_image()?)?;
        let line_3 = |index: usize| lines.color(&dialogue, 3, index);
        let mut fonts = Vec::new();
        let mut window_words = Vec::new();
        let mut flipped_words = BTreeMap::new();
        let mut frame = None;
        for line in 0..4 {
            let table = lines.recolor_table(&dialogue, line)?;
            fonts.push(ImageTexture::create_from_image(&font.recolored(&table)?)?);
            let line_strip = strip.recolored(&table)?;
            let mut words = BTreeMap::new();
            for pattern in WINDOW_WORDS {
                words.insert(pattern, cut_word(&line_strip, pattern, false, false)?);
            }
            if line == 3 {
                for flipped in FlippedWord::ALL {
                    let (pattern, flip_h, flip_v) = flipped.word();
                    flipped_words.insert(flipped, cut_word(&line_strip, pattern, flip_h, flip_v)?);
                }
                if let WindowArt::Mounted(art) = art {
                    let cursor = CursorWords::MOUNTED;
                    for pattern in [cursor.red, cursor.blue] {
                        let rows = art.mounted_tile(pattern)?;
                        words.insert(pattern, tile_texture(&rows, line_3, false, false)?);
                    }
                }
                frame = Some(frame_textures(&line_strip, art, line_3)?);
            }
            window_words.push(words);
        }
        let fonts: [Gd<ImageTexture>; 4] = fonts.try_into().ok()?;
        let window_words: [BTreeMap<_, _>; 4] = window_words.try_into().ok()?;
        let damage_words = match DamageDigitArt::load_overlay(assets.overlay()) {
            Ok(art) => retail_damage_words(&art, line_3)?,
            Err(error) => {
                godot_error!("battle: damage-number art failed to load: {error}");
                return None;
            }
        };
        let glyph_at = crate::menu_font::retail_glyphs();
        Some(BattleChrome {
            frame: frame?,
            window_words,
            flipped_words,
            damage_words,
            fonts,
            glyph_at,
            glyph: Vector2::new(8.0, 8.0),
            cell: set.window.geometry.cell_pixels as f32,
        })
    }

    pub(super) fn frame(&self, rect: WindowRect) -> Option<Vec<Quad>> {
        self.frame_excluding(rect, &[])
    }

    /// Rows whose plane words have not reached scanout still show the stage
    /// behind the window. Row numbers are pixels relative to the rectangle.
    pub(super) fn uploading_frame(&self, rect: WindowRect, unwritten: &[i32]) -> Option<Vec<Quad>> {
        let mut visible = Vec::new();
        for quad in self.frame(rect)? {
            for row in 0..quad.dest.size.y as i32 {
                let y = quad.dest.position.y - rect.y + row as f32;
                if unwritten.contains(&(y as i32)) {
                    continue;
                }
                visible.push(Quad {
                    texture: quad.texture.clone(),
                    dest: Rect2::new(
                        Vector2::new(quad.dest.position.x, quad.dest.position.y + row as f32),
                        Vector2::new(quad.dest.size.x, 1.0),
                    ),
                    src: Rect2::new(
                        Vector2::new(quad.src.position.x, quad.src.position.y + row as f32),
                        Vector2::new(quad.src.size.x, 1.0),
                    ),
                });
            }
        }
        Some(visible)
    }

    /// Draws the retail nine-tile frame, omitting local cells occupied by a
    /// plane-A special tile. The battle status strip is one 36x6 window with
    /// four separator columns punched through it; five overlapping windows
    /// cannot reproduce those decoded cells.
    pub(super) fn frame_excluding(
        &self,
        rect: WindowRect,
        excluded: &[(i32, i32)],
    ) -> Option<Vec<Quad>> {
        let cols = (rect.w / self.cell).round() as i32;
        let rows = (rect.h / self.cell).round() as i32;
        if cols < 2 || rows < 2 {
            return None;
        }
        let at = |x: i32, y: i32| {
            Rect2::new(
                Vector2::new(rect.x + x as f32 * self.cell, rect.y + y as f32 * self.cell),
                Vector2::new(self.cell, self.cell),
            )
        };
        let src = Rect2::new(Vector2::ZERO, Vector2::new(self.cell, self.cell));
        let is_excluded = |x: i32, y: i32| excluded.iter().any(|&(ex, ey)| ex == x && ey == y);
        Some(
            nine_slice(cols, rows)
                .filter(|&(_, x, y)| !is_excluded(x, y))
                .map(|(role, x, y)| Quad {
                    texture: self.frame[role as usize].clone(),
                    dest: at(x, y),
                    src,
                })
                .collect(),
        )
    }

    /// A decoded window-plane word, addressed by its retail VRAM pattern.
    /// Battle cursor and status separator/label cells are window art, not
    /// font glyphs, so drawing them from the atlas preserves every pixel and
    /// the plane's flip bits.
    pub(super) fn window_word(&self, pattern: u16, dest: Rect2) -> Option<Quad> {
        self.window_word_on(3, pattern, dest)
    }

    /// [`Self::window_word`] drawn with CRAM line `line`.
    pub(super) fn window_word_on(&self, line: usize, pattern: u16, dest: Rect2) -> Option<Quad> {
        Some(self.word_quad(self.window_words[line].get(&pattern)?, dest))
    }

    /// One of the flipped window words, on line 3.
    pub(super) fn flipped_word(&self, word: FlippedWord, dest: Rect2) -> Option<Quad> {
        Some(self.word_quad(self.flipped_words.get(&word)?, dest))
    }

    fn word_quad(&self, texture: &Gd<ImageTexture>, dest: Rect2) -> Quad {
        Quad {
            texture: texture.clone(),
            dest,
            src: Rect2::new(Vector2::ZERO, Vector2::new(self.cell, self.cell)),
        }
    }

    /// A decoded menu-font word, addressed by the second VRAM load's base
    /// (`0x7c0`). This is used for the status-strip colon, whose plane word is
    /// `0x7f3`; regular text still goes through the character map below.
    pub(super) fn font_word(&self, pattern: u16, dest: Rect2) -> Option<Quad> {
        self.font_word_on(3, pattern, dest)
    }

    /// [`Self::font_word`] drawn with CRAM line `line`.
    pub(super) fn font_word_on(&self, line: usize, pattern: u16, dest: Rect2) -> Option<Quad> {
        let font = &self.fonts[line];
        let index = pattern.checked_sub(FONT_BASE_TILE)? as i32;
        let columns = (font.get_width() / self.cell as i32).max(1);
        let source = Vector2::new(
            (index % columns) as f32 * self.cell,
            (index / columns) as f32 * self.cell,
        );
        Some(Quad {
            texture: font.clone(),
            dest,
            src: Rect2::new(source, Vector2::new(self.cell, self.cell)),
        })
    }

    pub(super) fn text(&self, text: &str, rect: WindowRect) -> Vec<Quad> {
        self.text_with_pitch(text, rect, self.glyph.y)
    }

    /// [`Self::text`] drawn with CRAM line `line`.
    pub(super) fn text_on(&self, line: usize, text: &str, rect: WindowRect) -> Vec<Quad> {
        self.text_with_pitch_on(line, text, rect, self.glyph.y)
    }

    /// The battle status routine uses the second, wider number run in
    /// `ArtNem_Font`: source cells 36..45, VRAM patterns `0x7e4..0x7ed`.
    /// It is distinct from the window-charset digit bytes used by ordinary
    /// menu/name strings. Drawn with CRAM line `line`.
    pub(super) fn battle_number_on(&self, line: usize, text: &str, rect: WindowRect) -> Vec<Quad> {
        let font = &self.fonts[line];
        let mut quads = Vec::new();
        for (col, ch) in text.chars().enumerate() {
            let Some(digit) = ch.to_digit(10) else {
                continue;
            };
            let index = 36 + digit as i32;
            let columns = (font.get_width() / self.cell as i32).max(1);
            let source = Vector2::new(
                (index % columns) as f32 * self.cell,
                (index / columns) as f32 * self.cell,
            );
            quads.push(Quad {
                texture: font.clone(),
                dest: Rect2::new(
                    Vector2::new(rect.x + col as f32 * self.glyph.x, rect.y),
                    self.glyph,
                ),
                src: Rect2::new(source, self.glyph),
            });
        }
        quads
    }

    /// The victory routine uses the active digit patterns at `0x7da..0x7e3`,
    /// rather than the status strip's widened `0x7e4..0x7ed` run.
    pub(super) fn victory_number(&self, text: &str, rect: WindowRect) -> Vec<Quad> {
        let mut quads = Vec::new();
        for (col, ch) in text.chars().enumerate() {
            let Some(digit) = ch.to_digit(10) else {
                continue;
            };
            let dest = Rect2::new(
                Vector2::new(rect.x + col as f32 * self.glyph.x, rect.y),
                self.glyph,
            );
            if let Some(quad) = self.font_word(0x7da + digit as u16, dest) {
                quads.push(quad);
            }
        }
        quads
    }

    pub(super) fn victory_quads(
        &self,
        frame_rect: WindowRect,
        victory_text_rect: WindowRect,
        rewards: Option<(u16, u16)>,
    ) -> Vec<Quad> {
        let Some(mut quads) = self.frame(frame_rect) else {
            return Vec::new();
        };
        if let Some((experience, meseta)) = rewards {
            quads.extend(self.text(
                "Each got",
                WindowRect {
                    x: 88.0,
                    y: 136.0,
                    w: 64.0,
                    h: 8.0,
                },
            ));
            quads.extend(self.victory_number(
                &experience.to_string(),
                WindowRect {
                    x: 160.0,
                    y: 136.0,
                    w: 8.0,
                    h: 8.0,
                },
            ));
            quads.extend(self.text(
                "EXP",
                WindowRect {
                    x: 176.0,
                    y: 136.0,
                    w: 24.0,
                    h: 8.0,
                },
            ));
            quads.extend(self.victory_number(
                &meseta.to_string(),
                WindowRect {
                    x: 88.0,
                    y: 152.0,
                    w: 8.0,
                    h: 8.0,
                },
            ));
            quads.extend(self.text(
                "meseta!",
                WindowRect {
                    x: 104.0,
                    y: 152.0,
                    w: 56.0,
                    h: 8.0,
                },
            ));
        } else {
            quads.extend(self.text("Victory!", victory_text_rect));
        }
        quads
    }

    /// `Fighter_OpenDamageWindow` writes a five-by-two tile block from the
    /// retail `$5e4` damage art, each digit's two words from `loc_25EC`
    /// (`ps4.asm:3723`, [`damage_digit`]). A pack missing any of those
    /// patterns falls back to a readable number.
    pub(super) fn damage_quads(&self, amount: u16, rect: WindowRect) -> Vec<Quad> {
        let value = amount.min(999);
        let cells = damage_cells(value);
        if cells
            .iter()
            .any(|cell| !self.damage_words.contains_key(cell))
        {
            let mut fallback = self.frame(rect).unwrap_or_default();
            fallback.extend(self.text(
                &value.to_string(),
                WindowRect {
                    x: rect.x + self.cell,
                    y: rect.y + 4.0,
                    w: rect.w - self.cell * 2.0,
                    h: self.cell,
                },
            ));
            return fallback;
        }

        cells
            .into_iter()
            .enumerate()
            .filter_map(|(index, cell)| {
                let texture = self.damage_words.get(&cell)?.clone();
                let x = index as i32 % 5;
                let y = index as i32 / 5;
                Some(Quad {
                    texture,
                    dest: Rect2::new(
                        Vector2::new(rect.x + x as f32 * self.cell, rect.y + y as f32 * self.cell),
                        Vector2::new(self.cell, self.cell),
                    ),
                    src: Rect2::new(Vector2::ZERO, Vector2::new(self.cell, self.cell)),
                })
            })
            .collect()
    }

    pub(super) fn text_with_pitch(
        &self,
        text: &str,
        rect: WindowRect,
        line_pitch: f32,
    ) -> Vec<Quad> {
        self.text_with_pitch_on(3, text, rect, line_pitch)
    }

    /// [`Self::text_with_pitch`] drawn with CRAM line `line`.
    pub(super) fn text_with_pitch_on(
        &self,
        line: usize,
        text: &str,
        rect: WindowRect,
        line_pitch: f32,
    ) -> Vec<Quad> {
        let cols = (rect.w / self.glyph.x.max(1.0)).floor() as usize;
        let rows = (rect.h / line_pitch.max(1.0)).floor() as usize;
        if cols == 0 || rows == 0 {
            return Vec::new();
        }
        let mut quads = Vec::new();
        let mut col = 0usize;
        let mut row = 0usize;
        for ch in text.chars() {
            if ch == '\n' {
                col = 0;
                row += 1;
                continue;
            }
            if col >= cols {
                col = 0;
                row += 1;
            }
            if row >= rows {
                break;
            }
            let dest = Rect2::new(
                Vector2::new(
                    rect.x + col as f32 * self.glyph.x,
                    rect.y + row as f32 * line_pitch,
                ),
                self.glyph,
            );
            // `oracle/layouts/battle_command_idle.json` decodes the space in
            // `ZORAN BULT` as window pattern 0x680, not font cell 0 (A).
            if ch == ' ' {
                if let Some(quad) = self.window_word_on(line, 0x680, dest) {
                    quads.push(quad);
                }
                col += 1;
                continue;
            }
            let Some(source) = self.glyph_at.get(&ch).or_else(|| self.glyph_at.get(&'?')) else {
                col += 1;
                continue;
            };
            quads.push(Quad {
                texture: self.fonts[line].clone(),
                dest,
                src: Rect2::new(*source, self.glyph),
            });
            col += 1;
        }
        quads
    }
}

/// A damage-window plane word: `(pattern, flip_h, flip_v)`.
pub(super) type DamageWord = (u16, bool, bool);

/// `loc_25EC`'s four frame words, `$5E4` in each flip: the block's left and
/// right columns, top then bottom.
const DAMAGE_FRAME: [DamageWord; 4] = [
    (0x5e4, false, false),
    (0x5e4, true, false),
    (0x5e4, false, true),
    (0x5e4, true, true),
];

/// `loc_25EC`'s blank pair, top and bottom: a leading digit not drawn.
const DAMAGE_BLANK: (DamageWord, DamageWord) = ((0x5e5, false, true), (0x5e5, false, false));

/// The five-by-two block `Fighter_OpenDamageWindow` writes for `amount`
/// (capped at 999), row by row: the frame either side of three digit
/// columns, the leading zeroes blank.
pub(super) fn damage_cells(amount: u16) -> [DamageWord; 10] {
    let value = amount.min(999);
    let mut top = [DAMAGE_BLANK.0; 3];
    let mut bottom = [DAMAGE_BLANK.1; 3];
    if value >= 100 {
        (top[0], bottom[0]) = damage_digit(value / 100 % 10);
    }
    if value >= 10 {
        (top[1], bottom[1]) = damage_digit(value / 10 % 10);
    }
    (top[2], bottom[2]) = damage_digit(value % 10);
    [
        DAMAGE_FRAME[0],
        top[0],
        top[1],
        top[2],
        DAMAGE_FRAME[1],
        DAMAGE_FRAME[2],
        bottom[0],
        bottom[1],
        bottom[2],
        DAMAGE_FRAME[3],
    ]
}

/// A damage digit's top and bottom plane words: `loc_25EC`'s damage half
/// (`ps4.asm:3723-3725`), the words after its four frame words and the
/// blank pair, two per digit.
pub(super) fn damage_digit(digit: u16) -> (DamageWord, DamageWord) {
    match digit {
        0 => ((0x5e6, false, false), (0x5e6, false, true)),
        1 => ((0x5e7, false, false), (0x5e8, false, false)),
        2 => ((0x5e9, false, false), (0x5ea, false, false)),
        3 => ((0x5eb, false, false), (0x5e9, false, true)),
        4 => ((0x5ec, false, false), (0x5ed, false, false)),
        5 => ((0x5ee, false, false), (0x5e9, false, true)),
        6 => ((0x5ef, false, false), (0x5e6, false, true)),
        7 => ((0x5f0, false, false), (0x5f1, false, false)),
        8 => ((0x5f2, false, false), (0x5e6, false, true)),
        9 => ((0x5e6, true, false), (0x5ef, true, true)),
        _ => DAMAGE_BLANK,
    }
}

/// Every word a damage window draws: the frame, the blank and each digit's
/// two ([`damage_digit`]), `$5E4`-`$5F2`. The healing half's `$5F3`-`$5FF`
/// (ink index 11) is not drawn here.
pub(super) fn damage_words_drawn() -> BTreeSet<DamageWord> {
    let mut words: BTreeSet<DamageWord> = DAMAGE_FRAME.into_iter().collect();
    words.extend([DAMAGE_BLANK.0, DAMAGE_BLANK.1]);
    for digit in 0..10 {
        let (top, bottom) = damage_digit(digit);
        words.extend([top, bottom]);
    }
    words
}

/// The CRAM indices a damage number's patterns draw with: index 14 the
/// battle window fill, 15 the white ink and 2 the grey rule.
pub(super) const DAMAGE_INDICES: [u8; 3] = [2, 14, 15];

/// The damage-number words [`damage_words_drawn`] names, each in its own
/// flip, from the pack's `battle/art/damage_digits.json` (the stream the
/// battle setup loads to tile `$5E4`), on line 3 (`loc_25EC`'s `$E5E4`
/// words), whose colours `line_3` gives. Any index outside
/// [`DAMAGE_INDICES`] is a pack this renderer does not know, and refuses.
fn retail_damage_words(
    art: &DamageDigitArt,
    line_3: impl Fn(usize) -> [u8; 3],
) -> Option<BTreeMap<DamageWord, Gd<ImageTexture>>> {
    let mut words = BTreeMap::new();
    for word @ (pattern, flip_h, flip_v) in damage_words_drawn() {
        let rows = art.tile(pattern)?;
        if rows
            .iter()
            .flatten()
            .any(|index| !DAMAGE_INDICES.contains(index))
        {
            return None;
        }
        words.insert(word, tile_texture(&rows, &line_3, flip_h, flip_v)?);
    }
    Some(words)
}

/// One 8x8 pattern of CRAM indices as a texture in `colors`, with a plane
/// word's flips; index 0 is transparent.
fn tile_texture(
    rows: &[[u8; 8]; 8],
    colors: impl Fn(usize) -> [u8; 3],
    flip_h: bool,
    flip_v: bool,
) -> Option<Gd<ImageTexture>> {
    let mut bytes = Vec::with_capacity(8 * 8 * 4);
    for y in 0..8 {
        let row = rows[if flip_v { 7 - y } else { y }];
        for x in 0..8 {
            match usize::from(row[if flip_h { 7 - x } else { x }]) {
                0 => bytes.extend_from_slice(&[0, 0, 0, 0]),
                index => {
                    bytes.extend_from_slice(&colors(index));
                    bytes.push(255);
                }
            }
        }
    }
    let image = Image::create_from_data(8, 8, false, Format::RGBA8, &PackedByteArray::from(bytes))?;
    ImageTexture::create_from_image(&image)
}

/// `Battle_SetupWindow`'s nine words for `art` as textures, indexed by
/// `Role as usize`: the window strip's patterns cut from `line_strip`, the
/// mounted tiles drawn in `line_3`'s colours.
fn frame_textures(
    line_strip: &Gd<Image>,
    art: WindowArt<'_>,
    line_3: impl Fn(usize) -> [u8; 3],
) -> Option<[Gd<ImageTexture>; 9]> {
    let words = match art {
        WindowArt::OnFoot => FrameWords::ON_FOOT,
        WindowArt::Mounted(_) => FrameWords::MOUNTED,
    };
    let mut textures: [Option<Gd<ImageTexture>>; 9] = Default::default();
    for role in Role::ALL {
        let word = frame_word(role, words);
        let (pattern, flip_h, flip_v) = (word & 0x07FF, word & FLIP_H != 0, word & FLIP_V != 0);
        textures[role as usize] = Some(match art {
            WindowArt::Mounted(art) if pattern != 0x680 => {
                tile_texture(&art.mounted_tile(pattern)?, &line_3, flip_h, flip_v)?
            }
            _ => cut_word(line_strip, pattern, flip_h, flip_v)?,
        });
    }
    let textures: Vec<_> = textures.into_iter().collect::<Option<_>>()?;
    textures.try_into().ok()
}

/// An image's pixels as RGBA8 bytes, to recolour per CRAM line.
struct Rgba {
    width: i32,
    height: i32,
    bytes: Vec<u8>,
}

impl Rgba {
    fn of(image: &Gd<Image>) -> Option<Rgba> {
        // A deep copy: [`Gd::clone`] only shares the image.
        let mut copy = image.get_region(Rect2i::new(
            Vector2i::ZERO,
            Vector2i::new(image.get_width(), image.get_height()),
        ))?;
        copy.convert(Format::RGBA8);
        Some(Rgba {
            width: copy.get_width(),
            height: copy.get_height(),
            bytes: copy.get_data().to_vec(),
        })
    }

    /// A new image of these pixels, recoloured by `table` ([`recolor_rgba`]).
    fn recolored(&self, table: &[([u8; 3], [u8; 3])]) -> Option<Gd<Image>> {
        let mut bytes = self.bytes.clone();
        recolor_rgba(&mut bytes, table);
        Image::create_from_data(
            self.width,
            self.height,
            false,
            Format::RGBA8,
            &PackedByteArray::from(bytes),
        )
    }
}
