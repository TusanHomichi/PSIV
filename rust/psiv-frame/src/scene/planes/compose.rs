//! Engine-independent composition for scene panels, plane-A scene pictures and
//! the opening narration background.
//!
//! Each compositor registers compact metadata only, loads pixels lazily through
//! [`SceneArtSource`] for the currently visible state, reuses a single 320×224
//! [`Surface`] while visible, skips repainting when neither visible composition
//! nor tracked CRAM lines changed, and drops decoded images and surfaces not
//! needed by the visible stack on transitions, teardown, invalidation and
//! reconfiguration. This draws individual scene planes only — never whole-frame
//! coverage — leaving unrelated overlays, credits, field maps and control flow
//! separate.

use std::collections::BTreeMap;

use psiv_core::SceneOp;
use psiv_data::color::{IndexLayout, cram_rgb};
use psiv_data::panel_manifest::{PanelRecord, ScenePictureRecord};

use super::art::{ImageSource, PlaneResidency, ResidentArt, SceneArtSource, resolve_slot};
use super::{PanelStack, PictureChange, PicturePlane};
use crate::palette::CramState;
use crate::software::ArtError;
use crate::surface::Surface;
use crate::{HEIGHT, Rect, WIDTH};

/// Default top row of the opening narration band in the 320×224 retail frame.
pub const OPENING_DEFAULT_SCREEN_Y: i32 = 40;

/// Height of the opening narration image band in pixels (16 tiles).
pub const OPENING_BAND_HEIGHT: i32 = 128;

/// Pack-relative path of the opening narration background image.
pub const OPENING_BACKGROUND_PATH: &str = "presentation/opening_background.png";

const SCREEN_RECT: Rect = Rect::new(0, 0, WIDTH as i32, HEIGHT as i32);

/// Result of synchronizing one reusable 320×224 scene plane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaneStatus<'a> {
    /// Nothing is visible on this plane (or its visible record has no pixels).
    Hidden,
    /// Pixels are ready in `surface`. `changed` is true when `surface` was
    /// repainted since the previous `sync` call and needs a fresh upload.
    Ready { surface: &'a Surface, changed: bool },
}

/// The opening stage's backdrop colour: CRAM word 0 (VDP register 7 `$8700`)
/// while the palette is live, black otherwise.
#[must_use]
pub fn stage_colour(cram: Option<&CramState>) -> [u8; 3] {
    match cram {
        Some(cram) if cram.live() => cram_rgb(cram.words()[0]),
        _ => [0, 0, 0],
    }
}

/// Parses a `0x`-prefixed (or bare) hexadecimal ROM address from manifest JSON.
#[must_use]
pub fn parse_hex(value: &str) -> Option<u32> {
    let digits = value
        .strip_prefix("0x")
        .or_else(|| value.strip_prefix("0X"))
        .unwrap_or(value);
    u32::from_str_radix(digits, 16).ok()
}

#[derive(Debug)]
struct PanelMeta {
    path: String,
    layout: IndexLayout,
}

/// Staged and visible scene panels (`Panel_Create`, `Panel_Destroy`,
/// `DmaPlanes`) composed in stack order onto one transparent 320×224 plane.
#[derive(Debug, Default)]
pub struct ScenePanels {
    stack: PanelStack,
    panels: BTreeMap<u16, PanelMeta>,
    resident: BTreeMap<u16, ResidentArt>,
    revision: u64,
    next_art_revision: u64,
    surface: Option<Surface>,
    last_draw: Option<(u64, Vec<Option<ImageSource>>)>,
}

impl ScenePanels {
    /// Registers (or replaces) compact panel metadata without decoding pixels.
    /// Any previously resident pixels for `id` are dropped immediately.
    pub fn register(&mut self, id: u16, path: String, layout: IndexLayout) {
        self.panels.insert(id, PanelMeta { path, layout });
        self.resident.remove(&id);
        if self.stack.visible().contains(&id) {
            self.revision += 1;
            self.last_draw = None;
        }
    }

