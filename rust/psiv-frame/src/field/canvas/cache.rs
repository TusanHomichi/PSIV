//! Decoded map-picture and sprite-strip caches for [`super::FieldCanvas`].
//!
//! Keeps at most one map's decoded pictures resident (plus its lazily decoded
//! art-cycle frames, patch atlases and belt atlas) and lazily caches decoded
//! sprite strips until [`super::FieldCanvas::invalidate`]. All decoding,
//! indexed-vs-baked fallback, layout patching, belt resolution and wrapping
//! bounds checks reuse [`crate::map`] and [`crate::field::strips`].

use std::collections::BTreeMap;
use std::path::PathBuf;

use psiv_core::{CameraBounds, CameraEdges};
use psiv_data::PackOverlay;
use psiv_data::mods::ActivePack;
use psiv_runtime::Runtime;

/// Identity of the [`PackOverlay`] currently backing [`super::FieldCanvas`]'s
/// caches (root pack directory, active pack descriptors in exact load order,
/// and patched document list).
///
/// Changing roots, overlays, overlay order or patched files invalidates all
/// pack-backed caches automatically without polling disk timestamps, while
/// in-place edits under the same [`PackOverlay`] continue to require explicit
/// [`super::FieldCanvas::invalidate`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PackIdentity {
    base_pack: PathBuf,
    root: Option<ActivePack>,
    active: Vec<ActivePack>,
    patched_files: Vec<String>,
}

impl PackIdentity {
    pub(super) fn from_overlay(pack: &PackOverlay) -> Self {
        Self {
            base_pack: pack.base_pack().to_path_buf(),
            root: pack.root().cloned(),
            active: pack.active_packs().to_vec(),
            patched_files: pack.patched_files().to_vec(),
        }
    }

    pub(super) fn matches(&self, pack: &PackOverlay) -> bool {
        self.base_pack == pack.base_pack()
            && self.root.as_ref() == pack.root()
            && self.active.as_slice() == pack.active_packs()
            && self.patched_files.as_slice() == pack.patched_files()
    }
}

use crate::field::FieldSprite;
use crate::field::actors::TemporarySheets;
use crate::field::strips::{SpriteStrips, load_sheet_strip, load_temporary_strip};
use crate::map::{
    MapPicture, MapPlan, MapPlane, TileAtlas, TileBlit, map_image_source, validate_wrapping_picture,
};
use crate::software::{ArtError, Unsupported};

#[derive(Debug, Clone, PartialEq, Eq)]
struct PlaneKey {
    name: String,
    cycle: Vec<String>,
    patches: Option<String>,
    patch_writes: Vec<(u32, u32, u32)>,
    redirects: BTreeMap<String, String>,
    resolved: BTreeMap<String, Option<PathBuf>>,
}

