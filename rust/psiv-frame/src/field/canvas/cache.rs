//! Bounded decoded map-picture and sprite-strip caches for [`super::FieldCanvas`].
//!
//! Keeps at most one map's cached pictures resident under explicit byte
//! ceilings (`FieldCanvasBudget`) using compact 1-byte indexed pixels,
//! deduplicated 16x16 tiles for large tile-structured maps, and bounded nearby
//! viewport crops for incompressible large maps, with deterministic LRU
//! eviction for inactive art-cycle frames and sprite strips. All decoding,
//! indexed-vs-baked fallback, layout patching, belt resolution and wrapping
//! bounds checks reuse [`psiv_pack::png`], [`crate::indexed`], [`crate::map`]
//! and [`crate::field::strips`].

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use psiv_core::{CameraBounds, CameraEdges};
use psiv_data::PackOverlay;
use psiv_data::mods::ActivePack;
use psiv_pack::png;
use psiv_runtime::Runtime;

use super::FieldViewport;
use super::atlas::{
    CompactAtlas, bpp_for, read_map_asset_bytes, source_is_indexed, validate_and_probe_mode,
};
use super::budget::FieldCanvasBudget;
use super::picture::{CachedPicture, DecodePictureRequest, WindowRect, decode_cached_picture};
use crate::map::{MapPlan, MapPlane, TileAtlas, TileBlit, validate_wrapping_dims};
use crate::software::{ArtError, Unsupported};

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

pub(super) struct MapCounters<'a> {
    pub(super) map_decodes: &'a mut u64,
    pub(super) map_frame_evictions: &'a mut u64,
    pub(super) window_reloads: &'a mut u64,
}

struct MapLoadCtx<'a> {
    map_id: u16,
    bounds: CameraBounds,
    viewport: FieldViewport,
    live: bool,
    images: Option<&'a BTreeMap<String, String>>,
    pack: &'a PackOverlay,
    plan: &'a MapPlan<'a>,
    budget: FieldCanvasBudget,
}

impl MapLoadCtx<'_> {
    fn err(&self, error: ArtError) -> Unsupported {
        Unsupported::Art(format!("map {:#05x}: {error}", self.map_id))
    }

    fn load_patch_atlas(
        &self,
        atlas_name: &str,
        indexed: bool,
        target_dims: (usize, usize),
        writes: &[(u32, u32, u32)],
        map_decodes: &mut u64,
    ) -> Result<(CompactAtlas, Vec<TileBlit>), Unsupported> {
        let tile_atlas = self
            .plan
            .atlas
            .as_ref()
            .ok_or_else(|| self.err(ArtError(format!("{atlas_name}: missing tile offsets"))))?;
        let mut referenced_x = BTreeSet::new();
        for &write in writes {
            let blit = tile_atlas.resolve(write).map_err(|e| self.err(e))?;
            referenced_x.insert(blit.source_x);
        }
        let atlas = CompactAtlas::read(
            self.pack,
            self.images,
            atlas_name,
            indexed,
            tile_atlas.edge() as usize,
            Some(&referenced_x),
            self.budget.atlas_max_bytes(),
        )
        .map_err(|e| self.err(e))?;
        *map_decodes += 1;
        if atlas.is_indexed() != indexed {
            return Err(self.err(ArtError(format!(
                "patch atlas {atlas_name} does not match the map's colours"
            ))));
        }
        let blits = tile_atlas
            .resolve_blits_for_dims(target_dims, (atlas.width(), atlas.height()), writes)
            .map_err(|e| self.err(e))?;
        Ok((atlas, blits))
    }
}

struct CachedFrame {
    picture: CachedPicture,
    last_used: u64,
}

struct CachedPlane {
    indexed: bool,
    patch_atlas: Option<CompactAtlas>,
    frames: BTreeMap<u8, CachedFrame>,
    windowed_frames: BTreeSet<u8>,
}

