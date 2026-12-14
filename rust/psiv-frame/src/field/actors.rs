//! Barrier beams, Eclipse Torch flames (`$338`) and rewritten map NPCs.
//!
//! All field sprite strips pre-render any mirrored frames into the strip PNG
//! (`psiv_data::sprites`), so these actors draw unflipped on the CRAM line
//! their sheet or temporary-object record names (colour 0 transparent when
//! live, baked colours when unlit). Screen geometry uses
//! [`crate::sprites::frame_top_left`].

use std::collections::{BTreeMap, BTreeSet};

use psiv_core::{Camera, Direction, EclipseTorchObject, EclipseTorchSequence};
use psiv_data::color::IndexLayout;
use psiv_data::panel_manifest::{PanelManifest, TemporaryObjectRecord};
use psiv_data::{PRESENTATION_FILE, PackOverlay};
use psiv_runtime::{Runtime, Session};

use crate::animation::FieldAnimation;
#[cfg(test)]
use crate::field::SpriteViewport;
use crate::field::temporary::{
    TemporaryContext, TemporaryDecision, TemporarySheet, plan_temporary_objects,
};
use crate::field::{
    CustomActorSink, CustomPlaceCtx, FieldObject, FieldSprite, RenderMode, viewport_rect,
};
use crate::frame::Rect;
use crate::scene::SceneVisuals;
use crate::software::Unsupported;
use crate::sprites::{
    SpriteSequences, clock_free_frame, frame_top_left, mapping_frame, npc_pixel_position,
    screen_frame_top_left, sequence_frame, sequence_name, sprite_sequences,
};

/// Sheet sequence carrying `FieldObj_BarrierBeam1..4`'s four
/// `FieldObj_Animate2` mappings (`ps4.asm:88830-88855`, `99234`, `100391-100420`).
pub const BEAM_SEQUENCE: &str = "walk_down";

/// US retail Eclipse Torch flame routine (`$04FAE0`, operand at `$0702E6`).
pub const ECLIPSE_TORCH_OBJECT_ID: u16 = 0x0338;

/// US retail Eclipse Torch flame VRAM art tile (operand at `$0702EA`).
pub const ECLIPSE_TORCH_ART_TILE: u16 = 0x03AF;

/// Runtime-owned draw pose for one `FieldObj_BarrierBeam1..4` map object
/// (`ps4.asm:99228-99400`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BeamPose {
    /// Whether render-flag bit 1 is clear.
    pub visible: bool,
    /// Current `FieldObj_Animate2` mapping index (`0..4`).
    pub mapping: u8,
}

/// The beam pose for map-object `slot`, if a `BarrierBeam` actor owns it.
///
/// Returns `None` when `slot` is not driven by a beam actor, and
/// `Some(Err(..))` if a beam actor lacks its mapping state.
#[must_use]
pub fn beam_pose(runtime: &Runtime, slot: usize) -> Option<Result<BeamPose, &'static str>> {
    let actor = runtime
        .bespoke_actors()
        .iter()
        .find(|actor| actor.npc_index() == slot && actor.beam_draw().is_some())?;
    let (visible, _) = actor.beam_draw()?;
    match actor.beam_mapping() {
        Some(mapping) => Some(Ok(BeamPose { visible, mapping })),
        None => Some(Err("missing beam mapping")),
    }
}

/// Strip frame for a barrier beam's runtime mapping index, independent of
/// sequence durations (`FieldObj_Animate2`, `ps4.asm:88830-88855`).
#[must_use]
pub fn beam_frame(sequences: &SpriteSequences, mapping: u8) -> Option<i32> {
    mapping_frame(sequences, BEAM_SEQUENCE, mapping)
}

/// Packed retail strip sequence name for an Eclipse Torch sequence
/// (`$0502C2`: `$050396` fast, `$0503A8` medium, `$0503BA` slow).
#[must_use]
pub const fn eclipse_torch_sequence_name(sequence: EclipseTorchSequence) -> &'static str {
    match sequence {
        EclipseTorchSequence::Fast => "walk_down",
        EclipseTorchSequence::Medium => "walk_up",
        EclipseTorchSequence::Slow => "walk_right",
    }
}

