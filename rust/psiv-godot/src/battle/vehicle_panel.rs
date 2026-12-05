//! The mounted machine's panel and the HP readout over it.
//!
//! With `Vehicle_Index` set, `loc_740E` (`ps4.asm:11017`) draws the
//! machine's own panel where the party bodies and status strip go on foot:
//! 40 cells by 13 of its pack art (`battle/art/command_ui.json`'s
//! `vehicle_panels`, [`psiv_data::VehiclePanelArt`]) from plane row 15,
//! column 0 (`$FFFF8780`), every word in CRAM line 3 with the priority bit,
//! so it covers the sprites and index 0 shows the background. There is no
//! body sprite for the machine. `Battle_DrawCommandIcons` branches to
//! `Battle_DrawVehicleCommandIcons` (`ps4.asm:11058`, `11160`), which writes
//! `SP:` and the machine's HP over the panel at `$FFFF898C`, row 19 column 6
//! ([`readout`]).

use godot::classes::{Image, ImageTexture, image::Format};
use godot::prelude::*;

use psiv_data::VehiclePanelArt;
use psiv_data::color::cram_rgb;

use super::chrome::{BattleChrome, Quad};
use super::layout::tile_dest;
use super::ui::BATTLE_CELL_PIXELS;

/// `lea ($FFFF8780).w, a1`: plane row 15, column 0.
pub(super) const PANEL_ROW: i32 = 15;
/// `moveq #$28, d1` by `moveq #$D, d2`.
pub(super) const PANEL_COLUMNS: usize = 40;
pub(super) const PANEL_ROWS: usize = 13;
/// `lea ($FFFF898C).w, a1`: row 19, column 6.
pub(super) const READOUT_ROW: i32 = 19;
pub(super) const READOUT_COLUMN: i32 = 6;
/// `$E7D2`, `$E7CF`, `$E7F3`: `S`, `P` and the colon, menu-font words.
pub(super) const READOUT_LABEL: [u16; 3] = [0x7D2, 0x7CF, 0x7F3];
/// `loc_27DC62`'s blank, `move.w #$E680, d2`: the window's empty tile.
pub(super) const READOUT_BLANK: u16 = 0x680;
/// `addi.w #$7E3, d0`: a digit `n` is pattern `$7E4 + n`, the battle number
/// run of the menu font.
const DIGIT_BASE: u8 = 0xE3;

const TILE_MASK: u16 = 0x07FF;
const FLIP_H: u16 = 0x0800;
const FLIP_V: u16 = 0x1000;

/// One cell of the readout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ReadoutWord {
    /// A menu-font pattern ([`BattleChrome::font_word_on`]).
    Font(u16),
    /// A window-art pattern ([`BattleChrome::window_word_on`]).
    Window(u16),
}

/// The six cells `loc_75BC` writes from column 6, in line 3: the label, then
/// `loc_27DC62`'s three places of `hp`. The hundreds place is blank at 99 or
/// less and the tens at 9 or less; the hundreds count is a byte add on
/// `$E3`, so a thousand or more draws past the digits as retail does.
pub(super) fn readout(hp: u16) -> [ReadoutWord; 6] {
    let digit = |count: u16| {
        // Truncating then wrapping is the cartridge's `addq.b` loop.
        let count = (count & 0xFF) as u8;
        ReadoutWord::Font(0x700 | u16::from(DIGIT_BASE.wrapping_add(count).wrapping_add(1)))
    };
    let blank = ReadoutWord::Window(READOUT_BLANK);
    let [h, p, colon] = READOUT_LABEL.map(ReadoutWord::Font);
    [
        h,
        p,
        colon,
        if hp > 99 { digit(hp / 100) } else { blank },
        if hp > 9 { digit(hp % 100 / 10) } else { blank },
        digit(hp % 10),
    ]
}

