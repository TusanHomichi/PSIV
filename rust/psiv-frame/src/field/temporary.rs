//! Shared engine-independent draw decisions for ordinary scene-created
//! temporary field objects (`SceneOp::CreateFieldObject`,
//! `SceneOp::ObjectAnimation`, and `ObjectOp::Spawn`). The live field canvas
//! and the exact software layer use the same observed [`SceneVisuals`].
//!
//! Temporary objects are keyed by their scene slot in
//! [`SceneVisuals::temporary_draws`], resolved against packed temporary sheets
//! (`presentation/panels.json`, [`TemporarySheets`](crate::field::actors::TemporarySheets)) by `(object_id, art_tile)`.
//! Every placement, playback, `$124` moving-platform layer, absence and
//! pooled-node visibility decision lives here so Godot and software never
//! diverge.

#[cfg(test)]
use std::collections::BTreeSet;
use std::rc::Rc;

#[cfg(test)]
use psiv_core::Camera;
use psiv_core::{ScriptedActor, StepFrames};
use psiv_runtime::Runtime;

use crate::animation::FieldAnimation;
#[cfg(test)]
use crate::field::SpriteViewport;
use crate::field::actors::TemporarySheetSpec;
#[cfg(test)]
use crate::field::actors::TemporarySheets;
use crate::field::{
    CustomActorSink, CustomPlaceCtx, FieldObject, FieldSprite, RenderMode, viewport_rect,
};
use crate::scene::{SceneVisuals, TemporaryObject};
use crate::software::Unsupported;
use crate::sprites::{SpriteSequences, npc_pixel_position, sequence_frame, sequence_name};

/// Retail `FieldObjectsJmpTbl` offset for Vahal Fort / Weapon Plant moving
/// platforms (`Event_VahFortMovingPlatform1..6`, `$06C494`, `#99`).
pub const MOVING_PLATFORM_OBJECT_ID: u16 = 0x0124;

/// Default Godot z-index for ordinary field actors (party, followers, NPCs,
/// rewritten NPCs, Eclipse Torch flames and non-platform temporary objects).
pub const ACTOR_Z_INDEX: i32 = 5;

/// Godot z-index for `$124` moving platforms, riding under the party and
/// followers (`ACTOR_Z_INDEX`) and above the map and conveyor belts (`0..=1`).
pub const MOVING_PLATFORM_Z_INDEX: i32 = 4;

/// Draw layer for a temporary field actor relative to ordinary field actors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TemporaryLayer {
    /// `$124` moving platforms: below party and followers, above map and belts.
    BelowActors,
    /// Ordinary temporary field actors: on the shared actor plane.
    Actors,
}

impl TemporaryLayer {
    /// Draw layer for a temporary object with `object_id`.
    #[must_use]
    pub const fn for_object(object_id: u16) -> Self {
        if object_id == MOVING_PLATFORM_OBJECT_ID {
            Self::BelowActors
        } else {
            Self::Actors
        }
    }

    /// Godot `z_index` for this layer.
    #[must_use]
    pub const fn z_index(self) -> i32 {
        match self {
            Self::BelowActors => MOVING_PLATFORM_Z_INDEX,
            Self::Actors => ACTOR_Z_INDEX,
        }
    }
}

/// Metadata of one packed temporary sheet, independent of how a caller loads
/// textures or decoded strips.
pub trait TemporarySheet {
    fn sequences(&self) -> &SpriteSequences;
    fn playback_sequence(&self) -> Option<&str>;
    fn playback_once(&self) -> bool;
    fn load_art(&self) -> Option<(u32, u16)>;
}

impl TemporarySheet for TemporarySheetSpec {
    fn sequences(&self) -> &SpriteSequences {
        &self.sequences
    }

    fn playback_sequence(&self) -> Option<&str> {
        self.playback_sequence.as_deref()
    }

    fn playback_once(&self) -> bool {
        self.playback_once
    }

    fn load_art(&self) -> Option<(u32, u16)> {
        self.load_art
    }
}

impl<T: TemporarySheet + ?Sized> TemporarySheet for &T {
    fn sequences(&self) -> &SpriteSequences {
        (**self).sequences()
    }

    fn playback_sequence(&self) -> Option<&str> {
        (**self).playback_sequence()
    }

    fn playback_once(&self) -> bool {
        (**self).playback_once()
    }

    fn load_art(&self) -> Option<(u32, u16)> {
        (**self).load_art()
    }
}