/// Runtime-driven draw decision for one `$338` Eclipse Torch flame.
///
/// No presentation timer drives this path: `mapping` comes from
/// [`EclipseTorchObject::mapping`] and `anchor` is the literal world pixel
/// coordinate from `$0702E4..$07041D`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EclipseTorchDraw {
    pub slot: usize,
    pub object_id: u16,
    pub art_tile: u16,
    pub sequence: &'static str,
    pub mapping: u8,
    pub anchor: (i32, i32),
}

/// Draw decision for one `$338` Eclipse Torch object, or `None` before its
/// first owning object pass or after its exact clear pass (`$04FAE0`).
#[must_use]
pub fn eclipse_torch_draw(object: &EclipseTorchObject) -> Option<EclipseTorchDraw> {
    let spawn = object.spawn();
    Some(EclipseTorchDraw {
        slot: spawn.slot,
        object_id: ECLIPSE_TORCH_OBJECT_ID,
        art_tile: ECLIPSE_TORCH_ART_TILE,
        sequence: eclipse_torch_sequence_name(spawn.sequence),
        mapping: object.mapping()?,
        anchor: (spawn.x, spawn.y),
    })
}

/// Draw decisions for every active Eclipse Torch flame with a built mapping.
pub fn eclipse_torch_draws<'a>(
    objects: impl IntoIterator<Item = &'a EclipseTorchObject>,
) -> Vec<EclipseTorchDraw> {
    objects.into_iter().filter_map(eclipse_torch_draw).collect()
}

/// Strip frame for an Eclipse Torch draw via direct runtime mapping lookup
/// (`FieldObj_Animate2`, `$04472E`), independent of sequence durations.
#[must_use]
pub fn eclipse_torch_frame(sequences: &SpriteSequences, draw: &EclipseTorchDraw) -> Option<i32> {
    mapping_frame(sequences, draw.sequence, draw.mapping)
}

/// Effective VRAM art tile for a rewritten map NPC: an explicit `SetArtTile`
/// override wins over the map record's low 16-bit tile.
///
/// For example, `Event_RanchOwner` rewrites object 0 to `$194` on its record
/// tile `$24D` (not Sekreas `$194/$202`), while `Event_StrippersAppearing`
/// rewrites object 0 to `FieldObj_StripClubCustomer` (`$34C`,
/// `ps4.asm:99915-99948`) on its record tile `$372`.
#[must_use]
pub const fn rewritten_npc_art_tile(override_tile: Option<u16>, record_tile: u32) -> u16 {
    match override_tile {
        Some(tile) => tile,
        None => record_tile as u16,
    }
}

/// A map NPC whose live routine id differs from its map record's `object_id`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RewrittenNpc {
    pub slot: usize,
    pub object_id: u16,
    pub art_tile: u16,
    pub facing: Direction,
    pub anchor: (i32, i32),
}

/// Active map NPCs whose live routine id was rewritten away from their map
/// record, skipping slots already occupied by another custom actor.
#[must_use]
pub fn rewritten_npcs(
    runtime: &Runtime,
    visuals: &SceneVisuals,
    slot_taken: impl Fn(usize) -> bool,
) -> Vec<RewrittenNpc> {
    let Some(record) = runtime.map_record() else {
        return Vec::new();
    };
    runtime
        .map()
        .npcs()
        .iter()
        .enumerate()
        .filter_map(|(slot, npc)| {
            let rec = record.npcs.get(slot)?;
            if !npc.active || npc.id.0 == rec.object_id || slot_taken(slot) {
                return None;
            }
            let art_tile = rewritten_npc_art_tile(visuals.npc_art_tile(slot), rec.art_tile);
            let anchor =
                npc_pixel_position(npc.cell, (i32::from(npc.offset.x), i32::from(npc.offset.y)));
            Some(RewrittenNpc {
                slot,
                object_id: npc.id.0,
                art_tile,
                facing: npc.facing,
                anchor,
            })
        })
        .collect()
}

