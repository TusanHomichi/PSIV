//! Window placement from the title layout, including the three Sound
//! Test boxes (Title_SoundTestLoop, ps4.asm:88525–88645).
use std::collections::BTreeMap;

use super::{ArtError, DialogueSet, Rect, Sheet, SoundTestFile, Surface, TitleWindow, blit};
use crate::menu_font::{CELL, retail_glyphs};
use crate::window::{nine_slice, sheet_atlas};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct MenuArt {
    tiles: Sheet,
    roles: [Rect; 9],
    font: Sheet,
    selected: Sheet,
    glyphs: BTreeMap<char, (i32, i32)>,
    tracks: BTreeMap<usize, [String; 3]>,
}

impl MenuArt {
    pub(super) fn new(
        set: &DialogueSet,
        strip: &Sheet,
        font: Sheet,
        sound_test: Option<&SoundTestFile>,
    ) -> Result<Self, ArtError> {
        let (tiles, roles) = sheet_atlas(strip, set)
            .ok_or_else(|| ArtError("title window tiles are incomplete".into()))?;
        // The shipped client tints the cursor row's blue channel at 35%.
        let mut selected = font.clone();
        for pixel in selected.rgba_mut().as_chunks_mut::<4>().0 {
            pixel[2] = ((u16::from(pixel[2]) * 35 + 50) / 100) as u8;
        }
        let tracks = sound_test
            .into_iter()
            .flat_map(|file| &file.tracks)
            .map(|track| {
                (
                    track.index,
                    [
                        format!("< {:02} >", track.index + 1),
                        track.title.clone(),
                        track.composer.clone(),
                    ],
                )
            })
            .collect();
        Ok(Self {
            tiles,
            roles,
            font,
            selected,
            glyphs: retail_glyphs(),
            tracks,
        })
    }

    pub(super) fn draw(
        &self,
        plane: &mut Surface,
        window: TitleWindow,
        cursor: usize,
    ) -> Result<(), ArtError> {
        let boxes: &[(i32, i32, i32, i32)] = match window {
            TitleWindow::None => return Ok(()),
            TitleWindow::NoSave => &[(13, 12, 14, 3)],
            TitleWindow::SaveOptions | TitleWindow::Slots => &[(13, 10, 14, 7)],
            TitleWindow::EraseConfirm => &[(11, 10, 18, 6)],
            TitleWindow::SoundTest => &[(9, 2, 22, 4), (3, 18, 34, 4), (1, 9, 38, 6)],
        };
        for &(x, y, w, h) in boxes {
            for (role, col, row) in nine_slice(w, h) {
                blit(
                    plane,
                    &self.tiles,
                    self.roles[role as usize],
                    (x + col, y + row),
                )?;
            }
        }
        let mut text = |line: &str, x: i32, y: i32, row: Option<usize>| {
            let font = if row == Some(cursor) {
                &self.selected
            } else {
                &self.font
            };
            // Spaces and unsupported glyphs leave the window interior intact.
            for (column, ch) in line.chars().enumerate() {
                if let Some(&(sx, sy)) = self.glyphs.get(&ch) {
                    blit(
                        plane,
                        font,
                        Rect::new(sx, sy, CELL, CELL),
                        (x + column as i32, y),
                    )?;
                }
            }
            Ok::<_, ArtError>(())
        };
        match window {
            TitleWindow::None => {}
            TitleWindow::NoSave => text("START", 16, 13, Some(0))?,
            TitleWindow::SaveOptions => {
                text("CONTINUE", 16, 11, Some(0))?;
                text("START", 16, 13, Some(1))?;
                text("ERASE DATA", 16, 15, Some(2))?;
            }
            TitleWindow::Slots => {
                for slot in 0..3 {
                    text(
                        &format!("SLOT {}", slot + 1),
                        16,
                        11 + slot as i32 * 2,
                        Some(slot),
                    )?;
                }
            }
            TitleWindow::EraseConfirm => {
                text("ARE YOU SURE?", 13, 12, Some(0))?;
                text("YES", 17, 14, Some(0))?;
                text("NO", 23, 14, Some(1))?;
            }
            TitleWindow::SoundTest => {
                text("PRESS START TO EXIT", 10, 3, None)?;
                text("A:PLAY   B:STOP   C:FADE", 8, 19, None)?;
                let [number, name, composer] = self
                    .tracks
                    .get(&cursor)
                    .ok_or_else(|| ArtError(format!("missing Sound Test track {cursor}")))?;
                text(number, 2, 10, None)?;
                text(name, 4, 11, None)?;
                text(composer, 27, 13, None)?;
            }
        }
        Ok(())
    }
}
