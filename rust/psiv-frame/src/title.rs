//! Front door, from the logo fade through the save and Sound Test menus.
//! The runtime owns the clock and the input (`session/title.rs`). The
//! placements and settled art hold follow the tape 25 layout in
//! `docs/scenes/TITLE_BOOT.md`. A draw never advances either clock.

mod menu;
use std::collections::BTreeMap;

use psiv_data::{DialogueSet, PackOverlay, PressStartCycle, SoundTestFile, TitlePaletteCycle};
use psiv_runtime::{TitlePhase, TitleView, TitleWindow};

use self::menu::MenuArt;
use crate::software::ArtError;
use crate::surface::{Sheet, Surface};
use crate::{Frame, Rect, WIDTH};

/// The decoded title mappings have settled this far into the reveal.
const TITLE_ART_APPEAR_TICKS: u32 = 248;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Page {
    Sega,
    Transfer,
    Settled,
    Prompt,
    Background,
    SoundTest,
}

/// Only these values can change the pixels of the transparent plane.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TitlePicture {
    page: Page,
    replay: Option<u32>,
    prompt: Option<usize>,
    window: TitleWindow,
    cursor: usize,
}

/// Keep the solid backdrop separate so the client can also fill the margins
/// on a wide viewport. Both ramps are the shipped presentation, including
/// the blue overshoot during the logo fade.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TitleSample {
    pub picture: TitlePicture,
    fade_tick: u32,
}

impl TitleSample {
    #[must_use]
    pub fn blue(self) -> f32 {
        let n = self.fade_tick;
        if n <= 50 {
            0.545 + 0.13 * n as f32 / 50.0
        } else {
            0.675 * (75 - n) as f32 / 25.0
        }
    }

    #[must_use]
    pub fn opacity(self) -> f32 {
        self.fade_tick as f32 / 75.0
    }

    /// Solid backdrop RGB matching the Sega logo blue overshoot ramp (or pure
    /// black once settled), shared by the 320×224 title surface and wide
    /// viewport margins.
    #[must_use]
    pub fn backdrop_rgb(self) -> [u8; 3] {
        [0, 0, (self.blue() * 255.0).round() as u8]
    }

    /// Paints the full opaque 320×224 title frame (foreground blended over the
    /// solid blue backdrop with exact [`Self::frame`] rounding) into `out`.
    pub fn paint_surface(self, plane: &Surface, out: &mut Surface) {
        let blue = self.blue() * 255.0;
        let opacity = self.opacity();
        for (dst, &rgba) in out
            .pixels_mut()
            .iter_mut()
            .zip(plane.rgba().as_chunks::<4>().0)
        {
            let [r, g, b] = blend_title_pixel(rgba, blue, opacity);
            *dst = [r, g, b, 255];
        }
    }

    /// The full retail surface, including the solid backdrop. The software
    /// output rounds to RGB24 once per pixel. The client's viewport may
    /// dither intermediate fade levels.
    #[must_use]
    pub(crate) fn frame(self, plane: &Surface) -> Frame {
        let blue = self.blue() * 255.0;
        let opacity = self.opacity();
        let mut frame = Frame::new();
        for (i, &rgba) in plane.rgba().as_chunks::<4>().0.iter().enumerate() {
            frame.put(
                (i % WIDTH) as i32,
                (i / WIDTH) as i32,
                blend_title_pixel(rgba, blue, opacity),
            );
        }
        frame
    }
}