/// Select the strip frame for a rewritten NPC.
///
/// Never mutates `visuals`. Returns `None` when an authored `playback_sequence`
/// is missing from `sequences`, when an animated playback sequence has no
/// observed start tick for `(npc.slot, npc.object_id, npc.art_tile)` (or
/// `tick < start`), or when a facing sequence animates without a presentation
/// tick.
#[must_use]
pub fn rewritten_npc_frame(
    npc: &RewrittenNpc,
    sequences: &SpriteSequences,
    playback_sequence: Option<&str>,
    playback_once: bool,
    tick: Option<u64>,
    visuals: &SceneVisuals,
) -> Option<i32> {
    match playback_sequence {
        Some(playback) => {
            if !sequences.contains_key(playback) {
                return None;
            }
            if let (Some(start), Some(tick)) = (
                visuals.rewritten_start_for(npc.slot, npc.object_id, npc.art_tile),
                tick,
            ) {
                let age = tick.checked_sub(start)?;
                Some(sequence_frame(sequences, playback, age, playback_once))
            } else {
                clock_free_frame(sequences, playback)
            }
        }
        None => {
            let seq = sequence_name(false, npc.facing);
            match tick {
                Some(tick) => Some(sequence_frame(sequences, seq, tick, playback_once)),
                None => clock_free_frame(sequences, seq),
            }
        }
    }
}

/// Read-only lookup of packed temporary sheets by `(object_id, art_tile)`,
/// implemented by [`TemporarySheets`] for software callers and by the Godot
/// shell's loaded temporary assets.
pub trait TemporarySheetLookup {
    type Sheet<'a>: TemporarySheet
    where
        Self: 'a;

    fn lookup_temporary_sheet(&self, object_id: u16, art_tile: u16) -> Option<Self::Sheet<'_>>;
}

/// Latches rewritten map NPC playback start ticks and records dynamic
/// temporary-node tie-order slots for one observed field step, shared by
/// [`FieldAnimation`] observation, [`crate::presenter::PresentationState`] and
/// `psiv-godot`.
///
/// Honors hidden-screen policy (no latching on title, battle, battle-entry
/// loading, or game-over screens), drawn temporary-object slot precedence,
/// `SetArtTile` overrides, packed temporary sheet availability, `LoadArt`
/// prerequisites, and valid authored `playback_sequence` presence. Never runs
/// during drawing or readback.
pub(crate) fn observe_rewritten_npcs(
    session: &Session,
    animation: &mut FieldAnimation,
    visuals: &mut SceneVisuals,
    sheets: &impl TemporarySheetLookup,
) {
    let runtime = session.runtime();
    if session.title().is_some()
        || session.battle_active()
        || session.game_over_active()
        || runtime.battle_load_view().is_some()
    {
        return;
    }
    let mut claimed_temporary_slots = BTreeSet::new();
    let mut temporary_slots_in_order = Vec::new();
    {
        let ctx = TemporaryContext {
            visuals,
            animation,
            step_frames: runtime.step_frames(),
            sprites_visible: visuals
                .sprites_visible(runtime.scene_event(), runtime.panel_dialogue_mode()),
        };
        for (decision, _) in plan_temporary_objects(
            &ctx,
            |slot| animation.npc(slot).map(|pose| pose.object.anchor),
            |object_id, art_tile| sheets.lookup_temporary_sheet(object_id, art_tile),
        ) {
            if let TemporaryDecision::Draw(draw) = decision {
                claimed_temporary_slots.insert(draw.slot);
                temporary_slots_in_order.push(draw.slot);
            }
        }
    }

    let mut active_playback = Vec::new();
    let mut active_rewritten_slots = Vec::new();
    for npc in rewritten_npcs(runtime, visuals, |slot| {
        claimed_temporary_slots.contains(&slot)
    }) {
        let Some(spec) = sheets.lookup_temporary_sheet(npc.object_id, npc.art_tile) else {
            continue;
        };
        if let Some((rom_addr, tile)) = spec.load_art()
            && !visuals.art_loaded(rom_addr, tile)
        {
            continue;
        }
        if let Some(name) = spec.playback_sequence() {
            if !spec.sequences().contains_key(name) {
                continue;
            }
            active_playback.push((npc.slot, npc.object_id, npc.art_tile));
        }
        active_rewritten_slots.push(npc.slot);
    }

    let mut shadowed_same = BTreeSet::new();
    if let Some(record) = runtime.map_record() {
        for &slot in &claimed_temporary_slots {
            if let (Some(npc), Some(rec)) = (runtime.map().npcs().get(slot), record.npcs.get(slot))
                && npc.active
                && npc.id.0 != rec.object_id
            {
                let art_tile = rewritten_npc_art_tile(visuals.npc_art_tile(slot), rec.art_tile);
                shadowed_same.insert((slot, npc.id.0, art_tile));
            }
        }
    }

    visuals.sync_rewritten_starts(&active_playback, &shadowed_same, animation.tick());

    // Record dynamic temporary-node tie-order ranks during observation (never
    // during draws) in the exact placement order of `sprites_in_viewport`:
    // temporary objects, then rewritten map NPCs, then Eclipse Torch flames.
    let non_field_overlay = session.destination_view().is_some()
        || session.world_map_view().is_some()
        || session
            .flight_view()
            .is_some_and(|flight| flight.caption.is_some() || flight.arrival.is_none());
    let field_visible =
        crate::sprites::FieldSpriteVisibility::resolve(runtime, Some(visuals)).field;
    if !non_field_overlay && field_visible {
        let mut custom_slots = claimed_temporary_slots;
        for slot in temporary_slots_in_order {
            animation.observe_temporary_node(slot);
        }
        for slot in active_rewritten_slots {
            custom_slots.insert(slot);
            animation.observe_temporary_node(slot);
        }
        for draw in eclipse_torch_draws(runtime.eclipse_torch_objects()) {
            if custom_slots.contains(&draw.slot) {
                continue;
            }
            let Some(spec) = sheets.lookup_temporary_sheet(draw.object_id, draw.art_tile) else {
                continue;
            };
            if let Some((rom_addr, tile)) = spec.load_art()
                && !visuals.art_loaded(rom_addr, tile)
            {
                continue;
            }
            if eclipse_torch_frame(spec.sequences(), &draw).is_some() {
                custom_slots.insert(draw.slot);
                animation.observe_temporary_node(draw.slot);
            }
        }
    }
}