impl PlaneKey {
    fn from_plane(
        plane: MapPlane<'_>,
        writes: &[(u32, u32, u32)],
        images: Option<&BTreeMap<String, String>>,
        pack: &PackOverlay,
    ) -> Self {
        let mut redirects = BTreeMap::new();
        let mut resolved = BTreeMap::new();
        let mut record = |name: &str| {
            resolved
                .entry(name.to_owned())
                .or_insert_with(|| pack.resolve_asset(name));
            if let Some(target) = images.and_then(|map| map.get(name)) {
                redirects.insert(name.to_owned(), target.clone());
                resolved
                    .entry(target.clone())
                    .or_insert_with(|| pack.resolve_asset(target));
            }
        };
        record(plane.name);
        for frame in plane.cycle {
            record(frame);
        }
        if let Some(patches) = plane.patches {
            record(patches);
        }
        Self {
            name: plane.name.to_owned(),
            cycle: plane.cycle.to_vec(),
            patches: plane.patches.map(str::to_owned),
            patch_writes: if plane.patches.is_some() {
                writes.to_vec()
            } else {
                Vec::new()
            },
            redirects,
            resolved,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct BeltKey {
    atlas_name: Option<String>,
    live: bool,
    redirect: Option<String>,
    resolved_atlas: Option<Option<PathBuf>>,
    resolved_redirect: Option<Option<PathBuf>>,
    tile_atlas: Option<TileAtlas>,
}

impl BeltKey {
    fn from_plan(
        plan: &MapPlan<'_>,
        live: bool,
        images: Option<&BTreeMap<String, String>>,
        pack: &PackOverlay,
    ) -> Self {
        let redirect = plan
            .belt_image
            .and_then(|name| images.and_then(|map| map.get(name)))
            .cloned();
        let resolved_atlas = plan.belt_image.map(|name| pack.resolve_asset(name));
        let resolved_redirect = redirect.as_deref().map(|name| pack.resolve_asset(name));
        Self {
            atlas_name: plan.belt_image.map(str::to_owned),
            live,
            redirect,
            resolved_atlas,
            resolved_redirect,
            tile_atlas: plan.atlas.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct MapKey {
    map_id: u16,
    live: bool,
    edges: CameraEdges,
    wrapping_extent: Option<(i32, i32)>,
    base: PlaneKey,
    over: Option<PlaneKey>,
    belt: BeltKey,
    tile_atlas: Option<TileAtlas>,
}

struct MapLoadCtx<'a> {
    map_id: u16,
    bounds: CameraBounds,
    live: bool,
    images: Option<&'a BTreeMap<String, String>>,
    pack: &'a PackOverlay,
    plan: &'a MapPlan<'a>,
}

impl MapLoadCtx<'_> {
    fn err(&self, error: ArtError) -> Unsupported {
        Unsupported::Art(format!("map {:#05x}: {error}", self.map_id))
    }

    fn read(
        &self,
        name: &str,
        wants_live: bool,
        map_decodes: &mut u64,
    ) -> Result<MapPicture, Unsupported> {
        read_map_picture(self.pack, self.images, name, wants_live, map_decodes)
            .map_err(|error| self.err(error))
    }
}

struct CachedPlane {
    indexed: bool,
    patch_atlas: Option<MapPicture>,
    frames: BTreeMap<u8, MapPicture>,
}

impl CachedPlane {
    fn new(
        which: &str,
        plane: MapPlane<'_>,
        frame: u8,
        ctx: &MapLoadCtx<'_>,
        map_decodes: &mut u64,
    ) -> Result<Self, Unsupported> {
        let active = plane.picture(frame).map_err(|e| ctx.err(e))?;
        let primary = ctx.read(plane.name, ctx.live, map_decodes)?;
        let indexed = primary.is_indexed();
        let mut image = if active == plane.name {
            primary
        } else {
            let active_img = ctx.read(active, indexed, map_decodes)?;
            if active_img.is_indexed() != indexed {
                return Err(ctx.err(ArtError(format!(
                    "art-cycle frame {active} does not match the map's colours"
                ))));
            }
            active_img
        };
        let patch_atlas = if let Some(atlas_name) = plane.patches {
            let tile_atlas =
                ctx.plan.atlas.as_ref().ok_or_else(|| {
                    ctx.err(ArtError(format!("{atlas_name}: missing tile offsets")))
                })?;
            let source = ctx.read(atlas_name, indexed, map_decodes)?;
            if source.is_indexed() != indexed {
                return Err(ctx.err(ArtError(format!(
                    "patch atlas {atlas_name} does not match the map's colours"
                ))));
            }
            tile_atlas
                .replace(&mut image, &source, ctx.plan.writes)
                .map_err(|e| ctx.err(e))?;
            Some(source)
        } else {
            None
        };
        validate_wrapping_picture(ctx.map_id, which, &image, ctx.bounds)?;
        let mut frames = BTreeMap::new();
        frames.insert(plane.effective_frame(frame), image);
        Ok(Self {
            indexed,
            patch_atlas,
            frames,
        })
    }

    fn ensure_frame(
        &mut self,
        which: &str,
        plane: MapPlane<'_>,
        frame: u8,
        ctx: &MapLoadCtx<'_>,
        map_decodes: &mut u64,
    ) -> Result<u8, Unsupported> {
        let eff = plane.effective_frame(frame);
        if self.frames.contains_key(&eff) {
            return Ok(eff);
        }
        let active = plane.picture(frame).map_err(|e| ctx.err(e))?;
        let mut image = ctx.read(active, self.indexed, map_decodes)?;
        if image.is_indexed() != self.indexed {
            return Err(ctx.err(ArtError(format!(
                "art-cycle frame {active} does not match the map's colours"
            ))));
        }
        if let Some(atlas_name) = plane.patches {
            let tile_atlas =
                ctx.plan.atlas.as_ref().ok_or_else(|| {
                    ctx.err(ArtError(format!("{atlas_name}: missing tile offsets")))
                })?;
            let source = self
                .patch_atlas
                .as_ref()
                .ok_or_else(|| ctx.err(ArtError(format!("{atlas_name}: missing patch atlas"))))?;
            tile_atlas
                .replace(&mut image, source, ctx.plan.writes)
                .map_err(|e| ctx.err(e))?;
        }
        validate_wrapping_picture(ctx.map_id, which, &image, ctx.bounds)?;
        self.frames.insert(eff, image);
        Ok(eff)
    }

    fn picture(&self, effective_frame: u8) -> &MapPicture {
        self.frames
            .get(&effective_frame)
            .expect("effective frame ensured before lookup")
    }

    fn picture_count(&self) -> usize {
        self.frames.len() + usize::from(self.patch_atlas.is_some())
    }

    fn byte_size(&self) -> usize {
        let frames: usize = self.frames.values().map(MapPicture::byte_size).sum();
        let patch = self.patch_atlas.as_ref().map_or(0, MapPicture::byte_size);
        frames + patch
    }
}

struct CachedBelts {
    atlas: Option<MapPicture>,
    raw_writes: Vec<(u32, u32, u32)>,
    base_dims: (usize, usize),
    resolved: Vec<TileBlit>,
    generation: u64,
}

impl CachedBelts {
    fn new(generation: u64) -> Self {
        Self {
            atlas: None,
            raw_writes: Vec::new(),
            base_dims: (0, 0),
            resolved: Vec::new(),
            generation,
        }
    }

    fn ensure(
        &mut self,
        base: &MapPicture,
        belts: &[(u32, u32, u32)],
        ctx: &MapLoadCtx<'_>,
        map_decodes: &mut u64,
    ) -> Result<(), Unsupported> {
        if belts.is_empty() {
            if !self.raw_writes.is_empty() || !self.resolved.is_empty() {
                self.raw_writes.clear();
                self.resolved.clear();
            }
            return Ok(());
        }
        let dims = (base.width(), base.height());
        if self.atlas.is_some() && self.base_dims == dims && self.raw_writes.as_slice() == belts {
            return Ok(());
        }
        let belt_name = ctx
            .plan
            .belt_image
            .ok_or_else(|| ctx.err(ArtError("conveyor writes have no belt atlas".into())))?;
        let tile_atlas = ctx
            .plan
            .atlas
            .as_ref()
            .ok_or_else(|| ctx.err(ArtError(format!("{belt_name}: missing tile offsets"))))?;
        if self.atlas.is_none() {
            let source = ctx.read(belt_name, ctx.live, map_decodes)?;
            self.atlas = Some(source);
        }
        let source = self.atlas.as_ref().expect("belt atlas loaded");
        let resolved = tile_atlas
            .resolve_blits(base, source, belts)
            .map_err(|e| ctx.err(e))?;
        self.raw_writes.clear();
        self.raw_writes.extend_from_slice(belts);
        self.base_dims = dims;
        self.resolved = resolved;
        Ok(())
    }

    fn picture_count(&self) -> usize {
        usize::from(self.atlas.is_some())
    }

    fn byte_size(&self) -> usize {
        self.atlas.as_ref().map_or(0, MapPicture::byte_size)
    }
}

pub(super) struct CachedMap {
    key: MapKey,
    pub(super) generation: u64,
    base: CachedPlane,
    over: Option<CachedPlane>,
    belts: CachedBelts,
}

pub(super) struct ActiveMap<'a> {
    pub(super) generation: u64,
    pub(super) edges: CameraEdges,
    pub(super) base_frame: u8,
    pub(super) base: &'a MapPicture,
    pub(super) belt_generation: u64,
    pub(super) belt_atlas: Option<&'a MapPicture>,
    pub(super) belt_blits: &'a [TileBlit],
    pub(super) over_frame: Option<u8>,
    pub(super) over: Option<&'a MapPicture>,
}

impl CachedMap {
    pub(super) fn map_id(&self) -> u16 {
        self.key.map_id
    }

    pub(super) fn active(&self, base_frame: u8, over_frame: Option<u8>) -> ActiveMap<'_> {
        ActiveMap {
            generation: self.generation,
            edges: self.key.edges,
            base_frame,
            base: self.base.picture(base_frame),
            belt_generation: self.belts.generation,
            belt_atlas: self.belts.atlas.as_ref(),
            belt_blits: &self.belts.resolved,
            over_frame,
            over: over_frame.and_then(|eff| self.over.as_ref().map(|over| over.picture(eff))),
        }
    }

    pub(super) fn base_size(&self) -> Option<(usize, usize)> {
        self.base
            .frames
            .values()
            .next()
            .map(|picture| (picture.width(), picture.height()))
    }

    pub(super) fn picture_count(&self) -> usize {
        self.base.picture_count()
            + self.over.as_ref().map_or(0, CachedPlane::picture_count)
            + self.belts.picture_count()
    }

    pub(super) fn byte_size(&self) -> usize {
        self.base.byte_size()
            + self.over.as_ref().map_or(0, CachedPlane::byte_size)
            + self.belts.byte_size()
    }
}

pub(super) fn ensure_map<'a>(
    slot: &'a mut Option<CachedMap>,
    next_generation: &mut u64,
    runtime: &Runtime,
    pack: &PackOverlay,
    map_decodes: &mut u64,
) -> Result<ActiveMap<'a>, Unsupported> {
    let map_id = runtime.map_id().0;
    let live = runtime.cram().live;
    let frame = runtime.tile_art_frame();
    let belts = &runtime.map_updates().belt_blits;
    let bounds = runtime.camera().bounds_on(runtime.camera().active_plane());
    let edges = bounds.edges;
    let images = runtime.map_record().map(|record| &record.map_update_images);
    let plan = MapPlan::new(runtime);
    let base_plane = plan
        .validate(frame, belts)
        .map_err(|error| Unsupported::Art(format!("map {map_id:#05x}: {error}")))?;
    let key = MapKey {
        map_id,
        live,
        edges,
        wrapping_extent: (edges == CameraEdges::Wrapping).then_some((bounds.width, bounds.height)),
        base: PlaneKey::from_plane(base_plane, plan.writes, images, pack),
        over: plan
            .priority
            .map(|plane| PlaneKey::from_plane(plane, plan.writes, images, pack)),
        belt: BeltKey::from_plan(&plan, live, images, pack),
        tile_atlas: plan.atlas.clone(),
    };