    /// Registers compact panel metadata from its manifest record.
    pub fn register_record(&mut self, record: &PanelRecord) {
        let layout = IndexLayout::Panel {
            a: IndexLayout::art_tile_line(record.art_tile_a),
            b: IndexLayout::art_tile_line(record.art_tile_b),
        };
        self.register(record.id, record.png.clone(), layout);
    }

    /// Whether panel `id` was registered in the manifest table.
    #[must_use]
    pub fn contains(&self, id: u16) -> bool {
        self.panels.contains_key(&id)
    }

    /// Stages panel `id` on top of the backup stack if metadata exists.
    /// Returns `false` without mutating the stack when `id` is missing.
    pub fn create(&mut self, id: u16) -> bool {
        if self.panels.contains_key(&id) {
            self.stack.push(id);
            true
        } else {
            false
        }
    }

    /// Pops the most recently staged panel (`Panel_Destroy`, `$06B168`).
    /// Visible panels and their resident art stay unchanged until [`Self::dma`].
    pub fn destroy_last(&mut self) -> Option<u16> {
        self.stack.pop()
    }

    /// Clears only the staged panel stack (`ClearPlanes`), keeping the visible
    /// plane and its resident art until [`Self::dma`].
    pub fn stage_clear(&mut self) {
        self.stack.stage_clear();
    }

    /// Commits staged panel changes to the visible stack (`DmaPlanes`),
    /// dropping resident art for panels no longer in the visible stack while
    /// retaining still-visible panel IDs without reloading.
    pub fn dma(&mut self) {
        let changed = self.stack.visible() != self.stack.staged();
        self.stack.dma();
        if changed {
            self.revision += 1;
            let visible = self.stack.visible();
            self.resident.retain(|id, _| visible.contains(id));
            if visible.is_empty() {
                self.surface = None;
                self.last_draw = None;
            }
        }
    }

    /// Clears both staged and visible panels (`PanelDestroyAll` / teardown)
    /// and immediately drops all resident panel art and the reusable surface.
    pub fn destroy_all(&mut self) {
        let had_visible = !self.stack.visible().is_empty();
        self.stack.clear();
        self.resident.clear();
        self.surface = None;
        if had_visible {
            self.revision += 1;
        }
        self.last_draw = None;
    }

    /// Synchronizes the visible stack with an externally owned [`PanelStack`],
    /// immediately dropping resident art and reusable surfaces no longer needed
    /// by `visible`. Returns whether the visible stack changed.
    pub fn reconcile_visible(&mut self, visible: &[u16]) -> bool {
        let changed = self.stack.replace_visible(visible);
        if changed {
            self.revision += 1;
            self.resident.retain(|id, _| visible.contains(id));
            if visible.is_empty() {
                self.surface = None;
                self.last_draw = None;
            }
        }
        changed
    }

    /// Visible panel IDs in draw order (bottom to top), as of the last DMA.
    #[must_use]
    pub fn visible(&self) -> &[u16] {
        self.stack.visible()
    }

    /// The stage shares this panel stack's palette dependencies. Its
    /// generation counters belong to a single bound presenter.
    pub(crate) fn palette_generations(&self, cram: &CramState) -> [u64; 4] {
        let mut used = [0; 4];
        for id in self.visible() {
            let Some(meta) = self.panels.get(id) else {
                continue;
            };
            let mut include = |line: u8| {
                let index = usize::from(line & 3);
                used[index] = cram.line_generation(index);
            };
            match meta.layout {
                IndexLayout::Line(line) => include(line),
                IndexLayout::Panel { a, b } => {
                    include(a);
                    include(b);
                }
                IndexLayout::Plane => return std::array::from_fn(|i| cram.line_generation(i)),
            }
        }
        used
    }

    /// Staged panel IDs awaiting the next DMA.
    #[must_use]
    pub fn staged(&self) -> &[u16] {
        self.stack.staged()
    }