/// Synthetic sheet key for a packed temporary sheet `(object_id, art_tile)`.
#[must_use]
pub fn temporary_sheet_id(object_id: u16, art_tile: u16) -> String {
    format!("temporary:{object_id:#06x}:{art_tile:#06x}")
}

/// Pure metadata of one `presentation/panels.json` `temporary_objects` sheet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TemporarySheetSpec {
    pub object_id: u16,
    pub art_tile: u16,
    pub png: String,
    pub frame_width: i32,
    pub frame_height: i32,
    pub origin_x: i32,
    pub origin_y: i32,
    pub sequences: SpriteSequences,
    pub playback_sequence: Option<String>,
    pub playback_once: bool,
    pub load_art: Option<(u32, u16)>,
    /// CRAM line (`0..=3`) when the record names one; `None` for baked-only art.
    pub cram_line: Option<u8>,
}

impl TemporarySheetSpec {
    /// Builds pure sheet metadata from a manifest record, refusing malformed
    /// `load_art` hex fields or non-positive frame dimensions.
    ///
    /// # Errors
    ///
    /// Returns [`Unsupported::Art`] if frame dimensions are non-positive or a
    /// declared `load_art` entry cannot be parsed.
    pub fn from_record(record: &TemporaryObjectRecord) -> Result<Self, Unsupported> {
        if record.frame_width <= 0 || record.frame_height <= 0 {
            return Err(Unsupported::Art(format!(
                "temporary object {:#06x}/{:#05x} invalid frame size {}x{}",
                record.object_id, record.art_tile, record.frame_width, record.frame_height
            )));
        }
        let load_art = match &record.load_art {
            Some(load) => {
                let source = parse_hex(&load.source_rom_addr).ok_or_else(|| {
                    Unsupported::Art(format!(
                        "temporary object {:#06x}/{:#05x} invalid load_art source {:?}",
                        record.object_id, record.art_tile, load.source_rom_addr
                    ))
                })?;
                let tile = parse_hex(&load.destination_tile)
                    .and_then(|tile| u16::try_from(tile).ok())
                    .ok_or_else(|| {
                        Unsupported::Art(format!(
                            "temporary object {:#06x}/{:#05x} invalid load_art tile {:?}",
                            record.object_id, record.art_tile, load.destination_tile
                        ))
                    })?;
                Some((source, tile))
            }
            None => None,
        };
        let sequences = sprite_sequences(record.sequences.iter().map(|(name, sequence)| {
            let frames = sequence
                .frames
                .iter()
                .map(|frame| (frame.index, frame.duration_ticks))
                .collect();
            (name.clone(), frames)
        }));
        let cram_line = match record.layout() {
            Some(IndexLayout::Line(line)) => Some(line),
            _ => None,
        };
        Ok(Self {
            object_id: record.object_id,
            art_tile: record.art_tile,
            png: record.png.clone(),
            frame_width: record.frame_width,
            frame_height: record.frame_height,
            origin_x: record.origin_x,
            origin_y: record.origin_y,
            sequences,
            playback_sequence: record.playback_sequence.clone(),
            playback_once: record.playback_once,
            load_art,
            cram_line,
        })
    }

