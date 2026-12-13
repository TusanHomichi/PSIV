//! Source rectangles for indexed cartridge art and decoded RGBA replacements.
//! Both use the same layout, atlas cuts, local offsets and drawing order.

use super::{Art, Blit, CHOICE_CURSOR_PATTERN, DialogueLayout, MENU_FONT_PNG};
use crate::Rect;
use crate::software::ArtError;
use crate::surface::{Sheet, Surface};
use crate::window::{cut_word, sheet_atlas};
use psiv_data::DialogueSet;
use psiv_runtime::DialogueView;
use std::collections::BTreeMap;

/// The verifier preserves colour indices through composition. The client
/// decodes mounted images to RGBA and recolours the completed window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Pictures<T> {
    pub roles: T,
    pub regions: [Rect; 9],
    pub font: T,
    pub arrow: T,
    pub portraits: BTreeMap<u8, T>,
    pub choice: Option<(T, T)>,
}

impl<T> Pictures<T> {
    /// Resolve a source and place it in the retail surface. A missing
    /// optional picture has no substitute. The caller decides whether
    /// this invalidates a comparison or just omits the missing artwork.
    pub fn resolve(&self, origin: (i32, i32), blit: &Blit) -> Option<(&T, Rect, Rect)> {
        let mut src = blit.src;
        let picture = match blit.art {
            Art::Window(role) => {
                let region = self.regions[role as usize];
                src.x += region.x;
                src.y += region.y;
                &self.roles
            }
            Art::Font => &self.font,
            Art::ScrollArrow => &self.arrow,
            Art::Portrait(id) => self.portraits.get(&id)?,
            Art::MenuFont => &self.choice.as_ref()?.0,
            Art::ChoiceCursor => &self.choice.as_ref()?.1,
        };
        let mut dest = blit.dest();
        dest.x += origin.0;
        dest.y += origin.1;
        Some((picture, src, dest))
    }
}

/// Mounted dialogue art. The caller supplies the image decoder, including
/// any mod image formats. Only portraits requested by the session are held.
pub struct DialoguePlane {
    layout: DialogueLayout,
    pictures: Pictures<Sheet>,
    paths: BTreeMap<u8, String>,
}

impl DialoguePlane {
    /// # Errors
    ///
    /// The geometry is invalid or a required image cannot be loaded.
    pub fn load(
        set: &DialogueSet,
        mut decode: impl FnMut(&str) -> Option<Sheet>,
    ) -> Result<Self, ArtError> {
        let mut layout = DialogueLayout::new(set).map_err(|error| ArtError(error.0))?;
        let mut read =
            |path: &str| decode(path).ok_or_else(|| ArtError(format!("cannot load {path}")));
        let strip = read(&set.window.png)?;
        let (roles, regions) =
            sheet_atlas(&strip, set).ok_or_else(|| ArtError("incomplete window atlas".into()))?;
        let font = read(&set.font.png)?;
        let arrow = read(&set.trees.window.scroll_arrow.png)?;
        let choice = layout.load_choice(|| {
            Some((
                decode(MENU_FONT_PNG)?,
                cut_word(&strip, CHOICE_CURSOR_PATTERN, false, false)?,
            ))
        });
        Ok(Self {
            layout,
            pictures: Pictures {
                roles,
                regions,
                font,
                arrow,
                portraits: BTreeMap::new(),
                choice,
            },
            paths: set
                .portraits
                .portraits
                .iter()
                .map(|p| (p.id, p.png.clone()))
                .collect(),
        })
    }

    /// # Errors
    ///
    /// The id or its picture is absent. A later request may retry it.
    pub fn cache_portrait(
        &mut self,
        id: u8,
        decode: impl FnOnce(&str) -> Option<Sheet>,
    ) -> Result<(), ArtError> {
        if let std::collections::btree_map::Entry::Vacant(slot) = self.pictures.portraits.entry(id)
        {
            let path = self
                .paths
                .get(&id)
                .ok_or_else(|| ArtError(format!("portrait {id} is not in the pack")))?;
            slot.insert(decode(path).ok_or_else(|| ArtError(format!("cannot load {path}")))?);
        }
        Ok(())
    }

    /// Cached RGBA sheets and the maximum entry count from this pack.
    pub fn portrait_cache(&self) -> (impl ExactSizeIterator<Item = &Sheet>, usize) {
        (self.pictures.portraits.values(), self.paths.len())
    }

    /// Paint one transparent plane. A missing portrait is reported at load
    /// time and leaves its background visible. The runtime keeps the reveal
    /// budget for missing glyphs, which are returned for diagnostics.
    ///
    /// # Errors
    ///
    /// A source rectangle leaves its picture.
    pub fn draw(&self, view: &DialogueView) -> Result<(Surface, Vec<char>), ArtError> {
        let list = self.layout.draw_list(view);
        let mut plane = Surface::default();
        for blit in &list.blits {
            let Some((picture, src, dest)) = self.pictures.resolve(self.layout.origin(), blit)
            else {
                continue;
            };
            plane
                .blit(picture, src, dest)
                .ok_or_else(|| ArtError(format!("a blit outside {:?}", blit.art)))?;
        }
        Ok((plane, list.missing_glyphs))
    }
}