impl CachedPlane {
    fn new(
        which: &str,
        plane: MapPlane<'_>,
        frame: u8,
        use_tick: u64,
        ctx: &MapLoadCtx<'_>,
        counters: &mut MapCounters<'_>,
    ) -> Result<Self, Unsupported> {
        let active = plane.picture(frame).map_err(|e| ctx.err(e))?;
        let (indexed, expected_indexed) = if active == plane.name {
            (false, None)
        } else {
            let primary_indexed =
                validate_and_probe_mode(ctx.pack, ctx.images, plane.name, ctx.live)
                    .map_err(|e| ctx.err(e))?;
            *counters.map_decodes += 1;
            (primary_indexed, Some(primary_indexed))
        };
        let wants_live = if active == plane.name {
            ctx.live
        } else {
            indexed
        };
        let (source, path, data) = read_map_asset_bytes(ctx.pack, ctx.images, active, wants_live)
            .map_err(|e| ctx.err(e))?;
        let header = png::parse_header(&data)
            .map_err(|error| ctx.err(ArtError(format!("{path}: {}", error.0))))?;
        let resolved_indexed = if let Some(expected) = expected_indexed {
            if source_is_indexed(source, header.colour) != expected {
                return Err(ctx.err(ArtError(format!(
                    "art-cycle frame {active} does not match the map's colours"
                ))));
            }
            expected
        } else {
            source_is_indexed(source, header.colour)
        };
        let (patch_atlas, patch_blits) = if let Some(atlas_name) = plane.patches {
            let (atlas, blits) = ctx.load_patch_atlas(
                atlas_name,
                resolved_indexed,
                (header.width, header.height),
                ctx.plan.writes,
                counters.map_decodes,
            )?;
            (Some(atlas), blits)
        } else {
            (None, Vec::new())
        };
        let mismatch = format!("art-cycle frame {active} does not match the map's colours");
        let picture = decode_cached_picture(DecodePictureRequest {
            source,
            path,
            data: &data,
            expected_indexed,
            mode_mismatch_error: &mismatch,
            patch_atlas: patch_atlas.as_ref(),
            patch_blits: &patch_blits,
            viewport: ctx.viewport,
            edges: ctx.bounds.edges,
            plane_budget: ctx.budget.plane_picture_max_bytes,
            allow_tiling: true,
        })
        .map_err(|e| ctx.err(e))?;
        *counters.map_decodes += 1;
        validate_wrapping_dims(
            ctx.map_id,
            which,
            (picture.width(), picture.height()),
            ctx.bounds,
        )?;

        let keep_patch = (!plane.cycle.is_empty() || picture.is_windowed())
            && patch_atlas
                .as_ref()
                .is_some_and(|atlas| atlas.byte_size() <= ctx.budget.atlas_max_bytes());
        let eff = plane.effective_frame(frame);
        let mut windowed_frames = BTreeSet::new();
        if picture.is_windowed() {
            windowed_frames.insert(eff);
        }
        let mut frames = BTreeMap::new();
        frames.insert(
            eff,
            CachedFrame {
                picture,
                last_used: use_tick,
            },
        );
        Ok(Self {
            indexed: resolved_indexed,
            patch_atlas: if keep_patch { patch_atlas } else { None },
            frames,
            windowed_frames,
        })
    }

