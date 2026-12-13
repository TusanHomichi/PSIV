//! Palette and pattern preparation for the battle plane. The caller
//! supplies the decoded sheets and a runtime view. The whole plane and
//! the cursor it carries are one RGBA upload.
use psiv_data::{CommandUiArt, DamageDigitArt, DialogueSet, Role, color::cram_rgb};
use psiv_runtime::BattleView;
use std::collections::BTreeMap;

use super::damage::{DAMAGE_INDICES, DamageWord, damage_words_drawn};
use super::vehicle_panel::{PANEL_COLUMNS, PANEL_ROWS, pixels};
use super::window_lines::{CursorWords, FrameWords, WindowLines, frame_word, recolor_rgba};
use super::{Art, DrawList, FlippedWord, Layout, Pattern, tile_rgba};
use crate::surface::{Sheet, Surface};
use crate::window::cut_word;

/// The window words the battle planes draw unflipped, on every CRAM line:
/// the non-role patterns observed in the decoded battle planes, the `$680`
/// space/fill, the selected/disabled cursor, the separator top/middle/bottom,
/// and the HP/TP label glyphs. The source PNG is the `$680` window-tile load.
const WINDOW_WORDS: [u16; 10] = [
    0x680, 0x6e6, 0x6e7, 0x6e8, 0x6f4, 0x6f5, 0x6f8, 0x6f9, 0x6fa, 0x6ff,
];

/// Input pictures shared by the mounted and on-foot windows.
pub struct Pictures {
    pub strip: Sheet,
    pub font: Sheet,
    pub damage: DamageDigitArt,
}

/// Which art a battle's windows draw with: on foot, or with `Vehicle_Index`
/// set, when `Battle_SetupWindow` frames them with `loc_740E`'s tiles and
/// `Battle_UpdateRedCursor` blinks its cursor in them.
#[derive(Clone, Copy)]
enum WindowArt<'a> {
    OnFoot,
    Mounted(&'a CommandUiArt),
}

/// Window, font and panel art prepared for a single battle palette.
pub struct BattleChrome {
    panel: Option<Sheet>,
    /// `Battle_SetupWindow`'s nine words, indexed by `Role as usize`.
    frame: [Sheet; 9],
    /// The unflipped window words per CRAM line: `[line][pattern]`. A
    /// mounted chrome's line 3 also holds the vehicle cursor words.
    window_words: [BTreeMap<u16, Sheet>; 4],
    /// [`FlippedWord`]s, on line 3.
    flipped_words: BTreeMap<FlippedWord, Sheet>,
    damage_words: BTreeMap<DamageWord, Sheet>,
    /// The menu font per CRAM line. Every glyph pixel is CRAM index 14 (the
    /// window fill) or 15 (the ink), so a line changes those two
    /// (`ps4.asm:11056`, `Battle_DrawCommandIcons`, picks the line from the
    /// status byte).
    fonts: [Sheet; 4],
    layout: Layout,
}

impl BattleChrome {
    /// Build the on-foot palette, including line 3 from loc_76A4.
    pub fn on_foot(pictures: &Pictures, set: &DialogueSet, lines: &WindowLines) -> Option<Self> {
        Self::build(pictures, set, lines, WindowArt::OnFoot, None)
    }

    /// Build one vehicle's palette, cursor, command windows and panel
    /// together. A vehicle without its panel cannot borrow another's.
    pub fn mounted(
        pictures: &Pictures,
        set: &DialogueSet,
        lines: &WindowLines,
        art: &CommandUiArt,
        vehicle: u16,
        line_3: [u16; 15],
    ) -> Option<Self> {
        let mounted = art.mounted_window.as_ref()?;
        let lines = lines.mounted(line_3, mounted.line_2_fill, mounted.line_2_ink);
        let panel = Sheet::from_rgba(
            (PANEL_COLUMNS * 8) as i32,
            (PANEL_ROWS * 8) as i32,
            pixels(art.vehicle_panel(vehicle)?, &line_3)?,
        )?;
        Self::build(pictures, set, &lines, WindowArt::Mounted(art), Some(panel))
    }

