use std::collections::BTreeMap;

use godot::classes::{Image, ImageTexture, image::Format};
use godot::prelude::*;

use psiv_data::{CommandUiArt, DamageDigitArt, DialogueSet, Role};

use crate::pack_assets::PackAssets;
use crate::window_chrome::cut_word;
use psiv_frame::battle::damage::{DAMAGE_INDICES, DamageWord, damage_words_drawn};
use psiv_frame::battle::window_lines::{
    CursorWords, FrameWords, WindowLines, frame_word, recolor_rgba,
};
use psiv_frame::battle::{Art, FlippedWord, Layout, Pattern, tile_rgba};

/// The window words the battle planes draw unflipped, on every CRAM line:
/// the non-role patterns observed in the decoded battle planes, the `$680`
/// space/fill, the selected/disabled cursor, the separator top/middle/bottom,
/// and the HP/TP label glyphs. The source PNG is the `$680` window-tile load.
const WINDOW_WORDS: [u16; 10] = [
    0x680, 0x6e6, 0x6e7, 0x6e8, 0x6f4, 0x6f5, 0x6f8, 0x6f9, 0x6fa, 0x6ff,
];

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
    pub(super) layout: Layout,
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
        // Battle/menu text is the retail 8x8 ArtNem_Font (the pack's
        // `dialogue/menu_font.png`), not the 8x16 dialogue font.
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
        let layout = Layout::new(set.window.geometry.cell_pixels, fonts[0].get_width())?;
        Some(BattleChrome {
            frame: frame?,
            window_words,
            flipped_words,
            damage_words,
            fonts,
            layout,
        })
    }

    /// The textures cached by this set of windows. The shell supplies the
    /// command-tile cache and the one panel specific to the mounted machine.
    pub(super) fn texture(&self, art: Art) -> Option<&Gd<ImageTexture>> {
        match art {
            Art::Frame(role) => self.frame.get(role as usize),
            Art::Font(line) => self.fonts.get(line),
            Art::Window { line, pattern } => self.window_words.get(line)?.get(&pattern),
            Art::Flipped(word) => self.flipped_words.get(&word),
            Art::Damage(word) => self.damage_words.get(&word),
            Art::Command(_) | Art::Panel => None,
        }
    }
}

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
    let bytes = tile_rgba(rows, |index| Some(colors(index)), flip_h, flip_v)?;
    let image = Image::create_from_data(
        8,
        8,
        false,
        Format::RGBA8,
        &PackedByteArray::from(bytes.as_slice()),
    )?;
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
        let Pattern {
            tile: pattern,
            flip_h,
            flip_v,
        } = Pattern::decode(word);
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
