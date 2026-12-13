//! MapDataManager layout writes, tile DMA and conveyor chunks. The runtime
//! owns their order and clocks. A plane uses the *active* variant's name
//! both as the cycle key and for the palette redirect.

use std::collections::BTreeMap;

use psiv_data::{PatchTiles, UpdateProgram};
use psiv_runtime::Runtime;

use crate::indexed::Indexed;
use crate::software::ArtError;

use super::MapPictures;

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
    fn picture(self, frame: u8) -> Result<&'a str, ArtError> {
        if self.cycle.is_empty() {
            return Ok(self.name);
        }
        self.cycle
            .get(usize::from(frame))
            .map(String::as_str)
            .ok_or_else(|| ArtError(format!("{}: missing art frame {frame}", self.name)))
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

    pub(super) fn pictures(
        &self,
        frame: u8,
        belts: &[(u32, u32, u32)],
        indexed: bool,
        read: impl Fn(&str) -> Result<Indexed, ArtError>,
    ) -> Result<MapPictures, ArtError> {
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
        let load = |plane: MapPlane<'_>, moving: &[(u32, u32, u32)]| {
            let mut image = read(plane.picture(frame)?)?;
            let belt_image = self.belt_image.filter(|_| !moving.is_empty());
            if let Some(name) = plane.patches.or(belt_image) {
                let atlas = self
                    .atlas
                    .as_ref()
                    .ok_or_else(|| ArtError(format!("{name}: missing tile offsets")))?;
                let source = read(name)?;
                // Layout writes replace even transparent pixels. In particular
                // a transparent overlay patch erases old priority pixels. Belts
                // instead draw on top of the patched base, below the actors.
                if plane.patches.is_some() {
                    atlas.draw(&mut image, &source, self.writes, indexed, Ink::Replace)?;
                }
                atlas.draw(&mut image, &source, moving, indexed, Ink::Over)?;
            }
            Ok::<_, ArtError>(image)
        };
        Ok(MapPictures {
            base: load(base, belts)?,
            over: self.priority.map(|plane| load(plane, &[])).transpose()?,
            indexed,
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

#[derive(Clone, Copy)]
enum Ink {
    Replace,
    Over,
}

/// A pack assigns each tile an x offset. Its numeric ID need not be its
/// column number. Retain the lookup while the conveyor phase changes.
#[derive(Debug)]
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

    fn draw(
        &self,
        image: &mut Indexed,
        atlas: &Indexed,
        writes: &[(u32, u32, u32)],
        live: bool,
        ink: Ink,
    ) -> Result<(), ArtError> {
        // A baked mod atlas may use a different local palette. Preserve
        // exact RGB even if two files use the same slot for different ink.
        let mut remap = (!live && image.palette != atlas.palette).then_some([None; 256]);
        for &write in writes {
            let TileBlit {
                x,
                y,
                source_x,
                edge,
            } = self.resolve(write)?;
            if (source_x + edge) as usize > atlas.width
                || edge as usize > atlas.height
                || (x + edge) as usize > image.width
                || (y + edge) as usize > image.height
            {
                return Err(ArtError(format!(
                    "patch tile {} outside its picture",
                    write.2
                )));
            }
            for row in 0..edge as usize {
                let src = row * atlas.width + source_x as usize;
                let dst = (y as usize + row) * image.width + x as usize;
                for column in 0..edge as usize {
                    let opaque = atlas.opaque[src + column];
                    if !opaque && matches!(ink, Ink::Over) {
                        continue;
                    }
                    image.opaque[dst + column] = opaque;
                    if !opaque {
                        continue;
                    }
                    let slot = atlas.index[src + column];
                    image.index[dst + column] = match &mut remap {
                        Some(entries) => {
                            translated(slot, &atlas.palette, &mut image.palette, entries)?
                        }
                        None => slot,
                    };
                }
            }
        }
        Ok(())
    }
}

/// Reuse an existing colour before allocating another baked slot. The
/// mapping depends only on the two palettes, not on the draw order.
fn translated(
    slot: u8,
    source: &[[u8; 3]],
    destination: &mut Vec<[u8; 3]>,
    entries: &mut [Option<u8>; 256],
) -> Result<u8, ArtError> {
    let entry = &mut entries[usize::from(slot)];
    if let Some(value) = *entry {
        return Ok(value);
    }
    let rgb = source[usize::from(slot)];
    let position = destination
        .iter()
        .position(|&p| p == rgb)
        .unwrap_or(destination.len());
    let value = u8::try_from(position)
        .map_err(|_| ArtError("baked tile needs more than 256 colours".into()))?;
    if position == destination.len() {
        destination.push(rgb);
    }
    *entry = Some(value);
    Ok(value)
}
