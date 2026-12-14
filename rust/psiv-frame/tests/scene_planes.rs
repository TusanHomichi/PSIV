//! Synthetic and sandbox tests for scene panel, plane-A picture and opening
//! background composition, lazy on-demand loading and bounded residency in
//! `psiv-frame`.

#[path = "support/png.rs"]
mod png_support;

use std::collections::BTreeMap;
use std::fs;

use psiv_core::{PresentationOp, SceneOp};
use psiv_data::PackOverlay;
use psiv_data::color::{IndexLayout, cram_rgb};
use psiv_data::panel_manifest::{PanelManifest, PanelRecord, ScenePictureRecord};
use psiv_frame::palette::{CramState, IndexedPixels};
use psiv_frame::scene::planes::{
    IndexedSheet, OPENING_BACKGROUND_PATH, OPENING_BAND_HEIGHT, OPENING_DEFAULT_SCREEN_Y,
    OpeningPlane, PictureChange, PlaneResidency, PlaneStatus, SceneArt, SceneArtSource,
    ScenePanels, ScenePictureLayer, stage_colour,
};
use psiv_frame::software::ArtError;
use psiv_frame::surface::{Sheet, Surface};
use psiv_frame::{Coverage, HEIGHT, Rect, WIDTH};
use psiv_pack::png;

fn pixel(surface: &Surface, x: usize, y: usize) -> [u8; 4] {
    surface.rgba().as_chunks::<4>().0[y * WIDTH + x]
}

fn live_cram(words: [u16; 64], revision: u64) -> CramState {
    let mut cram = CramState::default();
    cram.update(true, &words, revision);
    cram
}

/// Builds an 8-bit indexed PNG with explicit per-entry `tRNS` alpha bytes
/// (including partial alpha values 1..=254) using the shared test encoder.
fn indexed_png_with_alpha(
    width: u32,
    height: u32,
    pixels: &[u8],
    palette: &[[u8; 3]],
    trns: &[u8],
) -> Vec<u8> {
    png_support::RawPng {
        width,
        height,
        depth: 8,
        colour: 3,
        plte: Some(palette.as_flattened()),
        trns: (!trns.is_empty()).then_some(trns),
        pixels,
    }
    .encode()
}

/// Builds an 8-bit RGBA PNG using the shared test encoder.
fn rgba_png(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    png_support::RawPng {
        width,
        height,
        depth: 8,
        colour: 6,
        plte: None,
        trns: None,
        pixels: rgba,
    }
    .encode()
}

/// In-memory [`SceneArtSource`] that counts every load call per path and
/// optionally returns `Ok(None)` for missing paths (modelling an interactive
/// client that logs missing assets once and continues).
#[derive(Default)]
struct MemoryArt {
    files: BTreeMap<String, Vec<u8>>,
    loads: BTreeMap<String, usize>,
    strict_missing: bool,
}

impl MemoryArt {
    fn insert(&mut self, path: impl Into<String>, bytes: Vec<u8>) {
        self.files.insert(path.into(), bytes);
    }

    fn loads(&self, path: &str) -> usize {
        self.loads.get(path).copied().unwrap_or(0)
    }

    fn total_loads(&self) -> usize {
        self.loads.values().sum()
    }
}

impl SceneArtSource for MemoryArt {
    fn load_scene_art(
        &mut self,
        path: &str,
        layout: IndexLayout,
        prefer_live: bool,
    ) -> Result<Option<SceneArt>, ArtError> {
        *self.loads.entry(path.to_owned()).or_default() += 1;
        let Some(bytes) = self.files.get(path) else {
            return if self.strict_missing {
                Err(ArtError(format!("{path}: missing")))
            } else {
                Ok(None)
            };
        };
        SceneArt::decode_png(bytes, layout, prefer_live).map(Some)
    }
}

/// Wraps a real [`PackOverlay`] on disk to count every file read/decode call.
struct CountingPack<'a> {
    pack: &'a PackOverlay,
    loads: BTreeMap<String, usize>,
    missing_as_none: bool,
}

impl<'a> CountingPack<'a> {
    fn new(pack: &'a PackOverlay) -> Self {
        Self {
            pack,
            loads: BTreeMap::new(),
            missing_as_none: false,
        }
    }

    fn loads(&self, path: &str) -> usize {
        self.loads.get(path).copied().unwrap_or(0)
    }

    fn total_loads(&self) -> usize {
        self.loads.values().sum()
    }
}

impl SceneArtSource for CountingPack<'_> {
    fn load_scene_art(
        &mut self,
        path: &str,
        layout: IndexLayout,
        prefer_live: bool,
    ) -> Result<Option<SceneArt>, ArtError> {
        *self.loads.entry(path.to_owned()).or_default() += 1;
        if self.missing_as_none && !self.pack.is_file(path) {
            return Ok(None);
        }
        SceneArt::read_pack(self.pack, path, layout, prefer_live).map(Some)
    }
}

#[path = "scene_planes/composition.rs"]
mod composition;
#[path = "scene_planes/lifecycle.rs"]
mod lifecycle;