    /// Stable key matching [`FieldSprite::sheet`].
    #[must_use]
    pub fn sheet_id(&self) -> String {
        temporary_sheet_id(self.object_id, self.art_tile)
    }

    /// Whether the `LoadArt` prerequisite (if any) has been observed in `visuals`.
    #[must_use]
    pub fn art_loaded(&self, visuals: &SceneVisuals) -> bool {
        self.load_art
            .is_none_or(|(rom, tile)| visuals.art_loaded(rom, tile))
    }

    /// Screen rectangle for an actor anchored at `anchor` in map pixels under
    /// `camera`, sharing [`frame_top_left`] with the Godot shell.
    #[must_use]
    pub const fn frame_rect(&self, anchor: (i32, i32), camera: (i32, i32)) -> Rect {
        let (x, y) = frame_top_left((self.origin_x, self.origin_y), anchor);
        Rect::new(
            x - camera.0,
            y - camera.1,
            self.frame_width,
            self.frame_height,
        )
    }

    /// Screen rectangle for an actor anchored at `anchor` in map pixels under
    /// `camera` (clamped or wrapping), sharing [`screen_frame_top_left`].
    #[must_use]
    pub const fn frame_rect_for_camera(&self, anchor: (i32, i32), camera: &Camera) -> Rect {
        let (x, y) = screen_frame_top_left(camera, (self.origin_x, self.origin_y), anchor);
        Rect::new(x, y, self.frame_width, self.frame_height)
    }
}

/// Packed temporary sheets from `presentation/panels.json`, keyed by
/// `(object_id, art_tile)`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TemporarySheets {
    by_key: BTreeMap<(u16, u16), TemporarySheetSpec>,
    by_id: BTreeMap<String, (u16, u16)>,
}

impl TemporarySheets {
    /// Loads `temporary_objects` from `presentation/panels.json` when present.
    ///
    /// # Errors
    ///
    /// Returns [`Unsupported::Art`] if `presentation/panels.json` exists and
    /// fails to parse, has duplicate keys, or carries malformed sheet metadata.
    pub fn load(pack: &PackOverlay) -> Result<Self, Unsupported> {
        if !pack.is_file(PRESENTATION_FILE) {
            return Ok(Self::default());
        }
        let manifest: PanelManifest = pack
            .read_json_data(PRESENTATION_FILE)
            .map_err(|error| Unsupported::Art(format!("{PRESENTATION_FILE}: {error}")))?;
        Self::from_records(&manifest.temporary_objects)
    }

    /// Builds a table from decoded manifest records.
    ///
    /// # Errors
    ///
    /// Returns [`Unsupported::Art`] on malformed metadata or duplicate
    /// `(object_id, art_tile)` keys.
    pub fn from_records(records: &[TemporaryObjectRecord]) -> Result<Self, Unsupported> {
        let mut table = Self::default();
        for record in records {
            let spec = TemporarySheetSpec::from_record(record)?;
            table.insert(spec)?;
        }
        Ok(table)
    }

