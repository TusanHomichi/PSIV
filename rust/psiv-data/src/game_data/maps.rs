//! One map record's own consistency: its numbers against each other, and
//! everything it places inside its own bounds.
//!
//! Nothing here compares a record with another record; that is `pack`'s job, and
//! the page hooks are `overworld`'s.
//!
//! ---------------------------------------------------------------------------
//! Validation
//!
//! Always on, no lenient mode. A runtime that tolerates a broken pack stops
//! being a test oracle for the cartridge (docs/RUNTIME_DESIGN.md, "Fidelity and original bugs").
//! Every failure names the map and the field, down to the array index.
//! ---------------------------------------------------------------------------

use super::overworld::validate_overworld_patches;
use crate::collision::Collision;
use crate::error::DataError;
use crate::ids::MapId;
use crate::map::{
    COLLISION_CELL_PIXELS, CellPos, ContentsType, DIALOGUE_TREE_COUNT, Dimensions, MapRecord,
    Treasure, VariantCollision, VehicleBattleLayout, Warp,
};

#[cfg(test)]
pub(super) fn validate_map(record: &MapRecord) -> Result<(), DataError> {
    validate_map_with_dialogue_limit(record, DIALOGUE_TREE_COUNT)
}

pub(super) fn validate_map_with_dialogue_limit(
    record: &MapRecord,
    max_dialogue_tree: u8,
) -> Result<(), DataError> {
    let id = record.id;
    let dims = &record.dimensions;

    validate_dimensions(id, dims)?;
    validate_collision(id, dims, &record.collision)?;
    validate_overworld_patches(record)?;
    if let Some(updates) = &record.map_updates
        && (updates.is_empty()
            || updates.iter().any(|entry| !entry.valid())
            || record
                .map_update_palette
                .as_ref()
                .is_none_or(|words| words.len() != 64))
    {
        return Err(DataError::validation(
            id,
            "map_updates",
            "invalid program or missing 64-word CRAM shadow",
        ));
    }

    // The trees are numbered from one; retail packs hold 43 Kosinski trees,
    // while packs with `dialogue/trees.json` validate exact existence against
    // the loaded tree table (allowing mod-added trees beyond 43).
    if record.dialogue_tree == 0 || record.dialogue_tree > max_dialogue_tree {
        return Err(DataError::validation(
            id,
            "dialogue_tree",
            format!(
                "tree {} does not exist; the ROM holds {DIALOGUE_TREE_COUNT} Kosinski dialogue \
                 trees, numbered 1..={DIALOGUE_TREE_COUNT}",
                record.dialogue_tree
            ),
        ));
    }

    let mut seen_npcs = std::collections::BTreeSet::new();
    for (index, npc) in record.npcs.iter().enumerate() {
        if !seen_npcs.insert(npc.index) {
            return Err(DataError::validation(
                id,
                format!("npcs[{index}].index"),
                format!("duplicate npc index {}", npc.index),
            ));
        }
        if crate::field_objects::field_object_symbol(npc.object_id).is_none() {
            return Err(DataError::validation(
                id,
                format!("npcs[{index}].object_id"),
                format!(
                    "npc index {}: unknown field object_id {} (not in FieldObjectsJmpTbl)",
                    npc.index, npc.object_id
                ),
            ));
        }
        check_in_bounds(
            id,
            dims,
            npc.pos(),
            &format!("npcs[{index}] (index {})", npc.index),
        )?;
        check_pixels_in_bounds(
            id,
            dims,
            npc.x_pixels,
            npc.y_pixels,
            &format!("npcs[{index}] (index {})", npc.index),
        )?;
    }

    let mut seen_chests = std::collections::BTreeSet::new();
    for (index, chest) in record.treasure_chests.iter().enumerate() {
        if !seen_chests.insert(chest.index) {
            return Err(DataError::validation(
                id,
                format!("treasure_chests[{index}].index"),
                format!("duplicate treasure chest index {}", chest.index),
            ));
        }
        check_in_bounds(
            id,
            dims,
            chest.pos(),
            &format!("treasure_chests[{index}] (index {})", chest.index),
        )?;
        check_pixels_in_bounds(
            id,
            dims,
            chest.x_pixels,
            chest.y_pixels,
            &format!("treasure_chests[{index}] (index {})", chest.index),
        )?;
        validate_treasure_contents(id, index, chest)?;
    }

    let mut seen_warps = std::collections::BTreeSet::new();
    for (index, warp) in record.warps.iter().enumerate() {
        if !seen_warps.insert(warp.index) {
            return Err(DataError::validation(
                id,
                format!("warps[{index}].index"),
                format!("duplicate warp index {}", warp.index),
            ));
        }
        validate_warp_geometry(id, dims, index, warp)?;
    }

    let mut seen_areas = std::collections::BTreeSet::new();
    for (index, area) in record.interaction_areas.iter().enumerate() {
        if !seen_areas.insert(area.index) {
            return Err(DataError::validation(
                id,
                format!("interaction_areas[{index}].index"),
                format!("duplicate interaction area index {}", area.index),
            ));
        }
        validate_interaction_geometry(id, dims, index, area)?;
    }

    let mut seen_triggers = std::collections::BTreeSet::new();
    for (index, trigger) in record.custom_triggers.iter().enumerate() {
        if !seen_triggers.insert(trigger.id) {
            return Err(DataError::validation(
                id,
                format!("custom_triggers[{index}].id"),
                format!("duplicate custom trigger id {}", trigger.id),
            ));
        }
        validate_custom_trigger_geometry(id, dims, index, trigger)?;
    }

    // A layout variant swaps in over the whole map, so its collision and its
    // chunk grid are the map's size; so is the base chunk grid.
    for (index, variant) in record.layout_variants.iter().enumerate() {
        validate_variant_collision(id, dims, index, &variant.collision)?;
        if let Some(chunks) = &variant.vehicle_battle {
            validate_chunk_grid(
                id,
                dims,
                &format!("layout_variants[{index}].vehicle_battle"),
                chunks,
            )?;
        }
    }
    if let Some(chunks) = &record.vehicle_battle {
        validate_chunk_grid(id, dims, "vehicle_battle", chunks)?;
    }

    Ok(())
}