impl<T: TemporarySheet + ?Sized> TemporarySheet for Rc<T> {
    fn sequences(&self) -> &SpriteSequences {
        (**self).sequences()
    }

    fn playback_sequence(&self) -> Option<&str> {
        (**self).playback_sequence()
    }

    fn playback_once(&self) -> bool {
        (**self).playback_once()
    }

    fn load_art(&self) -> Option<(u32, u16)> {
        (**self).load_art()
    }
}

/// Why a temporary object slot does not draw a packed temporary sheet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TemporaryAbsence {
    /// Its non-persistent lifetime reached zero (`frames_left == 0`).
    Expired,
    /// Its declared `LoadArt` prerequisite has not been observed yet.
    ArtNotLoaded { rom_addr: u32, tile: u16 },
    /// Neither `destination`, live cast actor, nor map-object base gave an anchor.
    NoPosition,
    /// No packed temporary sheet exists for `(object_id, art_tile)`.
    MissingSheet,
}

/// Result of resolving a temporary object's strip frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TemporaryPlayback {
    /// Selected strip frame index (`0` if the chosen sequence is absent).
    pub frame: i32,
    /// Set when an authored `playback_sequence` was selected (no higher-priority
    /// facing/walk/cast sequence matched) while missing from `sequences`.
    pub missing_playback_sequence: Option<String>,
}

/// Resolved draw parameters for one temporary field actor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TemporaryDraw {
    pub slot: usize,
    pub object_id: u16,
    pub art_tile: u16,
    /// Strip frame selected by [`resolve_temporary_frame`].
    pub frame: i32,
    /// Present when an authored `playback_sequence` was selected while missing
    /// from the sheet's sequences (Godot uses frame 0; software refuses).
    pub missing_playback_sequence: Option<String>,
    /// Anchor in map pixels ([`temporary_anchor`]).
    pub anchor: (i32, i32),
    /// Draw layer (`$124` moving platforms ride below ordinary actors).
    pub layer: TemporaryLayer,
    /// Whether field sprites are currently visible ([`SceneVisuals::sprites_visible`]).
    pub visible: bool,
}

/// Complete engine-independent draw decision for one slot in
/// [`SceneVisuals::temporary_draws`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TemporaryDecision {
    /// Draw the packed temporary sheet on a temporary sprite node and suppress
    /// any underlying map NPC in `slot`.
    Draw(TemporaryDraw),
    /// No packed temporary sheet exists, but `slot` has a map NPC node: the
    /// Godot shell falls back to driving that map NPC node on `"idle_down"` at
    /// `tick`, optionally moving it to `destination`, without claiming `slot`
    /// as a custom actor. Software refuses this fallback because temporary art
    /// is missing from the pack.
    FallbackMapNpc {
        slot: usize,
        object_id: u16,
        art_tile: u16,
        sequence: &'static str,
        tick: u64,
        destination: Option<(i32, i32)>,
    },
    /// Do not draw a temporary sprite for this slot.
    Absent {
        slot: usize,
        object_id: u16,
        art_tile: u16,
        reason: TemporaryAbsence,
    },
}

/// Anchor in map pixels for a temporary object, shared by Godot and software.
///
/// Precedence matches the cartridge and Godot shell:
/// 1. Explicit `object.destination` (`CreateFieldObject`, `SetObjectDestination`,
///    `StepFieldObject`, `WalkObject`, `DriftObject`).
/// 2. Live scripted cast actor (`ObjectOp::Spawn` while the scene runs).
/// 3. Map-object base anchor at `slot` from the last map rebuild.
#[must_use]
pub fn temporary_anchor(
    object: &TemporaryObject,
    actor: Option<&ScriptedActor>,
    step_frames: StepFrames,
    map_base: Option<(i32, i32)>,
) -> Option<(i32, i32)> {
    if let Some(position) = object.destination {
        return Some(position);
    }
    if let Some(actor) = actor {
        return Some(npc_pixel_position(
            actor.cell,
            actor.render_offset_16ths(step_frames),
        ));
    }
    map_base
}