    /// Builds a table from pre-validated specs (tests and synthetic packs).
    ///
    /// # Errors
    ///
    /// Returns [`Unsupported::Art`] on duplicate `(object_id, art_tile)` keys.
    pub fn from_specs(
        specs: impl IntoIterator<Item = TemporarySheetSpec>,
    ) -> Result<Self, Unsupported> {
        let mut table = Self::default();
        for spec in specs {
            table.insert(spec)?;
        }
        Ok(table)
    }

    fn insert(&mut self, spec: TemporarySheetSpec) -> Result<(), Unsupported> {
        let key = (spec.object_id, spec.art_tile);
        let id = spec.sheet_id();
        if self.by_key.insert(key, spec).is_some() {
            return Err(Unsupported::Art(format!(
                "duplicate temporary object {:#06x}/{:#05x}",
                key.0, key.1
            )));
        }
        self.by_id.insert(id, key);
        Ok(())
    }

    #[must_use]
    pub fn get(&self, object_id: u16, art_tile: u16) -> Option<&TemporarySheetSpec> {
        self.by_key.get(&(object_id, art_tile))
    }

    #[must_use]
    pub fn by_sheet_id(&self, id: &str) -> Option<&TemporarySheetSpec> {
        let key = self.by_id.get(id)?;
        self.by_key.get(key)
    }
}

impl TemporarySheetLookup for TemporarySheets {
    type Sheet<'a> = &'a TemporarySheetSpec;

    fn lookup_temporary_sheet(&self, object_id: u16, art_tile: u16) -> Option<Self::Sheet<'_>> {
        self.get(object_id, art_tile)
    }
}

fn parse_hex(value: &str) -> Option<u32> {
    u32::from_str_radix(value.trim_start_matches("0x"), 16).ok()
}

/// Places every active rewritten map NPC using observed scene visuals and
/// packed temporary sheets, refusing missing sheets, unloaded art, missing
/// playback sequences, unobserved playback history or wrapping seam aliases in
/// strict mode. Presentation skips missing sheets or unloaded art and
/// marks the frame incomplete.
pub(crate) fn place_rewritten_npcs_with_mode(
    runtime: &Runtime,
    tick: Option<u64>,
    place: &CustomPlaceCtx<'_>,
    sink: &mut CustomActorSink,
) -> Result<Vec<FieldSprite>, Unsupported> {
    let mut sprites = Vec::new();
    for npc in rewritten_npcs(runtime, place.visuals, |slot| {
        sink.custom_slots.contains(&slot)
    }) {
        let Some(spec) = place.sheets.get(npc.object_id, npc.art_tile) else {
            match place.mode {
                RenderMode::Strict => {
                    return Err(Unsupported::Sprite(format!(
                        "object {}, which a scene rewrote to {:#06x}/{:#05x}",
                        npc.slot, npc.object_id, npc.art_tile
                    )));
                }
                RenderMode::Presentation => {
                    sink.incomplete = true;
                    continue;
                }
            }
        };
        if !spec.art_loaded(place.visuals) {
            match place.mode {
                RenderMode::Strict => {
                    return Err(Unsupported::Art(format!(
                        "rewritten object {} ({:#06x}/{:#05x}) art not loaded",
                        npc.slot, npc.object_id, npc.art_tile
                    )));
                }
                RenderMode::Presentation => {
                    sink.incomplete = true;
                    continue;
                }
            }
        }
        if let Some(playback) = spec.playback_sequence.as_deref()
            && !spec.sequences.contains_key(playback)
        {
            return Err(Unsupported::Art(format!(
                "rewritten object {} missing playback sequence {playback}",
                npc.slot
            )));
        }
        let frame = rewritten_npc_frame(
            &npc,
            &spec.sequences,
            spec.playback_sequence.as_deref(),
            spec.playback_once,
            tick,
            place.visuals,
        )
        .ok_or_else(|| {
            Unsupported::Sprite(format!(
                "rewritten object {} without observed playback history",
                npc.slot
            ))
        })?;
        let object = FieldObject::RewrittenObject(npc.slot);
        let (rect, seam_fallback) = viewport_rect(
            object,
            place.camera,
            place.viewport,
            (spec.origin_x, spec.origin_y),
            npc.anchor,
            (spec.frame_width, spec.frame_height),
            place.mode,
        )?;
        sink.incomplete |= seam_fallback;
        sink.custom_slots.insert(npc.slot);
        sprites.push(FieldSprite {
            object,
            sheet: spec.sheet_id(),
            frame: Some(frame),
            rect,
        });
    }
    Ok(sprites)
}

