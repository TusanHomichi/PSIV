//! The field sprites' placement and animation rules, shared by the Godot
//! shell (`psiv-godot`'s `view.rs`, `field_map.rs` and `field_visuals.rs`)
//! and the software field layer ([`crate::field`]).
//!
//! Everything here is a pure function of the runtime's state and the pack's
//! sheet records: which map objects draw and with which sheet, which strip
//! frame a sequence shows at an animation tick, and where a frame's top-left
//! lands in map pixels. [`crate::animation`] tracks playback between snapshots.
//! [`clock_free_frame`] says when a sequence does not need it.

use std::collections::BTreeMap;

use psiv_core::{
    CELL_PIXELS, Camera, CameraEdges, Cell, Direction, ONE_PIXEL, PARTY_SLOTS, SPRITE_ORIGIN,
};
use psiv_data::Sheet;
use psiv_runtime::Runtime;

use crate::scene::SceneVisuals;

/// A sheet's sequences as `name -> (frames as (index, duration_ticks),
/// total duration)`, the total at least one tick ([`sequence_frame`]).
pub type SpriteSequences = BTreeMap<String, (Vec<(i32, u32)>, u32)>;

/// Sequences as `(name, frames as (index, duration_ticks))`, each with its
/// total duration (at least one tick) for [`sequence_frame`].
pub fn sprite_sequences(
    sequences: impl IntoIterator<Item = (String, Vec<(i32, u32)>)>,
) -> SpriteSequences {
    sequences
        .into_iter()
        .map(|(name, frames)| {
            let total: u32 = frames.iter().map(|(_, duration)| duration).sum();
            (name, (frames, total.max(1)))
        })
        .collect()
}

/// A map sheet record's sequences.
#[must_use]
pub fn sheet_sequences(sheet: &Sheet) -> SpriteSequences {
    sprite_sequences(sheet.sequences.iter().map(|(name, sequence)| {
        let frames = sequence
            .frames
            .iter()
            .map(|frame| (frame.index as i32, frame.duration_ticks))
            .collect();
        (name.clone(), frames)
    }))
}

/// The sheet sequence an object walking (or not) toward `facing` plays.
#[must_use]
pub const fn sequence_name(walking: bool, facing: Direction) -> &'static str {
    match (walking, facing) {
        (false, Direction::Up) => "idle_up",
        (false, Direction::Down) => "idle_down",
        (false, Direction::Left) => "idle_left",
        (false, Direction::Right) => "idle_right",
        (true, Direction::Up) => "walk_up",
        (true, Direction::Down) => "walk_down",
        (true, Direction::Left) => "walk_left",
        (true, Direction::Right) => "walk_right",
    }
}

/// The strip frame `sequence` shows `tick` ticks after it started, looping,
/// or with `once` holding its last frame. A sheet without the sequence shows
/// frame 0: not every sheet animates every way, and frame 0 is the sheet's
/// own fallback, as on the cartridge.
#[must_use]
pub fn sequence_frame(sequences: &SpriteSequences, sequence: &str, tick: u64, once: bool) -> i32 {
    let Some((frames, total)) = sequences.get(sequence) else {
        return 0;
    };
    let total = u64::from(*total);
    let mut remaining = if once {
        tick.min(total - 1)
    } else {
        tick % total
    } as u32;
    for (index, duration) in frames {
        if remaining < *duration {
            return *index;
        }
        remaining -= duration;
    }
    frames.last().map_or(0, |(index, _)| *index)
}

/// The strip frame of `sequence`'s `mapping`th entry: a routine that sets
/// its object's mapping directly, whatever the entries' durations say.
#[must_use]
pub fn mapping_frame(sequences: &SpriteSequences, sequence: &str, mapping: u8) -> Option<i32> {
    sequences
        .get(sequence)
        .and_then(|(frames, _)| frames.get(usize::from(mapping)))
        .map(|(index, _)| *index)
}