fn validate_variant_collision(
    id: MapId,
    dims: &Dimensions,
    index: usize,
    collision: &VariantCollision,
) -> Result<(), DataError> {
    let field = format!("layout_variants[{index}].collision");
    if collision.width_cells != dims.width_cells || collision.height_cells != dims.height_cells {
        return Err(DataError::validation(
            id,
            field,
            format!(
                "the variant grid is {}x{} cells but the map declares {}x{}",
                collision.width_cells, collision.height_cells, dims.width_cells, dims.height_cells
            ),
        ));
    }
    check_grid_shape(
        id,
        &field,
        &collision.rows,
        collision.width_cells,
        collision.height_cells,
    )?;
    for (y, row) in collision.rows.iter().enumerate() {
        if let Some((x, value)) = row.iter().enumerate().find(|(_, value)| **value > 0xF) {
            return Err(DataError::validation(
                id,
                field,
                format!("rows[{y}][{x}] is {value}; a collision type is a nibble, 0..=15"),
            ));
        }
    }
    Ok(())
}

fn validate_chunk_grid(
    id: MapId,
    dims: &Dimensions,
    field: &str,
    chunks: &VehicleBattleLayout,
) -> Result<(), DataError> {
    if chunks.width_chunks != dims.width_chunks || chunks.height_chunks != dims.height_chunks {
        return Err(DataError::validation(
            id,
            field,
            format!(
                "the chunk grid is {}x{} chunks but the map declares {}x{}",
                chunks.width_chunks, chunks.height_chunks, dims.width_chunks, dims.height_chunks
            ),
        ));
    }
    if chunks.row_count() != chunks.height_chunks as usize {
        return Err(DataError::validation(
            id,
            field,
            format!(
                "rows hold {} rows, but the grid declares {}",
                chunks.row_count(),
                chunks.height_chunks
            ),
        ));
    }
    if chunks.row_count() > 0 && chunks.row_width() != chunks.width_chunks as usize {
        return Err(DataError::validation(
            id,
            field,
            format!(
                "rows[0] holds {} cells, but the grid declares {}",
                chunks.row_width(),
                chunks.width_chunks
            ),
        ));
    }
    Ok(())
}