    fn ensure_frame(
        &mut self,
        which: &str,
        plane: MapPlane<'_>,
        frame: u8,
        use_tick: u64,
        ctx: &MapLoadCtx<'_>,
        counters: &mut MapCounters<'_>,
    ) -> Result<u8, Unsupported> {
        let eff = plane.effective_frame(frame);
        let reloading_window = match self.frames.get_mut(&eff) {
            Some(cached) if cached.picture.covers(ctx.viewport, ctx.bounds.edges) => {
                cached.last_used = use_tick;
                return Ok(eff);
            }
            Some(_) => true,
            None => false,
        };
        let active = plane.picture(frame).map_err(|e| ctx.err(e))?;
        let (source, path, data) = read_map_asset_bytes(ctx.pack, ctx.images, active, self.indexed)
            .map_err(|e| ctx.err(e))?;
        let header = png::parse_header(&data)
            .map_err(|error| ctx.err(ArtError(format!("{path}: {}", error.0))))?;
        if source_is_indexed(source, header.colour) != self.indexed {
            return Err(ctx.err(ArtError(format!(
                "art-cycle frame {active} does not match the map's colours"
            ))));
        }
        let mut transient_patch: Option<CompactAtlas> = None;
        let mut window_filtered_patch = false;
        let resolved_blits: Vec<TileBlit>;
        let patch_ref: Option<&CompactAtlas> = if let Some(atlas_name) = plane.patches {
            if let Some(atlas) = self.patch_atlas.as_ref() {
                let tile_atlas = ctx.plan.atlas.as_ref().ok_or_else(|| {
                    ctx.err(ArtError(format!("{atlas_name}: missing tile offsets")))
                })?;
                resolved_blits = tile_atlas
                    .resolve_blits_for_dims(
                        (header.width, header.height),
                        (atlas.width(), atlas.height()),
                        ctx.plan.writes,
                    )
                    .map_err(|e| ctx.err(e))?;
                Some(atlas)
            } else if reloading_window {
                window_filtered_patch = true;
                let tile_atlas = ctx.plan.atlas.as_ref().ok_or_else(|| {
                    ctx.err(ArtError(format!("{atlas_name}: missing tile offsets")))
                })?;
                let window = WindowRect::plan(
                    header.width,
                    header.height,
                    bpp_for(self.indexed),
                    ctx.budget.plane_picture_max_bytes,
                    ctx.viewport,
                    ctx.bounds.edges,
                );
                let mut window_writes = Vec::new();
                for &write in ctx.plan.writes {
                    let blit = tile_atlas.resolve(write).map_err(|e| ctx.err(e))?;
                    if window.intersects_rect(
                        header.width,
                        header.height,
                        blit.x as usize,
                        blit.y as usize,
                        blit.edge as usize,
                        blit.edge as usize,
                    ) {
                        window_writes.push(write);
                    }
                }
                if window_writes.is_empty() {
                    resolved_blits = Vec::new();
                    None
                } else {
                    let (atlas, blits) = ctx.load_patch_atlas(
                        atlas_name,
                        self.indexed,
                        (header.width, header.height),
                        &window_writes,
                        counters.map_decodes,
                    )?;
                    transient_patch = Some(atlas);
                    resolved_blits = blits;
                    transient_patch.as_ref()
                }
            } else {
                let (atlas, blits) = ctx.load_patch_atlas(
                    atlas_name,
                    self.indexed,
                    (header.width, header.height),
                    ctx.plan.writes,
                    counters.map_decodes,
                )?;
                transient_patch = Some(atlas);
                resolved_blits = blits;
                transient_patch.as_ref()
            }
        } else {
            resolved_blits = Vec::new();
            None
        };
        let allow_tiling = !reloading_window && !self.windowed_frames.contains(&eff);
        let mismatch = format!("art-cycle frame {active} does not match the map's colours");
        let picture = decode_cached_picture(DecodePictureRequest {
            source,
            path,
            data: &data,
            expected_indexed: Some(self.indexed),
            mode_mismatch_error: &mismatch,
            patch_atlas: patch_ref,
            patch_blits: &resolved_blits,
            viewport: ctx.viewport,
            edges: ctx.bounds.edges,
            plane_budget: ctx.budget.plane_picture_max_bytes,
            allow_tiling,
        })
        .map_err(|e| ctx.err(e))?;
        *counters.map_decodes += 1;
        if reloading_window {
            *counters.window_reloads += 1;
        }
        validate_wrapping_dims(
            ctx.map_id,
            which,
            (picture.width(), picture.height()),
            ctx.bounds,
        )?;
        if picture.is_windowed() {
            self.windowed_frames.insert(eff);
        }
        if let Some(atlas) = transient_patch
            && !window_filtered_patch
            && (!plane.cycle.is_empty() || picture.is_windowed())
            && atlas.byte_size() <= ctx.budget.atlas_max_bytes()
        {
            self.patch_atlas = Some(atlas);
        }
        self.frames.insert(
            eff,
            CachedFrame {
                picture,
                last_used: use_tick,
            },
        );
        Ok(eff)
    }

    fn picture(&self, effective_frame: u8) -> &CachedPicture {
        &self
            .frames
            .get(&effective_frame)
            .expect("effective frame ensured before lookup")
            .picture
    }

    fn picture_count(&self) -> usize {
        self.frames.len() + usize::from(self.patch_atlas.is_some())
    }

    fn byte_size(&self) -> usize {
        let frames: usize = self.frames.values().map(|f| f.picture.byte_size()).sum();
        let patch = self.patch_atlas.as_ref().map_or(0, CompactAtlas::byte_size);
        frames + patch
    }

    fn oldest_inactive(&self, active_frame: Option<u8>) -> Option<(u8, u64)> {
        self.frames
            .iter()
            .filter(|&(&frame_id, _)| Some(frame_id) != active_frame)
            .min_by_key(|&(&frame_id, cached)| (cached.last_used, frame_id))
            .map(|(&frame_id, cached)| (frame_id, cached.last_used))
    }
}

