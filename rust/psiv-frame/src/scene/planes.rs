//! Ordered scene pictures, panel backups, reusable plane composition and the
//! dialogue flash clock. Reads never advance a clock or publish staged changes.
//!
//! `LoadSceneAsset` of a picture's cells stages it once the `LoadArt` its
//! cells index has run; `DmaPlanes` shows what is staged; a plane redraw
//! (`InitVramAndCram`, `ReloadMapChunks`: `RefreshPlaneFG`/`BG`) clears it.

mod art;
mod compose;

pub use art::{IndexedSheet, PlaneResidency, SceneArt, SceneArtSource};
pub use compose::{
    OPENING_BACKGROUND_PATH, OPENING_BAND_HEIGHT, OPENING_DEFAULT_SCREEN_Y, OpeningPlane,
    PlaneStatus, ScenePanels, ScenePictureLayer, parse_hex, stage_colour,
};

use psiv_core::{PresentationOp, SceneOp};

/// Staged and visible picture, keyed by the ROM address of its cells.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct PicturePlane {
    staged: Option<u32>,
    visible: Option<u32>,
}

/// What one scene op did to the picture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PictureChange {
    /// The op does not touch plane A's picture.
    None,
    /// `LoadSceneAsset` of a decoded picture's cells: staged for the next DMA.
    Staged(u32),
    /// A decoded picture's cells were loaded before the art they index.
    ArtMissing { source: u32, art: u32, tile: u16 },
    /// `DmaPlanes`: plane A shows the staged picture, if any.
    Dma,
    /// The planes were redrawn: nothing is staged or shown.
    Cleared,
}

impl PicturePlane {
    pub fn visible(&self) -> Option<u32> {
        self.visible
    }

    pub fn staged(&self) -> Option<u32> {
        self.staged
    }

    /// Applies `op`. `picture_art` names the `LoadArt` (source, tile) a
    /// decoded picture's cells need, `None` for an asset that is not a
    /// picture; `art_loaded` says whether the scene ran that `LoadArt`.
    pub fn consume(
        &mut self,
        op: &SceneOp,
        picture_art: impl Fn(u32) -> Option<(u32, u16)>,
        art_loaded: impl Fn(u32, u16) -> bool,
    ) -> PictureChange {
        match op {
            SceneOp::Presentation(PresentationOp::LoadSceneAsset {
                source_rom_addr, ..
            }) => match picture_art(*source_rom_addr) {
                Some((art, tile)) if art_loaded(art, tile) => {
                    self.staged = Some(*source_rom_addr);
                    PictureChange::Staged(*source_rom_addr)
                }
                Some((art, tile)) => PictureChange::ArtMissing {
                    source: *source_rom_addr,
                    art,
                    tile,
                },
                None => PictureChange::None,
            },
            SceneOp::Presentation(PresentationOp::ClearPlanes) => {
                self.staged = None;
                PictureChange::None
            }
            SceneOp::DmaPlanes => {
                self.visible = self.staged;
                PictureChange::Dma
            }
            SceneOp::InitVramAndCram | SceneOp::Presentation(PresentationOp::ReloadMapChunks) => {
                self.clear();
                PictureChange::Cleared
            }
            _ => PictureChange::None,
        }
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    pub(crate) fn replace_visible(&mut self, visible: Option<u32>) -> bool {
        let changed = self.visible != visible;
        if changed {
            self.staged = visible;
            self.visible = visible;
        }
        changed
    }
}

/// Retail panel backup stack and its DMA-visible snapshot.
#[derive(Debug, Default)]
pub struct PanelStack {
    staged: Vec<u16>,
    visible: Vec<u16>,
}

impl PanelStack {
    /// Panels to draw in order, as of the most recent plane transfer.
    pub fn visible(&self) -> &[u16] {
        &self.visible
    }

    /// Panels currently staged for the next plane transfer.
    pub fn staged(&self) -> &[u16] {
        &self.staged
    }

    pub fn push(&mut self, id: u16) {
        self.staged.push(id);
    }

    /// ClearPlanes changes only the buffer. A teardown clears both copies.
    pub fn stage_clear(&mut self) {
        self.staged.clear();
    }

    /// `Panel_Destroy` ($06B168) takes no operand and restores the last backup.
    /// `None` is an allocator underflow, not an art-ID mismatch.
    pub fn pop(&mut self) -> Option<u16> {
        self.staged.pop()
    }

    pub fn dma(&mut self) {
        self.visible.clone_from(&self.staged);
    }

    pub fn clear(&mut self) {
        self.staged.clear();
        self.visible.clear();
    }

    pub(crate) fn replace_visible(&mut self, visible: &[u16]) -> bool {
        let changed = self.visible.as_slice() != visible;
        if changed {
            self.staged.clear();
            self.staged.extend_from_slice(visible);
            self.visible.clear();
            self.visible.extend_from_slice(visible);
        }
        changed
    }
}

/// Duration of the client's dialogue flash overlay. Its tint and the
/// accessibility setting remain with the client.
#[derive(Default)]
pub struct RedFlash {
    remaining: u8,
}

impl RedFlash {
    pub fn active(&self) -> bool {
        self.remaining != 0
    }

    pub fn extend(&mut self, frames: u8) {
        self.remaining = self.remaining.max(frames);
    }

    /// A redraw is due on every active tick, including the one that
    /// removes the last visible frame.
    pub fn tick(&mut self) -> bool {
        let active = self.active();
        self.remaining = self.remaining.saturating_sub(1);
        active
    }

    pub fn clear(&mut self) {
        self.remaining = 0;
    }
}