/// A row-major grid's rows against the size it declares.
fn check_grid_shape<T>(
    id: MapId,
    field: &str,
    rows: &[Vec<T>],
    width: u32,
    height: u32,
) -> Result<(), DataError> {
    if rows.len() != height as usize {
        return Err(DataError::validation(
            id,
            field,
            format!(
                "rows hold {} rows, but the grid declares {height}",
                rows.len()
            ),
        ));
    }
    if let Some((y, row)) = rows
        .iter()
        .enumerate()
        .find(|(_, row)| row.len() != width as usize)
    {
        return Err(DataError::validation(
            id,
            field,
            format!(
                "rows[{y}] holds {} cells, but the grid declares {width}",
                row.len()
            ),
        ));
    }
    Ok(())
}

pub(super) fn validate_dimensions(id: MapId, dims: &Dimensions) -> Result<(), DataError> {
    if dims.width_cells == 0 || dims.height_cells == 0 {
        return Err(DataError::validation(
            id,
            "dimensions",
            format!(
                "a map cannot be {}x{} cells",
                dims.width_cells, dims.height_cells
            ),
        ));
    }
    if dims.cell_pixels != COLLISION_CELL_PIXELS {
        return Err(DataError::validation(
            id,
            "dimensions.cell_pixels",
            format!(
                "collision cells are {COLLISION_CELL_PIXELS} pixels, not {}; the whole fidelity \
                 spine is built on the 16-pixel cell grid",
                dims.cell_pixels
            ),
        ));
    }
    // A chunk is 4x4 tiles and a cell is 2x2, so the three ways the pack states
    // a map's size are one fact. Any disagreement means the packer's layout and
    // its collision decode came apart.
    for (axis, cells, chunks, pixels) in [
        (
            "width",
            dims.width_cells,
            dims.width_chunks,
            dims.width_pixels,
        ),
        (
            "height",
            dims.height_cells,
            dims.height_chunks,
            dims.height_pixels,
        ),
    ] {
        let from_chunks = chunks.saturating_mul(2);
        if cells != from_chunks {
            return Err(DataError::validation(
                id,
                format!("dimensions.{axis}_cells"),
                format!("{chunks} chunks is {from_chunks} cells, but the pack says {cells}"),
            ));
        }
        let expected = cells.saturating_mul(dims.cell_pixels);
        if pixels != expected {
            return Err(DataError::validation(
                id,
                format!("dimensions.{axis}_pixels"),
                format!(
                    "{cells} cells at {} pixels is {expected} pixels, but the pack says {pixels}",
                    dims.cell_pixels
                ),
            ));
        }
    }
    Ok(())
}

pub(super) fn validate_collision(
    id: MapId,
    dims: &Dimensions,
    section: &Collision,
) -> Result<(), DataError> {
    let grid = &section.grid;
    if grid.width() != dims.width_cells || grid.height() != dims.height_cells {
        return Err(DataError::validation(
            id,
            "collision",
            format!(
                "the grid is {}x{} cells but the map declares {}x{}",
                grid.width(),
                grid.height(),
                dims.width_cells,
                dims.height_cells
            ),
        ));
    }
    Ok(())
}

pub(super) fn validate_treasure_contents(
    id: MapId,
    index: usize,
    chest: &Treasure,
) -> Result<(), DataError> {
    // Byte 1 of the chest record selects how byte 3 is read. If the pack says
    // "item" and carries a meseta amount, one of the two is a lie and we cannot
    // tell which.
    let (present, absent, expected) = match chest.contents_type {
        ContentsType::Item => (chest.item_id.is_some(), chest.meseta.is_some(), "item_id"),
        ContentsType::Meseta => (chest.meseta.is_some(), chest.item_id.is_some(), "meseta"),
    };
    if !present {
        return Err(DataError::validation(
            id,
            format!("treasure_chests[{index}].{expected}"),
            format!(
                "contents_type is {:?} but {expected} is null",
                chest.contents_type
            ),
        ));
    }
    if absent {
        return Err(DataError::validation(
            id,
            format!("treasure_chests[{index}]"),
            format!(
                "contents_type is {:?} but both item_id and meseta are set",
                chest.contents_type
            ),
        ));
    }
    Ok(())
}