/// Resolves a temporary object's strip frame from its facing word, walk state,
/// live cast actor, authored playback sequence, or `"idle_down"` fallback.
///
/// Priority:
/// 1. `object.facing_word` (`walk_facing_0xXX`) if present in `sequences` (at `tick`)
/// 2. `object.walk_dir` at its movement phase for a script-move NPC,
///    otherwise at `tick` (`walk_*` during the walk, `idle_*` at rest)
/// 3. `actor` (only when `object.destination.is_none()`) if present (at `tick`)
/// 4. Authored `playback` sequence (at activity-gated `object.elapsed`)
/// 5. `"idle_down"` fallback (at `tick`)
#[must_use]
pub fn resolve_temporary_frame(
    object: &TemporaryObject,
    actor: Option<&ScriptedActor>,
    sequences: &SpriteSequences,
    playback: Option<&str>,
    once: bool,
    tick: u64,
) -> TemporaryPlayback {
    let facing = object
        .facing_word
        .map(|word| format!("walk_facing_0x{word:02X}"));
    let selected = facing
        .as_deref()
        .filter(|name| sequences.contains_key(*name))
        .map(|name| (name, tick))
        .or_else(|| {
            let dir = object.walk_dir?;
            let age = object.script_move_age;
            let name = sequence_name(object.is_walking() || age.is_some(), dir);
            let (frames, _) = sequences.get(name)?;
            // FieldObj_Move resets an idle mapping to index 0, duration 1.
            // FieldObj_Animate2 consumes that tick and advances to entry 1
            // on the first moving update (ps4.asm:93403-93404,88830-88855).
            let phase = age.map_or(tick, |age| {
                age + frames
                    .first()
                    .map_or(0, |(_, duration)| u64::from(*duration))
            });
            Some((name, phase))
        })
        .or_else(|| {
            actor
                .filter(|_| object.destination.is_none())
                .map(|actor| sequence_name(actor.is_walking(), actor.facing))
                .filter(|name| sequences.contains_key(*name))
                .map(|name| (name, tick))
        });
    let (name, age, missing_playback_sequence) = match (selected, playback) {
        (Some((name, age)), _) => (name, age, None),
        (None, Some(name)) => {
            let missing = (!sequences.contains_key(name)).then(|| name.to_owned());
            (name, object.elapsed, missing)
        }
        (None, None) => ("idle_down", tick, None),
    };
    TemporaryPlayback {
        frame: sequence_frame(sequences, name, age, once),
        missing_playback_sequence,
    }
}

/// Strip frame index for a temporary object, shared with
/// [`FieldAnimation::temporary_frame`].
#[must_use]
pub fn temporary_frame(
    object: &TemporaryObject,
    actor: Option<&ScriptedActor>,
    sequences: &SpriteSequences,
    playback: Option<&str>,
    once: bool,
    tick: u64,
) -> i32 {
    resolve_temporary_frame(object, actor, sequences, playback, once, tick).frame
}

/// Whether a pooled temporary sprite node for a slot should be visible this
/// frame: field sprites must be visible and the slot must be claimed by an
/// active custom actor (temporary object, rewritten NPC, or Eclipse Torch).
#[must_use]
pub const fn temporary_node_visible(scene_sprites_visible: bool, slot_claimed: bool) -> bool {
    scene_sprites_visible && slot_claimed
}

/// Shared read-only field context for evaluating temporary field-object draws.
#[derive(Debug, Clone, Copy)]
pub struct TemporaryContext<'a> {
    pub visuals: &'a SceneVisuals,
    pub animation: &'a FieldAnimation,
    pub step_frames: StepFrames,
    pub sprites_visible: bool,
}

/// Evaluates the draw decision for one slot in [`SceneVisuals::temporary_draws`].
#[must_use]
pub fn decide_temporary_object<S: TemporarySheet>(
    ctx: &TemporaryContext<'_>,
    slot: usize,
    object: &TemporaryObject,
    map_base: Option<(i32, i32)>,
    sheet: Option<&S>,
) -> TemporaryDecision {
    let Some(sheet) = sheet else {
        if map_base.is_some() {
            return TemporaryDecision::FallbackMapNpc {
                slot,
                object_id: object.object_id,
                art_tile: object.art_tile,
                sequence: "idle_down",
                tick: ctx.animation.tick(),
                destination: object.destination,
            };
        }
        let reason = if object.frames_left == 0 {
            TemporaryAbsence::Expired
        } else {
            TemporaryAbsence::MissingSheet
        };
        return TemporaryDecision::Absent {
            slot,
            object_id: object.object_id,
            art_tile: object.art_tile,
            reason,
        };
    };
    if object.frames_left == 0 {
        return TemporaryDecision::Absent {
            slot,
            object_id: object.object_id,
            art_tile: object.art_tile,
            reason: TemporaryAbsence::Expired,
        };
    }
    if let Some((rom_addr, tile)) = sheet.load_art()
        && !ctx.visuals.art_loaded(rom_addr, tile)
    {
        return TemporaryDecision::Absent {
            slot,
            object_id: object.object_id,
            art_tile: object.art_tile,
            reason: TemporaryAbsence::ArtNotLoaded { rom_addr, tile },
        };
    }
    let actor = ctx.animation.cast_actor(slot);
    let Some(anchor) = temporary_anchor(object, actor, ctx.step_frames, map_base) else {
        return TemporaryDecision::Absent {
            slot,
            object_id: object.object_id,
            art_tile: object.art_tile,
            reason: TemporaryAbsence::NoPosition,
        };
    };
    let playback = resolve_temporary_frame(
        object,
        actor,
        sheet.sequences(),
        sheet.playback_sequence(),
        sheet.playback_once(),
        ctx.animation.tick(),
    );
    TemporaryDecision::Draw(TemporaryDraw {
        slot,
        object_id: object.object_id,
        art_tile: object.art_tile,
        frame: playback.frame,
        missing_playback_sequence: playback.missing_playback_sequence,
        anchor,
        layer: TemporaryLayer::for_object(object.object_id),
        visible: ctx.sprites_visible,
    })
}