    /// Pixel buffers currently held in memory by this plane.
    #[must_use]
    pub fn residency(&self) -> PlaneResidency {
        let mut images = 0;
        let mut image_bytes = 0;
        for art in self.resident.values() {
            if art.is_loaded() {
                images += 1;
                image_bytes += art.byte_len();
            }
        }
        PlaneResidency {
            images,
            image_bytes,
            surface_bytes: self.surface.as_ref().map_or(0, |s| s.rgba().len()),
        }
    }

    /// Drops all resident panel art and the reusable surface (for pack/mod
    /// reloads) while preserving registered metadata and the current stack.
    pub fn invalidate(&mut self) {
        self.resident.clear();
        self.surface = None;
        self.revision += 1;
        self.last_draw = None;
    }

    fn resolve_one(
        &mut self,
        id: u16,
        cram: Option<&CramState>,
        source: &mut impl SceneArtSource,
    ) -> Result<Option<ImageSource>, ArtError> {
        let Some(meta) = self.panels.get(&id) else {
            return Ok(None);
        };
        let prefer_live = cram.is_some_and(CramState::live);
        if let Some(art) = self.resident.get_mut(&id) {
            if !art.needs_load(prefer_live) {
                return match art.recolor_if_live(cram, &mut self.next_art_revision) {
                    Ok(resolved) => Ok(resolved),
                    Err(error) => {
                        self.resident.remove(&id);
                        Err(error)
                    }
                };
            }
            self.resident.remove(&id);
        }
        let (art, resolved) = ResidentArt::load_and_resolve(
            &meta.path,
            meta.layout,
            cram,
            &mut self.next_art_revision,
            source,
        )?;
        self.resident.insert(id, art);
        Ok(resolved)
    }

    /// Clears `surface` and composites all visible panels in order, tiling and
    /// clipping each into the 320×224 frame. Returns whether any panel drew.
    /// On error, `surface` stays cleanly cleared.
    pub fn paint(
        &mut self,
        cram: Option<&CramState>,
        surface: &mut Surface,
        mut source: impl SceneArtSource,
    ) -> Result<bool, ArtError> {
        surface.clear();
        let count = self.stack.visible().len();
        if count == 0 {
            return Ok(false);
        }
        let mut sources = Vec::with_capacity(count);
        for index in 0..count {
            let id = self.stack.visible()[index];
            sources.push(self.resolve_one(id, cram, &mut source)?);
        }
        let mut drew = false;
        for (&id, resolved) in self.stack.visible().iter().zip(sources) {
            if resolved.is_some()
                && let Some(sheet) = self.resident.get(&id).and_then(ResidentArt::sheet)
            {
                surface.blit_tiled(sheet, SCREEN_RECT);
                drew = true;
            }
        }
        Ok(drew)
    }

    /// Synchronizes the reusable internal [`Surface`] for the currently visible
    /// panels and `cram`, skipping repainting when unchanged. Clears cached
    /// draw state and drops the surface on error or hide so stale pixels are
    /// never reused.
    pub fn sync(
        &mut self,
        cram: Option<&CramState>,
        mut source: impl SceneArtSource,
    ) -> Result<PlaneStatus<'_>, ArtError> {
        let count = self.stack.visible().len();
        if count == 0 {
            self.last_draw = None;
            self.surface = None;
            return Ok(PlaneStatus::Hidden);
        }
        let mut sources = Vec::with_capacity(count);
        let mut any_sheet = false;
        for index in 0..count {
            let id = self.stack.visible()[index];
            let resolved = match self.resolve_one(id, cram, &mut source) {
                Ok(resolved) => resolved,
                Err(error) => {
                    self.last_draw = None;
                    self.surface = None;
                    return Err(error);
                }
            };
            any_sheet |= resolved.is_some();
            sources.push(resolved);
        }
        if !any_sheet {
            self.last_draw = None;
            self.surface = None;
            return Ok(PlaneStatus::Hidden);
        }
        let unchanged = self.surface.is_some()
            && self
                .last_draw
                .as_ref()
                .is_some_and(|(rev, prev)| *rev == self.revision && *prev == sources);
        if unchanged {
            return Ok(PlaneStatus::Ready {
                surface: self.surface.as_ref().expect("checked above"),
                changed: false,
            });
        }
        let surface = self.surface.get_or_insert_with(Surface::default);
        surface.clear();
        for (&id, &resolved) in self.stack.visible().iter().zip(&sources) {
            if resolved.is_some()
                && let Some(sheet) = self.resident.get(&id).and_then(ResidentArt::sheet)
            {
                surface.blit_tiled(sheet, SCREEN_RECT);
            }
        }
        self.last_draw = Some((self.revision, sources));
        Ok(PlaneStatus::Ready {
            surface: self.surface.as_ref().expect("inserted above"),
            changed: true,
        })
    }
}