    /// The window and font PNGs bake the dialogue palette; `lines` says what
    /// each battle CRAM line draws each index as. Retail's battle lines set
    /// index 14 (the window fill) to CRAM `$0600` — pure blue, no green —
    /// where the field dialogue line uses `$0620` (receipt:
    /// `oracle/states/battle_command_idle_vdp_25000.json`, slot 14 of every
    /// line), and index 15 to each line's ink.
    fn build(
        pictures: &Pictures,
        set: &DialogueSet,
        lines: &WindowLines,
        art: WindowArt<'_>,
        panel: Option<Sheet>,
    ) -> Option<BattleChrome> {
        let dialogue: [[u8; 3]; 16] = set.window.palette.colors.clone().try_into().ok()?;
        let line_3 = |index: usize| lines.color(&dialogue, 3, index);
        let mut fonts = Vec::new();
        let mut window_words = Vec::new();
        let mut flipped_words = BTreeMap::new();
        let mut frame = None;
        for line in 0..4 {
            let table = lines.recolor_table(&dialogue, line)?;
            fonts.push(recolored(&pictures.font, &table));
            let line_strip = recolored(&pictures.strip, &table);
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
                        words.insert(pattern, tile_sheet(&rows, line_3, false, false)?);
                    }
                }
                frame = Some(frame_sheets(&line_strip, art, line_3)?);
            }
            window_words.push(words);
        }
        let fonts: [Sheet; 4] = fonts.try_into().ok()?;
        let window_words: [BTreeMap<_, _>; 4] = window_words.try_into().ok()?;
        let damage_words = retail_damage_words(&pictures.damage, line_3)?;
        let layout = Layout::new(set.window.geometry.cell_pixels, fonts[0].bounds().width)?;
        Some(BattleChrome {
            panel,
            frame: frame?,
            window_words,
            flipped_words,
            damage_words,
            fonts,
            layout,
        })
    }

    /// Layout takes the mounting mode from the same art that will draw
    /// the result, so the two cannot disagree.
    #[must_use]
    pub fn draw_list(&self, view: &BattleView, enemy_positions: &BTreeMap<u8, u8>) -> DrawList {
        self.layout
            .draw(view, self.panel.is_some(), enemy_positions)
    }

    /// Rebuild the transparent plane, leaving other stage art and the
    /// presentation clocks alone. Discard a partial draw on bad art.
    pub fn rasterize(
        &self,
        list: &DrawList,
        commands: &CommandTiles,
        screen: &mut Surface,
    ) -> Result<(), super::Blit> {
        screen.clear();
        self.paint(list, commands, screen)
    }

    pub(super) fn paint(
        &self,
        list: &DrawList,
        commands: &CommandTiles,
        screen: &mut Surface,
    ) -> Result<(), super::Blit> {
        for &blit in &list.blits {
            let picture = self.sheet(blit.art, commands);
            if picture
                .and_then(|image| screen.blit(image, blit.src, blit.dest))
                .is_none()
            {
                screen.clear();
                return Err(blit);
            }
        }
        Ok(())
    }

    fn sheet<'a>(&'a self, art: Art, commands: &'a CommandTiles) -> Option<&'a Sheet> {
        match art {
            Art::Frame(role) => self.frame.get(role as usize),
            Art::Font(line) => self.fonts.get(line),
            Art::Window { line, pattern } => self.window_words.get(line)?.get(&pattern),
            Art::Flipped(word) => self.flipped_words.get(&word),
            Art::Damage(word) => self.damage_words.get(&word),
            Art::Command(pattern) => commands.0.get(&pattern),
            Art::Panel => self.panel.as_ref(),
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
) -> Option<BTreeMap<DamageWord, Sheet>> {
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
        words.insert(word, tile_sheet(&rows, &line_3, flip_h, flip_v)?);
    }
    Some(words)
}

/// One 8x8 pattern of CRAM indices as a sheet in `colors`, with a plane
/// word's flips; index 0 is transparent.
fn tile_sheet(
    rows: &[[u8; 8]; 8],
    colors: impl Fn(usize) -> [u8; 3],
    flip_h: bool,
    flip_v: bool,
) -> Option<Sheet> {
    let bytes = tile_rgba(rows, |index| Some(colors(index)), flip_h, flip_v)?;
    Sheet::from_rgba(8, 8, bytes.to_vec())
}

fn recolored(sheet: &Sheet, table: &[([u8; 3], [u8; 3])]) -> Sheet {
    let mut result = sheet.clone();
    recolor_rgba(result.rgba_mut(), table);
    result
}