/// Evaluates draw decisions for every slot in [`SceneVisuals::temporary_draws`]
/// in deterministic slot order, pairing each decision with its looked-up sheet
/// handle so callers do not repeat lookups.
pub fn plan_temporary_objects<S: TemporarySheet>(
    ctx: &TemporaryContext<'_>,
    mut map_base: impl FnMut(usize) -> Option<(i32, i32)>,
    mut sheet: impl FnMut(u16, u16) -> Option<S>,
) -> Vec<(TemporaryDecision, Option<S>)> {
    ctx.visuals
        .temporary_draws()
        .iter()
        .map(|(&slot, object)| {
            let found = sheet(object.object_id, object.art_tile);
            let decision =
                decide_temporary_object(ctx, slot, object, map_base(slot), found.as_ref());
            (decision, found)
        })
        .collect()
}

/// Guards observed software draws against missing, stale or out-of-sync
/// scene-created field-object history. Never loosens ordinary unobserved
/// refusals (`visuals.is_none()`).
pub(crate) fn temporary_history_refusal(
    scene_created_field_objects: bool,
    animation: Option<&FieldAnimation>,
    visuals: Option<&SceneVisuals>,
) -> Option<String> {
    let Some(scene) = visuals else {
        return scene_created_field_objects.then(|| "scene-created field objects".to_owned());
    };
    let Some(animation) = animation else {
        return (scene_created_field_objects || !scene.temporary_draws().is_empty())
            .then(|| "scene-created field objects without playback history".to_owned());
    };
    if scene.reloads_seen() < animation.field_reloads_seen {
        return Some("scene visuals that missed a field reload".to_owned());
    }
    if scene.resets_seen() < animation.scene_resets_seen {
        return Some("scene visuals that missed a scene reset".to_owned());
    }
    if scene.scene_creations_seen() < animation.scene_creations_seen
        || scene.temporary_ops_seen() < animation.temporary_ops_seen
    {
        return Some("scene-created field objects out of sync with scene visuals".to_owned());
    }
    if scene_created_field_objects {
        if animation.scene_objects_unobserved {
            return Some("unobserved scene-created field objects".to_owned());
        }
        if animation.scene_creations_seen == 0 && !animation.field_reloaded_since_creation {
            return Some("unobserved scene-created field objects".to_owned());
        }
        if scene.scene_creations_seen() != animation.scene_creations_seen
            || scene.temporary_ops_seen() != animation.temporary_ops_seen
        {
            return Some("scene-created field objects out of sync with scene visuals".to_owned());
        }
    }
    None
}

/// Fallback pose applied to an existing map NPC node when a scene temporary
/// object has no packed temporary sheet (matching `psiv-godot`'s
/// `field_visuals.rs` `TemporaryDecision::FallbackMapNpc` branch).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FallbackMapNpcOverride {
    pub(crate) sequence: &'static str,
    pub(crate) tick: u64,
    pub(crate) destination: Option<(i32, i32)>,
}

/// Places every scene-created temporary field object for the exact software
/// field layer using the shared decision model, recording drawn slots in
/// `custom_slots` so underlying map sprites and rewritten NPCs stay
/// suppressed.
#[cfg(test)]
pub(crate) fn place_temporary_objects(
    runtime: &Runtime,
    animation: &FieldAnimation,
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
    let result = place_temporary_objects_with_mode(runtime, animation, &ctx, &mut sink);
    *custom_slots = sink.custom_slots;
    result
}