#[derive(Debug)]
struct PictureMeta {
    art: (u32, u16),
    screen_pos: (i32, i32),
    path: String,
}

/// Plane-A scene pictures (`LoadSceneAsset` + `DmaPlanes`) positioned at their
/// manifest offsets and clipped to one transparent 320×224 plane.
#[derive(Debug, Default)]
pub struct ScenePictureLayer {
    plane: PicturePlane,
    pictures: BTreeMap<u32, PictureMeta>,
    resident: Option<(u32, ResidentArt)>,
    revision: u64,
    next_art_revision: u64,
    surface: Option<Surface>,
    last_draw: Option<(u64, u32, ImageSource)>,
}

impl ScenePictureLayer {
    /// Registers (or replaces) compact plane-A picture metadata keyed by its
    /// cells' ROM address without decoding pixels.
    pub fn register(&mut self, source: u32, art: (u32, u16), screen_pos: (i32, i32), path: String) {
        self.pictures.insert(
            source,
            PictureMeta {
                art,
                screen_pos,
                path,
            },
        );
        if self.resident.as_ref().is_some_and(|(id, _)| *id == source) {
            self.resident = None;
        }
        if self.plane.visible() == Some(source) {
            self.revision += 1;
            self.last_draw = None;
        }
    }

    /// Parses and registers compact metadata from one manifest
    /// [`ScenePictureRecord`]. Returns `false` when `source_rom_addr` or `art`
    /// is unreadable hex.
    pub fn register_record(&mut self, record: &ScenePictureRecord) -> bool {
        let (Some(source), Some(art)) =
            (parse_hex(&record.source_rom_addr), parse_hex(&record.art))
        else {
            return false;
        };
        self.register(
            source,
            (art, record.tile_index()),
            (record.screen_x, record.screen_y),
            record.png.clone(),
        );
        true
    }

    #[must_use]
    pub fn visible(&self) -> Option<u32> {
        self.plane.visible()
    }

    #[must_use]
    pub fn staged(&self) -> Option<u32> {
        self.plane.staged()
    }

    /// Whether either a staged or visible picture is currently tracked.
    #[must_use]
    pub fn has_state(&self) -> bool {
        self.plane != PicturePlane::default()
    }

    /// Pixel buffers currently held in memory by this plane.
    #[must_use]
    pub fn residency(&self) -> PlaneResidency {
        let (images, image_bytes) = match self.resident.as_ref() {
            Some((_, art)) if art.is_loaded() => (1, art.byte_len()),
            _ => (0, 0),
        };
        PlaneResidency {
            images,
            image_bytes,
            surface_bytes: self.surface.as_ref().map_or(0, |s| s.rgba().len()),
        }
    }

