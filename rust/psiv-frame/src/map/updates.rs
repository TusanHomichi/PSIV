//! MapDataManager layout writes, tile DMA and conveyor chunks. The runtime
//! owns their order and clocks. A plane uses the *active* variant's name
//! both as the cycle key and for the palette redirect.

use std::collections::BTreeMap;

use psiv_core::CameraEdges;
use psiv_data::{PatchTiles, UpdateProgram};
use psiv_runtime::Runtime;

use crate::software::ArtError;

use super::{BeltLayer, MapPicture, MapPictures};

/// One picture and the atlas whose tiles replace parts of that picture.
#[derive(Clone, Copy, Debug)]
pub struct MapPlane<'a> {
    pub name: &'a str,
    /// Empty for a plane invariant across every DMA frame. Otherwise the
    /// base name may recur, including at a nonzero index.
    pub cycle: &'a [String],
    /// Present only on a plane with patch art and active layout writes.
    pub patches: Option<&'a str>,
}

impl<'a> MapPlane<'a> {
    pub(crate) fn picture(self, frame: u8) -> Result<&'a str, ArtError> {
        if self.cycle.is_empty() {
            return Ok(self.name);
        }
        self.cycle
            .get(usize::from(frame))
            .map(String::as_str)
            .ok_or_else(|| ArtError(format!("{}: missing art frame {frame}", self.name)))
    }

    /// Effective cached frame slot for `frame`: `0` when the plane has no art
    /// cycle so cycle ticks do not duplicate invariant planes.
    pub(crate) fn effective_frame(self, frame: u8) -> u8 {
        if self.cycle.is_empty() { 0 } else { frame }
    }
}

/// The textures a map reload needs. A conveyor can start after the map
/// loads, so retain its atlas even when there are no active writes yet.
pub struct MapPlan<'a> {
    pub base: Option<MapPlane<'a>>,
    pub priority: Option<MapPlane<'a>>,
    pub belt_image: Option<&'a str>,
    has_belts: bool,
    pub atlas: Option<TileAtlas>,
    pub writes: &'a [(u32, u32, u32)],
}

impl<'a> MapPlan<'a> {
    #[must_use]
    pub fn new(runtime: &'a Runtime) -> Self {
        let record = runtime.map_record();
        let belts = record
            .and_then(|r| r.map_updates.as_deref())
            .is_some_and(|programs| {
                programs
                    .iter()
                    .any(|e| matches!(e.program, UpdateProgram::ConveyorBelts { .. }))
            });
        let writes = runtime.map_effects().patch_blits.as_slice();
        let tiles = record.and_then(|r| r.patch_tiles.as_ref());
        let plane = |name, patches| MapPlane {
            name,
            cycle: record
                .and_then(|r| r.art_cycle_images.get(name))
                .filter(|names| names.len() > 1)
                .map_or(&[], Vec::as_slice),
            patches: if writes.is_empty() { None } else { patches },
        };
        let base_atlas = tiles.map(|t| t.png.as_str());
        Self {
            base: runtime.map_png().map(|name| plane(name, base_atlas)),
            priority: runtime
                .map_png_over()
                .map(|name| plane(name, tiles.and_then(|t| t.png_over.as_deref()))),
            belt_image: if belts { base_atlas } else { None },
            has_belts: belts,
            atlas: tiles
                .filter(|_| belts || !writes.is_empty())
                .map(TileAtlas::new),
            writes,
        }
    }