/// The strip frame `sequence` shows at every tick, when that is one frame:
/// a missing sequence (frame 0, [`sequence_frame`]), or one whose entries
/// all name the same frame. `None` when the frame depends on the
/// presentation clock.
#[must_use]
pub fn clock_free_frame(sequences: &SpriteSequences, sequence: &str) -> Option<i32> {
    let Some((frames, _)) = sequences.get(sequence) else {
        return Some(0);
    };
    let first = frames.first().map_or(0, |(index, _)| *index);
    frames
        .iter()
        .all(|(index, _)| *index == first)
        .then_some(first)
}

/// An object's pixel anchor in map pixels from its live cell and sub-cell
/// offset: the cartridge's object position, one cell above the cell it
/// stands on (the standing-cell shift).
#[must_use]
pub fn npc_pixel_position(cell: Cell, offset: (i32, i32)) -> (i32, i32) {
    (
        i32::from(cell.x) * CELL_PIXELS + offset.0,
        (i32::from(cell.y) - 1) * CELL_PIXELS + offset.1,
    )
}

/// Where an object a routine moves is drawn: its live cell and sub-cell
/// anchor, as [`npc_pixel_position`], plus the step still to draw.
#[must_use]
pub fn motion_pixel_position(cell: Cell, anchor: (i32, i32), step_16ths: (i32, i32)) -> (i32, i32) {
    let (x, y) = npc_pixel_position(cell, anchor);
    (x + step_16ths.0, y + step_16ths.1)
}

/// The top-left, in map pixels, of a frame drawn for an object anchored at
/// `anchor` ([`npc_pixel_position`]): the frame's `origin` (a sheet's
/// `origin_x`, `origin_y`) is where the anchor lands inside it, so the frame
/// lands exactly where the VDP puts it.
#[must_use]
pub const fn frame_top_left(origin: (i32, i32), anchor: (i32, i32)) -> (i32, i32) {
    (anchor.0 - origin.0, anchor.1 - origin.1)
}

/// Where an object anchored at `anchor` in map pixels lands on the 320x224
/// screen under `camera`: the cartridge's `FieldObj_CalcSpritePos`
/// (`ps4.asm:89801`, wrapping via `loc_4509C`, `ps4.asm:89860`) with the
/// `$80` sprite-plane origin removed (`docs/field/CAMERA.md`).
///
/// Reuses [`Camera::sprite_pos`] directly whenever the wrapped anchor fits in
/// 16.16 fixed point (all retail maps) and avoids overflow on extreme
/// synthetic coordinates.
#[must_use]
pub const fn screen_anchor(camera: &Camera, anchor: (i32, i32)) -> (i32, i32) {
    let bounds = camera.bounds_on(camera.active_plane());
    let (ax, ay) = match bounds.edges {
        CameraEdges::Clamped => anchor,
        CameraEdges::Wrapping => (
            if bounds.width > 0 {
                anchor.0.rem_euclid(bounds.width)
            } else {
                anchor.0
            },
            if bounds.height > 0 {
                anchor.1.rem_euclid(bounds.height)
            } else {
                anchor.1
            },
        ),
    };
    if let (Some(fx), Some(fy)) = (ax.checked_mul(ONE_PIXEL), ay.checked_mul(ONE_PIXEL)) {
        let (sx, sy) = camera.sprite_pos(fx, fy);
        return (sx - SPRITE_ORIGIN, sy - SPRITE_ORIGIN);
    }
    let (cam_x, cam_y) = camera.position();
    match bounds.edges {
        CameraEdges::Clamped => (ax.wrapping_sub(cam_x), ay.wrapping_sub(cam_y)),
        CameraEdges::Wrapping => {
            let x = if bounds.width > 0 && ax < cam_x / 2 {
                ax.wrapping_sub(cam_x.wrapping_sub(bounds.width))
            } else {
                ax.wrapping_sub(cam_x)
            };
            let y = if bounds.height > 0 && ay < cam_y / 2 {
                ay.wrapping_sub(cam_y.wrapping_sub(bounds.height))
            } else {
                ay.wrapping_sub(cam_y)
            };
            (x, y)
        }
    }
}

