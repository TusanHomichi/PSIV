//! The field map layer: the current map's pictures, cropped at the camera
//! and drawn through the field's two CRAM lines, without an engine.
//!
//! The pack composes each map into two pictures
//! ([`psiv_runtime::Runtime::map_png`]): the planes' low-priority tiles, and
//! the priority overlay ([`psiv_runtime::Runtime::map_png_over`]) the VDP draws
//! above sprites. Both scroll together with the camera, which places picture
//! pixel `(camera.x + x, camera.y + y)` at screen pixel `(x, y)`; Godot's
//! `Camera2D` does the same over the same pictures (`psiv-godot`'s
//! `field_map.rs`).
//!
//! The palette rule is the shell's and is shared with it: while the CRAM is
//! live ([`psiv_runtime::CramView::live`]) a picture's pixels are palette
//! indices ([`map_image_source`]) and index `i` draws CRAM word `i`, on line
//! 0 or 1 ([`map_palette`]); while it is not, the picture's baked colours draw.
//!
//! The layer is a [`Layer`], not a frame: sprites, the party and the windows
//! above it are not drawn here, so its coverage says only which pixels the
//! map drew. [`crate::field`] draws the field sprites between the two
//! pictures under the same checks (`field_pictures`). Everything the
//! pictures cannot show is refused ([`Unsupported`]): patch tiles, art-cycle
//! frames, conveyor belts, line scroll, layout variants, planes scrolled
//! apart or wrapping, and whatever the runtime itself reports it cannot
//! apply. A scene's planes are the shell's state (its VRAM blank and
//! pictures), so a running scene is refused too. Pixels the camera shows
//! past the picture's edge stay uncovered.

use std::collections::BTreeMap;

use psiv_core::palette::PALETTE_WORDS;
use psiv_core::{Camera, CameraEdges, CameraPlane};
use psiv_data::color::cram_rgb;
use psiv_data::{MapUpdate, PackOverlay, UpdateProgram};
use psiv_runtime::{EffectOutcome, MapUpdateView, Runtime, Session};

use crate::frame::{HEIGHT, Layer, WIDTH};
use crate::indexed::Indexed;
use crate::software::{Unsupported, refuse_unsupported};

/// The colours a map picture draws: CRAM lines 0 and 1. The pack's map
/// pictures hold 32 palette entries.
pub const MAP_COLOURS: usize = 32;

/// The colours the map's palette indices draw: lines 0 and 1 of `words`.
#[must_use]
pub fn map_palette(words: &[u16; PALETTE_WORDS]) -> [[u8; 3]; MAP_COLOURS] {
    std::array::from_fn(|slot| cram_rgb(words[slot]))
}

/// Where a map picture's pixels come from.
#[derive(Debug, PartialEq, Eq)]
pub enum MapImageSource<'a> {
    /// The pack's own index image for it, by file name.
    PackIndex(&'a str),
    /// The picture itself, its palette indices read at load.
    Rewrite,
    /// The picture's baked colours: the palette is not live.
    Baked,
}

/// How a map picture `name` (base, overlay, layout variant or patch atlas)
/// is drawn: from the live CRAM, by palette index, only while `live` (the
/// record carries the 64-word shadow the palette comes from).
#[must_use]
pub fn map_image_source<'a>(
    live: bool,
    images: Option<&'a BTreeMap<String, String>>,
    name: &str,
) -> MapImageSource<'a> {
    if !live {
        return MapImageSource::Baked;
    }
    match images.and_then(|images| images.get(name)) {
        Some(indexed) => MapImageSource::PackIndex(indexed),
        None => MapImageSource::Rewrite,
    }
}

/// The current map's pictures, decoded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MapPictures {
    base: Indexed,
    over: Option<Indexed>,
    /// Whether the pixels are CRAM indices ([`map_palette`]) rather than
    /// the pictures' baked colours.
    indexed: bool,
}