    /// Validates base picture, art-cycle frame, patch atlas and belt atlas
    /// presence before decoding any plane, returning the base plane.
    pub(crate) fn validate(
        &self,
        frame: u8,
        belts: &[(u32, u32, u32)],
    ) -> Result<MapPlane<'a>, ArtError> {
        let base = self
            .base
            .ok_or_else(|| ArtError("map has no picture".into()))?;
        if frame != 0 && base.cycle.is_empty() && self.priority.is_none_or(|p| p.cycle.is_empty()) {
            return Err(ArtError(format!(
                "{}: no pictures for art frame {frame}",
                base.name
            )));
        }
        if !self.writes.is_empty() && base.patches.is_none() {
            return Err(ArtError("map writes have no patch atlas".into()));
        }
        if (self.has_belts || !belts.is_empty()) && self.belt_image.is_none() {
            return Err(ArtError("conveyor writes have no belt atlas".into()));
        }
        Ok(base)
    }

    pub(super) fn pictures(
        &self,
        frame: u8,
        belts: &[(u32, u32, u32)],
        live: bool,
        edges: CameraEdges,
        read: impl Fn(&str, bool) -> Result<MapPicture, ArtError>,
    ) -> Result<MapPictures, ArtError> {
        let base = self.validate(frame, belts)?;
        let load_plane = |plane: MapPlane<'_>| -> Result<MapPicture, ArtError> {
            let active = plane.picture(frame)?;
            // The primary picture sets the colour mode for all frames and
            // patch atlases on this plane.
            let (mut image, plane_indexed) = if active == plane.name {
                let image = read(plane.name, live)?;
                let indexed = image.is_indexed();
                (image, indexed)
            } else {
                let base_indexed = read(plane.name, live)?.is_indexed();
                let image = read(active, base_indexed)?;
                if image.is_indexed() != base_indexed {
                    return Err(ArtError(format!(
                        "art-cycle frame {active} does not match the map's colours"
                    )));
                }
                (image, base_indexed)
            };
            if let Some(atlas_name) = plane.patches {
                let atlas = self
                    .atlas
                    .as_ref()
                    .ok_or_else(|| ArtError(format!("{atlas_name}: missing tile offsets")))?;
                let source = read(atlas_name, plane_indexed)?;
                if source.is_indexed() != plane_indexed {
                    return Err(ArtError(format!(
                        "patch atlas {atlas_name} does not match the map's colours"
                    )));
                }
                // Layout writes replace even transparent pixels. In particular
                // a transparent overlay patch erases old priority pixels.
                atlas.replace(&mut image, &source, self.writes)?;
            }
            Ok(image)
        };
        let base_picture = load_plane(base)?;
        let belt_layer = if belts.is_empty() {
            None
        } else {
            let belt_name = self
                .belt_image
                .ok_or_else(|| ArtError("conveyor writes have no belt atlas".into()))?;
            let atlas = self
                .atlas
                .as_ref()
                .ok_or_else(|| ArtError(format!("{belt_name}: missing tile offsets")))?;
            // Belts are drawn as a separate layer over the patched base, so
            // their atlas decides indexed vs baked from `live` independently of
            // whether the base map fell back to baked RGBA.
            let source = read(belt_name, live)?;
            let blits = atlas.resolve_blits(&base_picture, &source, belts)?;
            Some(BeltLayer::new(source, blits))
        };
        let over_picture = self.priority.map(load_plane).transpose()?;
        Ok(MapPictures {
            base: base_picture,
            belts: belt_layer,
            over: over_picture,
            edges,
        })
    }
}

/// Pixel coordinates for a square on the atlas row and its map destination.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TileBlit {
    pub source_x: i32,
    pub x: i32,
    pub y: i32,
    pub edge: i32,
}

/// A pack assigns each tile an x offset. Its numeric ID need not be its
/// column number. Retain the lookup while the conveyor phase changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TileAtlas {
    offsets: BTreeMap<u32, u32>,
    edge: u32,
}

impl TileAtlas {
    fn new(tiles: &PatchTiles) -> Self {
        Self {
            offsets: tiles.tiles.iter().map(|t| (t.index, t.x)).collect(),
            edge: tiles.tile_pixels,
        }
    }