struct CachedBelts {
    atlas: Option<CompactAtlas>,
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
        base_dims: (usize, usize),
        belts: &[(u32, u32, u32)],
        use_tick: u64,
        ctx: &MapLoadCtx<'_>,
        map_decodes: &mut u64,
    ) -> Result<Option<CompactAtlas>, Unsupported> {
        if belts.is_empty() {
            if !self.raw_writes.is_empty() || !self.resolved.is_empty() {
                self.raw_writes.clear();
                self.resolved.clear();
            }
            return Ok(None);
        }
        if let Some(atlas) = self.atlas.as_mut()
            && self.base_dims == base_dims
            && self.raw_writes.as_slice() == belts
        {
            atlas.touch_blits(&self.resolved, use_tick);
            return Ok(None);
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
        let mut referenced_x = BTreeSet::new();
        for &write in belts {
            let blit = tile_atlas.resolve(write).map_err(|e| ctx.err(e))?;
            referenced_x.insert(blit.source_x);
        }
        if let Some(atlas) = self.atlas.as_mut() {
            let candidate = tile_atlas
                .resolve_blits_for_dims(base_dims, (atlas.width(), atlas.height()), belts)
                .map_err(|e| ctx.err(e))?;
            if atlas.covers_blits(&candidate) {
                atlas.touch_blits(&candidate, use_tick);
                self.raw_writes.clear();
                self.raw_writes.extend_from_slice(belts);
                self.base_dims = base_dims;
                self.resolved = candidate;
                return Ok(None);
            }
        }
        let atlas_budget = ctx.budget.atlas_max_bytes();
        let mut source = CompactAtlas::read(
            ctx.pack,
            ctx.images,
            belt_name,
            ctx.live,
            tile_atlas.edge() as usize,
            Some(&referenced_x),
            atlas_budget,
        )
        .map_err(|e| ctx.err(e))?;
        *map_decodes += 1;
        let resolved = tile_atlas
            .resolve_blits_for_dims(base_dims, (source.width(), source.height()), belts)
            .map_err(|e| ctx.err(e))?;
        let transient = if source.byte_size() <= atlas_budget {
            if let Some(existing) = self.atlas.as_mut() {
                if let Err(mut unmerged) =
                    existing.merge_sparse(source, &referenced_x, use_tick, atlas_budget)
                {
                    unmerged.touch_blits(&resolved, use_tick);
                    self.atlas = Some(unmerged);
                }
            } else {
                source.touch_blits(&resolved, use_tick);
                self.atlas = Some(source);
            }
            None
        } else {
            self.atlas = None;
            Some(source)
        };
        self.raw_writes.clear();
        self.raw_writes.extend_from_slice(belts);
        self.base_dims = base_dims;
        self.resolved = resolved;
        Ok(transient)
    }

    fn picture_count(&self) -> usize {
        usize::from(self.atlas.is_some())
    }

    fn byte_size(&self) -> usize {
        self.atlas.as_ref().map_or(0, CompactAtlas::byte_size)
    }
}

pub(super) struct CachedMap {
    key: MapKey,
    pub(super) generation: u64,
    use_clock: u64,
    base: CachedPlane,
    over: Option<CachedPlane>,
    belts: CachedBelts,
}

pub(super) struct EnsuredMap {
    pub(super) base_frame: u8,
    pub(super) over_frame: Option<u8>,
    pub(super) transient_belts: Option<CompactAtlas>,
}

pub(super) struct ActiveMap<'a> {
    pub(super) generation: u64,
    pub(super) edges: CameraEdges,
    pub(super) base_frame: u8,
    pub(super) base: &'a CachedPicture,
    pub(super) belt_generation: u64,
    pub(super) belt_atlas: Option<&'a CompactAtlas>,
    pub(super) belt_blits: &'a [TileBlit],
    pub(super) over_frame: Option<u8>,
    pub(super) over: Option<&'a CachedPicture>,
}

impl CachedMap {
    pub(super) fn map_id(&self) -> u16 {
        self.key.map_id
    }