/// `Battle_SetupWindow`'s nine words for `art` as sheets, indexed by
/// `Role as usize`: the window strip's patterns cut from `line_strip`, the
/// mounted tiles drawn in `line_3`'s colours.
fn frame_sheets(
    line_strip: &Sheet,
    art: WindowArt<'_>,
    line_3: impl Fn(usize) -> [u8; 3],
) -> Option<[Sheet; 9]> {
    let words = match art {
        WindowArt::OnFoot => FrameWords::ON_FOOT,
        WindowArt::Mounted(_) => FrameWords::MOUNTED,
    };
    let mut sheets: [Option<Sheet>; 9] = Default::default();
    for role in Role::ALL {
        let word = frame_word(role, words);
        let Pattern {
            tile: pattern,
            flip_h,
            flip_v,
        } = Pattern::decode(word);
        sheets[role as usize] = Some(match art {
            WindowArt::Mounted(art) if pattern != 0x680 => {
                tile_sheet(&art.mounted_tile(pattern)?, &line_3, flip_h, flip_v)?
            }
            _ => cut_word(line_strip, pattern, flip_h, flip_v)?,
        });
    }
    let sheets: Vec<_> = sheets.into_iter().collect::<Option<_>>()?;
    sheets.try_into().ok()
}

/// Plane-A words drawn from the command art: the icons and the cursor sprite.
///
/// The window and font art come from the pack's dialogue PNGs
/// ([`Pictures`]). The command icons and the cursor sprite are the two
/// Nemesis streams `loc_7382` loads (`ps4.asm:10978`), which the extractor
/// writes to `battle/art/command_ui.json` and `psiv-data` parses
/// ([`psiv_data::CommandUiArt`]). Every plane word that names one of those tiles
/// draws through here: tile index from the low eleven bits, flips from bits 11
/// and 12, and the palette line from bits 13 and 14.
///
/// Only CRAM line 3 exists for this art: `Battle_DrawCommandIcons` writes the
/// icon words verbatim (`$E1xx`, `ps4.asm:11149`), and the cursor object's
/// tile properties are `$2F80` (`ps4.asm:70478`), tile `$17C` with the
/// window palette; the sprite table of every command-strip dump reads
/// palette 3. The line's colors are the table at `loc_76A4`
/// (`ps4.asm:11229`), copied to indices 1-15 by `loc_7634`.
pub struct CommandTiles(BTreeMap<Pattern, Sheet>);
impl CommandTiles {
    /// Decode all four flips once. This set never grows during play.
    pub fn new(art: &CommandUiArt) -> Option<Self> {
        let mut tiles = BTreeMap::new();
        for tile in &art.tiles {
            let rows = art.tile(tile.vram_tile)?;
            for flip_h in [false, true] {
                for flip_v in [false, true] {
                    let bytes = tile_rgba(
                        &rows,
                        |index| art.palette_line_3.get(index - 1).copied().map(cram_rgb),
                        flip_h,
                        flip_v,
                    )?;
                    tiles.insert(
                        Pattern {
                            tile: tile.vram_tile,
                            flip_h,
                            flip_v,
                        },
                        Sheet::from_rgba(8, 8, bytes.to_vec())?,
                    );
                }
            }
        }
        Some(Self(tiles))
    }

    #[cfg(test)]
    pub(super) fn test_icons() -> Self {
        let tile = Sheet::from_rgba(8, 8, vec![255; 8 * 8 * 4]).unwrap();
        let tiles = super::command_window::ICON_WORDS
            .iter()
            .flatten()
            .map(|&word| (Pattern::decode(word), tile.clone()))
            .collect();
        Self(tiles)
    }
}