    /// Applies one scene op to the underlying [`PicturePlane`], dropping any
    /// resident picture that is no longer visible (and dropping the surface
    /// once nothing is visible).
    pub fn consume(
        &mut self,
        op: &SceneOp,
        art_loaded: impl Fn(u32, u16) -> bool,
    ) -> PictureChange {
        let before = self.plane.visible();
        let pictures = &self.pictures;
        let change = self.plane.consume(
            op,
            |source| pictures.get(&source).map(|entry| entry.art),
            art_loaded,
        );
        let after = self.plane.visible();
        if after != before {
            self.revision += 1;
            if self
                .resident
                .as_ref()
                .is_some_and(|(id, _)| Some(*id) != after)
            {
                self.resident = None;
            }
            if after.is_none() {
                self.surface = None;
                self.last_draw = None;
            }
        }
        change
    }

    /// Teardown outside scene ops: clears both staged and visible pictures and
    /// immediately drops any resident art and reusable surface.
    pub fn clear(&mut self) {
        if self.plane.visible().is_some() {
            self.revision += 1;
        }
        self.plane.clear();
        self.resident = None;
        self.surface = None;
        self.last_draw = None;
    }

    /// Synchronizes the visible picture with an externally owned
    /// [`PicturePlane`], immediately dropping resident art and reusable
    /// surfaces no longer needed by `visible`. Returns whether visibility
    /// changed.
    pub fn reconcile_visible(&mut self, visible: Option<u32>) -> bool {
        let changed = self.plane.replace_visible(visible);
        if changed {
            self.revision += 1;
            if self
                .resident
                .as_ref()
                .is_some_and(|(id, _)| Some(*id) != visible)
            {
                self.resident = None;
            }
            if visible.is_none() {
                self.surface = None;
                self.last_draw = None;
            }
        }
        changed
    }

    /// Drops resident art and the reusable surface (for pack/mod reloads) while
    /// preserving registered metadata and visibility.
    pub fn invalidate(&mut self) {
        self.resident = None;
        self.surface = None;
        self.revision += 1;
        self.last_draw = None;
    }

    fn resolve_visible(
        &mut self,
        source_id: u32,
        cram: Option<&CramState>,
        art_source: &mut impl SceneArtSource,
    ) -> Result<Option<ImageSource>, ArtError> {
        let Some(meta) = self.pictures.get(&source_id) else {
            self.resident = None;
            return Ok(None);
        };
        if self
            .resident
            .as_ref()
            .is_some_and(|(id, _)| *id != source_id)
        {
            self.resident = None;
        }
        let prefer_live = cram.is_some_and(CramState::live);
        if let Some((_, art)) = self.resident.as_mut() {
            if !art.needs_load(prefer_live) {
                return match art.recolor_if_live(cram, &mut self.next_art_revision) {
                    Ok(resolved) => Ok(resolved),
                    Err(error) => {
                        self.resident = None;
                        Err(error)
                    }
                };
            }
            self.resident = None;
        }
        let (art, resolved) = ResidentArt::load_and_resolve(
            &meta.path,
            IndexLayout::Plane,
            cram,
            &mut self.next_art_revision,
            art_source,
        )?;
        self.resident = Some((source_id, art));
        Ok(resolved)
    }

    /// Clears `surface` and blits the visible picture at its screen offset,
    /// clipped to 320×224. Returns whether a picture drew. On error, `surface`
    /// stays cleanly cleared.
    pub fn paint(
        &mut self,
        cram: Option<&CramState>,
        surface: &mut Surface,
        mut art_source: impl SceneArtSource,
    ) -> Result<bool, ArtError> {
        surface.clear();
        let Some(source_id) = self.plane.visible() else {
            return Ok(false);
        };
        let Some(_image_source) = self.resolve_visible(source_id, cram, &mut art_source)? else {
            return Ok(false);
        };
        let Some(meta) = self.pictures.get(&source_id) else {
            return Ok(false);
        };
        let Some(sheet) = self.resident.as_ref().and_then(|(_, art)| art.sheet()) else {
            return Ok(false);
        };
        surface.blit_at(sheet, meta.screen_pos.0, meta.screen_pos.1);
        Ok(true)
    }