impl MapPictures {
    /// Reads the pictures `runtime`'s map shows through `pack`, by the
    /// shell's rule ([`map_image_source`]).
    ///
    /// # Errors
    ///
    /// The map has no picture, or a picture will not decode, is not indexed
    /// or, drawn from the CRAM, uses a colour past the field's two lines.
    pub fn load(runtime: &Runtime, pack: &PackOverlay) -> Result<MapPictures, Unsupported> {
        let id = runtime.map_id().0;
        let base = runtime
            .map_png()
            .ok_or_else(|| Unsupported::Art(format!("map {id:#05x}, which has no picture")))?;
        let live = runtime.cram().live;
        let images = runtime.map_record().map(|record| &record.map_update_images);
        let read = |name: &str| {
            let source = map_image_source(live, images, name);
            let path = match source {
                MapImageSource::PackIndex(indexed) => indexed,
                MapImageSource::Rewrite | MapImageSource::Baked => name,
            };
            let mut picture =
                Indexed::read(pack, path).map_err(|error| Unsupported::Art(error.0))?;
            if matches!(source, MapImageSource::PackIndex(_)) {
                // Godot loads a supplied index image directly. Its shader reads
                // the decoded red channel. Only Rewrite makes red equal the PNG index.
                for slot in &mut picture.index {
                    *slot = picture.palette[usize::from(*slot)][0];
                }
            }
            match live.then(|| index_past_field_lines(&picture)).flatten() {
                Some(index) => Err(Unsupported::Art(format!(
                    "{path}: index {index}, past the field's CRAM lines 0 and 1"
                ))),
                None => Ok(picture),
            }
        };
        Ok(MapPictures {
            base: read(base)?,
            over: runtime.map_png_over().map(read).transpose()?,
            indexed: live,
        })
    }

    /// Pictures already decoded: `indexed` when their pixels are CRAM slots.
    #[cfg(test)]
    pub(crate) fn from_pictures(base: Indexed, over: Option<Indexed>, indexed: bool) -> Self {
        MapPictures {
            base,
            over,
            indexed,
        }
    }

    /// The layer the pictures show with the camera at `camera` (the top-left
    /// picture pixel on screen) and `words` in CRAM. The base picture draws
    /// first and its priority overlay over it; a transparent pixel draws
    /// nothing, and the camera's view past a picture's edge stays uncovered.
    #[must_use]
    pub fn draw(&self, camera: (i32, i32), words: &[u16; PALETTE_WORDS]) -> Layer {
        let mut layer = Layer::new();
        self.draw_base(&mut layer, camera, words);
        self.draw_over(&mut layer, camera, words);
        layer
    }

    /// Draws the base picture, the planes' low-priority tiles, into `layer`.
    pub(crate) fn draw_base(
        &self,
        layer: &mut Layer,
        camera: (i32, i32),
        words: &[u16; PALETTE_WORDS],
    ) {
        self.draw_picture(&self.base, layer, camera, words);
    }

    /// Draws the priority overlay, the tiles the VDP shows above sprites,
    /// into `layer`, if the map has one.
    pub(crate) fn draw_over(
        &self,
        layer: &mut Layer,
        camera: (i32, i32),
        words: &[u16; PALETTE_WORDS],
    ) {
        if let Some(over) = &self.over {
            self.draw_picture(over, layer, camera, words);
        }
    }

    /// Whether screen pixel (`x`, `y`) shows the base picture with the
    /// camera at `camera`, rather than whatever lies past its edge.
    pub(crate) fn shows(&self, camera: (i32, i32), x: i32, y: i32) -> bool {
        picture_at(&self.base, camera, x, y).is_some()
    }

    fn draw_picture(
        &self,
        picture: &Indexed,
        layer: &mut Layer,
        camera: (i32, i32),
        words: &[u16; PALETTE_WORDS],
    ) {
        let live = map_palette(words);
        let colours: &[[u8; 3]] = if self.indexed {
            &live
        } else {
            &picture.palette
        };
        for y in 0..HEIGHT as i32 {
            for x in 0..WIDTH as i32 {
                if let Some(at) = picture_at(picture, camera, x, y)
                    && picture.opaque[at]
                {
                    layer.put(x, y, colours[usize::from(picture.index[at])]);
                }
            }
        }
    }
}

/// The pixel of `picture` at screen (`x`, `y`) with the camera at `camera`,
/// or `None` past the picture's edge.
fn picture_at(picture: &Indexed, camera: (i32, i32), x: i32, y: i32) -> Option<usize> {
    let row = usize::try_from(i64::from(camera.1) + i64::from(y))
        .ok()
        .filter(|&row| row < picture.height)?;
    let column = usize::try_from(i64::from(camera.0) + i64::from(x))
        .ok()
        .filter(|&column| column < picture.width)?;
    Some(row * picture.width + column)
}