#[cfg(test)]
pub(super) fn test_chrome(panel: Option<Sheet>, frame_rgb: [u8; 3]) -> BattleChrome {
    let solid = |width: i32, height: i32, rgb: [u8; 3]| {
        let count = (width * height) as usize;
        let bytes = std::iter::repeat_n([rgb[0], rgb[1], rgb[2], 255], count)
            .flatten()
            .collect();
        Sheet::from_rgba(width, height, bytes).unwrap()
    };
    let tile = solid(8, 8, frame_rgb);
    let mut window_words = std::array::from_fn(|_| {
        WINDOW_WORDS
            .into_iter()
            .map(|pattern| (pattern, tile.clone()))
            .collect::<BTreeMap<_, _>>()
    });
    if panel.is_some() {
        let cursor = CursorWords::MOUNTED;
        window_words[3].insert(cursor.red, tile.clone());
        window_words[3].insert(cursor.blue, tile.clone());
    }
    let flipped_words = FlippedWord::ALL
        .into_iter()
        .map(|word| (word, tile.clone()))
        .collect();
    let font = solid(128, 64, [255, 255, 255]);
    BattleChrome {
        panel,
        frame: std::array::from_fn(|_| tile.clone()),
        window_words,
        flipped_words,
        damage_words: BTreeMap::new(),
        fonts: std::array::from_fn(|_| font.clone()),
        layout: Layout::new(8, 128).unwrap(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::battle::Blit;
    use crate::{Coverage, Rect};

    fn ink(value: u8) -> Sheet {
        Sheet::from_rgba(1, 1, vec![value, 0, 0, 255]).unwrap()
    }

    fn chrome() -> BattleChrome {
        BattleChrome {
            panel: Some(ink(10)),
            frame: std::array::from_fn(|i| ink(20 + i as u8)),
            window_words: std::array::from_fn(|i| BTreeMap::from([(8, ink(30 + i as u8))])),
            flipped_words: BTreeMap::new(),
            damage_words: BTreeMap::from([((5, true, false), ink(40))]),
            fonts: std::array::from_fn(|i| ink(50 + i as u8)),
            layout: Layout::new(8, 128).unwrap(),
        }
    }

    fn put(art: Art, x: i32) -> Blit {
        Blit {
            art,
            src: Rect::new(0, 0, 1, 1),
            dest: Rect::new(x, 0, 1, 1),
        }
    }

    #[test]
    fn upload_uses_the_named_palette_and_keeps_transparent_holes() {
        let chrome = chrome();
        let tile = Pattern::decode(7);
        let cursor = Sheet::from_rgba(2, 1, vec![9, 8, 7, 0, 60, 0, 0, 255]).unwrap();
        let commands = CommandTiles(BTreeMap::from([(tile, cursor)]));
        let pair = Rect::new(0, 0, 2, 1);
        let mut list = DrawList::default();
        list.blits.extend([
            put(Art::Panel, 0),
            put(Art::Panel, 1),
            put(
                Art::Window {
                    line: 3,
                    pattern: 8,
                },
                2,
            ),
            put(Art::Damage((5, true, false)), 3),
            put(Art::Font(2), 4),
            Blit {
                art: Art::Command(tile),
                src: pair,
                dest: pair,
            },
        ]);
        let mut screen = Surface::default();
        chrome.rasterize(&list, &commands, &mut screen).unwrap();
        let plane = screen.layer();
        plane.covered(Rect::new(0, 0, 5, 1)).unwrap();
        for (x, r) in [10, 60, 33, 40, 52].into_iter().enumerate() {
            assert_eq!(plane.pixel(x, 0), Some([r, 0, 0]));
        }
        let bytes = screen.rgba().to_vec();
        chrome.rasterize(&list, &commands, &mut screen).unwrap();
        assert_eq!(screen.rgba(), bytes);
        list.blits.drain(..5);
        chrome.rasterize(&list, &commands, &mut screen).unwrap();
        assert_eq!(
            screen.layer().covered(pair),
            Err(Coverage::Uncovered { x: 0, y: 0 })
        );
        assert_eq!(screen.layer().pixel(1, 0), Some([60, 0, 0]));
        assert!(screen.rgba()[8..].iter().all(|&b| b == 0));
    }

    #[test]
    fn a_bad_final_draw_discards_the_prior_plane_and_the_current_prefix() {
        let mut chrome = chrome();
        chrome.panel = None;
        let commands = CommandTiles(BTreeMap::new());
        let mut list = DrawList::default();
        list.blits.push(put(Art::Font(1), 5));
        let mut screen = Surface::default();
        for bad in [
            put(Art::Panel, 0),
            put(Art::Font(4), 0),
            put(Art::Command(Pattern::decode(7)), 0),
            put(Art::Damage((5, false, false)), 0),
            put(
                Art::Window {
                    line: 0,
                    pattern: 10,
                },
                0,
            ),
            Blit {
                src: Rect::new(1, 0, 1, 1),
                ..put(Art::Font(1), 0)
            },
        ] {
            chrome.rasterize(&list, &commands, &mut screen).unwrap();
            screen.layer().covered(Rect::new(5, 0, 1, 1)).unwrap();
            list.blits.push(bad);
            assert_eq!(chrome.rasterize(&list, &commands, &mut screen), Err(bad));
            assert!(screen.rgba().iter().all(|&b| b == 0));
            list.blits.pop();
        }
    }
}