/// Draws the [`readout`] with `chrome`, the vehicle's mounted chrome, whose
/// line 3 is the machine's.
pub(super) fn draw_readout(chrome: &BattleChrome, hp: u16, quads: &mut Vec<Quad>) {
    for (column, word) in (READOUT_COLUMN..).zip(readout(hp)) {
        let dest = tile_dest(column, READOUT_ROW);
        quads.extend(match word {
            ReadoutWord::Font(pattern) => chrome.font_word_on(3, pattern, dest),
            ReadoutWord::Window(pattern) => chrome.window_word_on(3, pattern, dest),
        });
    }
}

/// The panel's pixels, `PANEL_COLUMNS * 8` wide by `PANEL_ROWS * 8` high, as
/// RGBA: each word's tile from the vehicle's art with the word's flips, in
/// `line_3` (indices 1-15). Index 0 is transparent. `None` when a word names
/// a tile the art lacks, or the map is not 40 by 13; `psiv-data` refuses
/// such a pack, and checks every word is line 3.
pub(super) fn pixels(art: &VehiclePanelArt, line_3: &[u16; 15]) -> Option<Vec<u8>> {
    let width = PANEL_COLUMNS * 8;
    if art.tilemap.len() != PANEL_ROWS || art.tilemap.iter().any(|row| row.len() != PANEL_COLUMNS) {
        return None;
    }
    let mut bytes = vec![0; width * PANEL_ROWS * 8 * 4];
    for (row, words) in art.tilemap.iter().enumerate() {
        for (column, &word) in words.iter().enumerate() {
            let tile = art.tile(word & TILE_MASK)?;
            let (flip_h, flip_v) = (word & FLIP_H != 0, word & FLIP_V != 0);
            for y in 0..8 {
                let source = tile[if flip_v { 7 - y } else { y }];
                for x in 0..8 {
                    let index = usize::from(source[if flip_h { 7 - x } else { x }]);
                    if index == 0 {
                        continue;
                    }
                    let [r, g, b] = cram_rgb(line_3[index - 1]);
                    let at = ((row * 8 + y) * width + column * 8 + x) * 4;
                    bytes[at..at + 4].copy_from_slice(&[r, g, b, 255]);
                }
            }
        }
    }
    Some(bytes)
}

/// One machine's panel, drawn whole.
pub(super) struct VehiclePanel {
    texture: Gd<ImageTexture>,
}

impl VehiclePanel {
    /// The panel of `art` in the vehicle's `line_3`.
    pub(super) fn build(art: &VehiclePanelArt, line_3: &[u16; 15]) -> Option<VehiclePanel> {
        let bytes = pixels(art, line_3)?;
        let image = Image::create_from_data(
            (PANEL_COLUMNS * 8) as i32,
            (PANEL_ROWS * 8) as i32,
            false,
            Format::RGBA8,
            &PackedByteArray::from(bytes),
        )?;
        Some(VehiclePanel {
            texture: ImageTexture::create_from_image(&image)?,
        })
    }