/// The first opaque index of `picture` past [`MAP_COLOURS`]: one the shell's
/// map shader would clamp, and this layer refuses.
fn index_past_field_lines(picture: &Indexed) -> Option<u8> {
    picture
        .index
        .iter()
        .zip(&picture.opaque)
        .find_map(|(&index, &opaque)| {
            (opaque && usize::from(index) >= MAP_COLOURS).then_some(index)
        })
}

/// The map layer `session` shows: its pictures at the runtime's camera, in
/// the runtime's CRAM.
///
/// # Errors
///
/// The session shows a screen that replaces the field, a scene, a blank
/// display, or a map effect the pictures cannot show; or the pictures cannot
/// be drawn ([`MapPictures::load`]).
pub fn map_layer(session: &Session, pack: &PackOverlay) -> Result<Layer, Unsupported> {
    let pictures = field_pictures(session, pack)?;
    let runtime = session.runtime();
    Ok(pictures.draw(runtime.camera().position(), &runtime.cram().words))
}

/// The pictures of the field `session` shows, once nothing on it is
/// something the pictures cannot show ([`map_layer`]'s refusals).
pub(crate) fn field_pictures(
    session: &Session,
    pack: &PackOverlay,
) -> Result<MapPictures, Unsupported> {
    refuse_unsupported(session, true)?;
    let runtime = session.runtime();
    if runtime.scene_active() {
        return Err(Unsupported::Overlay(
            "a scene, whose planes the shell blanks and replaces",
        ));
    }
    if !runtime.cram().display {
        return Err(Unsupported::Overlay("the backdrop of a blanked display"));
    }
    let programs = runtime
        .map_record()
        .and_then(|record| record.map_updates.as_deref())
        .unwrap_or_default();
    if let Some(what) = effect_refusal(runtime.map_effects(), runtime.map_updates(), programs)
        .or_else(|| camera_refusal(runtime.camera()))
    {
        return Err(Unsupported::Effect(what));
    }
    MapPictures::load(runtime, pack)
}

/// What of the map's effects and updates the pictures cannot show, if
/// anything. `programs` are the map's update programs: conveyor belts and
/// line scroll are refused by kind, since a program's writes are only those
/// of its latest call.
fn effect_refusal(
    effects: &EffectOutcome,
    updates: &MapUpdateView,
    programs: &[MapUpdate],
) -> Option<String> {
    if let Some(update) = updates.unsupported.first() {
        return Some(format!(
            "map update {:#04x}, which needs {}",
            update.index, update.missing
        ));
    }
    let gaps = [
        (
            effects.unresolved_layout_writes > 0,
            "layout writes the pack has not resolved",
        ),
        (
            effects.undecoded_entries > 0,
            "map effect entries the pack has not decoded",
        ),
        (!effects.patch_blits.is_empty(), "patch tiles"),
        (effects.variant.is_some(), "a layout variant"),
        (updates.tile_art_frame != 0, "an art-cycle frame"),
        (
            programs
                .iter()
                .any(|update| matches!(update.program, UpdateProgram::ConveyorBelts { .. })),
            "conveyor belts",
        ),
        (
            programs.iter().any(|update| {
                matches!(
                    update.program,
                    UpdateProgram::Tunnels | UpdateProgram::Scroll { .. }
                )
            }),
            "line scroll",
        ),
    ];
    gaps.into_iter()
        .find(|(active, _)| *active)
        .map(|(_, what)| what.to_owned())
}

/// What of the camera the pictures cannot show, if anything: they hold both
/// planes, so the planes must scroll together, and the pictures do not wrap.
fn camera_refusal(camera: &Camera) -> Option<String> {
    let (fg, bg) = (CameraPlane::Foreground, CameraPlane::Background);
    if camera.position_on(fg) != camera.position_on(bg) {
        return Some(format!(
            "the planes scrolled apart (foreground {:?}, background {:?})",
            camera.position_on(fg),
            camera.position_on(bg)
        ));
    }
    [fg, bg]
        .into_iter()
        .any(|plane| camera.bounds_on(plane).edges == CameraEdges::Wrapping)
        .then(|| "a wrapping map".to_owned())
}

#[cfg(test)]
mod tests;