    /// Synchronizes the reusable internal [`Surface`] for the visible picture
    /// and `cram`, skipping repainting when unchanged. Clears cached draw state
    /// and drops the surface on error or hide so stale pixels are never reused.
    pub fn sync(
        &mut self,
        cram: Option<&CramState>,
        mut art_source: impl SceneArtSource,
    ) -> Result<PlaneStatus<'_>, ArtError> {
        let Some(source_id) = self.plane.visible() else {
            self.last_draw = None;
            self.surface = None;
            return Ok(PlaneStatus::Hidden);
        };
        let resolved = match self.resolve_visible(source_id, cram, &mut art_source) {
            Ok(resolved) => resolved,
            Err(error) => {
                self.last_draw = None;
                self.surface = None;
                return Err(error);
            }
        };
        let Some(image_source) = resolved else {
            self.last_draw = None;
            self.surface = None;
            return Ok(PlaneStatus::Hidden);
        };
        let unchanged = self.surface.is_some()
            && self.last_draw == Some((self.revision, source_id, image_source));
        if unchanged {
            return Ok(PlaneStatus::Ready {
                surface: self.surface.as_ref().expect("checked above"),
                changed: false,
            });
        }
        let Some(pos) = self.pictures.get(&source_id).map(|meta| meta.screen_pos) else {
            self.last_draw = None;
            self.surface = None;
            return Ok(PlaneStatus::Hidden);
        };
        let Some(sheet) = self.resident.as_ref().and_then(|(_, art)| art.sheet()) else {
            self.last_draw = None;
            self.surface = None;
            return Ok(PlaneStatus::Hidden);
        };
        let surface = self.surface.get_or_insert_with(Surface::default);
        surface.clear();
        surface.blit_at(sheet, pos.0, pos.1);
        self.last_draw = Some((self.revision, source_id, image_source));
        Ok(PlaneStatus::Ready {
            surface: self.surface.as_ref().expect("inserted above"),
            changed: true,
        })
    }
}

/// The opening narration stage backdrop and tiled 320×128 image band.
#[derive(Debug)]
pub struct OpeningPlane {
    visible: bool,
    screen_y: i32,
    background_path: Option<String>,
    resident: Option<ResidentArt>,
    revision: u64,
    next_art_revision: u64,
    surface: Option<Surface>,
    last_draw: Option<(u64, [u8; 3], Option<ImageSource>)>,
}

impl Default for OpeningPlane {
    fn default() -> Self {
        Self {
            visible: false,
            screen_y: OPENING_DEFAULT_SCREEN_Y,
            background_path: None,
            resident: None,
            revision: 0,
            next_art_revision: 0,
            surface: None,
            last_draw: None,
        }
    }
}

impl OpeningPlane {
    pub fn set_screen_y(&mut self, screen_y: i32) {
        if self.screen_y != screen_y {
            self.screen_y = screen_y;
            self.revision += 1;
            self.last_draw = None;
        }
    }

    #[must_use]
    pub fn screen_y(&self) -> i32 {
        self.screen_y
    }

    /// Registers (or replaces) the opening background path without decoding
    /// pixels, dropping any previously resident opening art.
    pub fn load_background(&mut self, path: String) {
        self.background_path = Some(path);
        self.resident = None;
        self.revision += 1;
        self.last_draw = None;
    }

    /// Clears the registered opening background path and any resident art.
    pub fn clear_background(&mut self) {
        self.background_path = None;
        self.resident = None;
        self.revision += 1;
        self.last_draw = None;
    }

    pub fn begin(&mut self) {
        self.visible = true;
    }

    /// Hides the opening stage and immediately drops resident art and the
    /// reusable surface.
    pub fn end(&mut self) {
        self.visible = false;
        self.resident = None;
        self.surface = None;
        self.last_draw = None;
    }

    /// Synchronizes opening visibility with externally owned presentation
    /// state, immediately dropping resident art and reusable surfaces when
    /// hidden. Returns whether visibility changed.
    pub fn reconcile_visible(&mut self, visible: bool) -> bool {
        if self.visible == visible {
            return false;
        }
        if visible {
            self.begin();
        } else {
            self.end();
        }
        true
    }