    /// # Errors
    /// Missing tile or geometry outside the client's signed pixel range.
    pub fn resolve(&self, (cx, cy, index): (u32, u32, u32)) -> Result<TileBlit, ArtError> {
        let &offset = self
            .offsets
            .get(&index)
            .ok_or_else(|| ArtError(format!("patch tile {index} missing from atlas")))?;
        let bad = || ArtError(format!("patch tile {index} has invalid geometry"));
        let edge = i32::try_from(self.edge)
            .ok()
            .filter(|n| *n != 0)
            .ok_or_else(bad)?;
        let origin = |coord: u32| {
            i32::try_from(coord)
                .ok()
                .filter(|v| v.checked_add(edge).is_some())
                .ok_or_else(bad)
        };
        Ok(TileBlit {
            source_x: origin(offset)?,
            x: origin(cx.checked_mul(self.edge).ok_or_else(bad)?)?,
            y: origin(cy.checked_mul(self.edge).ok_or_else(bad)?)?,
            edge,
        })
    }

    pub(crate) fn edge(&self) -> u32 {
        self.edge
    }

    pub(crate) fn resolve_blits_for_dims(
        &self,
        target_dims: (usize, usize),
        atlas_dims: (usize, usize),
        writes: &[(u32, u32, u32)],
    ) -> Result<Vec<TileBlit>, ArtError> {
        let mut blits = Vec::with_capacity(writes.len());
        for &write in writes {
            let blit = self.resolve(write)?;
            if (blit.source_x + blit.edge) as usize > atlas_dims.0
                || blit.edge as usize > atlas_dims.1
                || (blit.x + blit.edge) as usize > target_dims.0
                || (blit.y + blit.edge) as usize > target_dims.1
            {
                return Err(ArtError(format!(
                    "patch tile {} outside its picture",
                    write.2
                )));
            }
            blits.push(blit);
        }
        Ok(blits)
    }

    pub(crate) fn resolve_blits(
        &self,
        target: &MapPicture,
        atlas: &MapPicture,
        writes: &[(u32, u32, u32)],
    ) -> Result<Vec<TileBlit>, ArtError> {
        self.resolve_blits_for_dims(
            (target.width(), target.height()),
            (atlas.width(), atlas.height()),
            writes,
        )
    }

    /// Replaces `writes`' tiles on `image` with pixels from `atlas`, overwriting
    /// transparent and partial-alpha pixels alike.
    ///
    /// # Errors
    /// Missing tile, invalid or out-of-bounds geometry, or mismatched colour
    /// modes between `image` and `atlas`.
    pub fn replace(
        &self,
        image: &mut MapPicture,
        atlas: &MapPicture,
        writes: &[(u32, u32, u32)],
    ) -> Result<(), ArtError> {
        let blits = self.resolve_blits(image, atlas, writes)?;
        match (image, atlas) {
            (MapPicture::Indexed(dst), MapPicture::Indexed(src)) => {
                for TileBlit {
                    x,
                    y,
                    source_x,
                    edge,
                } in blits
                {
                    for row in 0..edge as usize {
                        let s = row * src.width + source_x as usize;
                        let d = (y as usize + row) * dst.width + x as usize;
                        dst.index[d..d + edge as usize]
                            .copy_from_slice(&src.index[s..s + edge as usize]);
                        dst.opaque[d..d + edge as usize]
                            .copy_from_slice(&src.opaque[s..s + edge as usize]);
                    }
                }
                Ok(())
            }
            (MapPicture::Baked(dst), MapPicture::Baked(src)) => {
                let dst_width = dst.bounds().width as usize;
                let src_width = src.bounds().width as usize;
                let dst_rgba = dst.rgba_mut();
                let src_rgba = src.rgba();
                for TileBlit {
                    x,
                    y,
                    source_x,
                    edge,
                } in blits
                {
                    let row_bytes = edge as usize * 4;
                    for row in 0..edge as usize {
                        let s = (row * src_width + source_x as usize) * 4;
                        let d = ((y as usize + row) * dst_width + x as usize) * 4;
                        dst_rgba[d..d + row_bytes].copy_from_slice(&src_rgba[s..s + row_bytes]);
                    }
                }
                Ok(())
            }
            _ => Err(ArtError(
                "patch atlas does not match the map's colours".into(),
            )),
        }
    }
}