pub(crate) fn place_temporary_objects_with_mode(
    runtime: &Runtime,
    animation: &FieldAnimation,
    place: &CustomPlaceCtx<'_>,
    sink: &mut CustomActorSink,
) -> Result<Vec<FieldSprite>, Unsupported> {
    let ctx = TemporaryContext {
        visuals: place.visuals,
        animation,
        step_frames: runtime.step_frames(),
        sprites_visible: place
            .visuals
            .sprites_visible(runtime.scene_event(), runtime.panel_dialogue_mode()),
    };
    let planned = plan_temporary_objects(
        &ctx,
        |slot| animation.npc(slot).map(|pose| pose.object.anchor),
        |object_id, art_tile| place.sheets.get(object_id, art_tile),
    );
    let mut sprites = Vec::new();
    for (decision, spec) in planned {
        match decision {
            TemporaryDecision::Draw(draw) => {
                let spec = spec.ok_or_else(|| {
                    Unsupported::Sprite(format!(
                        "temporary object {} ({:#06x}/{:#05x}) without temporary sheet",
                        draw.slot, draw.object_id, draw.art_tile
                    ))
                })?;
                if let Some(sequence) = draw.missing_playback_sequence {
                    return Err(Unsupported::Art(format!(
                        "temporary object {} missing playback sequence {sequence}",
                        draw.slot
                    )));
                }
                if !draw.visible {
                    match place.mode {
                        RenderMode::Strict => {
                            return Err(Unsupported::Overlay(
                                "hidden field sprites for temporary object",
                            ));
                        }
                        RenderMode::Presentation => {
                            sink.custom_slots.insert(draw.slot);
                            continue;
                        }
                    }
                }
                let object = match draw.layer {
                    TemporaryLayer::BelowActors => FieldObject::TemporaryPlatform(draw.slot),
                    TemporaryLayer::Actors => FieldObject::Temporary(draw.slot),
                };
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
                if !sink.custom_slots.insert(draw.slot) {
                    return Err(Unsupported::Sprite(format!(
                        "temporary object slot {} collides with another custom actor",
                        draw.slot
                    )));
                }
                sprites.push(FieldSprite {
                    object,
                    sheet: spec.sheet_id(),
                    frame: Some(draw.frame),
                    rect,
                });
            }
            TemporaryDecision::FallbackMapNpc {
                slot,
                object_id,
                art_tile,
                sequence,
                tick,
                destination,
            } => match place.mode {
                RenderMode::Strict => {
                    return Err(Unsupported::Sprite(format!(
                        "temporary object {slot} ({object_id:#06x}/{art_tile:#05x}) without temporary sheet"
                    )));
                }
                RenderMode::Presentation => {
                    sink.incomplete = true;
                    sink.fallbacks.insert(
                        slot,
                        FallbackMapNpcOverride {
                            sequence,
                            tick,
                            destination,
                        },
                    );
                }
            },
            TemporaryDecision::Absent {
                slot,
                object_id,
                art_tile,
                reason,
            } => match reason {
                TemporaryAbsence::Expired => {}
                TemporaryAbsence::MissingSheet => match place.mode {
                    RenderMode::Strict => {
                        return Err(Unsupported::Sprite(format!(
                            "temporary object {slot} ({object_id:#06x}/{art_tile:#05x}) without temporary sheet"
                        )));
                    }
                    RenderMode::Presentation => {
                        sink.incomplete = true;
                    }
                },
                TemporaryAbsence::ArtNotLoaded { rom_addr, tile } => match place.mode {
                    RenderMode::Strict => {
                        return Err(Unsupported::Art(format!(
                            "temporary object {slot} ({object_id:#06x}/{art_tile:#05x}) art {rom_addr:#08x} -> {tile:#05x} not loaded"
                        )));
                    }
                    RenderMode::Presentation => {
                        sink.incomplete = true;
                    }
                },
                TemporaryAbsence::NoPosition => match place.mode {
                    RenderMode::Strict => {
                        return Err(Unsupported::Sprite(format!(
                            "temporary object {slot} ({object_id:#06x}/{art_tile:#05x}) has no anchor"
                        )));
                    }
                    RenderMode::Presentation => {
                        sink.incomplete = true;
                    }
                },
            },
        }
    }
    Ok(sprites)
}

#[cfg(test)]
mod tests;