    pub(super) fn active<'a>(
        &'a self,
        base_frame: u8,
        over_frame: Option<u8>,
        transient_belts: Option<&'a CompactAtlas>,
    ) -> ActiveMap<'a> {
        ActiveMap {
            generation: self.generation,
            edges: self.key.edges,
            base_frame,
            base: self.base.picture(base_frame),
            belt_generation: self.belts.generation,
            belt_atlas: transient_belts.or(self.belts.atlas.as_ref()),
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
            .map(|frame| (frame.picture.width(), frame.picture.height()))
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

    fn evict_frames_to_budget(
        &mut self,
        active_base: Option<u8>,
        active_over: Option<u8>,
        max_bytes: usize,
        evictions: &mut u64,
    ) {
        while self.byte_size() > max_bytes {
            let base_cand = self.base.oldest_inactive(active_base);
            let over_cand = self
                .over
                .as_ref()
                .and_then(|over| over.oldest_inactive(active_over));
            match (base_cand, over_cand) {
                (Some((bf, bt)), Some((of, ot))) => {
                    if bt <= ot {
                        self.base.frames.remove(&bf);
                    } else if let Some(over) = self.over.as_mut() {
                        over.frames.remove(&of);
                    }
                    *evictions += 1;
                }
                (Some((bf, _)), None) => {
                    self.base.frames.remove(&bf);
                    *evictions += 1;
                }
                (None, Some((of, _))) => {
                    if let Some(over) = self.over.as_mut() {
                        over.frames.remove(&of);
                    }
                    *evictions += 1;
                }
                (None, None) => break,
            }
        }
    }
}

pub(super) fn ensure_map(
    slot: &mut Option<CachedMap>,
    next_generation: &mut u64,
    runtime: &Runtime,
    pack: &PackOverlay,
    viewport: FieldViewport,
    budget: FieldCanvasBudget,
    counters: &mut MapCounters<'_>,
) -> Result<EnsuredMap, Unsupported> {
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
        viewport,
        live,
        images,
        pack,
        plan: &plan,
        budget,
    };

    let needs_reload = slot.as_ref().is_none_or(|cached| cached.key != key);
    let (base_frame, over_frame, transient_belts) = if needs_reload {
        // Release the previous map before allocating the new one so peak
        // resident heap never holds two maps simultaneously.
        *slot = None;
        let generation = *next_generation;
        *next_generation += 1;
        let use_tick = 1;
        let base = CachedPlane::new("base", base_plane, frame, use_tick, &ctx, counters)?;
        let over = plan
            .priority
            .map(|plane| CachedPlane::new("overlay", plane, frame, use_tick, &ctx, counters))
            .transpose()?;
        let mut cached_belts = CachedBelts::new(generation);
        let base_frame = base_plane.effective_frame(frame);
        let over_frame = plan.priority.map(|plane| plane.effective_frame(frame));
        let base_pic = base.picture(base_frame);
        let transient_belts = cached_belts.ensure(
            (base_pic.width(), base_pic.height()),
            belts,
            use_tick,
            &ctx,
            counters.map_decodes,
        )?;
        let mut map = CachedMap {
            key,
            generation,
            use_clock: use_tick,
            base,
            over,
            belts: cached_belts,
        };
        map.evict_frames_to_budget(
            Some(base_frame),
            over_frame,
            budget.map_cache_max_bytes,
            counters.map_frame_evictions,
        );
        *slot = Some(map);
        (base_frame, over_frame, transient_belts)
    } else {
        let cached = slot.as_mut().expect("cached map ensured");
        cached.use_clock += 1;
        let use_tick = cached.use_clock;
        let mut active_base = None;
        let mut active_over = None;
        let result = (|| -> Result<(u8, Option<u8>, Option<CompactAtlas>), Unsupported> {
            let base_frame = cached
                .base
                .ensure_frame("base", base_plane, frame, use_tick, &ctx, counters)?;
            active_base = Some(base_frame);
            let over_frame = match (plan.priority, cached.over.as_mut()) {
                (Some(plane), Some(over)) => {
                    let eff =
                        over.ensure_frame("overlay", plane, frame, use_tick, &ctx, counters)?;
                    active_over = Some(eff);
                    Some(eff)
                }
                _ => None,
            };
            let base_pic = cached.base.picture(base_frame);
            let base_dims = (base_pic.width(), base_pic.height());
            let transient_belts =
                cached
                    .belts
                    .ensure(base_dims, belts, use_tick, &ctx, counters.map_decodes)?;
            Ok((base_frame, over_frame, transient_belts))
        })();
        cached.evict_frames_to_budget(
            active_base,
            active_over,
            budget.map_cache_max_bytes,
            counters.map_frame_evictions,
        );
        result?
    };

    Ok(EnsuredMap {
        base_frame,
        over_frame,
        transient_belts,
    })
}