/// The screen-space top-left of a sprite frame anchored at `anchor` in map
/// pixels with sheet `origin` under `camera`: [`frame_top_left`] applied to
/// [`screen_anchor`].
#[must_use]
pub const fn screen_frame_top_left(
    camera: &Camera,
    origin: (i32, i32),
    anchor: (i32, i32),
) -> (i32, i32) {
    frame_top_left(origin, screen_anchor(camera, anchor))
}

/// One map object the field draws a sprite for: a record NPC with a sprite,
/// or a treasure chest, while the engine holds it active.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MapObject {
    /// The object's slot in [`psiv_core::FieldMap::npcs`].
    pub index: usize,
    /// Its sheet: a map effect's override, else the record's own.
    pub sheet: String,
    /// The record's initial sequence. The shell can turn a chest on later draws.
    pub idle: String,
    /// Its pixel anchor ([`npc_pixel_position`]), from the engine's live
    /// cell and offset, else the record's pixels.
    pub anchor: (i32, i32),
}

/// The current map's drawn objects, in slot order: record NPCs first, then
/// treasure chests. An invisible trigger (no sprite) or an inactive object
/// draws nothing; a despawned object keeps its slot.
#[must_use]
pub fn map_objects(runtime: &Runtime) -> Vec<MapObject> {
    let Some(record) = runtime.map_record() else {
        return Vec::new();
    };
    let npcs = runtime.map().npcs();
    let live = |index: usize| {
        npcs.get(index)
            .map(|npc| (npc.active, npc_pixel_position(npc.cell, npc_offset(npc))))
    };
    let mut objects = Vec::new();
    for (index, npc) in record.npcs.iter().enumerate() {
        let Some(sprite) = &npc.sprite else {
            continue;
        };
        let (active, anchor) =
            live(index).unwrap_or((true, (npc.x_pixels as i32, npc.y_pixels as i32)));
        if !active {
            continue;
        }
        let sheet = runtime
            .map_effects()
            .sprite_overrides
            .get(&index)
            .unwrap_or(&sprite.sheet);
        objects.push(MapObject {
            index,
            sheet: sheet.clone(),
            idle: sprite.idle_sequence.clone(),
            anchor,
        });
    }
    for (chest, treasure) in record.treasure_chests.iter().enumerate() {
        let index = runtime.map().chest_slot_base() + chest;
        let Some(sprite) = &treasure.sprite else {
            continue;
        };
        let Some(npc) = npcs.get(index).filter(|npc| npc.active) else {
            continue;
        };
        objects.push(MapObject {
            index,
            sheet: sprite.sheet.clone(),
            idle: sprite.idle_sequence.clone(),
            anchor: npc_pixel_position(npc.cell, npc_offset(npc)),
        });
    }
    objects
}

/// An object's sub-cell offset as pixels.
pub(crate) fn npc_offset(npc: &psiv_core::Npc) -> (i32, i32) {
    (i32::from(npc.offset.x), i32::from(npc.offset.y))
}

/// The sheet party slot `slot` draws with: the character's in that slot,
/// else the slot's own number.
#[must_use]
pub fn member_sheet(runtime: &Runtime, slot: usize) -> Option<&Sheet> {
    let character = runtime
        .game()
        .party_slot(slot)
        .map_or(slot, |character| usize::from(character.0));
    runtime.data().party_sheet(character)
}

/// The sheet vehicle selector `index` draws with on the current map: the
/// map's CRAM-line-3 palette variant, else the selector's base sheet.
#[must_use]
pub fn vehicle_sheet(runtime: &Runtime, index: u16) -> Option<&Sheet> {
    runtime
        .data()
        .vehicle_sheet_for_map(runtime.map_id().0, index)
}

/// The active field vehicle body (`Runtime::vehicle_draw_state`), with its
/// resolved map sheet, sequence and pixel anchor.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FieldVehicle<'a> {
    /// The vehicle selector (`1..=3`).
    pub index: u16,
    /// Number of successive ticks the body has moved, zero at rest.
    motion_ticks: u64,
    /// Its sheet on the current map, when the pack provides one.
    pub sheet: Option<&'a Sheet>,
    /// The sequence this snapshot plays (`idle_*` or `walk_*`).
    pub sequence: &'static str,
    /// Its pixel anchor in map pixels ([`npc_pixel_position`]).
    pub anchor: (i32, i32),
}