/// Places every `$338` Eclipse Torch object with a built runtime mapping,
/// refusing missing `(0x338, 0x3AF)` art, unloaded `LoadArt`, missing
/// mappings, colliding custom slots or wrapping seam aliases.
#[cfg(test)]
pub(crate) fn place_eclipse_torch<'a>(
    objects: impl IntoIterator<Item = &'a EclipseTorchObject>,
    visuals: &SceneVisuals,
    sheets: &TemporarySheets,
    camera: &Camera,
    viewport: SpriteViewport,
    custom_slots: &mut BTreeSet<usize>,
) -> Result<Vec<FieldSprite>, Unsupported> {
    let ctx = CustomPlaceCtx {
        visuals,
        sheets,
        camera,
        viewport,
        mode: RenderMode::Strict,
    };
    let mut sink = CustomActorSink {
        custom_slots: std::mem::take(custom_slots),
        ..CustomActorSink::default()
    };
    let result = place_eclipse_torch_with_mode(objects, &ctx, &mut sink);
    *custom_slots = sink.custom_slots;
    result
}

pub(crate) fn place_eclipse_torch_with_mode<'a>(
    objects: impl IntoIterator<Item = &'a EclipseTorchObject>,
    place: &CustomPlaceCtx<'_>,
    sink: &mut CustomActorSink,
) -> Result<Vec<FieldSprite>, Unsupported> {
    let mut sprites = Vec::new();
    for draw in eclipse_torch_draws(objects) {
        if sink.custom_slots.contains(&draw.slot) {
            return Err(Unsupported::Sprite(format!(
                "eclipse torch slot {} collides with another custom actor",
                draw.slot
            )));
        }
        let Some(spec) = place.sheets.get(draw.object_id, draw.art_tile) else {
            match place.mode {
                RenderMode::Strict => {
                    return Err(Unsupported::Art(format!(
                        "eclipse torch sheet {:#06x}/{:#05x}",
                        draw.object_id, draw.art_tile
                    )));
                }
                RenderMode::Presentation => {
                    sink.incomplete = true;
                    continue;
                }
            }
        };
        if !spec.art_loaded(place.visuals) {
            match place.mode {
                RenderMode::Strict => {
                    return Err(Unsupported::Art(format!(
                        "eclipse torch slot {} art not loaded",
                        draw.slot
                    )));
                }
                RenderMode::Presentation => {
                    sink.incomplete = true;
                    continue;
                }
            }
        }
        let Some(frame) = eclipse_torch_frame(&spec.sequences, &draw) else {
            match place.mode {
                RenderMode::Strict => {
                    return Err(Unsupported::Art(format!(
                        "eclipse torch mapping {} of sequence {}",
                        draw.mapping, draw.sequence
                    )));
                }
                RenderMode::Presentation => {
                    sink.incomplete = true;
                    continue;
                }
            }
        };
        let object = FieldObject::EclipseTorch(draw.slot);
        let (rect, seam_fallback) = viewport_rect(
            object,
            place.camera,
            place.viewport,
            (spec.origin_x, spec.origin_y),
            draw.anchor,
            (spec.frame_width, spec.frame_height),
            place.mode,
        )?;
        sink.incomplete |= seam_fallback;
        sink.custom_slots.insert(draw.slot);
        sprites.push(FieldSprite {
            object,
            sheet: spec.sheet_id(),
            frame: Some(frame),
            rect,
        });
    }
    Ok(sprites)
}

#[cfg(test)]
mod tests;
