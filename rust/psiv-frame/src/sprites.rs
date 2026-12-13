//! The field sprites' placement and animation rules, shared by the Godot
//! shell (`psiv-godot`'s `view.rs`, `field_map.rs` and `field_visuals.rs`)
//! and the software field layer ([`crate::field`]).
//!
//! Everything here is a pure function of the runtime's state and the pack's
//! sheet records: which map objects draw and with which sheet, which strip
//! frame a sequence shows at an animation tick, and where a frame's top-left
//! lands in map pixels. The animation tick itself is the shell's clock, not
//! the runtime's; [`clock_free_frame`] says when a sequence does not need it.

use std::collections::BTreeMap;

use psiv_core::{CELL_PIXELS, Cell, Direction};
use psiv_data::Sheet;
use psiv_runtime::Runtime;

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
/// all name the same frame. `None` when the frame depends on the shell's
/// animation clock.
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
fn npc_offset(npc: &psiv_core::Npc) -> (i32, i32) {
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

#[cfg(test)]
mod tests;