pub(super) fn validate_warp_geometry(
    id: MapId,
    dims: &Dimensions,
    index: usize,
    warp: &Warp,
) -> Result<(), DataError> {
    // `rect` is the trigger area and is the thing that has to be on the map;
    // the packer clips it. `source` is the raw record coordinate, which the
    // standing-cell shift can push one row past the bottom edge, so it is not
    // bounds-checked -- see the module note on `WarpSource`.
    let Some(rect) = warp.rect else {
        return Ok(());
    };

    if rect.width == 0 || rect.height == 0 {
        return Err(DataError::validation(
            id,
            format!("warps[{index}].rect"),
            format!(
                "a {}x{} trigger rectangle can never fire; the packer emits no rectangle at all \
                 for an empty area",
                rect.width, rect.height
            ),
        ));
    }
    let end = rect.end();
    if end.x > dims.width_cells || end.y > dims.height_cells {
        return Err(DataError::validation(
            id,
            format!("warps[{index}].rect"),
            format!(
                "cells {}..{} x {}..{} run outside the {}x{} map; the packer must clip \
                 open-ended XYRange entries such as {} to the map",
                rect.x, end.x, rect.y, end.y, dims.width_cells, dims.height_cells, warp.range.name
            ),
        ));
    }
    Ok(())
}

pub(super) fn validate_interaction_geometry(
    id: MapId,
    dims: &Dimensions,
    index: usize,
    area: &crate::map::InteractionArea,
) -> Result<(), DataError> {
    let Some(rect) = area.rect else {
        return Ok(());
    };
    if rect.width == 0 || rect.height == 0 {
        return Err(DataError::validation(
            id,
            format!("interaction_areas[{index}].rect"),
            "an interaction area cannot have zero width or height",
        ));
    }
    let end = rect.end();
    if end.x > dims.width_cells || end.y > dims.height_cells {
        return Err(DataError::validation(
            id,
            format!("interaction_areas[{index}].rect"),
            format!(
                "cells {}..{} x {}..{} run outside the {}x{} map",
                rect.x, end.x, rect.y, end.y, dims.width_cells, dims.height_cells
            ),
        ));
    }
    Ok(())
}

pub(super) fn validate_custom_trigger_geometry(
    id: MapId,
    dims: &Dimensions,
    index: usize,
    trigger: &crate::map::DataMapTrigger,
) -> Result<(), DataError> {
    let Some(rect) = trigger.rect else {
        return Ok(());
    };
    if rect.width == 0 || rect.height == 0 {
        return Err(DataError::validation(
            id,
            format!("custom_triggers[{index}].rect"),
            "a custom trigger rectangle cannot have zero width or height",
        ));
    }
    let end = rect.end();
    if end.x > dims.width_cells || end.y > dims.height_cells {
        return Err(DataError::validation(
            id,
            format!("custom_triggers[{index}].rect"),
            format!(
                "cells {}..{} x {}..{} run outside the {}x{} map",
                rect.x, end.x, rect.y, end.y, dims.width_cells, dims.height_cells
            ),
        ));
    }
    Ok(())
}

pub(super) fn check_in_bounds(
    id: MapId,
    dims: &Dimensions,
    pos: CellPos,
    field: &str,
) -> Result<(), DataError> {
    if pos.x >= dims.width_cells || pos.y >= dims.height_cells {
        return Err(DataError::validation(
            id,
            field.to_string(),
            format!(
                "cell ({}, {}) is outside the {}x{} map",
                pos.x, pos.y, dims.width_cells, dims.height_cells
            ),
        ));
    }
    Ok(())
}

pub(super) fn check_pixels_in_bounds(
    id: MapId,
    dims: &Dimensions,
    x_pixels: u32,
    y_pixels: u32,
    field: &str,
) -> Result<(), DataError> {
    if x_pixels >= dims.width_pixels || y_pixels >= dims.height_pixels {
        return Err(DataError::validation(
            id,
            field.to_string(),
            format!(
                "pixel ({x_pixels}, {y_pixels}) is outside the {}x{}px map",
                dims.width_pixels, dims.height_pixels
            ),
        ));
    }
    Ok(())
}