    /// The panel's quad at plane row 15, column 0.
    pub(super) fn quad(&self) -> Quad {
        let size = Vector2::new((PANEL_COLUMNS * 8) as f32, (PANEL_ROWS * 8) as f32);
        Quad {
            texture: self.texture.clone(),
            dest: Rect2::new(
                Vector2::new(0.0, (PANEL_ROW * BATTLE_CELL_PIXELS) as f32),
                size,
            ),
            src: Rect2::new(Vector2::ZERO, size),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use psiv_data::CommandUiTile;

    /// Two tiles: `$19F` all index 0, `$1A0` index 1 in its top-left pixel
    /// and index 2 in its bottom-right.
    fn panel() -> VehiclePanelArt {
        let mut corner = vec!["00000000".to_string(); 8];
        corner[0] = "10000000".into();
        corner[7] = "00000002".into();
        VehiclePanelArt {
            vehicle_index: 1,
            tiles: vec![
                CommandUiTile {
                    vram_tile: 0x19F,
                    rows: vec!["00000000".into(); 8],
                },
                CommandUiTile {
                    vram_tile: 0x1A0,
                    rows: corner,
                },
            ],
            tilemap: vec![vec![0xE19F; PANEL_COLUMNS]; PANEL_ROWS],
        }
    }

    fn pixel(bytes: &[u8], x: usize, y: usize) -> [u8; 4] {
        let at = (y * PANEL_COLUMNS * 8 + x) * 4;
        bytes[at..at + 4].try_into().unwrap()
    }

    /// Each word draws its tile at its own cell with its own flips, in line
    /// 3; index 0 is left clear for the background.
    #[test]
    fn the_panel_draws_each_word_s_tile_with_its_flips_in_line_3() {
        let mut art = panel();
        art.tilemap[0][1] = 0xE1A0;
        art.tilemap[2][3] = 0xE1A0 | FLIP_H;
        art.tilemap[12][39] = 0xE1A0 | FLIP_H | FLIP_V;
        let mut line_3 = [0; 15];
        line_3[0] = 0x000E;
        line_3[1] = 0x0E00;
        let bytes = pixels(&art, &line_3).unwrap();
        assert_eq!(bytes.len(), 320 * 104 * 4);
        let red = [cram_rgb(0x000E)[0], 0, 0, 255];
        let blue = [0, 0, cram_rgb(0x0E00)[2], 255];
        assert_eq!(pixel(&bytes, 8, 0), red, "row 0, column 1");
        assert_eq!(pixel(&bytes, 15, 7), blue);
        assert_eq!(pixel(&bytes, 3 * 8 + 7, 2 * 8), red, "mirrored");
        assert_eq!(pixel(&bytes, 3 * 8, 2 * 8 + 7), blue);
        assert_eq!(pixel(&bytes, 319, 103), red, "both flips");
        assert_eq!(pixel(&bytes, 312, 96), blue);
        assert_eq!(pixel(&bytes, 0, 0), [0; 4], "index 0 is clear");
        assert_eq!(pixel(&bytes, 9, 0), [0; 4]);
    }

    #[test]
    fn a_word_past_the_art_or_a_map_of_another_shape_draws_nothing() {
        let mut art = panel();
        art.tilemap[5][5] = 0xE1A1;
        assert!(pixels(&art, &[0; 15]).is_none());
        let mut art = panel();
        art.tilemap.pop();
        assert!(pixels(&art, &[0; 15]).is_none());
    }

    /// `loc_75BC` and `loc_27DC62`: `SP:` then three places from `$7E4`,
    /// the hundreds blank at 99 or less, the tens at 9 or less, the ones
    /// always drawn. Negative: the on-foot strip's right-aligned number
    /// leaves the blanks undrawn rather than writing `$E680`.
    #[test]
    fn the_readout_is_sp_colon_and_three_places_with_window_blanks() {
        use ReadoutWord::{Font, Window};
        let label = [Font(0x7D2), Font(0x7CF), Font(0x7F3)];
        let places = |hp| readout(hp)[3..].to_vec();
        assert_eq!(readout(960)[..3], label);
        assert_eq!(places(960), [Font(0x7ED), Font(0x7EA), Font(0x7E4)]);
        assert_eq!(places(105), [Font(0x7E5), Font(0x7E4), Font(0x7E9)]);
        assert_eq!(places(100), [Font(0x7E5), Font(0x7E4), Font(0x7E4)]);
        assert_eq!(places(99), [Window(0x680), Font(0x7ED), Font(0x7ED)]);
        assert_eq!(places(10), [Window(0x680), Font(0x7E5), Font(0x7E4)]);
        assert_eq!(places(9), [Window(0x680), Window(0x680), Font(0x7ED)]);
        assert_eq!(places(0), [Window(0x680), Window(0x680), Font(0x7E4)]);
        assert_eq!(
            places(1200)[0],
            Font(0x7F0),
            "twelve hundreds count past the digits"
        );
    }
}