#[inline]
fn blend_title_pixel([r, g, b, a]: [u8; 4], blue: f32, opacity: f32) -> [u8; 3] {
    let alpha = opacity * f32::from(a) / 255.0;
    let scale = |c: u8| (f32::from(c) * alpha).round() as u8;
    let b = f32::from(b) * alpha + blue * (1.0 - alpha);
    [scale(r), scale(g), b.round() as u8]
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Picture {
    base: Sheet,
    replay: BTreeMap<u32, Sheet>,
    cell: (i32, i32),
}

impl Picture {
    fn draw(&self, plane: &mut Surface, frame: Option<u32>) -> Result<(), ArtError> {
        // A sparse replacement pack can omit an image for a sample. Hold
        // the most recent image the original per-frame updates would have
        // installed, including on the first draw after a skipped interval.
        let image = frame
            .and_then(|n| self.replay.range(..=n).next_back())
            .map_or(&self.base, |(_, sheet)| sheet);
        blit(plane, image, image.bounds(), self.cell)
    }
}

fn blit(plane: &mut Surface, image: &Sheet, src: Rect, cell: (i32, i32)) -> Result<(), ArtError> {
    let dest = Rect::new(cell.0 * 8, cell.1 * 8, src.width, src.height);
    plane
        .blit(image, src, dest)
        .ok_or_else(|| ArtError(format!("title art cannot draw {src} at {dest}")))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TitleArt {
    background: Picture,
    transfer: Picture,
    sega: Picture,
    logo: Picture,
    subtitle: Picture,
    copyright: Picture,
    prompt: Sheet,
    press_start: PressStartCycle,
    replay_frames: Vec<u32>,
    menu: MenuArt,
}

fn present(pack: &PackOverlay, path: &str) -> Result<bool, ArtError> {
    let source = pack
        .resolve_asset(path)
        .ok_or_else(|| ArtError(format!("unresolved title asset {path}")))?;
    source
        .try_exists()
        .map_err(|e| ArtError(format!("cannot inspect {path}: {e}")))
}

impl TitleArt {
    /// The original pack uses palette-indexed PNGs throughout.
    ///
    /// # Errors
    /// A required image is missing or a mounted image cannot be decoded.
    pub fn indexed(
        pack: &PackOverlay,
        set: &DialogueSet,
        cycle: &TitlePaletteCycle,
        sound_test: Option<&SoundTestFile>,
    ) -> Result<Self, ArtError> {
        Self::load(pack, set, cycle, sound_test, |path| {
            Sheet::read_indexed(pack, path)
        })
    }

    /// The client supplies its decoder for modded image formats. Load only
    /// the replay images the manifest and mounted files agree on.
    ///
    /// # Errors
    /// An image is absent, malformed or lacks the required window tiles.
    pub fn load(
        pack: &PackOverlay,
        set: &DialogueSet,
        cycle: &TitlePaletteCycle,
        sound_test: Option<&SoundTestFile>,
        mut decode: impl FnMut(&str) -> Result<Sheet, ArtError>,
    ) -> Result<Self, ArtError> {
        let mut picture = |file: &str, cell| -> Result<Picture, ArtError> {
            let base = decode(&format!("title/{file}"))?;
            let mut replay = BTreeMap::new();
            for frame in &cycle.replay_frames {
                let path = format!("title/replay/frame_{frame}/{file}");
                if present(pack, &path)? {
                    replay.insert(*frame, decode(&path)?);
                }
            }
            Ok(Picture { base, replay, cell })
        };
        let background = picture("background.png", (0, 0))?;
        let transfer = picture("titlebarbgtoppart.png", (6, 0))?;
        let sega = picture("sega_logo.png", (12, 11))?;
        let logo = picture("title_logo.png", (11, 3))?;
        let subtitle = picture("subtitle.png", (5, 17))?;
        let copyright = picture("copyright.png", (12, 25))?;
        // The cycling palette always starts from the original prompt, not
        // the sampled title frames. The loader requires a nonempty cycle.
        if cycle.press_start.index(0).is_none() {
            return Err(ArtError("title prompt has no palette cycle".into()));
        }
        let prompt = decode("title/press_start.png")?;
        let menu = MenuArt::new(
            set,
            &decode(&set.window.png)?,
            decode("dialogue/menu_font.png")?,
            sound_test,
        )?;
        Ok(Self {
            background,
            transfer,
            sega,
            logo,
            subtitle,
            copyright,
            prompt,
            press_start: cycle.press_start.clone(),
            replay_frames: cycle.replay_frames.clone(),
            menu,
        })
    }

    #[must_use]
    pub fn sample(&self, view: &TitleView) -> TitleSample {
        let page = match view.phase {
            TitlePhase::Sega => Page::Sega,
            TitlePhase::Reveal if view.ticks < TITLE_ART_APPEAR_TICKS => Page::Transfer,
            TitlePhase::Reveal => Page::Settled,
            TitlePhase::PressStart => Page::Prompt,
            TitlePhase::SoundTest => Page::SoundTest,
            TitlePhase::Menu
            | TitlePhase::Slots
            | TitlePhase::EraseSlots
            | TitlePhase::EraseConfirm => Page::Background,
        };
        let replay = self
            .replay_frames
            .iter()
            .copied()
            .take_while(|frame| *frame <= view.elapsed)
            .last();
        let prompt = if page == Page::Prompt {
            self.press_start.index(view.elapsed)
        } else {
            None
        };
        let picture = TitlePicture {
            page,
            replay,
            prompt,
            window: view.window,
            cursor: view.cursor,
        };
        TitleSample {
            picture,
            fade_tick: if page == Page::Sega {
                view.ticks.min(75)
            } else {
                75
            },
        }
    }

    /// Paint only the foreground. The same plane can be presented at
    /// several successive intensities without reloading or re-uploading it.
    ///
    /// # Errors
    /// An image cannot supply a required source rectangle or the selected
    /// Sound Test track is missing.
    pub fn draw(&self, picture: TitlePicture) -> Result<Surface, ArtError> {
        let mut plane = Surface::default();
        let frame = picture.replay;
        match picture.page {
            Page::Sega => self.sega.draw(&mut plane, frame)?,
            Page::Transfer => self.transfer.draw(&mut plane, frame)?,
            Page::Settled | Page::Prompt | Page::Background => {
                self.background.draw(&mut plane, frame)?
            }
            Page::SoundTest => {}
        }
        if matches!(picture.page, Page::Settled | Page::Prompt) {
            self.logo.draw(&mut plane, frame)?;
            self.subtitle.draw(&mut plane, frame)?;
        }
        if let Some(index) = picture.prompt {
            let &word = self
                .press_start
                .cram_words
                .get(index)
                .ok_or_else(|| ArtError("title prompt palette index out of bounds".into()))?;
            let mut prompt = self.prompt.clone();
            recolor_press_start_rgba(self.prompt.rgba(), prompt.rgba_mut(), title_cram_rgb(word));
            blit(&mut plane, &prompt, prompt.bounds(), (11, 22))?;
            self.copyright.draw(&mut plane, frame)?;
        }
        self.menu.draw(&mut plane, picture.window, picture.cursor)?;
        Ok(plane)
    }
}

// The prompt uses the original client’s full-range channel expansion.
// The other sheets keep their baked palette.
/// Replaces nontransparent `BASE_PROMPT` (`(238, 238, 65)`) pixels from `base` into
/// `out` with `rgb`, leaving every other pixel and alpha channel untouched.
fn recolor_press_start_rgba(base: &[u8], out: &mut [u8], rgb: [u8; 3]) {
    const BASE_PROMPT: [u8; 3] = [238, 238, 65];
    out.copy_from_slice(base);
    let (pixels, _) = out.as_chunks_mut::<4>();
    for pixel in pixels {
        if pixel[3] != 0 && [pixel[0], pixel[1], pixel[2]] == BASE_PROMPT {
            pixel[0] = rgb[0];
            pixel[1] = rgb[1];
            pixel[2] = rgb[2];
        }
    }
}

fn title_cram_rgb(word: u16) -> [u8; 3] {
    [
        expand_channel((word >> 1) & 7),
        expand_channel((word >> 5) & 7),
        expand_channel((word >> 9) & 7),
    ]
}

fn expand_channel(level: u16) -> u8 {
    ((level << 5) | (level << 2) | (level >> 1)) as u8
}

#[cfg(test)]
mod tests;