    let ctx = MapLoadCtx {
        map_id,
        bounds,
        live,
        images,
        pack,
        plan: &plan,
    };

    let needs_reload = slot.as_ref().is_none_or(|cached| cached.key != key);
    if needs_reload {
        let generation = *next_generation;
        *next_generation += 1;
        let base = CachedPlane::new("base", base_plane, frame, &ctx, map_decodes)?;
        let over = plan
            .priority
            .map(|plane| CachedPlane::new("overlay", plane, frame, &ctx, map_decodes))
            .transpose()?;
        let mut cached_belts = CachedBelts::new(generation);
        let base_eff = base_plane.effective_frame(frame);
        cached_belts.ensure(base.picture(base_eff), belts, &ctx, map_decodes)?;
        *slot = Some(CachedMap {
            key,
            generation,
            base,
            over,
            belts: cached_belts,
        });
    }

    let cached = slot.as_mut().expect("cached map ensured");
    let base_frame = cached
        .base
        .ensure_frame("base", base_plane, frame, &ctx, map_decodes)?;
    let over_frame = match (plan.priority, cached.over.as_mut()) {
        (Some(plane), Some(over)) => {
            Some(over.ensure_frame("overlay", plane, frame, &ctx, map_decodes)?)
        }
        _ => None,
    };
    cached
        .belts
        .ensure(cached.base.picture(base_frame), belts, &ctx, map_decodes)?;

