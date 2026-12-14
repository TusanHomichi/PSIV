//! Explicit memory ceilings, cache accounting and bounded LRU sprite-strip
//! cache for [`super::FieldCanvas`].

use std::collections::BTreeMap;
use std::path::PathBuf;

use psiv_data::PackOverlay;
use psiv_runtime::Runtime;

use super::picture::MIN_PLANE_PICTURE_BYTES;
use crate::field::FieldSprite;
use crate::field::actors::TemporarySheets;
use crate::field::strips::{SpriteStrips, load_sheet_strip, load_temporary_strip};
use crate::software::Unsupported;

/// Explicit byte and entry ceilings enforced by [`super::FieldCanvas`]'s
/// resident map-picture and sprite-strip caches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FieldCanvasBudget {
    /// Maximum resident pixel/tile bytes for a single cached map plane picture.
    /// Must be at least one maximum baked RGBA viewport.
    pub plane_picture_max_bytes: usize,
    /// Maximum total resident bytes across the active map's cached pictures
    /// (base frames, overlay frames and retained patch/belt atlases).
    /// Must be at least `2 * plane_picture_max_bytes`.
    pub map_cache_max_bytes: usize,
    /// Maximum resident bytes retained for inactive sprite strips in the LRU
    /// strip cache.
    pub strip_cache_max_bytes: usize,
    /// Maximum number of sprite strips retained in the LRU strip cache
    /// (active strips required by the current frame are never evicted mid-frame).
    pub strip_cache_max_entries: usize,
}

impl FieldCanvasBudget {
    /// Minimum valid `plane_picture_max_bytes` (one maximum RGBA8 viewport).
    pub const MIN_PLANE_BYTES: usize = MIN_PLANE_PICTURE_BYTES;

    /// Default bounded budget: 1 MiB per map plane, 2.5 MiB total map cache,
    /// 512 KiB / 64 entries for sprite strips — keeping total resident heap
    /// well below the #92 8.0 MiB route bound even on 4096x4096 overworlds.
    pub const DEFAULT: Self = Self {
        plane_picture_max_bytes: 1024 * 1024,
        map_cache_max_bytes: 5 * 512 * 1024,
        strip_cache_max_bytes: 512 * 1024,
        strip_cache_max_entries: 64,
    };

    #[must_use]
    pub const fn is_valid(self) -> bool {
        self.plane_picture_max_bytes >= Self::MIN_PLANE_BYTES
            && match self.plane_picture_max_bytes.checked_mul(2) {
                Some(min_map) => self.map_cache_max_bytes >= min_map,
                None => false,
            }
    }

    pub(super) const fn atlas_max_bytes(self) -> usize {
        let spare = self
            .map_cache_max_bytes
            .saturating_sub(self.plane_picture_max_bytes.saturating_mul(2));
        let per_atlas = spare / 3;
        if per_atlas > 128 * 1024 {
            128 * 1024
        } else {
            per_atlas
        }
    }
}

impl Default for FieldCanvasBudget {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// Named Rust cache residency, explicit ceilings and eviction counters for
/// [`super::FieldCanvas`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FieldCanvasAccounting {
    pub map_bytes: usize,
    pub map_ceiling_bytes: usize,
    pub strip_bytes: usize,
    pub strip_ceiling_bytes: usize,
    pub strip_entries: usize,
    pub strip_ceiling_entries: usize,
    pub buffer_bytes: usize,
    pub total_resident_bytes: usize,
    pub map_frame_evictions: u64,
    pub strip_evictions: u64,
    pub window_reloads: u64,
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
    last_used: BTreeMap<String, u64>,
    use_clock: u64,
    generation: u64,
    pub(super) decodes: u64,
    pub(super) evictions: u64,
}

impl Default for StripCache {
    fn default() -> Self {
        Self {
            strips: SpriteStrips::new(),
            descriptors: BTreeMap::new(),
            last_used: BTreeMap::new(),
            use_clock: 0,
            generation: 0,
            decodes: 0,
            evictions: 0,
        }
    }
}

impl StripCache {
    pub(super) fn clear(&mut self) {
        self.strips.clear();
        self.descriptors.clear();
        self.last_used.clear();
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
        budget: FieldCanvasBudget,
    ) -> Result<(), Unsupported> {
        let live = runtime.cram().live;
        self.use_clock += 1;
        let tick = self.use_clock;
        let result = (|| -> Result<(), Unsupported> {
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
                        self.last_used.insert(sprite.sheet.clone(), tick);
                        continue;
                    }
                    let strip = load_temporary_strip(pack, spec, live)?;
                    self.decodes += 1;
                    self.strips.strips.insert(sprite.sheet.clone(), strip);
                    self.descriptors.insert(sprite.sheet.clone(), desc);
                    self.last_used.insert(sprite.sheet.clone(), tick);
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
                        self.last_used.insert(sprite.sheet.clone(), tick);
                        continue;
                    }
                    let strip = load_sheet_strip(pack, sheet, live)?;
                    self.decodes += 1;
                    self.strips.strips.insert(sprite.sheet.clone(), strip);
                    self.descriptors.insert(sprite.sheet.clone(), desc);
                    self.last_used.insert(sprite.sheet.clone(), tick);
                    self.generation += 1;
                }
            }
            Ok(())
        })();
        let evict_before = if result.is_ok() { tick } else { u64::MAX };
        self.evict_inactive(evict_before, budget);
        result
    }

    pub(super) fn evict_all_to_budget(&mut self, budget: FieldCanvasBudget) {
        self.evict_inactive(u64::MAX, budget);
    }

    fn evict_inactive(&mut self, active_tick: u64, budget: FieldCanvasBudget) {
        while self.byte_size() > budget.strip_cache_max_bytes
            || self.len() > budget.strip_cache_max_entries
        {
            let victim = self
                .last_used
                .iter()
                .filter(|&(_, &used)| used < active_tick)
                .min_by(|(name_a, used_a), (name_b, used_b)| {
                    used_a.cmp(used_b).then_with(|| name_a.cmp(name_b))
                })
                .map(|(name, _)| name.clone());
            let Some(name) = victim else {
                break;
            };
            self.strips.strips.remove(&name);
            self.descriptors.remove(&name);
            self.last_used.remove(&name);
            self.evictions += 1;
        }
    }
}