impl FieldVehicle<'_> {
    /// FieldObj_Animate ($044728) advances the mapping when the previous
    /// duration underflows. At rest both bytes end at zero, so movement
    /// starts with entry 1. The pack already counts duration plus one.
    #[must_use]
    pub fn frame(&self, sequences: &SpriteSequences) -> i32 {
        let Some(elapsed) = self.motion_ticks.checked_sub(1) else {
            return sequence_frame(sequences, self.sequence, 0, false);
        };
        let offset = sequences
            .get(self.sequence)
            .and_then(|(frames, _)| frames.first())
            .map_or(0, |(_, duration)| u64::from(*duration));
        sequence_frame(
            sequences,
            self.sequence,
            elapsed.wrapping_add(offset),
            false,
        )
    }
}

/// The active field vehicle body, if any: the persistent mounted machine, or
/// the boarding pan's temporary body before `Vehicle_Index` is written.
/// `None` while the party is on foot.
#[must_use]
pub fn field_vehicle(runtime: &Runtime) -> Option<FieldVehicle<'_>> {
    let vehicle = runtime.vehicle_draw_state()?;
    Some(FieldVehicle {
        index: vehicle.index(),
        sheet: vehicle_sheet(runtime, vehicle.index()),
        motion_ticks: vehicle.motion_ticks(),
        sequence: sequence_name(vehicle.motion_ticks() != 0, vehicle.facing()),
        anchor: npc_pixel_position(vehicle.cell(), vehicle.render_offset_16ths()),
    })
}

/// Which field sprites show on this frame: field-wide scene visibility, the
/// active vehicle body, and each party slot.
///
/// While a vehicle body is active (mounted or during a boarding pan), it
/// replaces the party leader and every follower; map NPCs are unaffected.
/// Scene presentation (`SceneVisuals`) can still hide all field sprites or
/// individual party members.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FieldSpriteVisibility {
    /// Whether field sprites show at all (`false` under a panel dialogue or
    /// blanked VRAM during a scene).
    pub field: bool,
    /// Whether the vehicle sprite shows.
    pub vehicle: bool,
    /// Whether each party slot shows (`false` while mounted or hidden by a
    /// scene).
    pub party: [bool; PARTY_SLOTS],
}

impl FieldSpriteVisibility {
    /// Visibility for the live runtime and optional scene presentation state.
    #[must_use]
    pub fn resolve(runtime: &Runtime, scene: Option<&SceneVisuals>) -> Self {
        let field = scene.is_none_or(|scene| {
            scene.sprites_visible(runtime.scene_event(), runtime.panel_dialogue_mode())
        });
        let vehicle_active = runtime.vehicle_draw_state().is_some();
        let members = runtime.game().party_members();
        let party = std::array::from_fn(|slot| {
            field
                && !vehicle_active
                && members
                    .get(slot)
                    .is_none_or(|id| scene.is_none_or(|scene| scene.character_visible(id.0)))
        });
        Self {
            field,
            vehicle: field && vehicle_active,
            party,
        }
    }

    /// Whether a follower node at zero-based follower index `index` (party
    /// slot `index + 1`) shows, given whether its sheet drew this frame.
    #[must_use]
    pub fn follower(&self, index: usize, drawn: bool) -> bool {
        drawn
            && self
                .party
                .get(index + 1)
                .copied()
                .unwrap_or(self.field && !self.vehicle)
    }

    /// Whether an ordinary map NPC node shows (unaffected by mounting a
    /// vehicle).
    #[must_use]
    pub const fn npc(&self, active: bool, custom_slot: bool, pose_visible: bool) -> bool {
        self.field && active && !custom_slot && pose_visible
    }
}

#[cfg(test)]
mod tests;