    Ok(cached.active(base_frame, over_frame))
}

fn read_map_picture(
    pack: &PackOverlay,
    images: Option<&BTreeMap<String, String>>,
    name: &str,
    wants_live: bool,
    map_decodes: &mut u64,
) -> Result<MapPicture, ArtError> {
    let source = map_image_source(wants_live, images, name);
    let picture = MapPicture::read(pack, source, name)?;
    *map_decodes += 1;
    Ok(picture)
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct StripDescriptor {
    png: String,
    resolved: Option<PathBuf>,
    frame_width: i64,
    frame_height: i64,
    frame_count: Option<u32>,
    line: Option<u8>,
    wants_live: bool,
    temporary: bool,
}

pub(super) struct StripCache {
    strips: SpriteStrips,
    descriptors: BTreeMap<String, StripDescriptor>,
    generation: u64,
}

impl Default for StripCache {
    fn default() -> Self {
        Self {
            strips: SpriteStrips::new(),
            descriptors: BTreeMap::new(),
            generation: 0,
        }
    }
}

impl StripCache {
    pub(super) fn clear(&mut self) {
        self.strips.clear();
        self.descriptors.clear();
        self.generation += 1;
    }

    pub(super) fn len(&self) -> usize {
        self.strips.len()
    }

    pub(super) fn byte_size(&self) -> usize {
        self.strips.byte_size()
    }

    pub(super) fn generation(&self) -> u64 {
        self.generation
    }

    pub(super) fn strips(&self) -> &SpriteStrips {
        &self.strips
    }

    pub(super) fn ensure(
        &mut self,
        runtime: &Runtime,
        pack: &PackOverlay,
        sprites: &[FieldSprite],
        temporary: Option<&TemporarySheets>,
        strip_decodes: &mut u64,
    ) -> Result<(), Unsupported> {
        let live = runtime.cram().live;
        for sprite in sprites {
            if let Some(spec) = temporary.and_then(|table| table.by_sheet_id(&sprite.sheet)) {
                let line = spec.cram_line.filter(|&line| line < 4);
                let desc = StripDescriptor {
                    png: spec.png.clone(),
                    resolved: pack.resolve_asset(&spec.png),
                    frame_width: i64::from(spec.frame_width),
                    frame_height: i64::from(spec.frame_height),
                    frame_count: None,
                    line,
                    wants_live: live && line.is_some(),
                    temporary: true,
                };
                if self.descriptors.get(&sprite.sheet) == Some(&desc)
                    && self.strips.strips.contains_key(&sprite.sheet)
                {
                    continue;
                }
                let strip = load_temporary_strip(pack, spec, live)?;
                *strip_decodes += 1;
                self.strips.strips.insert(sprite.sheet.clone(), strip);
                self.descriptors.insert(sprite.sheet.clone(), desc);
                self.generation += 1;
            } else {
                let sheet = runtime
                    .data()
                    .sheet(&sprite.sheet)
                    .ok_or_else(|| Unsupported::Art(format!("sheet {}", sprite.sheet)))?;
                let line = sheet.cram_line();
                let desc = StripDescriptor {
                    png: sheet.png.clone(),
                    resolved: pack.resolve_asset(&sheet.png),
                    frame_width: i64::from(sheet.frame_width),
                    frame_height: i64::from(sheet.frame_height),
                    frame_count: Some(sheet.frame_count),
                    line,
                    wants_live: live && line.is_some(),
                    temporary: false,
                };
                if self.descriptors.get(&sprite.sheet) == Some(&desc)
                    && self.strips.strips.contains_key(&sprite.sheet)
                {
                    continue;
                }
                let strip = load_sheet_strip(pack, sheet, live)?;
                *strip_decodes += 1;
                self.strips.strips.insert(sprite.sheet.clone(), strip);
                self.descriptors.insert(sprite.sheet.clone(), desc);
                self.generation += 1;
            }
        }
        Ok(())
    }
}