    #[must_use]
    pub fn visible(&self) -> bool {
        self.visible
    }

    /// Pixel buffers currently held in memory by this plane.
    #[must_use]
    pub fn residency(&self) -> PlaneResidency {
        let (images, image_bytes) = match self.resident.as_ref() {
            Some(art) if art.is_loaded() => (1, art.byte_len()),
            _ => (0, 0),
        };
        PlaneResidency {
            images,
            image_bytes,
            surface_bytes: self.surface.as_ref().map_or(0, |s| s.rgba().len()),
        }
    }

    /// Drops resident art and the reusable surface (for pack/mod reloads) while
    /// preserving visibility, `screen_y` and the registered background path.
    pub fn invalidate(&mut self) {
        self.resident = None;
        self.surface = None;
        self.revision += 1;
        self.last_draw = None;
    }

    fn resolve_background(
        &mut self,
        cram: Option<&CramState>,
        source: &mut impl SceneArtSource,
    ) -> Result<Option<ImageSource>, ArtError> {
        let Some(path) = self.background_path.as_deref() else {
            self.resident = None;
            return Ok(None);
        };
        resolve_slot(
            &mut self.resident,
            &mut self.next_art_revision,
            path,
            IndexLayout::Plane,
            cram,
            source,
        )
    }

    /// Clears `surface` and draws the opaque stage backdrop plus the opening
    /// background tiled and clipped to `(0, screen_y, 320, 128)`. Returns
    /// whether the opening stage drew. On error, `surface` stays cleanly cleared.
    pub fn paint(
        &mut self,
        cram: Option<&CramState>,
        surface: &mut Surface,
        mut source: impl SceneArtSource,
    ) -> Result<bool, ArtError> {
        surface.clear();
        if !self.visible {
            return Ok(false);
        }
        let image_source = self.resolve_background(cram, &mut source)?;
        surface.fill(SCREEN_RECT, stage_colour(cram));
        if image_source.is_some()
            && let Some(sheet) = self.resident.as_ref().and_then(ResidentArt::sheet)
        {
            surface.blit_tiled(
                sheet,
                Rect::new(0, self.screen_y, WIDTH as i32, OPENING_BAND_HEIGHT),
            );
        }
        Ok(true)
    }

    /// Synchronizes the reusable internal [`Surface`] for the opening stage
    /// and `cram`, skipping repainting when unchanged. Clears cached draw state
    /// and drops the surface on error or hide so stale pixels are never reused.
    pub fn sync(
        &mut self,
        cram: Option<&CramState>,
        mut source: impl SceneArtSource,
    ) -> Result<PlaneStatus<'_>, ArtError> {
        if !self.visible {
            self.last_draw = None;
            self.surface = None;
            return Ok(PlaneStatus::Hidden);
        }
        let stage = stage_colour(cram);
        let image_source = match self.resolve_background(cram, &mut source) {
            Ok(resolved) => resolved,
            Err(error) => {
                self.last_draw = None;
                self.surface = None;
                return Err(error);
            }
        };
        let unchanged =
            self.surface.is_some() && self.last_draw == Some((self.revision, stage, image_source));
        if unchanged {
            return Ok(PlaneStatus::Ready {
                surface: self.surface.as_ref().expect("checked above"),
                changed: false,
            });
        }
        let surface = self.surface.get_or_insert_with(Surface::default);
        surface.clear();
        surface.fill(SCREEN_RECT, stage);
        if image_source.is_some()
            && let Some(sheet) = self.resident.as_ref().and_then(ResidentArt::sheet)
        {
            surface.blit_tiled(
                sheet,
                Rect::new(0, self.screen_y, WIDTH as i32, OPENING_BAND_HEIGHT),
            );
        }
        self.last_draw = Some((self.revision, stage, image_source));
        Ok(PlaneStatus::Ready {
            surface: self.surface.as_ref().expect("inserted above"),
            changed: true,
        })
    }
}
